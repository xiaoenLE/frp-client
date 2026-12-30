//! 原生 FRP 客户端引擎（协议 v1，与 frp v0.71 / frps 兼容）：
//! TCP → 0x17 魔数 → TLS → yamux 多路复用 → 控制流消息（类型字节 + i64 长度 + JSON）。
//! 支持 tcp / udp 端口映射、token 认证、心跳、断线上报、本地管理面板。
//! 不依赖 frpc.exe，也没有 .NET / Go 运行时。

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};
use tokio_util::compat::{FuturesAsyncReadCompatExt, TokioAsyncReadCompatExt};

use crate::config::{normalize_type, FrpConfig, ProxyItem};

/// 对外声明的 frp 协议版本（服务端仅记录，不校验；v1 线协议在 0.71 / 0.72 上通用）。
pub const CLIENT_VERSION: &str = "0.72.0";

const NETWORK_POLL: Duration = Duration::from_secs(2);
const MAX_RETRY: Duration = Duration::from_secs(30);
const IO_TIMEOUT: Duration = Duration::from_secs(10);
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);
const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(90);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(dead_code)]
pub enum LogColor {
    Normal,
    Sub,
    Ok,
    Warn,
    Err,
}

#[derive(Clone, Debug)]
pub enum ClientEvent {
    Log(String, LogColor),
    /// 0 空闲 1 准备/连接中 2 运行中 3 出错
    Status(u8, String),
    /// 某条映射启动成功：名称、服务端分配的公网地址（tcp/udp 为 ip:port；http/https 为域名[:端口]）
    ProxyReady(String, String),
    Finished(i32),
}

pub type Sink = Arc<dyn Fn(ClientEvent) + Send + Sync>;

/// 供本地管理面板读取的共享状态。
#[derive(Clone, Default)]
pub struct SharedState(pub Arc<Mutex<AdminState>>);

#[derive(Clone, Default)]
pub struct AdminState {
    pub server: String,
    pub run_id: String,
    pub version: String,
    pub connected: bool,
    pub start_time: Option<Instant>,
    pub proxies: Vec<ProxyRuntime>,
}

#[derive(Clone, Default)]
pub struct ProxyRuntime {
    pub name: String,
    pub ptype: String,
    pub local: String,
    pub remote_port: i32,
    pub remote_addr: String,
    pub status: String,
    pub error: String,
}

struct Options {
    addr: String,
    port: u16,
    token: String,
    protocol: String,
    proxies: Vec<ProxyItem>,
    web: Option<(u16, String, String)>,
}

pub struct ClientHandle {
    stop: Option<oneshot::Sender<()>>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl ClientHandle {
    pub fn stop(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for ClientHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn start(cfg: &FrpConfig, shared: SharedState, sink: Sink) -> ClientHandle {
    let opts = Options {
        addr: crate::config::clean_host(&cfg.server_addr),
        port: cfg.server_port.clamp(1, 65535) as u16,
        token: cfg.token.clone(),
        protocol: crate::config::normalize_protocol(&cfg.protocol),
        proxies: cfg.proxies.clone(),
        web: if cfg.web_enabled && cfg.web_port > 0 {
            Some((
                cfg.web_port.clamp(1, 65535) as u16,
                if cfg.web_user.trim().is_empty() {
                    "admin".to_string()
                } else {
                    cfg.web_user.trim().to_string()
                },
                cfg.web_password.clone(),
            ))
        } else {
            None
        },
    };

    // 初始化管理面板状态
    {
        let mut st = shared.0.lock().unwrap();
        st.server = format!("{}:{}", opts.addr, opts.port);
        st.version = CLIENT_VERSION.to_string();
        st.connected = false;
        st.run_id.clear();
        st.start_time = None;
        st.proxies = opts
            .proxies
            .iter()
            .map(|p| ProxyRuntime {
                name: p.name.clone(),
                ptype: normalize_type(&p.ptype),
                local: format!(
                    "{}:{}",
                    if p.local_ip.trim().is_empty() { "127.0.0.1" } else { p.local_ip.trim() },
                    p.local_port
                ),
                remote_port: p.remote_port,
                remote_addr: String::new(),
                status: "waiting".to_string(),
                error: String::new(),
            })
            .collect();
    }

    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let join = std::thread::Builder::new()
        .name("frp-client".to_string())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(r) => r,
                Err(e) => {
                    sink(ClientEvent::Log(format!("创建运行时失败：{}", e), LogColor::Err));
                    sink(ClientEvent::Finished(1));
                    return;
                }
            };
            let code = rt.block_on(async {
                let admin_task = match &opts.web {
                    Some((port, user, pass)) => Some(tokio::spawn(crate::admin::run_admin(
                        *port,
                        user.clone(),
                        pass.clone(),
                        shared.clone(),
                        sink.clone(),
                    ))),
                    None => None,
                };
                let code = tokio::select! {
                    biased;
                    _ = stop_rx => {
                        sink(ClientEvent::Log("正在停止 frp 客户端 ...".to_string(), LogColor::Warn));
                        0
                    }
                    c = run_client(&opts, &shared, &sink) => c,
                };
                if let Some(t) = admin_task {
                    t.abort();
                }
                shared.0.lock().unwrap().reset_session();
                code
            });
            // DNS 解析可能正在系统线程中阻塞，停止按钮无需等待它完成。
            rt.shutdown_background();
            sink(ClientEvent::Finished(code));
        })
        .expect("spawn frp-client thread");

