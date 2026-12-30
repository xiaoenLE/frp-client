//! 配置读写、目录选择、校验、开机自启、界面状态记忆。
//! 读写格式与旧版 C# 客户端完全兼容（frpc.toml / frp_client_ui.ini）。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const APP_NAME: &str = "FRP 客户端";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const CFG_NAME: &str = "frpc.toml";
pub const UI_NAME: &str = "frp_client_ui.ini";

/// 本机固定安装目录；只有它已存在或可写时才用。
pub fn c_install_dir() -> PathBuf {
    PathBuf::from("C:\\tools_frp")
}

/// 发给别人用时的落点：用户目录，一定有写权限。
pub fn user_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("FrpClient")
}

pub fn app_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn can_write(dir: &Path) -> bool {
    if fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(".write_test");
    match fs::File::create(&probe) {
        Ok(mut f) => {
            let _ = f.write_all(b"1");
            drop(f);
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// 查找顺序：便携模式（程序目录里自带 frpc.exe）→ C:\tools_frp → 程序目录 → %LOCALAPPDATA%。
pub fn dirs() -> Vec<PathBuf> {
    let app = app_dir();
    let c = c_install_dir();
    let same_as_c = paths_equal(&app, &c);
    let mut out = Vec::new();
    if !same_as_c && app.join("frpc.exe").exists() {
        out.push(app);
        return out;
    }
    if c.exists() || can_write(&c) {
        out.push(c);
    }
    if !same_as_c {
        out.push(app);
    }
    out.push(user_dir());
    out
}

fn paths_equal(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
}

/// 文件实际落地目录（首次写配置用它）。
pub fn data_dir() -> PathBuf {
    for d in dirs() {
        if can_write(&d) {
            return d;
        }
    }
    let u = user_dir();
    let _ = fs::create_dir_all(&u);
    u
}

/// 配置目录：已有 frpc.toml 的地方优先；否则优先放在有 frpc.exe 的目录；都没有才用第一个可写目录。
/// 设置环境变量 FRP_CONFIG_DIR 可强制指定（便携 / 测试用）。
pub fn config_dir() -> PathBuf {
    if let Ok(p) = std::env::var("FRP_CONFIG_DIR") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    let all = dirs();
    for d in &all {
        if d.join(CFG_NAME).exists() {
            return d.clone();
        }
    }
    for d in &all {
        if d.join("frpc.exe").exists() {
            return d.clone();
        }
    }
    data_dir()
}

// ================= 数据模型 =================

#[derive(Clone, Debug)]
pub struct ProxyItem {
    pub name: String,
    pub ptype: String,
    pub local_ip: String,
    pub local_port: i32,
    /// tcp / udp 用
    pub remote_port: i32,
    /// http / https 用（逗号分隔的多个自定义域名）
    pub custom_domains: String,
    /// http / https 用（配合服务端 subDomainHost）
    pub subdomain: String,
    /// http 用（逗号分隔的多个访问路径）
    pub locations: String,
    /// http 用（Basic 认证用户名 / 密码，可空）
    pub http_user: String,
    pub http_pwd: String,
    /// http 用（转发时改写 Host，可空）
    pub host_header_rewrite: String,
}

impl Default for ProxyItem {
    fn default() -> Self {
        ProxyItem {
            name: String::new(),
            ptype: "tcp".to_string(),
            local_ip: "127.0.0.1".to_string(),
            local_port: 0,
            remote_port: 0,
            custom_domains: String::new(),
            subdomain: String::new(),
            locations: String::new(),
            http_user: String::new(),
            http_pwd: String::new(),
            host_header_rewrite: String::new(),
        }
    }
}

impl ProxyItem {
    pub fn normalized_type(&self) -> String {
        normalize_type(&self.ptype)
    }
}

/// 把「a.com, b.com / c.com」这类输入拆成列表（兼容中英文逗号、分号、空白、换行）。
pub fn split_list(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in s.split(|c: char| {
        c == ',' || c == '，' || c == ';' || c == '；' || c.is_whitespace()
    }) {
        let t = part.trim();
        if t.is_empty() {
            continue;
        }
        // 去掉用户可能顺手写的引号
        let t = t.trim_matches('"').trim_matches('\'');
        if !t.is_empty() && !out.iter().any(|x| x == t) {
            out.push(t.to_string());
        }
    }
    out
}

/// 解析简单 TOML 字符串数组，如 `["a.com", "b.com"]`；也兼容单个值。
pub fn parse_str_array(raw: &str) -> Vec<String> {
    let v = raw.trim();
    let inner = if v.starts_with('[') && v.ends_with(']') {
        &v[1..v.len() - 1]
    } else {
        v
    };
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quote = false;
    let mut quote_char = '"';
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        if in_quote {
            if c == '\\' {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            } else if c == quote_char {
                in_quote = false;
                out.push(cur.trim().to_string());
                cur.clear();
            } else {
                cur.push(c);
            }
        } else if c == '"' || c == '\'' {
            in_quote = true;
            quote_char = c;
            cur.clear();
        } else if c == ',' {
            if !cur.trim().is_empty() {
                out.push(cur.trim().to_string());
            }
            cur.clear();
        } else {
            cur.push(c);
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out.retain(|x| !x.is_empty());
    out
}

/// 协议归一化：空值按 tcp，统一小写。
pub fn normalize_type(t: &str) -> String {
    let s = t.trim().to_lowercase();
    if s.is_empty() {
        "tcp".to_string()
    } else {
        s
    }
}

#[derive(Clone, Debug)]
pub struct FrpConfig {
    pub server_addr: String,
    pub server_port: i32,
    pub token: String,
    pub web_enabled: bool,
    pub web_port: i32,
    pub web_user: String,
    pub web_password: String,
    /// 与 frps 的传输协议：tcp（默认）/ websocket / wss
    pub protocol: String,
    pub proxies: Vec<ProxyItem>,
}

impl Default for FrpConfig {
    fn default() -> Self {
        FrpConfig {
            server_addr: String::new(),
            server_port: 7000,
            token: String::new(),
            web_enabled: true,
            web_port: 7500,
            web_user: "admin".to_string(),
            web_password: String::new(),
            protocol: "tcp".to_string(),
            proxies: Vec::new(),
        }
    }
}

impl FrpConfig {
    /// 内置默认配置：发给出差/现场同事时开箱即用（服务器地址按现场预置，token 留空自行填写）。
    /// 顺序与界面截图一致：HMI1 / PLC1 / PLC2 / PLC0。
    pub fn create_default() -> FrpConfig {
        let mut c = FrpConfig::default();
        c.server_addr = "124.221.183.24".to_string();
        c.proxies = vec![
            ProxyItem {
                name: "HMI1".to_string(),
                local_ip: "192.168.1.100".to_string(),
                local_port: 12345,
                remote_port: 10100,
                ..Default::default()
            },
            ProxyItem {
                name: "PLC1".to_string(),
                local_ip: "192.168.1.10".to_string(),
                local_port: 11740,
                remote_port: 10101,
                ..Default::default()
            },
            ProxyItem {
                name: "PLC2".to_string(),
                local_ip: "192.168.1.210".to_string(),
                local_port: 11740,
                remote_port: 10102,
                ..Default::default()
            },
            ProxyItem {
                name: "PLC0".to_string(),
                local_ip: "192.168.1.10".to_string(),
                local_port: 11740,
                remote_port: 10103,
                ..Default::default()
            },
        ];
        c
    }

    // ---------- 读写 ----------
    pub fn load(path: &Path) -> FrpConfig {
        let text = match fs::read_to_string(path) {
            Ok(t) => t,
            Err(_) => return FrpConfig::create_default(),
        };
        let mut cfg = FrpConfig {
            server_addr: String::new(),
            server_port: 0,
            token: String::new(),
            // 关闭面板时保存的文件省略 webServer 段。
            web_enabled: false,
            web_port: 0,
            web_user: String::new(),
            web_password: String::new(),
            protocol: "tcp".to_string(),
            proxies: Vec::new(),
        };
        let mut in_proxy = false;
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with("[[") {
                in_proxy = true;
                cfg.proxies.push(ProxyItem {
                    name: String::new(),
                    ptype: String::new(),
                    local_ip: String::new(),
                    local_port: 0,
                    remote_port: 0,
                    ..Default::default()
                });
                continue;
            }
            let Some(eq) = line.find('=') else { continue };
            if eq == 0 {
                continue;
            }
            let key = line[..eq].trim();
            let val = line[eq + 1..].trim();
            if in_proxy {
                let Some(cur) = cfg.proxies.last_mut() else { continue };
                match key {
                    "name" => cur.name = unquote(val),
                    "type" => cur.ptype = unquote(val),
                    "localIP" => cur.local_ip = unquote(val),
                    "localPort" => cur.local_port = parse_int(val),
                    "remotePort" => cur.remote_port = parse_int(val),
                    "customDomains" => cur.custom_domains = parse_str_array(val).join(", "),
                    "subdomain" => cur.subdomain = unquote(val),
                    "locations" => cur.locations = parse_str_array(val).join(", "),
                    "httpUser" => cur.http_user = unquote(val),
                    "httpPassword" => cur.http_pwd = unquote(val),
                    "hostHeaderRewrite" => cur.host_header_rewrite = unquote(val),
                    _ => {}
                }
                continue;
            }
            match key {
                "serverAddr" => cfg.server_addr = unquote(val),
                "serverPort" => cfg.server_port = parse_int(val),
                "auth.token" => cfg.token = unquote(val),
                "webServer.port" => {
                    cfg.web_port = parse_int(val);
                    cfg.web_enabled = cfg.web_port > 0;
                }
                "webServer.user" => cfg.web_user = unquote(val),
                "webServer.password" => cfg.web_password = unquote(val),
                "transport.protocol" => {
                    let p = unquote(val).trim().to_lowercase();
                    cfg.protocol = if p.is_empty() { "tcp".to_string() } else { p };
                }
                _ => {}
            }
        }
        if cfg.web_port <= 0 {
            cfg.web_port = 7500;
        }
        cfg
    }

    pub fn to_toml(&self) -> String {
        let mut s = String::new();
        s.push_str("# 本文件由 FRP 客户端自动生成，也可手工编辑（注意保存为 UTF-8）\n");
        s.push_str(&format!("serverAddr = {}\n", q(&self.server_addr)));
        s.push_str(&format!("serverPort = {}\n", self.server_port));
        s.push('\n');
        let proto = normalize_protocol(&self.protocol);
        if proto != "tcp" {
            s.push_str(&format!("transport.protocol = {}\n", q(&proto)));
            s.push('\n');
        }
        s.push_str("auth.method = \"token\"\n");
        s.push_str(&format!("auth.token = {}\n", q(&self.token)));
        s.push('\n');
        if self.web_enabled && self.web_port > 0 {
            s.push_str(&format!(
                "# 本地管理面板：浏览器访问 http://127.0.0.1:{} 查看客户端状态\n",
                self.web_port
            ));
            s.push_str("webServer.addr = \"127.0.0.1\"\n");
            s.push_str(&format!("webServer.port = {}\n", self.web_port));
            let user = if self.web_user.trim().is_empty() {
                "admin"
            } else {
                self.web_user.trim()
            };
            s.push_str(&format!("webServer.user = {}\n", q(user)));
            s.push_str(&format!("webServer.password = {}\n", q(&self.web_password)));
            s.push('\n');
        }
        for p in &self.proxies {
            s.push_str("[[proxies]]\n");
            s.push_str(&format!("name = {}\n", q(&p.name)));
            let ty = normalize_type(&p.ptype);
            s.push_str(&format!("type = {}\n", q(&ty)));
            let ip = if p.local_ip.trim().is_empty() {
                "127.0.0.1"
            } else {
                p.local_ip.trim()
            };
            s.push_str(&format!("localIP = {}\n", q(ip)));
            s.push_str(&format!("localPort = {}\n", p.local_port));
            match ty.as_str() {
                "http" | "https" => {
                    let domains = split_list(&p.custom_domains);
                    if !domains.is_empty() {
                        s.push_str(&format!("customDomains = {}\n", q_array(&domains)));
                    }
                    let sub = p.subdomain.trim();
                    if !sub.is_empty() {
                        s.push_str(&format!("subdomain = {}\n", q(sub)));
                    }
                    if ty == "http" {
                        let locs = split_list(&p.locations);
                        if !locs.is_empty() {
                            s.push_str(&format!("locations = {}\n", q_array(&locs)));
                        }
                        if !p.http_user.trim().is_empty() {
                            s.push_str(&format!("httpUser = {}\n", q(p.http_user.trim())));
                        }
                        if !p.http_pwd.is_empty() {
                            s.push_str(&format!("httpPassword = {}\n", q(&p.http_pwd)));
                        }
                        let h = p.host_header_rewrite.trim();
                        if !h.is_empty() {
                            s.push_str(&format!("hostHeaderRewrite = {}\n", q(h)));
                        }
                    }
                }
                _ => {
                    s.push_str(&format!("remotePort = {}\n", p.remote_port));
                }
            }
            s.push('\n');
        }
        s
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            if !dir.as_os_str().is_empty() {
                fs::create_dir_all(dir)?;
            }
        }
        // 与旧版一致：UTF-8 无 BOM
        fs::write(path, self.to_toml().as_bytes())
    }

    // ---------- 校验 ----------
    pub fn validate(&self) -> Vec<String> {
        let mut errs = Vec::new();
        if self.server_addr.trim().is_empty() {
            errs.push("服务器地址不能为空".to_string());
        }
        if self.server_port <= 0 || self.server_port > 65535 {
            errs.push("服务器端口需在 1-65535 之间".to_string());
        }
        if self.proxies.is_empty() {
            errs.push("至少需要一条端口映射".to_string());
        }

        let mut names: HashSet<String> = HashSet::new();
        // 远程端口冲突按「协议 + 端口」判断：tcp 和 udp 可以共用同一个端口号
        let mut rports: HashMap<String, String> = HashMap::new();

        for (i, p) in self.proxies.iter().enumerate() {
            let n = p.name.trim().to_string();
            let tag = if n.is_empty() {
                format!("第 {} 条", i + 1)
            } else {
                n.clone()
            };
            let ty = normalize_type(&p.ptype);

            if n.is_empty() {
                errs.push(format!("第 {} 条映射缺少名称", i + 1));
            } else if names.contains(&n) {
                errs.push(format!("映射名称重复：{}", n));
            } else {
                names.insert(n);
            }

            if !matches!(ty.as_str(), "tcp" | "udp" | "http" | "https") {
                errs.push(format!(
                    "「{}」不支持的映射类型：{}（可选 tcp / udp / http / https）",
                    tag, ty
                ));
                continue;
            }

            if p.local_port <= 0 || p.local_port > 65535 {
                errs.push(format!("「{}」本地端口无效", tag));
            }

            match ty.as_str() {
                "tcp" | "udp" => {
                    if p.remote_port <= 0 || p.remote_port > 65535 {
                        errs.push(format!("「{}」远程端口无效", tag));
                    } else {
                        let key = format!("{}:{}", ty, p.remote_port);
                        if let Some(first) = rports.get(&key) {
                            errs.push(format!(
                                "远程端口 {}（{}）被「{}」和「{}」重复使用，请换一个端口（tcp 和 udp 可共用同一端口号）",
                                p.remote_port, ty, first, tag
                            ));
                        } else {
                            rports.insert(key, tag.clone());
                        }
                        if ty == "tcp" && self.web_enabled && self.web_port > 0 && p.remote_port == self.web_port {
                            errs.push(format!(
                                "「{}」的远程端口 {} 与本地管理面板端口相同，请换一个",
                                tag, self.web_port
                            ));
                        }
                    }
                }
                "http" | "https" => {
                    let domains = split_list(&p.custom_domains);
                    let sub = p.subdomain.trim();
                    if domains.is_empty() && sub.is_empty() {
                        errs.push(format!(
                            "「{}」{} 映射需要至少填写一个自定义域名或子域名",
                            tag, ty
                        ));
                    }
                    if !sub.is_empty() && (sub.contains('.') || sub.contains('*')) {
                        errs.push(format!(
                            "「{}」子域名不能包含 . 或 *（只填前缀，如 dev；完整域名请填在自定义域名里）",
                            tag
                        ));
                    }
                    if ty == "http" {
                        for loc in split_list(&p.locations) {
                            if !loc.starts_with('/') {
                                errs.push(format!(
                                    "「{}」访问路径「{}」需以 / 开头（例如 /api）",
                                    tag, loc
                                ));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        errs
    }
}

/// 传输协议归一化：空值按 tcp。
pub fn normalize_protocol(p: &str) -> String {
    let s = p.trim().to_lowercase();
    match s.as_str() {
        "" => "tcp".to_string(),
        "tcp" | "websocket" | "wss" => s,
        _ => s,
    }
}

pub fn q_array(items: &[String]) -> String {
    let mut out = String::from("[");
    for (i, it) in items.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&q(it));
    }
    out.push(']');
    out
}

pub fn parse_int(s: &str) -> i32 {
    s.trim().parse::<i32>().unwrap_or(0)
}

/// 把用户顺手粘进来的 http://、结尾斜杠之类清掉，只留主机名/IP。
pub fn clean_host(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    let lower = s.to_lowercase();
    if lower.starts_with("http://") {
        s = s[7..].to_string();
    } else if lower.starts_with("https://") {
        s = s[8..].to_string();
    }
    let mut s = s.trim().to_string();
    while s.ends_with('/') {
        s.pop();
    }
    s.trim().to_string()
}

fn q(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

fn unquote(raw: &str) -> String {
    let mut s = raw.trim();
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        s = &s[1..s.len() - 1];
    }
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(n) = chars.next() {
                match n {
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    _ => out.push(n),
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

// ================= 界面状态 =================

#[derive(Clone, Debug)]
pub struct UiState {
    pub auto_connect: bool,
    pub start_tray: bool,
    pub w: i32,
    pub h: i32,
    pub x: i32,
    pub y: i32,
}

impl Default for UiState {
    fn default() -> Self {
        UiState {
            auto_connect: true,
            start_tray: false,
            w: 0,
            h: 0,
            x: 0,
            y: 0,
        }
    }
}

impl UiState {
    pub fn load(path: &Path) -> UiState {
        let mut st = UiState::default();
        let Ok(text) = fs::read_to_string(path) else { return st };
        for line in text.lines() {
            let Some(eq) = line.find('=') else { continue };
            let k = line[..eq].trim();
            let v = line[eq + 1..].trim();
            match k {
                "auto_connect" => st.auto_connect = v == "1",
                "start_tray" => st.start_tray = v == "1",
                "w" => st.w = parse_int(v),
                "h" => st.h = parse_int(v),
                "x" => st.x = parse_int(v),
                "y" => st.y = parse_int(v),
                _ => {}
            }
        }
        st
    }

    pub fn save(&self, path: &Path) {
        let text = format!(
            "auto_connect={}\nstart_tray={}\nw={}\nh={}\nx={}\ny={}\n",
            if self.auto_connect { 1 } else { 0 },
            if self.start_tray { 1 } else { 0 },
            self.w, self.h, self.x, self.y
        );
        let _ = fs::write(path, text.as_bytes());
    }
}

// ================= 开机自启（HKCU\...\Run） =================

#[cfg(windows)]
mod autostart {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::*;

    const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    const RUN_NAME: &str = "FrpClient";

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn open_key(access: u32) -> Option<HKEY> {
        let sub = wide(RUN_KEY);
        let mut hkey: HKEY = 0;
        let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, access, &mut hkey) };
        if rc == ERROR_SUCCESS {
            Some(hkey)
        } else {
            None
        }
    }

    /// 是否已加入开机自启。
    pub fn is_enabled() -> bool {
        let Some(hkey) = open_key(KEY_QUERY_VALUE) else { return false };
        let name = wide(RUN_NAME);
        let rc = unsafe { RegQueryValueExW(hkey, name.as_ptr(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) };
        unsafe { RegCloseKey(hkey) };
        rc == ERROR_SUCCESS
    }

    /// 设置/取消开机自启，返回是否成功。
    pub fn set(on: bool) -> bool {
        let Some(hkey) = open_key(KEY_SET_VALUE) else { return false };
        let name = wide(RUN_NAME);
        let ok = if on {
            let exe = std::env::current_exe()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();
            let val = wide(&format!("\"{}\"", exe));
            let bytes = val.len() * 2;
            let rc = unsafe { RegSetValueExW(hkey, name.as_ptr(), 0, REG_SZ, val.as_ptr() as *const u8, bytes as u32) };
            rc == ERROR_SUCCESS
        } else {
            let rc = unsafe { RegDeleteValueW(hkey, name.as_ptr()) };
            rc == ERROR_SUCCESS || rc == 2 // ERROR_FILE_NOT_FOUND
        };
        unsafe { RegCloseKey(hkey) };
        ok
    }
}

#[cfg(not(windows))]
mod autostart {
    pub fn is_enabled() -> bool {
        false
    }
    pub fn set(_on: bool) -> bool {
        false
    }
}

pub fn is_autostart_enabled() -> bool {
    autostart::is_enabled()
}

pub fn set_autostart(on: bool) -> bool {
    autostart::set(on)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 出厂默认配置：服务器地址与现场 4 条映射，且能通过校验。
    #[test]
    fn create_default_matches_site_template() {
        let c = FrpConfig::create_default();
        assert_eq!(c.server_addr, "124.221.183.24");
        assert_eq!(c.server_port, 7000);
        assert!(c.token.is_empty(), "token 不写进公开仓库，留空由现场填写");
        assert!(c.validate().is_empty(), "默认配置应能直接通过校验");
        let expect = [
            ("HMI1", "192.168.1.100", 12345, 10100),
            ("PLC1", "192.168.1.10", 11740, 10101),
            ("PLC2", "192.168.1.210", 11740, 10102),
            ("PLC0", "192.168.1.10", 11740, 10103),
        ];
        assert_eq!(c.proxies.len(), expect.len());
        for (p, e) in c.proxies.iter().zip(expect.iter()) {
            assert_eq!(p.name, e.0);
            assert_eq!(p.local_ip, e.1);
            assert_eq!(p.local_port, e.2);
            assert_eq!(p.remote_port, e.3);
            assert_eq!(p.normalized_type(), "tcp");
        }
    }

    /// 默认配置写成 TOML 后再读回来，内容保持一致（界面首次显示 = 保存后再次打开）。
    #[test]
    fn default_roundtrip() {
        let c = FrpConfig::create_default();
        let dir = std::env::temp_dir().join("frp-default-roundtrip-test");
        let _ = fs::create_dir_all(&dir);
        let path = dir.join(CFG_NAME);
        c.save(&path).unwrap();
        let back = FrpConfig::load(&path);
        assert_eq!(back.server_addr, c.server_addr);
        assert_eq!(back.server_port, c.server_port);
        assert_eq!(back.proxies.len(), c.proxies.len());
        for (a, b) in back.proxies.iter().zip(c.proxies.iter()) {
            assert_eq!(a.name, b.name);
            assert_eq!(a.local_ip, b.local_ip);
            assert_eq!(a.local_port, b.local_port);
            assert_eq!(a.remote_port, b.remote_port);
        }
        assert!(back.web_enabled);
        let mut disabled = c;
        disabled.web_enabled = false;
        disabled.save(&path).unwrap();
        assert!(!FrpConfig::load(&path).web_enabled);
        let _ = fs::remove_file(&path);
    }
}
