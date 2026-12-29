# FRP 客户端 v3.2.0（原生 Rust 版）

[English](README.md) | **简体中文**

内网穿透小工具：改服务器信息、改端口映射，点一下开穿透。点 X 收进托盘，后台继续跑。

> **当前主版本是 v3.2.0 原生 Rust 版**：单文件约 0.86 MB，不需要 .NET、不需要 frpc.exe，
> 内嵌 frp 协议（tcp / udp / http / https 映射，tcp / websocket / wss 传输，本地管理面板），
> 兼容 frps v0.71 / v0.72。直接下载 Release 里的 `FrpClient-Rust-v3.2.0.exe` 即可使用。
> 源码与编译说明见 [`rust/README.md`](rust/README.md)，设计细节与支持的协议见本文末尾「Rust 原生版」一节。
>
> 下面是旧版 C#（v2.2.4）的文档，仍然可用，保留作参考。

---

## 旧版：C# 版 v2.2.4

旧版用 C# (.NET Framework 4.8) 编译，体积约 6 MB，依赖内置/配套的 `frpc.exe`。

![界面](screenshot.png)

## 文件清单

| 文件 | 大小 | 说明 |
| --- | --- | --- |
| `FrpClient.exe` | 6.2 MB | 运行入口（完整版，内嵌 frpc，单文件即用） |
| `FrpClient-lite.exe` | 66 KB | 运行入口（精简版，需配同目录的 frpc.exe） |
| `FrpClient-v2.2.4.exe` | 6.2 MB | 完整版副本，文件名带版本号，用于分发 |
| `FrpClient-lite-v2.2.4.exe` | 66 KB | 精简版副本，文件名带版本号 |
| `FRP客户端-v2.2.4-完整版.zip` | 6.0 MB | **直接发这个**：单文件 + 使用说明 |
| `FRP客户端-v2.2.4-精简版.zip` | 6.1 MB | **怕被杀就发这个**：exe + frpc.exe + 说明 |
| `dotnet\` | — | 源码 + `build.bat` 打包脚本 |

**两个版本的区别**

| | 完整版 | 精简版 |
| --- | --- | --- |
| 交付物 | 一个 exe | exe + `frpc.exe` |
| frpc 从哪来 | 从 exe 内部解压 | 压缩包自带 |
| 解压后放哪 | 自动落到 `C://tools_frp` | 原地在解压目录，**不碰 C 盘** |
| 配置文件 | `C://tools_frp//frpc.toml` | 跟 exe 同目录 |
| 可整体拷走 | 单文件随便拷 | 整个文件夹一起拷 |
| 杀软风险 | 中（有释放行为） | 低（不释放任何文件） |

版本号在这里能看到：窗口标题栏、exe 右键属性 → 详细信息（文件版本 2.2.4.0）、文件名。

## 被杀毒软件拦了

先看 360 报的是哪个文件，处理方式不一样：

**报 `FrpClient.exe`（完整版）**
→ 换精简版：把 `FrpClient-lite.exe` + `frpc.exe` 一起丢进 `C:\tools_frp`，启动精简版即可。

**报 `frpc.exe`**
→ 这是 frp 本体被打了「黑客工具」标签（很多远控/后门用它），换什么壳都没用，只能加白：
360 → 木马查杀 → 恢复区 → 找到文件 → **恢复并添加信任**；
再把 `C:\tools_frp` 整个目录加到 360 的信任目录。

