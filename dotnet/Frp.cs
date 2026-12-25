using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.IO.Compression;
using System.Net;
using System.Text;
using System.Text.RegularExpressions;

namespace FrpClient
{
    public static class AppInfo
    {
        public const string Name = "FRP 客户端";
        public const string Version = "2.2.4";

        public const string CfgName = "frpc.toml";
        public const string UiName = "frp_client_ui.ini";

        /// <summary>本机固定安装目录；只有它已存在时才用（普通用户建不了 C 盘根目录）。</summary>
        public static string CInstallDir
        {
            get { return "C:" + Path.DirectorySeparatorChar + "tools_frp"; }
        }

        /// <summary>发给别人用时的落点：用户目录，一定有写权限。</summary>
        public static string UserDir
        {
            get
            {
                return Path.Combine(
                    Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "FrpClient");
            }
        }

        public static string AppDir
        {
            get { return AppDomain.CurrentDomain.BaseDirectory.TrimEnd(Path.DirectorySeparatorChar); }
        }

        /// <summary>
        /// 查找顺序：
        ///   · 便携模式——程序目录里自带 frpc.exe（精简版解压出来的），一切都在程序目录，不碰 C 盘；
        ///   · 否则 C:\tools_frp（不存在就尝试自动创建，管理员账号能建成功）→ 程序目录 → %LOCALAPPDATA%。
        /// </summary>
        public static System.Collections.Generic.IEnumerable<string> Dirs()
        {
            bool sameAsC = string.Equals(AppDir, CInstallDir, StringComparison.OrdinalIgnoreCase);
            if (!sameAsC && File.Exists(Path.Combine(AppDir, "frpc.exe")))
            {
                yield return AppDir;
                yield break;
            }
            if (Directory.Exists(CInstallDir) || CanWrite(CInstallDir)) yield return CInstallDir;
            if (!sameAsC) yield return AppDir;
            yield return UserDir;
        }

        public static bool CanWrite(string dir)
        {
            try
            {
                Directory.CreateDirectory(dir);
                var probe = Path.Combine(dir, ".write_test");
                File.WriteAllText(probe, "1");
                File.Delete(probe);
                return true;
            }
            catch { return false; }
        }

        /// <summary>文件实际落地目录（下载 frpc.exe、首次写配置都用它）。</summary>
        public static string DataDir()
        {
            foreach (var d in Dirs())
                if (CanWrite(d)) return d;
            Directory.CreateDirectory(UserDir);
            return UserDir;
        }

        static string _frpcCache;

        public static void ResetFrpcCache() { _frpcCache = null; }

        /// <summary>找 frpc.exe：C 盘安装目录 → 程序目录 → 用户目录。</summary>
        public static string FindFrpc()
        {
            if (_frpcCache != null && File.Exists(_frpcCache)) return _frpcCache;
            foreach (var d in Dirs())
            {
                var p = Path.Combine(d, "frpc.exe");
                if (File.Exists(p)) return _frpcCache = p;
            }
            return null;
        }

        const string RunKey = @"Software\Microsoft\Windows\CurrentVersion\Run";
        const string RunName = "FrpClient";

        /// <summary>是否已加入开机自启（HKCU\...\Run）。</summary>
        public static bool IsAutoStartEnabled()
        {
            try
            {
                using (var k = Microsoft.Win32.Registry.CurrentUser.OpenSubKey(RunKey))
                    return k != null && k.GetValue(RunName) != null;
            }
            catch { return false; }
        }

        /// <summary>设置/取消开机自启，返回是否成功。</summary>
        public static bool SetAutoStart(bool on)
        {
            try
            {
                using (var k = Microsoft.Win32.Registry.CurrentUser.OpenSubKey(RunKey, true))
                {
                    if (k == null) return false;
                    if (on)
                    {
                        var exe = Path.Combine(CInstallDir, "FrpClient.exe");
                        if (!File.Exists(exe)) exe = System.Windows.Forms.Application.ExecutablePath;
                        k.SetValue(RunName, "\"" + exe + "\"");
                    }
                    else
                    {
                        k.DeleteValue(RunName, false);
                    }
                }
                return true;
            }
            catch { return false; }
        }

