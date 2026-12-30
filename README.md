# FRP Client for Windows

**English** | [简体中文](README.zh-CN.md)

Configure an frp server, manage port mappings, and start or stop tunnels from a native Windows desktop app. Closing the window keeps active connections running in the system tray.

**[GitHub Releases](https://github.com/xiaoenLE/frp-client/releases)** · [Rust source](rust) · [Protocol and build notes in Chinese](rust/README.md) · [Legacy C# client](#legacy-client)

The current build, `FrpClient-Rust-v3.2.1.exe`, is a single executable of about 0.83 MiB. It uses Win32 for the interface and implements the frp client in the same process. It runs without .NET or a separate `frpc.exe`.

## Quick start

1. Build and run `FrpClient-Rust-v3.2.1.exe`.
2. **Review the server and all mappings before connecting.** If the client finds no `frpc.toml`, the client loads a site-specific server and four example TCP mappings named `HMI1`, `PLC1`, `PLC2`, and `PLC0`. Replace the server with one you administer and remove mappings you do not need. Existing configurations take precedence.
3. Enter the server address, port, and token matching your `frps.toml`. The token and local dashboard password fields mask input and disable copying and cutting.
4. Select **Add** (新增) to create a mapping or double-click a row to edit it. Check the local address, service port, and remote endpoint. Save the configuration (保存配置).
5. Select **Start** (启动穿透). Look for a green indicator and `start proxy success` for the mapping in the log.
6. Select a row and press **Ctrl+C** to copy its public address. You can also double-click the public address column or use the context menu.

Only publish services you are authorized to share. Review who can reach each public endpoint before enabling automatic connections.

## Mappings and transport

| Mapping | Client settings | Server requirements |
| --- | --- | --- |
| TCP or UDP | Local address, local port, and remote port | The remote port must be available and allowed by `allowPorts`. |
| HTTP | Custom domains or subdomain, optional paths, Basic authentication, and Host header rewrite | Configure `vhostHTTPPort` and, for subdomains, `subDomainHost`. |
| HTTPS | Custom domains or subdomain | Configure `vhostHTTPSPort` and, for subdomains, `subDomainHost`. |

Separate multiple domains or HTTP paths with commas. Each path starts with `/`. For HTTP and HTTPS the client displays the address assigned by the server after startup.

Select the transport in the left pane. The default is `tcp`. The alternatives are `websocket` and `wss`, corresponding to `transport.protocol` in `frpc.toml`. The Rust implementation supports TLS, yamux, control stream encryption, and a local management dashboard.

The project has tested **frps v0.71 and v0.72** for login, heartbeats, all four mapping types, WebSocket and WSS transport, concurrent transfers, and dashboard access. The client does not implement STCP, XTCP, TCPMUX, KCP, or QUIC.

## Tray and startup

- **Automatic reconnection** (v3.2.1) checks the server route and network adapter every two seconds while offline. The client reconnects when the route returns. If the server remains unreachable, the retry interval grows from one to 30 seconds. Stop cancels retries.
- **Connect on launch** (启动后自动连接) starts the configured tunnels when the app opens.
- **Start at sign-in** (开机自启) registers the executable under the current user's Windows Run key.
- **Start in tray** (启动后收进托盘) opens the app without showing its main window.

The **X** button minimizes to the tray. Double-click the tray icon to restore the window. Right-click to show the window, start or stop tunnels, or choose **Exit** (退出) to close the application. Windows sign-out and shutdown also close the client.

## Settings and display

The client stores the supported subset of frp settings in `frpc.toml` and window position and size in `frp_client_ui.ini`. It reuses an existing configuration when available. The default directory search order is `C:\tools_frp`, the executable directory, then `%LOCALAPPDATA%\FrpClient`. Set `FRP_CONFIG_DIR` to select a specific directory for the Rust client.

The window scales with system DPI and fits within the available desktop area on smaller screens. To reset the window layout, close the application, rename `frp_client_ui.ini` in the active configuration directory, and reopen the client.

## Troubleshooting

| Symptom | What to check |
| --- | --- |
| Two mappings conflict | Each protocol and remote port combination must be unique. TCP and UDP can share a port number. |
| `port unavailable` or `already used` | A service or another client may already hold that port on the server. Choose a different permitted port. |
| The server rejects a port | Check `allowPorts` in `frps.toml` with the server administrator. |
| Local dashboard port warning | The dashboard needs a free local TCP port. UDP mappings are independent. |
| No local listener | For `127.0.0.1`, the client checks TCP listeners or UDP endpoints according to the mapping. It cannot check listeners on a separate LAN device. |
| Security software flags a file | Check which executable triggered the alert, verify its origin, and consult your administrator. Report suspected false positives to the security vendor for review. |

## Build the Rust client

From the repository root, run the Windows build script with a Rust toolchain installed.

```bat
cd rust
build.bat
```

The script reads the version from `Cargo.toml` and produces `out\FrpClient-Rust-v3.2.1.exe`. It also copies the versioned executable to the repository root and updates `FrpClient-Rust.exe`. For a manual build with the MSVC toolchain and Visual Studio Build Tools, run `cargo build --release` in `rust`. The result is `target\release\FrpClient.exe`.

Run `cargo test --features cli` in the same directory for the Rust unit tests. See [rust/README.md](rust/README.md) for the GNU toolchain, resource compiler, and command-line build.

## Legacy client

Version **2.2.4** of the [C# implementation](dotnet) uses .NET Framework 4.8 and a bundled or companion `frpc.exe`. The earlier [Python and Tkinter version](python-backup) is archived for reference.

![Legacy FRP Client window with server settings and mapping table](screenshot.png)

| Package | Full | Lite |
| --- | --- | --- |
| Executable | `FrpClient.exe` (6.2 MB) | `FrpClient-lite.exe` (66 KB) |
| Versioned copy | `FrpClient-v2.2.4.exe` | `FrpClient-lite-v2.2.4.exe` |
| Distribution | `FRP客户端-v2.2.4-完整版.zip` (6.0 MB) | `FRP客户端-v2.2.4-精简版.zip` (6.1 MB) |
| Runtime files | Extracts the embedded `frpc.exe` to the working directory, normally `C:\tools_frp` | Keep the executable and `frpc.exe` together in the extracted folder. |
| Configuration | Normally `C:\tools_frp\frpc.toml` | Next to the executable |

The legacy interface follows the same basic workflow. New remote ports start at 8000 and advance to the next available number. The window title, versioned filename, and Windows file properties identify the version.

In the project's local measurements the legacy client and frpc used two processes and about 51 MB of private memory combined. The Rust client used one process, four threads, and about 5 MB of private memory.

### Build the legacy packages

The [build script](dotnet/build.bat) reads `<Version>` from `FrpClient.csproj`, builds both variants, and copies the files into the distribution and local deployment directories. To build into separate output folders manually, run the following from the repository root.

```bat
cd dotnet
dotnet build FrpClient.csproj -c Release -o out
dotnet build FrpClient.csproj -c Release -p:Lite=true -o out-lite
```

When updating the bundled frp binary, refresh `frpc.exe.gz` before packaging.

### Legacy release history

- **2.2.4** checks port conflicts and local listeners separately for TCP and UDP.
- **2.2.3** masks tokens and dashboard passwords and disables copying or cutting their values.
- **2.2.2** adds versioned filenames and distribution archives.
- **2.2.1** adds portable configuration storage to the Lite edition.