    ClientHandle {
        stop: Some(stop_tx),
        join: Some(join),
    }
}

fn log(sink: &Sink, text: impl Into<String>, color: LogColor) {
    sink(ClientEvent::Log(text.into(), color));
}

fn status(sink: &Sink, kind: u8, text: &str) {
    sink(ClientEvent::Status(kind, text.to_string()));
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// token 认证：md5(token + 十进制时间戳) 的十六进制。
fn auth_key(token: &str, timestamp: i64) -> String {
    use md5::{Digest, Md5};
    let mut h = Md5::new();
    h.update(token.as_bytes());
    h.update(timestamp.to_string().as_bytes());
    let digest = h.finalize();
    let mut out = String::with_capacity(32);
    for b in digest {
        out.push_str(&format!("{:02x}", b));
    }
    out
}

fn hostname() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "windows".to_string())
}

// ================= 消息结构 =================

#[derive(Deserialize, Default)]
struct LoginResp {
    #[serde(default)]
    version: String,
    #[serde(default)]
    run_id: String,
    #[serde(default)]
    error: String,
}

#[derive(Deserialize, Default)]
struct NewProxyResp {
    #[serde(default)]
    proxy_name: String,
    #[serde(default)]
    remote_addr: String,
    #[serde(default)]
    error: String,
}

#[derive(Deserialize, Default)]
struct StartWorkConn {
    #[serde(default)]
    proxy_name: String,
    #[serde(default)]
    error: String,
}

#[derive(Deserialize, Default)]
struct PongMsg {
    #[serde(default)]
    error: String,
}

#[derive(Serialize, Deserialize, Clone, Default)]
struct UdpAddrMsg {
    #[serde(rename = "IP", default)]
    ip: String,
    #[serde(rename = "Port", default)]
    port: u16,
    #[serde(rename = "Zone", default)]
    zone: String,
}

#[derive(Serialize, Deserialize, Default)]
struct UdpPacketMsg {
    #[serde(rename = "c", default, skip_serializing_if = "Option::is_none")]
    c: Option<String>,
    #[serde(rename = "l", default, skip_serializing_if = "Option::is_none")]
    l: Option<UdpAddrMsg>,
    #[serde(rename = "r", default, skip_serializing_if = "Option::is_none")]
    r: Option<UdpAddrMsg>,
}

// ================= 消息帧 =================

async fn read_msg<R: AsyncRead + Unpin>(r: &mut R) -> std::io::Result<(u8, Vec<u8>)> {
    let t = r.read_u8().await?;
    let len = r.read_i64().await?;
    if !(0..=8 * 1024 * 1024).contains(&len) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "消息长度非法"));
    }
    let mut buf = vec![0u8; len as usize];
    r.read_exact(&mut buf).await?;
    Ok((t, buf))
}

async fn write_msg<W: AsyncWrite + Unpin>(w: &mut W, t: u8, body: &[u8]) -> std::io::Result<()> {
    let mut frame = Vec::with_capacity(9 + body.len());
    frame.push(t);
    frame.extend_from_slice(&(body.len() as i64).to_be_bytes());
    frame.extend_from_slice(body);
    w.write_all(&frame).await?;
    w.flush().await
}

// ================= yamux 多路复用 =================

#[derive(Clone)]
struct Mux {
    tx: mpsc::UnboundedSender<oneshot::Sender<yamux::Stream>>,
}