        /// <summary>
        /// 配置目录：已有 frpc.toml 的地方优先；否则优先放在有 frpc.exe 的目录
        /// （配置跟程序待在一起，便携版不会出现"exe 在这、配置在 C 盘"的分家）；
        /// 都没有才用第一个可写目录。
        /// </summary>
        public static string ConfigDir()
        {
            foreach (var d in Dirs())
                if (File.Exists(Path.Combine(d, CfgName))) return d;
            foreach (var d in Dirs())
                if (File.Exists(Path.Combine(d, "frpc.exe"))) return d;
            return DataDir();
        }
    }

    /// <summary>程序内嵌的 frpc.exe（gzip），首次运行自动释放到本地。</summary>
    public static class FrpcEmbedded
    {
        const string ResName = "frpc.exe.gz";

        public static bool Available()
        {
            try { return typeof(FrpcEmbedded).Assembly.GetManifestResourceInfo(ResName) != null; }
            catch { return false; }
        }

        /// <summary>把内置 frpc.exe 解压到 targetDir，返回路径；失败返回 null。</summary>
        public static string Extract(string targetDir, Action<string> log)
        {
            var dest = Path.Combine(targetDir, "frpc.exe");
            try
            {
                using (var s = typeof(FrpcEmbedded).Assembly.GetManifestResourceStream(ResName))
                {
                    if (s == null) return null;
                    Directory.CreateDirectory(targetDir);
                    var tmp = dest + ".tmp";
                    using (var gz = new GZipStream(s, CompressionMode.Decompress))
                    using (var fs = File.Create(tmp))
                        gz.CopyTo(fs);
                    if (File.Exists(dest))
                    {
                        try { File.Delete(dest); }
                        catch { File.Delete(tmp); return null; }
                    }
                    File.Move(tmp, dest);
                    log("已从程序内释放 frpc.exe 到 " + dest);
                    return dest;
                }
            }
            catch (Exception ex)
            {
                log("释放内置 frpc.exe 失败：" + ex.Message);
                return null;
            }
        }
    }

    /// <summary>缺 frpc.exe 时联网下载（多源，含国内镜像）。</summary>
    public static class FrpcDownloader
    {
        public const string FrpVersion = "0.71.0";
        const string Rel = "https://github.com/fatedier/frp/releases/download/v" +
                           FrpVersion + "/frp_" + FrpVersion + "_windows_amd64.zip";

        public static readonly string[] Urls =
        {
            "https://ghfast.top/" + Rel,
            "https://gh-proxy.com/" + Rel,
            "https://ghproxy.net/" + Rel,
            Rel
        };

        /// <summary>下载并解压出 frpc.exe 到 targetDir，成功返回 true。</summary>
        public static bool Download(string targetDir, Action<string> log)
        {
            try { ServicePointManager.SecurityProtocol |= SecurityProtocolType.Tls12; }
            catch { }

            foreach (var url in Urls)
            {
                var tmp = Path.Combine(Path.GetTempPath(), "frpc_" + Guid.NewGuid().ToString("N") + ".zip");
                try
                {
                    log("正在下载 frpc.exe（约 16 MB，请稍候）…");
                    log(url);
                    using (var wc = new WebClient())
                    {
                        wc.Headers.Add("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64)");
                        wc.DownloadFile(url, tmp);
                    }
                    using (var zip = ZipFile.OpenRead(tmp))
                    {
                        foreach (var e in zip.Entries)
                        {
                            if (!string.Equals(e.Name, "frpc.exe", StringComparison.OrdinalIgnoreCase)) continue;
                            Directory.CreateDirectory(targetDir);
                            var dest = Path.Combine(targetDir, "frpc.exe");
                            e.ExtractToFile(dest, true);
                            log("已保存到 " + dest);
                            return true;
                        }
                    }
                    log("压缩包里没有 frpc.exe");
                }
                catch (Exception ex)
                {
                    log("这个源下载失败：" + ex.Message);
                }
                finally
                {
                    try { File.Delete(tmp); } catch { }
                }
            }
            return false;
        }
    }


    public class ProxyItem
    {
        public string Name = "";
        public string Type = "tcp";
        public string LocalIp = "127.0.0.1";
        public int LocalPort;
        public int RemotePort;

        public ProxyItem Clone()
        {
            return new ProxyItem { Name = Name, Type = Type, LocalIp = LocalIp, LocalPort = LocalPort, RemotePort = RemotePort };
        }
    }

