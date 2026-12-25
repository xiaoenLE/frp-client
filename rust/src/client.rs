//! 原生 FRP 客户端引擎（协议 v1，与 frp v0.71 / frps 兼容）：
//! TCP → 0x17 魔数 → TLS → yamux 多路复用 → 控制流消息（类型字节 + i64 长度 + JSON）。
//! 支持 tcp / udp 端口映射、token 认证、心跳、断线上报、本地管理面板。
//! 不依赖 frpc.exe，也没有 .NET / Go 运行时。

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::{mpsc, oneshot};
use tokio_util::compat::{FuturesAsyncReadCompatExt, TokioAsyncReadCompatExt};

use crate::config::{normalize_type, FrpConfig, ProxyItem};

/// 对外声明的 frp 协议版本（服务端仅记录，不校验；v1 线协议在 0.71 / 0.72 上通用）。
pub const CLIENT_VERSION: &str = "0.72.0";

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
    let sink2 = sink.clone();
    let join = std::thread::Builder::new()
        .name("frp-client".to_string())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(r) => r,
                Err(e) => {
                    sink2(ClientEvent::Log(format!("创建运行时失败：{}", e), LogColor::Err));
                    sink2(ClientEvent::Finished(1));
                    return;
                }
            };
            let sink_in = sink2.clone();
            let code = rt.block_on(async move {
                let sink_inner = sink_in.clone();
                let admin_task = match &opts.web {
                    Some((port, user, pass)) => Some(tokio::spawn(crate::admin::run_admin(
                        *port,
                        user.clone(),
                        pass.clone(),
                        shared.clone(),
                        sink_inner.clone(),
                    ))),
                    None => None,
                };
                let code = tokio::select! {
                    _ = stop_rx => {
                        sink_inner(ClientEvent::Log("正在停止 frp 客户端 ...".to_string(), LogColor::Warn));
                        0
                    }
                    c = run_session(&opts, &shared, &sink_inner) => c,
                };
                if let Some(t) = admin_task {
                    t.abort();
                }
                {
                    let mut st = shared.0.lock().unwrap();
                    st.connected = false;
                }
                code
            });
            sink2(ClientEvent::Finished(code));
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
    fn start<S>(io: S) -> Mux
    where
        S: futures::io::AsyncRead + futures::io::AsyncWrite + Unpin + Send + 'static,
    {
        let (tx, mut rx) = mpsc::unbounded_channel::<oneshot::Sender<yamux::Stream>>();
        let mut conn = yamux::Connection::new(io, yamux::Config::default(), yamux::Mode::Client);
        tokio::spawn(async move {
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

fn tls_connector() -> native_tls::TlsConnector {
    native_tls::TlsConnector::builder()
        .danger_accept_invalid_certs(true)
        .danger_accept_invalid_hostnames(true)
        .build()
        .expect("build tls connector")
}

fn err_text(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::TimedOut => "connect timeout".to_string(),
        std::io::ErrorKind::ConnectionRefused => "connection refused".to_string(),
        std::io::ErrorKind::ConnectionReset => "connection reset by peer".to_string(),
        _ => e.to_string(),
    }
}

async fn run_session(opts: &Options, shared: &SharedState, sink: &Sink) -> i32 {
    let server = format!("{}:{}", opts.addr, opts.port);

    // ---- TCP 连接 ----
    let tcp = match tokio::time::timeout(Duration::from_secs(10), TcpStream::connect(&server)).await {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => return fail_connect(sink, format!("connect to server error: {}", err_text(&e))),
        Err(_) => return fail_connect(sink, "connect to server error: connect timeout".to_string()),
    };
    let _ = tcp.set_nodelay(true);
    let connector = tokio_native_tls::TlsConnector::from(tls_connector());
    let sni = sni_host(&opts.addr);
    let proto = crate::config::normalize_protocol(&opts.protocol);

    match proto.as_str() {
        "websocket" => {
            // TCP → WebSocket 握手（/~!frp）→ 0x17 + TLS → yamux，与 frpc 的 websocket 传输一致
            let host = format!("{}:{}", opts.addr, opts.port);
            let mut ws = match tokio::time::timeout(Duration::from_secs(10), crate::ws::connect(tcp, &host)).await {
                Ok(Ok(w)) => w,
                Ok(Err(e)) => return fail_connect(sink, format!("connect to server error: {}", e)),
                Err(_) => return fail_connect(sink, "connect to server error: websocket handshake timeout".to_string()),
            };
            if let Err(e) = ws.write_all(&[0x17u8]).await {
                return fail_connect(sink, format!("connect to server error: {}", err_text(&e)));
            }
            let tls = match tokio::time::timeout(Duration::from_secs(10), connector.connect(&sni, ws)).await {
                Ok(Ok(t)) => t,
                Ok(Err(e)) => return fail_connect(sink, format!("connect to server error: TLS handshake failed: {}", e)),
                Err(_) => return fail_connect(sink, "connect to server error: TLS handshake timeout".to_string()),
            };
            run_over(tls.compat(), opts, shared, sink).await
        }
        "wss" => {
            // TCP → TLS → WebSocket 握手 → yamux（wss 用于前置 HTTPS 反代，反代终止 TLS，内层不再套 TLS）
            let tls = match tokio::time::timeout(Duration::from_secs(10), connector.connect(&sni, tcp)).await {
                Ok(Ok(t)) => t,
                Ok(Err(e)) => return fail_connect(sink, format!("connect to server error: TLS handshake failed: {}", e)),
                Err(_) => return fail_connect(sink, "connect to server error: TLS handshake timeout".to_string()),
            };
            let host = opts.addr.clone();
            let ws = match tokio::time::timeout(Duration::from_secs(10), crate::ws::connect(tls, &host)).await {
                Ok(Ok(w)) => w,
                Ok(Err(e)) => return fail_connect(sink, format!("connect to server error: {}", e)),
                Err(_) => return fail_connect(sink, "connect to server error: websocket handshake timeout".to_string()),
            };
            run_over(ws.compat(), opts, shared, sink).await
        }
        _ => {
            // 默认 tcp：TCP → 0x17 头字节 + TLS → yamux（与 frpc 默认行为一致，不校验证书）
            let mut tcp = tcp;
            if let Err(e) = tcp.write_all(&[0x17u8]).await {
                return fail_connect(sink, format!("connect to server error: {}", err_text(&e)));
            }
            let tls = match connector.connect(&sni, tcp).await {
                Ok(t) => t,
                Err(e) => return fail_connect(sink, format!("connect to server error: TLS handshake failed: {}", e)),
            };
            run_over(tls.compat(), opts, shared, sink).await
        }
    }
}

fn fail_connect(sink: &Sink, msg: String) -> i32 {
    log(sink, msg, LogColor::Err);
    status(sink, 3, "连接失败");
    1
}

/// 传输层就绪后的会话：yamux → 控制流登录 → 下发映射 → 心跳/工作连接。
async fn run_over<S>(socket: S, opts: &Options, shared: &SharedState, sink: &Sink) -> i32
where
    S: futures::io::AsyncRead + futures::io::AsyncWrite + Unpin + Send + 'static,
{
    let mux = Mux::start(socket);
    let stream = match mux.open().await {
        Ok(s) => s,
        Err(e) => {
            log(sink, format!("connect to server error: {}", e), LogColor::Err);
            status(sink, 3, "连接失败");
            return 1;
        }
    };
    let stream = stream.compat();
    let (mut rd, mut wr_plain) = tokio::io::split(stream);

    // ---- 登录 ----
    let ts = now_unix();
    let login = json!({
        "version": CLIENT_VERSION,
        "hostname": hostname(),
        "os": "windows",
        "arch": "amd64",
        "timestamp": ts,
        "privilege_key": auth_key(&opts.token, ts),
    });
    let body = serde_json::to_vec(&login).unwrap_or_default();
    if let Err(e) = write_msg(&mut wr_plain, b'o', &body).await {
        log(sink, format!("login to server failed: {}", err_text(&e)), LogColor::Err);
        status(sink, 3, "连接失败");
        return 1;
    }
    let resp = match tokio::time::timeout(Duration::from_secs(10), read_msg(&mut rd)).await {
        Ok(Ok((b'1', payload))) => serde_json::from_slice::<LoginResp>(&payload).unwrap_or_default(),
        Ok(Ok((t, _))) => {
            log(
                sink,
                format!("login to server failed: 收到意外消息类型 {:?}", t as char),
                LogColor::Err,
            );
            status(sink, 3, "连接失败");
            return 1;
        }
        Ok(Err(e)) => {
            log(sink, format!("login to server failed: {}", err_text(&e)), LogColor::Err);
            status(sink, 3, "连接失败");
            return 1;
        }
        Err(_) => {
            log(sink, "login to server failed: login timeout", LogColor::Err);
            status(sink, 3, "连接失败");
            return 1;
        }
    };
    if !resp.error.is_empty() {
        log(sink, format!("login to server failed: {}", resp.error), LogColor::Err);
        status(sink, 3, "连接失败");
        return 1;
    }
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
    let wr = Arc::new(tokio::sync::Mutex::new(crate::crypto::ControlWriter::new(
        wr_plain, ckey,
    )));

    // ---- 下发端口映射 ----
    for p in &opts.proxies {
        let np = new_proxy_msg(p);
        let body = serde_json::to_vec(&np).unwrap_or_default();
        if let Err(e) = wr.lock().await.write_msg(b'p', &body).await {
            log(sink, format!("[{}] start error: {}", p.name, err_text(&e)), LogColor::Err);
            status(sink, 3, "已断开");
            return 1;
        }
    }

    // ---- 心跳 ----
    let hb_wr = wr.clone();
    let hb = tokio::spawn(async move {
        let mut tick = tokio::time::interval(HEARTBEAT_INTERVAL);
        tick.tick().await; // 跳过立即触发
        loop {
            tick.tick().await;
            if hb_wr.lock().await.write_msg(b'h', b"{}").await.is_err() {
                break;
            }
        }
    });

    // ---- 消息读循环 ----
    let mut responded: HashSet<String> = HashSet::new();
    let ret = loop {
        let msg = tokio::time::timeout(HEARTBEAT_TIMEOUT, cr.read_msg()).await;
        let (t, payload) = match msg {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => {
                log(sink, format!("control connection closed: {}", err_text(&e)), LogColor::Warn);
                status(sink, 3, "已断开");
                break 1;
            }
            Err(_) => {
                log(sink, "heartbeat timeout", LogColor::Warn);
                status(sink, 3, "已断开");
                break 1;
            }
        };
        match t {
            b'2' => {
                // NewProxyResp
                let resp: NewProxyResp = serde_json::from_slice(&payload).unwrap_or_default();
                responded.insert(resp.proxy_name.clone());
                let (all_done, success, total) = {
                    let mut st = shared.0.lock().unwrap();
                    if let Some(pxy) = st.proxies.iter_mut().find(|x| x.name == resp.proxy_name) {
                        if resp.error.is_empty() {
                            pxy.status = "running".to_string();
                            pxy.remote_addr = resp.remote_addr.clone();
                            pxy.error.clear();
                        } else {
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
                    status(sink, 3, "启动失败");
                }
            }
            b'r' => {
                // ReqWorkConn
                let mux2 = mux.clone();
                let proxies = opts.proxies.clone();
                let run_id2 = run_id.clone();
                let sink2 = sink.clone();
                tokio::spawn(async move {
                    handle_req_work_conn(mux2, proxies, run_id2, sink2).await;
                });
            }
            b'4' => {
                // Pong
                let p: PongMsg = serde_json::from_slice(&payload).unwrap_or_default();
                if !p.error.is_empty() {
                    log(sink, format!("pong message contains error: {}", p.error), LogColor::Err);
                    status(sink, 3, "已断开");
                    break 1;
                }
            }
            _ => {}
        }
    };

    hb.abort();
    ret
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
    let hb = tokio::spawn(async move {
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
                tokio::spawn(udp_local_worker(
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

    hb.abort();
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