impl Mux {
    fn start<S>(io: S, tasks: &mut JoinSet<()>) -> Mux
    where
        S: futures::io::AsyncRead + futures::io::AsyncWrite + Unpin + Send + 'static,
    {
        let (tx, mut rx) = mpsc::unbounded_channel::<oneshot::Sender<yamux::Stream>>();
        let mut conn = yamux::Connection::new(io, yamux::Config::default(), yamux::Mode::Client);
        tasks.spawn(async move {
            let mut pending: Option<oneshot::Sender<yamux::Stream>> = None;
            let mut rx_open = true;
            futures::future::poll_fn(move |cx| {
                loop {
                    // 驱动连接的读写与保活
                    match conn.poll_next_inbound(cx) {
                        std::task::Poll::Ready(Some(Ok(_inbound))) => {
                            // frps 不会主动开流，忽略
                            continue;
                        }
                        std::task::Poll::Ready(Some(Err(_))) | std::task::Poll::Ready(None) => {
                            pending.take();
                            return std::task::Poll::Ready(());
                        }
                        std::task::Poll::Pending => {}
                    }
                    if let Some(tx) = pending.take() {
                        match conn.poll_new_outbound(cx) {
                            std::task::Poll::Ready(Ok(s)) => {
                                let _ = tx.send(s);
                                continue;
                            }
                            std::task::Poll::Ready(Err(_)) => {
                                return std::task::Poll::Ready(());
                            }
                            std::task::Poll::Pending => {
                                pending = Some(tx);
                                return std::task::Poll::Pending;
                            }
                        }
                    }
                    if rx_open {
                        match rx.poll_recv(cx) {
                            std::task::Poll::Ready(Some(tx)) => {
                                pending = Some(tx);
                                continue;
                            }
                            std::task::Poll::Ready(None) => {
                                rx_open = false;
                            }
                            std::task::Poll::Pending => {}
                        }
                    }
                    return std::task::Poll::Pending;
                }
            })
            .await;
        });
        Mux { tx }
    }

    async fn open(&self) -> Result<yamux::Stream, String> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(tx)
            .map_err(|_| "连接已关闭".to_string())?;
        rx.await.map_err(|_| "打开隧道失败".to_string())
    }
}

// ================= 会话 =================

fn sni_host(addr: &str) -> String {
    if addr.parse::<std::net::IpAddr>().is_ok() {
        // 服务端不校验 SNI；IP 字面量不发 SNI，避免 schannel 报错
        "localhost".to_string()
    } else {
        addr.to_string()
    }
}

fn tls_connector() -> Result<native_tls::TlsConnector, String> {
    native_tls::TlsConnector::builder()
        .danger_accept_invalid_certs(true)
        .danger_accept_invalid_hostnames(true)
        .build()
        .map_err(|e| format!("创建 TLS 连接器失败：{e}"))
}

fn err_text(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::TimedOut => "connect timeout".to_string(),
        std::io::ErrorKind::ConnectionRefused => "connection refused".to_string(),
        std::io::ErrorKind::ConnectionReset => "connection reset by peer".to_string(),
        _ => e.to_string(),
    }
}

impl AdminState {
    fn reset_session(&mut self) {
        self.connected = false;
        self.run_id.clear();
        self.start_time = None;
        for proxy in &mut self.proxies {
            proxy.status = "waiting".into();
            proxy.remote_addr.clear();
            proxy.error.clear();
        }
    }
}

/// 解析并检查实际目标。离线期间只检查网络，恢复时跳过剩余退避时间。
async fn wait_for_network(
    opts: &Options,
    delay: Duration,
    sink: &Sink,
    has_route: impl Fn(SocketAddr) -> bool,
) -> Vec<SocketAddr> {
    let deadline = tokio::time::Instant::now() + delay;
    let mut offline = false;
    let host = opts.addr.trim_start_matches('[').trim_end_matches(']');
    loop {
        let lookup = tokio::net::lookup_host((host, opts.port));
        let addresses: Vec<_> = match timeout(IO_TIMEOUT, lookup).await {
            Ok(Ok(iter)) => iter.filter(|addr| has_route(*addr)).collect(),
            _ => Vec::new(),
        };
        if addresses.is_empty() {
            if !offline {
                log(sink, "无法解析服务器地址或没有可用路由，等待网络恢复", LogColor::Warn);
                status(sink, 1, "等待网络…");
                offline = true;
            }
            sleep(NETWORK_POLL).await;
        } else if offline {
            log(sink, "网络已恢复，正在连接服务器", LogColor::Ok);
            return addresses;
        } else if tokio::time::Instant::now() >= deadline {
            return addresses;
        } else {
            tokio::time::sleep_until(deadline.min(tokio::time::Instant::now() + NETWORK_POLL)).await;
        }
    }
}

enum SessionError {
    Retry(String),
    Rejected(String),
}

impl From<String> for SessionError {
    fn from(msg: String) -> Self {
        Self::Retry(msg)
    }
}