    public class FrpConfig
    {
        public string ServerAddr = "";
        public int ServerPort = 7000;
        public string Token = "";
        public bool WebEnabled = true;
        public int WebPort = 7500;
        public string WebUser = "admin";
        public string WebPassword = "";
        public List<ProxyItem> Proxies = new List<ProxyItem>();

        /// <summary>内置默认配置：发给别人用时开箱即用。</summary>
        public static FrpConfig CreateDefault()
        {
            // 注意：这里不能写真实的服务器地址和 token——代码要公开，
            // 真实配置请放在 frpc.toml 里（不进仓库）或让用户在界面填。
            var c = new FrpConfig
            {
                ServerAddr = "",
                ServerPort = 7000,
                Token = "",
                WebEnabled = true,
                WebPort = 7500,
                WebUser = "admin",
                WebPassword = ""
            };
            // 给一条示例映射，方便用户照着改
            c.Proxies.Add(new ProxyItem
            {
                Name = "example",
                Type = "tcp",
                LocalIp = "127.0.0.1",
                LocalPort = 3000,
                RemotePort = 8000
            });
            return c;
        }

        // ---------- 读写 ----------
        public static FrpConfig Load(string path)
        {
            if (!File.Exists(path)) return CreateDefault();
            var cfg = new FrpConfig();

            ProxyItem cur = null;
            foreach (var rawLine in File.ReadAllLines(path, Encoding.UTF8))
            {
                var line = rawLine.Trim();
                if (line.Length == 0 || line.StartsWith("#")) continue;

                if (line.StartsWith("[["))
                {
                    cur = new ProxyItem();
                    cfg.Proxies.Add(cur);
                    continue;
                }

                int eq = line.IndexOf('=');
                if (eq <= 0) continue;
                var key = line.Substring(0, eq).Trim();
                var val = line.Substring(eq + 1).Trim();

                if (cur != null)
                {
                    switch (key)
                    {
                        case "name": cur.Name = Unquote(val); break;
                        case "type": cur.Type = Unquote(val); break;
                        case "localIP": cur.LocalIp = Unquote(val); break;
                        case "localPort": cur.LocalPort = ToInt(val); break;
                        case "remotePort": cur.RemotePort = ToInt(val); break;
                    }
                    continue;
                }

                switch (key)
                {
                    case "serverAddr": cfg.ServerAddr = Unquote(val); break;
                    case "serverPort": cfg.ServerPort = ToInt(val); break;
                    case "auth.token": cfg.Token = Unquote(val); break;
                    case "webServer.port":
                        cfg.WebPort = ToInt(val);
                        cfg.WebEnabled = cfg.WebPort > 0;
                        break;
                    case "webServer.user": cfg.WebUser = Unquote(val); break;
                    case "webServer.password": cfg.WebPassword = Unquote(val); break;
                }
            }
            if (cfg.WebPort <= 0) cfg.WebPort = 7500;
            return cfg;
        }

        public string ToToml()
        {
            var sb = new StringBuilder();
            sb.AppendLine("# 本文件由 FRP 客户端自动生成，也可手工编辑（注意保存为 UTF-8）");
            sb.AppendLine("serverAddr = " + Q(ServerAddr));
            sb.AppendLine("serverPort = " + ServerPort);
            sb.AppendLine();
            sb.AppendLine("auth.method = \"token\"");
            sb.AppendLine("auth.token = " + Q(Token));
            sb.AppendLine();
            if (WebEnabled && WebPort > 0)
            {
                sb.AppendLine("# 本地管理面板：浏览器访问 http://127.0.0.1:" + WebPort + " 查看 frpc 状态");
                sb.AppendLine("webServer.addr = \"127.0.0.1\"");
                sb.AppendLine("webServer.port = " + WebPort);
                sb.AppendLine("webServer.user = " + Q(string.IsNullOrEmpty(WebUser) ? "admin" : WebUser));
                sb.AppendLine("webServer.password = " + Q(WebPassword));
                sb.AppendLine();
            }
            foreach (var p in Proxies)
            {
                sb.AppendLine("[[proxies]]");
                sb.AppendLine("name = " + Q(p.Name));
                sb.AppendLine("type = " + Q(string.IsNullOrEmpty(p.Type) ? "tcp" : p.Type));
                sb.AppendLine("localIP = " + Q(string.IsNullOrEmpty(p.LocalIp) ? "127.0.0.1" : p.LocalIp));
                sb.AppendLine("localPort = " + p.LocalPort);
                sb.AppendLine("remotePort = " + p.RemotePort);
                sb.AppendLine();
            }
            return sb.ToString();
        }

