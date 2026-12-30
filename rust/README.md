# FRP 客户端 · 原生 Rust 版 v3.2.1

用 Rust 从头重写的 FRP 内网穿透客户端：**单文件、无 .NET、无 frpc.exe、无 Go 运行时**。
GUI 用纯 Win32 API 手写，frp 协议（TLS / WebSocket / WSS + yamux + 控制流加密 + tcp/udp/http/https 映射）内嵌在同一个进程里。
已与 **frps v0.71 / v0.72** 实测互通（v3.0.0 起适配 0.72 服务端，v3.1.0 增加 http/https 映射与 websocket/wss 传输，v3.2.0 起首次运行预置现场默认配置）。

## 断线重连（v3.2.1）

- 启动穿透后自动重连，无需额外勾选。「启动后自动连接」只决定打开程序时是否启动穿透。点「停止」或退出程序会取消等待和重连。
- 客户端检查服务器地址、Windows 路由和出口网卡。没有可用路由或域名解析失败时显示「等待网络…」，每 2 秒检查一次，恢复后立即连接。检查不依赖外部网站，局域网服务器也能使用。
- 路由可用时，服务器或上游网络仍可能不可达。连接失败后依次等待 1、2、4、8、16、30 秒，此后每 30 秒重试。首次登录被服务器明确拒绝时停止，请检查日志和 token。
- 重连时自动重新下发映射。单条映射被拒绝时每 30 秒单独重试，其他映射继续工作。等待期间本地管理面板仍可访问。

## 体积 / 内存对比（本机实测）

| | 旧版 C# + frpc.exe | 原生 Rust 版 |
| --- | --- | --- |
| 交付物 | `FrpClient.exe` 6.2 MB + `frpc.exe` 16 MB | `FrpClient-Rust-v3.2.1.exe` **约 0.83 MiB** |
| 进程数 / 线程数 | 2 个进程 | **1 个进程 / 4 个线程** |
| 私有内存 | 30.2 MB + 21.1 MB ≈ **51.3 MB** | **约 4.8 MB** |
| 工作集（含共享 DLL） | 42 MB + 16 MB ≈ **58 MB** | **约 21 MB** |
| 运行依赖 | .NET Framework 4.8、frpc.exe | 无（Win10/11 自带 Win32 + schannel） |

## 界面功能（与 C# 版 v2.2.4 对齐）

- 左侧：服务器地址 / 端口 / token、本地管理面板开关与端口 / 用户 / 密码、**传输协议**（`tcp` 默认直连 / `websocket` / `wss`）；token 与面板密码始终圆点遮挡，禁止复制 / 剪切 / 右键菜单。
- 右侧：端口映射表（名称、类型 tcp/udp/http/https、本地地址、本地端口、远程端口、公网访问地址），新增 / 编辑 / 删除，双击「公网访问地址」列或 `Ctrl+C` 或右键复制地址；http/https 的行启动后显示服务端分配的实际公网地址（`http://域名:端口` / `https://域名:端口`）。
- 映射对话框按类型动态切换字段：
  - **tcp / udp**：远程端口；
  - **http / https**：自定义域名（多个逗号分隔）、子域名（配合服务端 `subDomainHost`）；
  - **http** 额外：访问路径（`locations`，逗号分隔，需 `/` 开头）、HTTP 用户名 / 密码（Basic 认证）、Host 重写。