async fn run_client(opts: &Options, shared: &SharedState, sink: &Sink) -> i32 {
    let mut delay = Duration::ZERO;
    let mut previous_id = String::new();
    loop {
        let targets = wait_for_network(opts, delay, sink, crate::netcheck::has_route).await;
        status(sink, 1, if delay.is_zero() { "连接中…" } else { "重连中…" });
        let result = run_session(opts, shared, sink, &targets, &previous_id).await;
        {
            let mut state = shared.0.lock().unwrap();
            if state.connected {
                // 复用上次登录的 run_id，方便 frps 替换尚未超时的旧连接。
                previous_id = state.run_id.clone();
            }
            if state.proxies.iter().any(|p| p.status == "running") {
                delay = Duration::ZERO;
            }
            state.reset_session();
        }
        match result {
            Err(SessionError::Rejected(msg)) if previous_id.is_empty() => {
                log(sink, format!("服务器拒绝登录：{msg}"), LogColor::Err);
                return 1;
            }
            Err(SessionError::Rejected(msg) | SessionError::Retry(msg)) => {
                log(sink, msg, LogColor::Warn);
            }
            Ok(()) => return 0,
        }
        delay = (delay * 2).clamp(Duration::from_secs(1), MAX_RETRY);
        status(sink, 1, "等待重连…");
        log(sink, format!("网络可用时将在 {} 秒后重试", delay.as_secs()), LogColor::Sub);
    }
}

async fn connect(opts: &Options, targets: &[SocketAddr], tasks: &mut JoinSet<()>) -> Result<(Mux, SocketAddr), String> {
    let mut tcp = timeout(IO_TIMEOUT, TcpStream::connect(targets)).await
        .map_err(|_| "连接服务器超时".to_string())?
        .map_err(|e| format!("连接服务器失败：{}", err_text(&e)))?;
    let peer = tcp.peer_addr().map_err(|e| err_text(&e))?;
    let _ = tcp.set_nodelay(true);
    let connector = tokio_native_tls::TlsConnector::from(tls_connector()?);
    let sni = sni_host(&opts.addr);
    let tls_err = |e| format!("TLS 握手失败：{e}");
    let ws_err = |e| format!("WebSocket 握手失败：{e}");
    let mux = match opts.protocol.as_str() {
        "websocket" => {
            let host = format!("{}:{}", opts.addr, opts.port);
            let mut ws = crate::ws::connect(tcp, &host).await.map_err(ws_err)?;
            ws.write_all(&[0x17]).await.map_err(|e| err_text(&e))?;
            let tls = connector.connect(&sni, ws).await.map_err(tls_err)?;
            Mux::start(tls.compat(), tasks)
        }
        "wss" => {
            let tls = connector.connect(&sni, tcp).await.map_err(tls_err)?;
            let ws = crate::ws::connect(tls, &opts.addr).await.map_err(ws_err)?;
            Mux::start(ws.compat(), tasks)
        }
        _ => {
            tcp.write_all(&[0x17]).await.map_err(|e| err_text(&e))?;
            let tls = connector.connect(&sni, tcp).await.map_err(tls_err)?;
            Mux::start(tls.compat(), tasks)
        }
    };
    Ok((mux, peer))
}

type ControlStream = tokio_util::compat::Compat<yamux::Stream>;

async fn login(mux: &Mux, opts: &Options, previous_id: &str) -> Result<(ControlStream, LoginResp), String> {
    let mut stream = mux.open().await?.compat();
    let ts = now_unix();
    let login = json!({
        "version": CLIENT_VERSION,
        "hostname": hostname(),
        "os": "windows",
        "arch": "amd64",
        "timestamp": ts,
        "privilege_key": auth_key(&opts.token, ts),
        "run_id": previous_id,
    });
    write_msg(&mut stream, b'o', login.to_string().as_bytes()).await.map_err(|e| err_text(&e))?;
    let (t, payload) = read_msg(&mut stream).await.map_err(|e| err_text(&e))?;
    if t != b'1' {
        return Err(format!("登录响应类型错误：{t}"));
    }
    let resp = serde_json::from_slice(&payload).map_err(|e| format!("登录响应无效：{e}"))?;
    Ok((stream, resp))
}

