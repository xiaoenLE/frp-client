//! 本地管理面板（替代 frpc 的 webServer）：http://127.0.0.1:端口/
//! Basic 认证（用户名 / 密码与配置一致），提供状态页与 /api/status。

use std::time::Duration;

use base64::Engine;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::client::{AdminState, ClientEvent, LogColor, SharedState, Sink};

pub async fn run_admin(port: u16, user: String, password: String, shared: SharedState, sink: Sink) {
    let listener = match TcpListener::bind(("127.0.0.1", port)).await {
        Ok(l) => l,
        Err(e) => {
            sink(ClientEvent::Log(
                format!(
                    "警告：本地管理面板端口 {} 启动失败：{}；请改端口或取消勾选「启用本地管理面板」",
                    port, e
                ),
                LogColor::Warn,
            ));
            return;
        }
    };
    sink(ClientEvent::Log(
        format!("本地管理面板已启动：http://127.0.0.1:{}/", port),
        LogColor::Sub,
    ));
    loop {
        match listener.accept().await {
            Ok((sock, _)) => {
                let user = user.clone();
                let password = password.clone();
                let shared = shared.clone();
                tokio::spawn(async move {
                    let _ = tokio::time::timeout(
                        Duration::from_secs(5),
                        handle_conn(sock, &user, &password, &shared),
                    )
                    .await;
                });
            }
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

async fn handle_conn(mut sock: TcpStream, user: &str, password: &str, shared: &SharedState) {
    let mut buf = Vec::with_capacity(1024);
    let mut tmp = [0u8; 1024];
    loop {
        match sock.read(&mut tmp).await {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() > 16384 {
                    break;
                }
            }
            Err(_) => return,
        }
    }
    if buf.is_empty() {
        return;
    }
    let head = String::from_utf8_lossy(&buf);
    let mut lines = head.split("\r\n");
    let first = lines.next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path_raw = parts.next().unwrap_or("/");
    let path = path_raw.split('?').next().unwrap_or("/");

    // Basic 认证
    let expected = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", user, password))
    );
    let mut authed = false;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("authorization") && v.trim() == expected {
                authed = true;
                break;
            }
        }
    }
    if !authed {
        let body = "需要登录";
        let resp = format!(
            "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"frp\"\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = sock.write_all(resp.as_bytes()).await;
        let _ = sock.shutdown().await;
        return;
    }

    if method != "GET" && method != "HEAD" {
        let _ = respond(&mut sock, "405 Method Not Allowed", "text/plain; charset=utf-8", "不支持的请求").await;
        return;
    }

    match path {
        "/" | "/index.html" => {
            let state = shared.0.lock().unwrap().clone();
            let body = render_page(&state);
            let _ = respond(&mut sock, "200 OK", "text/html; charset=utf-8", &body).await;
        }
        "/api/status" => {
            let state = shared.0.lock().unwrap().clone();
            let body = render_json(&state);
            let _ = respond(&mut sock, "200 OK", "application/json; charset=utf-8", &body).await;
        }
        _ => {
            let _ = respond(&mut sock, "404 Not Found", "text/plain; charset=utf-8", "页面不存在").await;
        }
    }
    let _ = sock.shutdown().await;
}

async fn respond(sock: &mut TcpStream, code: &str, ctype: &str, body: &str) -> std::io::Result<()> {
    let head = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        code,
        ctype,
        body.as_bytes().len()
    );
    sock.write_all(head.as_bytes()).await?;
    sock.write_all(body.as_bytes()).await?;
    sock.flush().await
}

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

fn render_json(st: &AdminState) -> String {
    let proxies: Vec<serde_json::Value> = st
        .proxies
        .iter()
        .map(|p| {
            serde_json::json!({
                "name": p.name,
                "type": p.ptype,
                "local": p.local,
                "remote_port": p.remote_port,
                "remote_addr": p.remote_addr,
                "status": p.status,
                "error": p.error,
            })
        })
        .collect();
    let uptime = st
        .start_time
        .map(|t| t.elapsed().as_secs())
        .unwrap_or(0);
    serde_json::json!({
        "version": st.version,
        "server": st.server,
        "run_id": st.run_id,
        "connected": st.connected,
        "uptime": uptime,
        "proxies": proxies,
    })
    .to_string()
}