        public void Save(string path)
        {
            var dir = Path.GetDirectoryName(path);
            if (!string.IsNullOrEmpty(dir) && !Directory.Exists(dir)) Directory.CreateDirectory(dir);
            File.WriteAllText(path, ToToml(), new UTF8Encoding(false));
        }

        // ---------- 校验 ----------
        public List<string> Validate()
        {
            var errs = new List<string>();
            if (string.IsNullOrWhiteSpace(ServerAddr)) errs.Add("服务器地址不能为空");
            if (ServerPort <= 0 || ServerPort > 65535) errs.Add("服务器端口需在 1-65535 之间");
            if (Proxies.Count == 0) errs.Add("至少需要一条端口映射");

            var names = new HashSet<string>();
            // 远程端口冲突按「协议 + 端口」判断：tcp 和 udp 可以共用同一个端口号
            var rports = new Dictionary<string, string>();

            for (int i = 0; i < Proxies.Count; i++)
            {
                var p = Proxies[i];
                var n = (p.Name ?? "").Trim();
                var tag = string.IsNullOrEmpty(n) ? ("第 " + (i + 1) + " 条") : n;
                var type = NormalizeType(p.Type);

                if (string.IsNullOrEmpty(n)) errs.Add("第 " + (i + 1) + " 条映射缺少名称");
                else if (names.Contains(n)) errs.Add("映射名称重复：" + n);
                else names.Add(n);

                if (p.LocalPort <= 0 || p.LocalPort > 65535) errs.Add("「" + tag + "」本地端口无效");
                if (p.RemotePort <= 0 || p.RemotePort > 65535)
                {
                    errs.Add("「" + tag + "」远程端口无效");
                }
                else
                {
                    var key = type + ":" + p.RemotePort;
                    if (rports.ContainsKey(key))
                    {
                        errs.Add("远程端口 " + p.RemotePort + "（" + type + "）被「" + rports[key] + "」和「" + tag +
                                 "」重复使用，请换一个端口（tcp 和 udp 可共用同一端口号）");
                    }
                    else rports[key] = tag;
                }
            }

            if (WebEnabled && WebPort > 0)
            {
                foreach (var p in Proxies)
                {
                    // 管理面板只占本机 TCP，udp 映射不受影响
                    if (NormalizeType(p.Type) == "tcp" && p.RemotePort == WebPort)
                        errs.Add("「" + (string.IsNullOrEmpty(p.Name) ? "?" : p.Name) + "」的远程端口 " + WebPort +
                                 " 与本地管理面板端口相同，请换一个");
                }
            }
            return errs;
        }

        /// <summary>协议归一化：空值按 tcp，统一小写。</summary>
        public static string NormalizeType(string type)
        {
            var t = (type ?? "").Trim().ToLowerInvariant();
            return t.Length == 0 ? "tcp" : t;
        }

        // ---------- 工具 ----------
        static int ToInt(string s)
        {
            int v;
            return int.TryParse(s.Trim(), out v) ? v : 0;
        }

        static string Q(string s)
        {
            var sb = new StringBuilder("\"");
            foreach (char c in s ?? "")
            {
                switch (c)
                {
                    case '"': sb.Append("\\\""); break;
                    case '\\': sb.Append("\\\\"); break;
                    case '\n': sb.Append("\\n"); break;
                    case '\r': sb.Append("\\r"); break;
                    case '\t': sb.Append("\\t"); break;
                    default: sb.Append(c); break;
                }
            }
            return sb.Append('"').ToString();
        }

        static string Unquote(string raw)
        {
            raw = (raw ?? "").Trim();
            if (raw.Length >= 2 && raw[0] == '"' && raw[raw.Length - 1] == '"')
                raw = raw.Substring(1, raw.Length - 2);
            var sb = new StringBuilder();
            for (int i = 0; i < raw.Length; i++)
            {
                char c = raw[i];
                if (c == '\\' && i + 1 < raw.Length)
                {
                    char n = raw[++i];
                    switch (n)
                    {
                        case 'n': sb.Append('\n'); break;
                        case 'r': sb.Append('\r'); break;
                        case 't': sb.Append('\t'); break;
                        case '"': sb.Append('"'); break;
                        case '\\': sb.Append('\\'); break;
                        default: sb.Append(n); break;
                    }
                }
                else sb.Append(c);
            }
            return sb.ToString();
        }
    }