async fn run_session(
    opts: &Options,
    shared: &SharedState,
    sink: &Sink,
    targets: &[SocketAddr],
    previous_id: &str,
) -> Result<(), SessionError> {
    // 退出本次会话时，JoinSet 一起取消旧的 yamux 驱动和所有工作连接。
    let mut tasks = JoinSet::new();
    let (mux, peer) = timeout(Duration::from_secs(20), connect(opts, targets, &mut tasks)).await
        .map_err(|_| "连接服务器或握手超时".to_string())??;
    let (stream, resp) = timeout(IO_TIMEOUT, login(&mux, opts, previous_id)).await
        .map_err(|_| "登录超时".to_string())?
        .map_err(|e| format!("登录失败：{e}"))?;
    if !resp.error.is_empty() {
        return Err(SessionError::Rejected(resp.error));
    }
    if resp.run_id.is_empty() {
        return Err("登录响应缺少 run_id".to_string().into());
    }
    let (rd, wr_plain) = tokio::io::split(stream);
    let run_id = resp.run_id;
    log(
        sink,
        format!(
            "login to server success, get run id [{}], server version [{}]",
            run_id, resp.version
        ),
        LogColor::Ok,
    );
    status(sink, 1, "已登录，下发规则…");
    {
        let mut st = shared.0.lock().unwrap();
        st.connected = true;
        st.run_id = run_id.clone();
        st.start_time = Some(Instant::now());
    }

    // ---- 登录成功后，控制流改用 AES-128-CFB 加密（密钥由 token 派生）----
    let ckey = crate::crypto::control_key(&opts.token);
    let mut cr = crate::crypto::ControlReader::new(rd, ckey);
    let mut wr = crate::crypto::ControlWriter::new(wr_plain, ckey);
    for p in &opts.proxies {
        send_proxy(&mut wr, p).await?;
    }

    let mut heartbeat = tokio::time::interval(HEARTBEAT_INTERVAL);
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    heartbeat.tick().await;
    let mut check = tokio::time::interval(NETWORK_POLL);
    check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut pong_deadline = tokio::time::Instant::now() + HEARTBEAT_TIMEOUT;
    loop {
        // read_msg 可能已消耗部分密文，定时器触发时必须保留同一次读取。
        let read = cr.read_msg();
        tokio::pin!(read);
        let (t, payload) = loop {
            tokio::select! {
                result = &mut read => {
                    break result.map_err(|e| format!("控制连接已断开：{}", err_text(&e)))?;
                }
                _ = check.tick() => {
                    if !crate::netcheck::has_route(peer) {
                        return Err("服务器网络已断开".to_string().into());
                    }
                }
                _ = tokio::time::sleep_until(pong_deadline) => {
                    return Err("心跳响应超时".to_string().into());
                }
                _ = heartbeat.tick() => {
                    timeout(IO_TIMEOUT, wr.write_msg(b'h', b"{}")).await
                        .map_err(|_| "发送心跳超时".to_string())?
                        .map_err(|e| format!("发送心跳失败：{}", err_text(&e)))?;
                    // 短暂掉线后，服务端可能尚未释放旧端口。只补发明确失败的规则。
                    let failed: Vec<_> = {
                        let mut st = shared.0.lock().unwrap();
                        st.proxies.iter_mut().enumerate().filter_map(|(i, p)| {
                            if p.status != "error" {
                                return None;
                            }
                            p.status = "waiting".into();
                            p.error.clear();
                            Some(i)
                        }).collect()
                    };
                    for i in failed {
                        send_proxy(&mut wr, &opts.proxies[i]).await?;
                    }
                }
                _ = tasks.join_next(), if !tasks.is_empty() => {}
            }
        };
        match t {
            b'2' => {
                // NewProxyResp
                let resp: NewProxyResp = serde_json::from_slice(&payload)
                    .map_err(|e| format!("映射响应无效：{e}"))?;
                let (all_done, success, total) = {
                    let mut st = shared.0.lock().unwrap();
                    if let Some(pxy) = st.proxies.iter_mut().find(|x| x.name == resp.proxy_name) {
                        if resp.error.is_empty() {
                            pxy.status = "running".to_string();
                            pxy.remote_addr = resp.remote_addr.clone();
                            pxy.error.clear();
                        } else {
                            pxy.remote_addr.clear();
                            pxy.status = "error".to_string();
                            pxy.error = resp.error.clone();
                        }
                    }
                    let ok = st.proxies.iter().filter(|x| x.status == "running").count();
                    let err = st.proxies.iter().filter(|x| x.status == "error").count();
                    (ok + err == st.proxies.len(), ok, st.proxies.len())
                };
                if resp.error.is_empty() {
                    log(
                        sink,
                        format!("[{}] start proxy success", resp.proxy_name),
                        LogColor::Ok,
                    );
                    if !resp.remote_addr.is_empty() {
                        sink(ClientEvent::ProxyReady(resp.proxy_name.clone(), resp.remote_addr.clone()));
                    }
                    status(sink, 2, "穿透中");
                } else {
                    log(
                        sink,
                        format!("[{}] start error: {}", resp.proxy_name, resp.error),
                        LogColor::Err,
                    );
                    if let Some(hint) = error_hint(&resp.error) {
                        log(sink, format!("  → {}", hint), LogColor::Warn);
                    }
                }
                if all_done && success == 0 && total > 0 {
                    log(sink, "所有端口映射启动失败，请检查上面的报错", LogColor::Err);
                    status(sink, 3, "映射失败，待重试");
                }
            }
            b'r' => {
                // ReqWorkConn
                let mux2 = mux.clone();
                let proxies = opts.proxies.clone();
                let run_id2 = run_id.clone();
                let sink2 = sink.clone();
                tasks.spawn(async move {
                    handle_req_work_conn(mux2, proxies, run_id2, sink2).await;
                });
            }
            b'4' => {
                // Pong
                let p: PongMsg = serde_json::from_slice(&payload)
                    .map_err(|e| format!("心跳响应无效：{e}"))?;
                if !p.error.is_empty() {
                    return Err(format!("心跳失败：{}", p.error).into());
                }
                pong_deadline = tokio::time::Instant::now() + HEARTBEAT_TIMEOUT;
            }
            _ => {}
        }
    }
}