fn render_page(st: &AdminState) -> String {
    let mut rows = String::new();
    for p in &st.proxies {
        let (cls, label) = match p.status.as_str() {
            "running" => ("ok", "运行中"),
            "error" => ("err", "失败"),
            _ => ("wait", "等待中"),
        };
        rows.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td><span class=\"tag {}\">{}</span>{}</td></tr>",
            esc(&p.name),
            esc(&p.ptype),
            esc(&p.local),
            p.remote_port,
            esc(if p.remote_addr.is_empty() { "-" } else { &p.remote_addr }),
            cls,
            label,
            if p.error.is_empty() {
                String::new()
            } else {
                format!("<div class=\"errmsg\">{}</div>", esc(&p.error))
            }
        ));
    }
    format!(
        r##"<!DOCTYPE html>
<html lang="zh-CN"><head><meta charset="utf-8"><title>FRP 客户端 · 管理面板</title>
<meta name="viewport" content="width=device-width,initial-scale=1">
<style>
:root{{color-scheme:light dark}}
body{{margin:0;font:14px/1.6 "Microsoft YaHei UI","Segoe UI",sans-serif;background:#f3f4f6;color:#1f2329}}
.wrap{{max-width:960px;margin:28px auto;padding:0 16px}}
h1{{font-size:20px;margin:0 0 4px}}
.sub{{color:#6b7280;font-size:12px;margin-bottom:16px}}
.cards{{display:grid;grid-template-columns:repeat(auto-fit,minmax(180px,1fr));gap:12px;margin-bottom:16px}}
.card{{background:#fff;border:1px solid #dce0e6;border-radius:8px;padding:12px 14px}}
.card .k{{color:#6b7280;font-size:12px}}
.card .v{{font-size:15px;font-weight:600;word-break:break-all}}
table{{width:100%;border-collapse:collapse;background:#fff;border:1px solid #dce0e6;border-radius:8px;overflow:hidden}}
th,td{{text-align:left;padding:9px 10px;border-bottom:1px solid #eef0f3;font-size:13px}}
th{{background:#fafbfc;color:#6b7280;font-weight:600}}
tr:last-child td{{border-bottom:0}}
.tag{{display:inline-block;padding:1px 8px;border-radius:10px;font-size:12px}}
.tag.ok{{background:#e6f4ec;color:#0f9d58}}
.tag.err{{background:#fdecea;color:#d93025}}
.tag.wait{{background:#eef0f3;color:#6b7280}}
.errmsg{{color:#d93025;font-size:12px;margin-top:4px}}
.foot{{color:#6b7280;font-size:12px;margin-top:14px}}
</style></head><body><div class="wrap">
<h1>FRP 客户端 · 管理面板</h1>
<div class="sub">原生 Rust 客户端 · 协议版本 {} · 每 2 秒自动刷新</div>
<div class="cards">
<div class="card"><div class="k">连接状态</div><div class="v" id="conn">{}</div></div>
<div class="card"><div class="k">服务器</div><div class="v">{}</div></div>
<div class="card"><div class="k">Run ID</div><div class="v" id="runid">{}</div></div>
<div class="card"><div class="k">在线时长</div><div class="v" id="uptime">{}</div></div>
</div>
<table><thead><tr><th>名称</th><th>类型</th><th>本地地址</th><th>远程端口</th><th>服务端地址</th><th>状态</th></tr></thead>
<tbody id="rows">{}</tbody></table>
<div class="foot">本页面由内置管理服务提供，仅监听 127.0.0.1。</div>
</div>
<script>
function fmt(s){{var h=Math.floor(s/3600),m=Math.floor(s%3600/60),x=s%60;return (h?h+" 小时 ":"")+m+" 分 "+x+" 秒";}}
function esc(t){{return String(t).replace(/[&<>"']/g,function(c){{return {{'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}}[c];}});}}
async function tick(){{
  try{{
    var r=await fetch('/api/status',{{cache:'no-store'}}); if(!r.ok) return;
    var d=await r.json();
    document.getElementById('conn').textContent=d.connected?'已连接':'未连接';
    document.getElementById('runid').textContent=d.run_id||'-';
    document.getElementById('uptime').textContent=d.connected?fmt(d.uptime):'-';
    document.getElementById('rows').innerHTML=(d.proxies||[]).map(function(p){{
      var cls=p.status==='running'?'ok':(p.status==='error'?'err':'wait');
      var label=p.status==='running'?'运行中':(p.status==='error'?'失败':'等待中');
      return '<tr><td>'+esc(p.name)+'</td><td>'+esc(p.type)+'</td><td>'+esc(p.local)+'</td><td>'+p.remote_port+'</td><td>'+esc(p.remote_addr||'-')+'</td><td><span class="tag '+cls+'">'+label+'</span>'+(p.error?'<div class="errmsg">'+esc(p.error)+'</div>':'')+'</td></tr>';
    }}).join('');
  }}catch(e){{}}
}}
setInterval(tick,2000);
</script></body></html>"##,
        esc(&st.version),
        if st.connected { "已连接" } else { "未连接" },
        esc(&st.server),
        esc(if st.run_id.is_empty() { "-" } else { &st.run_id }),
        st.start_time
            .map(|t| {
                let s = t.elapsed().as_secs();
                format!("{} 分 {} 秒", s / 60, s % 60)
            })
            .unwrap_or_else(|| "-".to_string()),
        rows
    )
}