- 日志区：RichEdit 彩色日志、自动滚动、清空；协议日志（`login to server success`、`[名称] start proxy success` 等）与旧版风格一致。
- 底部：启动后自动连接、开机自启（`HKCU\...\Run`，值名 `FrpClient`，指向当前 exe）、启动后收进托盘；保存配置 / 启动穿透 / 停止。
- 托盘：点 X 收进托盘（穿透继续跑），双击恢复，右键菜单「显示主界面 / 启动穿透 / 停止穿透 / 退出」；系统关机 / 注销正常退出。
- 启动前自检：远程端口按「协议 + 端口」判重（tcp 和 udp 可共用端口号）、管理面板端口冲突提示、本机端口监听检查（直接查系统 TCP/UDP 表，不再启动 netstat 进程）。
- 记住窗口位置大小（`frp_client_ui.ini`），按 DPI 缩放，小屏自动收进工作区。
- 配置文件与旧版完全兼容（`frpc.toml` 同样是 frp 官方 TOML 子集，旧版 C# 客户端 / 官方 frpc 也能继续读）。
- 配置目录规则与旧版一致：已有 `frpc.toml` 的目录 → `C:\tools_frp` → 程序目录 → `%LOCALAPPDATA%\FrpClient`；设置环境变量 `FRP_CONFIG_DIR` 可强制指定（便携 / 测试）。
- **首次运行（找不到 `frpc.toml`）时的内置默认配置**（v3.2.0 起）：服务器 `124.221.183.24:7000`，token 留空自行填写；
  映射为 `HMI1 192.168.1.100:12345→10100`、`PLC1 192.168.1.10:11740→10101`、
  `PLC2 192.168.1.210:11740→10102`、`PLC0 192.168.1.10:11740→10103`（均为 tcp）。
  已有配置文件时完全以文件为准，不会覆盖；改完点「保存配置」即写入 `frpc.toml`。

## 协议实现（不依赖 frpc.exe）

与 frp v0.71、v0.72 的 frps 服务端实测互通（0.72 起服务端把 yamux 换成 `fatedier/yamux v0.3.0`，线协议与 v0.71 兼容；默认线协议仍是 v1、控制流加密盐仍是 `"frp"`）：

1. 传输层（由左侧「传输协议」/ `transport.protocol` 选择）：
   - `tcp`（默认）：TCP 连接 `serverAddr:serverPort` → 发送 `0x17` 自定义 TLS 头字节 → TLS 握手（与 frpc 默认行为一致，不校验服务端证书）；
   - `websocket`：TCP → WebSocket 握手（`GET /~!frp`，二进制帧）→ `0x17` + TLS → yamux（frps 同一端口自动识别 `GET /~!frp` 前缀）；
   - `wss`：TCP → TLS → WebSocket 握手 → yamux（用于前面挂了 HTTPS 反代的场景：反代终止 TLS 后把明文 WebSocket 转给 frps，内层不再套 TLS）。
2. yamux 多路复用（协议版本 0，`yamux` crate）；第一条流为控制流。
3. 控制消息：`1 字节类型 + 8 字节大端长度 + JSON`（v1 线协议）。
   - `Login('o')`：token 认证 `privilege_key = md5(token + 时间戳)`。
   - 登录成功后，控制流改用 **AES-128-CFB** 加密（与 `fatedier/golib/crypto` 互通：`PBKDF2-HMAC-SHA1(token, "frp", 64 轮, 16 字节)`，首次写先发 16 字节随机 IV）——注意 frp 把 golib 默认盐 `"crypto"` 改成了 `"frp"`，这里是踩过的坑。
   - `NewProxy('p')` 下发映射，`NewProxyResp('2')` 回执：
     - tcp / udp：`remote_port`；
     - http：`custom_domains` / `subdomain` / `locations` / `http_user` / `http_pwd` / `host_header_rewrite`；
     - https：`custom_domains` / `subdomain`。
   - 服务端发 `ReqWorkConn('r')` → 客户端新开一条 yamux 流，发 `NewWorkConn('w')`，等 `StartWorkConn('s')`：
     - tcp / http / https：连本机 `localIP:localPort` 后双向转发（http/https 的域名路由、Basic 认证、Host 重写由服务端 vhost 处理，客户端只是把工作连接接到本地服务）；
     - udp：按 `UDPPacket('u')` JSON 帧转发，每个对端地址独立 UDP socket，30 秒发一次 `Ping('h')` 保活。
   - 控制流每 30 秒 `Ping`，90 秒未收到有效的 Pong 判定心跳超时。
4. 本地管理面板：内置极简 HTTP 服务，监听 `127.0.0.1:webServer.port`，Basic 认证（用户名 / 密码同配置），`/` 为状态页（每 2 秒自动刷新），`/api/status` 为 JSON，替代 frpc 自带的 webServer。

## 源码结构