async fn send_proxy<W: AsyncWrite + Unpin>(
    wr: &mut crate::crypto::ControlWriter<W>,
    proxy: &ProxyItem,
) -> Result<(), String> {
    let body = new_proxy_msg(proxy).to_string();
    timeout(IO_TIMEOUT, wr.write_msg(b'p', body.as_bytes())).await
        .map_err(|_| format!("[{}] 下发映射超时", proxy.name))?
        .map_err(|e| format!("[{}] 下发映射失败：{}", proxy.name, err_text(&e)))
}

/// 组装下发映射的 NewProxy 消息（tcp/udp 带 remote_port；http/https 带域名等字段）。
fn new_proxy_msg(p: &ProxyItem) -> serde_json::Value {
    let ty = normalize_type(&p.ptype);
    let mut m = serde_json::Map::new();
    m.insert("proxy_name".to_string(), p.name.clone().into());
    m.insert("proxy_type".to_string(), ty.clone().into());
    match ty.as_str() {
        "http" | "https" => {
            let domains = crate::config::split_list(&p.custom_domains);
            if !domains.is_empty() {
                m.insert("custom_domains".to_string(), domains.into());
            }
            let sub = p.subdomain.trim();
            if !sub.is_empty() {
                m.insert("subdomain".to_string(), sub.into());
            }
            if ty == "http" {
                let locs = crate::config::split_list(&p.locations);
                if !locs.is_empty() {
                    m.insert("locations".to_string(), locs.into());
                }
                if !p.http_user.trim().is_empty() {
                    m.insert("http_user".to_string(), p.http_user.trim().into());
                }
                if !p.http_pwd.is_empty() {
                    m.insert("http_pwd".to_string(), p.http_pwd.clone().into());
                }
                let h = p.host_header_rewrite.trim();
                if !h.is_empty() {
                    m.insert("host_header_rewrite".to_string(), h.into());
                }
            }
        }
        _ => {
            m.insert("remote_port".to_string(), p.remote_port.into());
        }
    }
    serde_json::Value::Object(m)
}

fn error_hint(err: &str) -> Option<&'static str> {
    let low = err.to_lowercase();
    if low.contains("vhost http port is not set") {
        Some("服务端 frps.toml 没有配置 vhostHTTPPort，暂不支持 http 类型映射，请先在服务端开启")
    } else if low.contains("vhost https port is not set") {
        Some("服务端 frps.toml 没有配置 vhostHTTPSPort，暂不支持 https 类型映射，请先在服务端开启")
    } else if low.contains("subdomain is not supported") {
        Some("服务端没有配置 subDomainHost，不能使用子域名；请改用自定义域名")
    } else if low.contains("should not belong to subdomain host") {
        Some("自定义域名不能属于服务端 subDomainHost 的域名；子域名请直接填前缀")
    } else if low.contains("are not supported in subdomain") {
        Some("子域名不能包含 . 或 *，只填前缀（如 dev）")
    } else if low.contains("conflict") || low.contains("already exists") || low.contains("already registered") {
        Some("域名 / 路径（或映射名称）已被其他映射占用，请换一个")
    } else if low.contains("bind:") || low.contains("only one usage") {
        Some("本地管理面板端口被占用，请改左侧「端口」或取消勾选「启用本地管理面板」")
    } else if low.contains("already used") || low.contains("port unavailable") {
        Some("该远程端口已被服务器上其他服务占用（或不可用），请换一个远程端口再试")
    } else if low.contains("not allowed") && low.contains("port") {
        Some("该端口不在服务端 allowPorts 白名单内，需先在服务器 frps.toml 里放行")
    } else {
        None
    }
}

async fn handle_req_work_conn(mux: Mux, proxies: Vec<ProxyItem>, run_id: String, sink: Sink) {
    let stream = match mux.open().await {
        Ok(s) => s,
        Err(e) => {
            log(&sink, format!("start new connection to server error: {}", e), LogColor::Warn);
            return;
        }
    };
    let mut stream = stream.compat();

    let nw = serde_json::to_vec(&json!({ "run_id": run_id })).unwrap_or_default();
    if let Err(e) = write_msg(&mut stream, b'w', &nw).await {
        log(&sink, format!("work connection write to server error: {}", err_text(&e)), LogColor::Warn);
        return;
    }
    // 注意：不能给这里加超时。服务端可能先把工作连接放进池子里，
    // 等有用户访问时才下发 StartWorkConn（frpc 同样是无限等待）。
    let (t, payload) = match read_msg(&mut stream).await {
        Ok(v) => v,
        Err(_) => { return; }
    };
    if t != b's' {
        return;
    }
    let start: StartWorkConn = serde_json::from_slice(&payload).unwrap_or_default();
    if !start.error.is_empty() {
        log(&sink, format!("StartWorkConn contains error: {}", start.error), LogColor::Err);
        return;
    }
    let Some(proxy) = proxies.into_iter().find(|p| p.name == start.proxy_name) else {
        return;
    };
    if normalize_type(&proxy.ptype) == "udp" {
        handle_udp_work_conn(stream, proxy, sink).await;
    } else {
        handle_tcp_work_conn(stream, proxy, sink).await;
    }
}