    /// <summary>本机端口占用探测 + 简易 UI 状态记忆。</summary>
    public static class Net
    {
        /// <summary>本机正在监听的端口（按协议分别查：tcp 看 LISTENING，udp 看 UDP 端点）。</summary>
        public static HashSet<int> ListeningPorts(string proto)
        {
            bool udp = string.Equals((proto ?? "tcp").Trim(), "udp", StringComparison.OrdinalIgnoreCase);
            var set = new HashSet<int>();
            try
            {
                var psi = new ProcessStartInfo("netstat", "-ano -p " + (udp ? "udp" : "tcp"))
                {
                    RedirectStandardOutput = true,
                    UseShellExecute = false,
                    CreateNoWindow = true,
                    StandardOutputEncoding = Encoding.Default
                };
                using (var p = Process.Start(psi))
                {
                    if (p == null) return null;
                    string line;
                    while ((line = p.StandardOutput.ReadLine()) != null)
                    {
                        if (udp)
                        {
                            if (!line.TrimStart().StartsWith("UDP", StringComparison.OrdinalIgnoreCase)) continue;
                        }
                        else if (line.IndexOf("LISTENING", StringComparison.OrdinalIgnoreCase) < 0) continue;
                        var parts = line.Split(new[] { ' ' }, StringSplitOptions.RemoveEmptyEntries);
                        if (parts.Length < 2) continue;
                        var addr = parts[1];
                        int idx = addr.LastIndexOf(':');
                        if (idx < 0) continue;
                        int port;
                        if (int.TryParse(addr.Substring(idx + 1), out port)) set.Add(port);
                    }
                    p.WaitForExit(3000);
                }
            }
            catch
            {
                return null;
            }
            return set;
        }
    }

    /// <summary>frpc 进程管理：启动、读日志、停止。</summary>
    public class FrpRunner : IDisposable
    {
        static readonly Regex Ansi = new Regex("\u001b\\[[0-9;?]*[A-Za-z]", RegexOptions.Compiled);

        Process _proc;
        volatile bool _stopping;

        public event Action<string> LineReceived;
        public event Action<int> Exited;

        public bool Running
        {
            get { return _proc != null && !SafeHasExited(); }
        }

        bool SafeHasExited()
        {
            try { return _proc.HasExited; }
            catch { return true; }
        }

        public bool Start(string exe, string cfgPath, string workDir)
        {
            if (Running) return false;
            _stopping = false;
            try
            {
                var psi = new ProcessStartInfo(exe, "-c \"" + cfgPath + "\"")
                {
                    WorkingDirectory = workDir,
                    UseShellExecute = false,
                    CreateNoWindow = true,
                    RedirectStandardOutput = true,
                    RedirectStandardError = true,
                    StandardOutputEncoding = new UTF8Encoding(false),
                    StandardErrorEncoding = new UTF8Encoding(false)
                };
                var p = new Process { StartInfo = psi, EnableRaisingEvents = true };
                p.OutputDataReceived += (s, e) => Emit(e.Data);
                p.ErrorDataReceived += (s, e) => Emit(e.Data);
                p.Exited += (s, e) =>
                {
                    int code = -1;
                    try { code = p.ExitCode; } catch { }
                    var h = Exited;
                    if (h != null) h(_stopping ? 0 : code);
                };
                if (!p.Start()) return false;
                p.BeginOutputReadLine();
                p.BeginErrorReadLine();
                _proc = p;
                return true;
            }
            catch (Exception ex)
            {
                var h = LineReceived;
                if (h != null) h("启动失败：" + ex.Message);
                return false;
            }
        }

        void Emit(string raw)
        {
            if (string.IsNullOrEmpty(raw)) return;
            var line = Ansi.Replace(raw, "").TrimEnd();
            if (line.Length == 0) return;
            var h = LineReceived;
            if (h != null) h(line);
        }

        public void Stop()
        {
            var p = _proc;
            if (p == null) return;
            _stopping = true;
            try
            {
                if (!p.HasExited)
                {
                    p.Kill();
                    p.WaitForExit(3000);
                }
            }
            catch { }
            _proc = null;
        }

        public void Dispose()
        {
            Stop();
        }
    }
}