**彻底一点**
1. 到 [360 开放平台](https://open.360.cn/) 提交「误报申诉」，附上文件，一般 1–3 个工作日出结果；
2. 买一张代码签名证书（DigiCert / Sectigo，一年几百元）给 exe 签名——有正规签名后基本不再误报。
   自己用工具生成的自签名证书**没有用**，反而更容易被拦。

**发给同事时的推荐做法**：打个 zip，里面放 `FrpClient-lite.exe` + `frpc.exe`，
让对方解压到 `C:\tools_frp`，先加白再运行。

## 文件放哪

| 位置 | 内容 |
| --- | --- |
| **C:\tools_frp\** | `frpc.exe`、`frpc.toml`、`FrpClient.exe`（本机安装位置） |
| 桌面\FRP\ | `FrpClient.exe` 双击入口 + `dotnet\` 源码 |

第一次在别人电脑上运行时：

1. 程序先看 `C:\tools_frp` 在不在，**不在就自己建**（有管理员权限就能建成功）；
2. 没权限建（普通用户）→ 退到程序所在目录；
3. 还不行 → `%LOCALAPPDATA%\FrpClient`。

`frpc.exe` 也会按同样顺序去找：C 盘 → 程序目录 → 用户目录。

## 怎么用

1. 双击 `FrpClient.exe`。
2. 左侧填 **服务器地址 / 端口 / token**（和服务器 `frps.toml` 一致）。**token 和面板密码始终显示成圆点，只能输入，不能查看、不能复制/剪切**（没有「显示口令」开关）。
3. 右侧表格管理映射：「新增」，双击某行编辑。**远程端口默认从 8000 起自动分配**（已有 8000 就填 8001，依此类推）。
4. 点 **启动穿透**，指示灯变绿 + 日志出现 `start proxy success` 就通了。
5. 复制公网地址：选中一行点「复制地址」，或双击「公网访问地址」列、右键、Ctrl+C。

## 换电脑 / 小屏 / 高缩放

程序会按当前系统的 DPI 自动换算尺寸，窗口也会限制在屏幕工作区内：

- 125% / 150% 缩放的笔记本：控件、间距、字号一起放大，不会重叠或错位；
- 1366×768 这类小屏：窗口自动缩到工作区的 95%，最小尺寸跟着放宽，底部按钮不会被任务栏挡住；
- 窗口位置超出屏幕时会被拉回可见区域。

如果显示还有问题，删掉 `C:\tools_frp\frp_client_ui.ini` 再启动（这个文件记着上次的窗口位置和大小）。

## 收进托盘 / 开机自启

底部三个开关：

| 开关 | 作用 |
| --- | --- |
| **启动后自动连接** | 打开程序就自动开始穿透，不用点「启动穿透」 |
| **开机自启** | 写注册表 `HKCU\...\Run`，开机自动运行（存的是 `C:\tools_frp\FrpClient.exe`） |
| **启动后收进托盘** | 启动时直接进托盘，不弹窗口——配合开机自启就是「开机静默穿透」 |

三个一起勾上：开机会静默启动、自动连上、只在托盘里待着，鼠标悬停能看到「FRP 客户端 · 穿透中」。

点右上角 **X** 不退出，只是收进托盘，穿透继续跑（第一次会弹提示）。

- **双击**托盘图标 → 打开主界面
- **右键菜单** → 显示主界面 / 启动穿透 / 停止穿透 / **退出**

只有托盘菜单的「退出」才真正结束程序；系统关机或注销时会自动正常退出。

## 端口冲突提示

| 情况 | 提示 |
| --- | --- |
| 两条映射用同一远程端口（**同协议**，如都是 tcp） | 保存/启动时弹窗拒绝，指出是哪两条；**tcp 和 udp 可共用同一端口号**，不算冲突 |
| 远程端口被服务器别的服务占用 | 日志红字（`port unavailable` / `already used`） |
| 端口不在服务端 allowPorts 内 | 日志红字，需在 frps.toml 放行 |
| 管理面板端口被占 | 日志警告（管理面板只占本机 TCP，udp 映射不受影响） |
| 本机端口没程序监听（仅 127.0.0.1 目标） | 按映射协议分别检查（tcp 查 TCP 监听、udp 查 UDP 端点），日志提示 |

映射局域网设备（如 PLC）时不做本机端口检查。

**多人使用注意**：同一个远程端口在同一种协议上只能挂一条隧道，第二个人会报「端口已被占用」，各自改一个；tcp 与 udp 可各挂一条同端口号的隧道。

## 自己编译 / 打包

**双击 `dotnet\build.bat` 就完事**，它会自动：

1. 从 `FrpClient.csproj` 读版本号（改版本只改这一处）；
2. 编译完整版 + 精简版；
3. 生成带版本号的文件（`FrpClient-v2.2.2.exe` 这种）；
4. 部署到 `C://tools_frp` 和本目录，三处版本自动一致。

手动编译：

```bat
cd dotnet
dotnet build FrpClient.csproj -c Release -o out                                  rem 完整版
dotnet build FrpClient.csproj -c Release -p:Lite=true -o out-lite               rem 精简版
```

升级 frp 本体时，先重新压缩再打包：

```bat
python -c "import gzip,shutil;shutil.copyfileobj(open(r'C://tools_frp//frpc.exe','rb'), gzip.open('frpc.exe.gz','wb',9))"
```

**发版流程**：改 `FrpClient.csproj` 里的 `<Version>` → 跑 `build.bat` → 把两个 zip 发出去。

## 更新记录

- **v2.2.4**：远程端口冲突改为按「协议 + 端口」判断，tcp 和 udp 可共用同一端口号；本机端口监听自检按协议分别查（tcp / udp）。
- **v2.2.3**：彻底移除「显示口令」勾选框；token 和本地管理面板密码始终以圆点遮挡，只能输入（含粘贴、退格），不能查看、不能复制或剪切（Ctrl+C / Ctrl+X / 右键复制均已屏蔽）。
- **v2.2.2**：版本号进文件名与分发包；公开仓库前清空内置地址/token。
- **v2.2.1**：精简版便携模式（配置跟程序目录走，不写 C 盘）。

## 历史版本

`python-backup\` 是第一版 Python + Tkinter 实现（打包 35 MB），仅作参考。

## Rust 原生版（v3.2.0，新）

`rust\` 目录是全原生 Rust 重写版，**不再需要 frpc.exe 和 .NET**：GUI 用纯 Win32 API，
frp 协议（TLS / WebSocket / WSS + yamux + 控制流加密 + tcp/udp/http/https 映射 + 本地管理面板）内嵌在同一进程里。

- 产物：`FrpClient-Rust-v3.2.0.exe`（`rust\out\` 与本目录各一份，均带版本号），约 **0.86 MB** 单文件；另保留无版本号副本 `FrpClient-Rust.exe` 指向最新版本。
- 内存：私有内存约 **5 MB**、4 个线程（旧版 C# + frpc 合计约 51 MB 私有内存、2 个进程）。
- **首次运行（无 `frpc.toml`）已预置现场默认配置**：服务器 `124.221.183.24:7000`，4 条 tcp 映射
  `HMI1 192.168.1.100:12345→10100`、`PLC1 192.168.1.10:11740→10101`、
  `PLC2 192.168.1.210:11740→10102`、`PLC0 192.168.1.10:11740→10103`；只需填写 token 即可启动。
- 用法和界面与上面一致，配置同样读写 `frpc.toml` / `frp_client_ui.ini`；另外支持：
  - 映射类型 `http` / `https`（自定义域名、子域名、访问路径、HTTP Basic 认证、Host 重写），
    需服务端 frps.toml 配 `vhostHTTPPort` / `vhostHTTPSPort`（子域名还需 `subDomainHost`）；
  - 传输协议 `transport.protocol = "websocket"` / `"wss"`（界面左侧「传输协议」下拉选择）。
- 源码、协议说明、编译方法（`rust\build.bat`）见 [`rust\README.md`](rust/README.md)。
- 已验证：与 frps **v0.71 / v0.72** 互通（登录、心跳、TCP/UDP/HTTP/HTTPS 映射、websocket/wss 传输、
  并发大流量、管理面板）；不包含 stcp/xtcp/tcpmux、kcp/quic 传输等未用到的类型。