/// 同一映射的「本地服务连不上」提示去重：30 秒内只提示一次，避免每次外部访问都刷一行红字。
static LOCAL_ERR_AT: std::sync::LazyLock<std::sync::Mutex<HashMap<String, Instant>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

fn should_hint_local_error(name: &str) -> bool {
    let now = Instant::now();
    let mut m = LOCAL_ERR_AT.lock().unwrap();
    match m.get(name) {
        Some(t) if now.duration_since(*t) < Duration::from_secs(30) => false,
        _ => {
            m.insert(name.to_string(), now);
            true
        }
    }
}

fn clear_local_error(name: &str) {
    LOCAL_ERR_AT.lock().unwrap().remove(name);
}

async fn handle_tcp_work_conn(mut stream: tokio_util::compat::Compat<yamux::Stream>, proxy: ProxyItem, sink: Sink) {
    let ip = if proxy.local_ip.trim().is_empty() {
        "127.0.0.1"
    } else {
        proxy.local_ip.trim()
    };
    let local = format!("{}:{}", ip, proxy.local_port);
    let tcp = match tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(&local)).await {
        Ok(Ok(s)) => s,
        Ok(Err(_)) => {
            // 本地端口没有程序监听：跳过这一次连接，只提示一次，其他映射照常工作
            if should_hint_local_error(&proxy.name) {
                log(
                    &sink,
                    format!(
                        "[{}] 本地 {} 没有服务在监听，已跳过本次连接（不影响其他映射；本地服务启动后自动恢复）",
                        proxy.name, local
                    ),
                    LogColor::Warn,
                );
            }
            return;
        }
        Err(_) => {
            if should_hint_local_error(&proxy.name) {
                log(
                    &sink,
                    format!(
                        "[{}] 连接本地 {} 超时，已跳过本次连接（不影响其他映射）",
                        proxy.name, local
                    ),
                    LogColor::Warn,
                );
            }
            return;
        }
    };
    clear_local_error(&proxy.name);
    let _ = tcp.set_nodelay(true);
    let mut tcp = tcp;
    let _ = tokio::io::copy_bidirectional(&mut stream, &mut tcp).await;
}

type SharedWriter = Arc<tokio::sync::Mutex<tokio::io::WriteHalf<tokio_util::compat::Compat<yamux::Stream>>>>;
type UdpMap = Arc<tokio::sync::Mutex<HashMap<String, mpsc::UnboundedSender<Vec<u8>>>>>;

async fn handle_udp_work_conn(stream: tokio_util::compat::Compat<yamux::Stream>, proxy: ProxyItem, sink: Sink) {
    let (mut rd, wr) = tokio::io::split(stream);
    let wr: SharedWriter = Arc::new(tokio::sync::Mutex::new(wr));

    // 服务端 60 秒收不到消息会断这条工作连接，30 秒发一次 Ping
    let hb_wr = wr.clone();
    let mut workers = JoinSet::new();
    workers.spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(30));
        tick.tick().await;
        loop {
            tick.tick().await;
            if write_msg(&mut *hb_wr.lock().await, b'h', b"{}").await.is_err() {
                break;
            }
        }
    });

    let ip = if proxy.local_ip.trim().is_empty() {
        "127.0.0.1"
    } else {
        proxy.local_ip.trim()
    };
    let local = format!("{}:{}", ip, proxy.local_port);
    let map: UdpMap = Arc::new(tokio::sync::Mutex::new(HashMap::new()));

    loop {
        let (t, payload) = match read_msg(&mut rd).await {
            Ok(v) => v,
            Err(_) => break,
        };
        if t != b'u' {
            continue;
        }
        let pkt: UdpPacketMsg = match serde_json::from_slice(&payload) {
            Ok(p) => p,
            Err(_) => continue,
        };
        let (Some(c_b64), Some(remote)) = (pkt.c, pkt.r) else { continue };
        let content = match base64::engine::general_purpose::STANDARD.decode(c_b64.as_bytes()) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let key = format!("{}:{}", remote.ip, remote.port);
        let sender = {
            let mut guard = map.lock().await;
            if let Some(s) = guard.get(&key) {
                s.clone()
            } else {
                let (tx, rx) = mpsc::unbounded_channel::<Vec<u8>>();
                guard.insert(key.clone(), tx.clone());
                while workers.try_join_next().is_some() {}
                workers.spawn(udp_local_worker(
                    rx,
                    local.clone(),
                    remote.clone(),
                    key.clone(),
                    wr.clone(),
                    map.clone(),
                ));
                tx
            }
        };
        let _ = sender.send(content);
    }

    workers.abort_all();
    log(&sink, format!("[{}] udp work connection closed", proxy.name), LogColor::Sub);
}

