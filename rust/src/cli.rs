//! 控制台调试模式：FrpClient.exe --cli [配置文件路径]
//! 默认读取脚本配置目录下的 frpc.toml，日志直接打到控制台。

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use crate::client::{self, ClientEvent, LogColor, SharedState};
use crate::config::{config_dir, FrpConfig, CFG_NAME};

pub fn run() {
    let args: Vec<String> = std::env::args().collect();
    let mut cfg_path: Option<PathBuf> = None;
    let mut i = 1;
    while i < args.len() {
        let a = &args[i];
        if a == "--cli" {
            // skip
        } else if a == "-c" && i + 1 < args.len() {
            cfg_path = Some(PathBuf::from(&args[i + 1]));
            i += 1;
        } else if !a.starts_with('-') {
            cfg_path = Some(PathBuf::from(a));
        }
        i += 1;
    }
    let path = cfg_path.unwrap_or_else(|| config_dir().join(CFG_NAME));
    let cfg = FrpConfig::load(&path);
    println!("配置文件：{}", path.display());
    let errs = cfg.validate();
    if !errs.is_empty() {
        for e in &errs {
            println!("配置错误：{}", e);
        }
        std::process::exit(2);
    }
    let shared = SharedState::default();
    let (tx, rx) = mpsc::channel::<ClientEvent>();
    let sink = std::sync::Arc::new(move |ev: ClientEvent| {
        let _ = tx.send(ev);
    });
    let _handle = client::start(&cfg, shared, sink);
    loop {
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(ClientEvent::Log(text, color)) => {
                let tag = match color {
                    LogColor::Ok => "OK ",
                    LogColor::Warn => "WARN",
                    LogColor::Err => "ERR ",
                    LogColor::Sub => "SUB ",
                    LogColor::Normal => "LOG ",
                };
                println!("[{}] {}", tag, text);
            }
            Ok(ClientEvent::Status(kind, text)) => println!("== 状态({}) {}", kind, text),
            Ok(ClientEvent::ProxyReady(name, addr)) => println!("== 映射就绪 {} -> {}", name, addr),
            Ok(ClientEvent::Finished(code)) => {
                println!("== 客户端结束，代码 {}", code);
                break;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
}