| 文件 | 说明 |
| --- | --- |
| `src/main.rs` | 入口：`--cli` 走控制台调试模式，否则启动 GUI |
| `src/ui.rs` | 原生 Win32 界面（窗口、控件、自绘按钮、RichEdit 日志、ListView、托盘、模态对话框） |
| `src/client.rs` | frp 客户端引擎：三种传输、登录、yamux、映射下发、工作连接、心跳、断线重连、共享状态 |
| `src/ws.rs` | 极简 WebSocket 客户端流（RFC 6455 握手 / 掩码二进制帧 / Ping-Pong / Close），给 websocket、wss 传输用 |
| `src/crypto.rs` | 控制流加密（PBKDF2-HMAC-SHA1 + AES-128-CFB），含对照测试向量 |
| `src/admin.rs` | 本地管理面板 HTTP 服务 |
| `src/config.rs` | frpc.toml 读写、校验、目录选择、界面状态、开机自启 |
| `src/netcheck.rs` | 服务器路由、网卡状态及端口监听探测（iphlpapi） |
| `src/cli.rs` | `--cli` 控制台模式（联调 / 自动化测试用） |
| `app.rc` / `app.manifest` / `app.ico` | 图标 + 清单（Common Controls v6、系统 DPI 感知、UTF-8 代码页） |
| `build.rs` | 构建脚本：有 `windres` 时把图标和清单编进 exe，没有则跳过 |

依赖只有：`tokio`（单线程运行时）、`yamux`、`native-tls`（Windows 走 schannel，无 OpenSSL）、`serde_json`、`aes/sha1/hmac/md-5/base64/getrandom`、`windows-sys`。

## 编译

```bat
cd rust
build.bat
```

或手动：`cargo build --release`，产物在 `target\release\FrpClient.exe`（`build.bat` 会按 `Cargo.toml` 版本号另存为 `out\FrpClient-Rust-v3.2.1.exe` 并复制到上一级目录，同时更新无版本号副本 `FrpClient-Rust.exe`）。

工具链说明：

- 用 `x86_64-pc-windows-msvc` 工具链：装好 Visual Studio Build Tools 后直接 `cargo build --release` 即可。
- 用 `x86_64-pc-windows-gnu` 工具链（本机就是这种）：构建脚本已自动指定 rustup 自带的 `x86_64-w64-mingw32-gcc.exe` 作为链接器；MinGW 的 `dlltool` / `windres` 放在 `C:\tools\frp-rust-binutils\bin`（路径可用，脚本会自动加进 PATH）。没有 `windres` 也能编译，只是 exe 不带图标和清单（界面会退回经典样式）。

## 控制台调试模式（联调用）

```bat
cargo build --features cli
target\debug\FrpClient.exe --cli -c 你的frpc.toml
```

日志直接打印到控制台，Ctrl+C 结束。`cargo test --features cli` 可跑单元测试（PBKDF2 密钥、AES-CFB 向量与 OpenSSL / golib 对照、WebSocket 帧编解码）。

## 与旧版 / 官方 frpc 的差异（有意取舍）

- 支持：tcp / udp / http / https 代理；tcp / websocket / wss 传输；token 认证；本地管理面板。
- 不支持：stcp / sudp / xtcp / tcpmux 代理、kcp / quic 传输、OIDC、插件、proxy protocol、`transport.useEncryption` / `useCompression`、`requestHeaders` / `responseHeaders` 映射、`routeByHTTPUser`、`transport.tls.enable = false` 等高级选项。
- 线协议固定为 v1（frp 0.71 / 0.72 的默认值），控制流加密盐值为 `"frp"`；服务端版本差异过大（很老的 frps）可能需要调整。
- 服务端要求：用 http / https 映射需在 frps.toml 里配置 `vhostHTTPPort` / `vhostHTTPSPort`；用 `subdomain` 需配置 `subDomainHost`；自定义域名不能属于 `subDomainHost` 的域名（frp 自身校验规则，报错时日志会给出中文提示）。
- 本地管理面板是重新实现的精简版页面（状态卡片 + 映射表 + `/api/status`），不是 frp 官方 Vue 面板。
- 开机自启写入的注册表值名沿用 `FrpClient`，勾选后会指向当前 Rust 版 exe（原来若指向旧 exe 会被覆盖）。
- `frpc.toml` 生成时多一行管理面板注释，其余字段与旧版一致。