async fn udp_local_worker(
    mut rx: mpsc::UnboundedReceiver<Vec<u8>>,
    local: String,
    remote: UdpAddrMsg,
    key: String,
    wr: SharedWriter,
    map: UdpMap,
) {
    let sock = match UdpSocket::bind("0.0.0.0:0").await {
        Ok(s) => s,
        Err(_) => {
            map.lock().await.remove(&key);
            return;
        }
    };
    if sock.connect(local.as_str()).await.is_err() {
        map.lock().await.remove(&key);
        return;
    }
    let mut buf = vec![0u8; 65535];
    loop {
        tokio::select! {
            maybe = rx.recv() => {
                match maybe {
                    Some(data) => { let _ = sock.send(&data).await; }
                    None => break,
                }
            }
            res = tokio::time::timeout(Duration::from_secs(30), sock.recv(&mut buf)) => {
                match res {
                    Ok(Ok(n)) => {
                        let up = UdpPacketMsg {
                            c: Some(base64::engine::general_purpose::STANDARD.encode(&buf[..n])),
                            l: None,
                            r: Some(remote.clone()),
                        };
                        let Ok(bytes) = serde_json::to_vec(&up) else { continue };
                        if write_msg(&mut *wr.lock().await, b'u', &bytes).await.is_err() {
                            break;
                        }
                    }
                    _ => break,
                }
            }
        }
    }
    map.lock().await.remove(&key);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn local_options() -> Options {
        Options {
            addr: "127.0.0.1".into(),
            port: 7000,
            token: String::new(),
            protocol: "tcp".into(),
            proxies: vec![],
            web: None,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn offline_waits_without_connecting_then_skips_backoff() {
        let probes = Cell::new(0);
        let events = Arc::new(Mutex::new(Vec::new()));
        let sent = events.clone();
        let sink: Sink = Arc::new(move |event| sent.lock().unwrap().push(event));
        let start = tokio::time::Instant::now();
        let targets = wait_for_network(&local_options(), MAX_RETRY, &sink, |_| {
            probes.set(probes.get() + 1);
            probes.get() == 4
        }).await;
        assert_eq!(targets, vec!["127.0.0.1:7000".parse::<SocketAddr>().unwrap()]);
        assert_eq!(start.elapsed(), NETWORK_POLL * 3);
        let events = events.lock().unwrap();
        assert_eq!(events.iter().filter(|e| matches!(e, ClientEvent::Status(1, _))).count(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn no_route_keeps_waiting_even_after_deadline() {
        let sink: Sink = Arc::new(|_| {});
        let opts = local_options();
        let wait = wait_for_network(&opts, Duration::ZERO, &sink, |_| false);
        assert!(timeout(MAX_RETRY * 3, wait).await.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn server_down_with_route_obeys_backoff() {
        let sink: Sink = Arc::new(|_| {});
        let start = tokio::time::Instant::now();
        wait_for_network(&local_options(), MAX_RETRY, &sink, |_| true).await;
        assert_eq!(start.elapsed(), MAX_RETRY);
    }

    #[test]
    fn connection_loss_retries_and_manual_stop_cancels_handshake() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let cfg = FrpConfig {
            server_addr: "127.0.0.1".into(),
            server_port: listener.local_addr().unwrap().port().into(),
            web_enabled: false,
            ..FrpConfig::default()
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let sink = Arc::new(move |event| tx.send(event).unwrap());
        let shared = SharedState::default();
        let mut client = start(&cfg, shared.clone(), sink);
        let accept = || {
            let deadline = Instant::now() + Duration::from_secs(6);
            loop {
                if let Ok((conn, _)) = listener.accept() {
                    return conn;
                }
                assert!(Instant::now() < deadline, "connection attempt timed out");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        drop(accept());
        let _stalled = accept();
        let before = Instant::now();
        client.stop();
        assert!(before.elapsed() < Duration::from_secs(2));
        assert!(!shared.0.lock().unwrap().connected);
        let codes: Vec<_> = rx.try_iter().filter_map(|event| match event {
            ClientEvent::Finished(code) => Some(code),
            _ => None,
        }).collect();
        assert_eq!(codes, vec![0]);
    }
}
