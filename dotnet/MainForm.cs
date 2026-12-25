using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Text;
using System.Windows.Forms;

namespace FrpClient
{
    public class MainForm : Form
    {
        // ---------- 配色/字体 ----------
        static readonly Color BgColor = Color.FromArgb(243, 244, 246);
        static readonly Color CardColor = Color.White;
        static readonly Color FgColor = Color.FromArgb(31, 35, 41);
        static readonly Color SubColor = Color.FromArgb(107, 114, 128);
        static readonly Color BorderColor = Color.FromArgb(220, 223, 230);
        static readonly Color AccentColor = Color.FromArgb(31, 111, 235);
        static readonly Color OkColor = Color.FromArgb(15, 157, 88);
        static readonly Color ErrColor = Color.FromArgb(217, 48, 37);
        static readonly Color WarnColor = Color.FromArgb(224, 130, 10);
        static readonly Color LogBg = Color.FromArgb(28, 31, 38);
        static readonly Color LogFg = Color.FromArgb(213, 217, 224);

        static readonly Font UiFont = new Font("Microsoft YaHei UI", 9F);
        static readonly Font UiFontSm = new Font("Microsoft YaHei UI", 8.25F);
        static readonly Font UiFontBold = new Font("Microsoft YaHei UI", 9F, FontStyle.Bold);
        static readonly Font UiFontTitle = new Font("Microsoft YaHei UI", 14F, FontStyle.Bold);
        static readonly Font MonoFont = new Font("Consolas", 9F);

        // ---------- 数据 ----------
        readonly FrpRunner _runner = new FrpRunner();
        readonly List<ProxyItem> _proxies = new List<ProxyItem>();
        string _cfgDir;
        string _cfgPath;
        string _uiPath;
        string _frpc;
        bool _autoConnect = true;
        bool _stopping;
        bool _downloading;
        bool _startTray;
        bool _uiReady;
        bool _hideOnStartUsed;
        bool _reallyExit;
        bool _trayTipShown;
        NotifyIcon _tray;
        Timer _hintTimer;
        float _sc = 1f;

        /// <summary>按当前 DPI 把设计尺寸换算成实际像素。</summary>
        int S(int v) { return (int)Math.Round(v * (_sc <= 0 ? 1f : _sc)); }

        // ---------- 控件 ----------
        Panel _card;
        TextBox txtAddr, txtPort, txtToken, txtWebPort, txtWebUser, txtWebPass;
        CheckBox chkWeb, chkAuto, chkScroll, chkAutoStart, chkStartTray;
        Label lblStatus, lblLamp, lblHint, lblCardTitle, lblHintCard;
        Label lAddr, lPort, lToken, lWebPort, lWebUser, lWebPass;
        Button btnStart, btnStop;
        ListView lv;
        RichTextBox rtb;

        public MainForm()
        {
            _cfgDir = AppInfo.ConfigDir();
            _cfgPath = Path.Combine(_cfgDir, AppInfo.CfgName);
            _uiPath = Path.Combine(_cfgDir, "frp_client_ui.ini");
            _frpc = AppInfo.FindFrpc();

            BuildUi();
            LoadConfig();
            LoadUi();
            RefreshList();
            SetStatus("idle", "未启动");

            Log("配置目录：" + _cfgDir, SubColor);
            Log("frpc：" + (_frpc ?? "未找到（首次运行可自动下载）"),
                _frpc == null ? WarnColor : SubColor);
        }

        /// <summary>没有 frpc.exe 时：先从程序内释放，再兜底联网下载，全程自动。</summary>
        void EnsureFrpc()
        {
            _frpc = AppInfo.FindFrpc();
            if (_frpc != null) return;
            if (_downloading) return;

            _downloading = true;
            var target = AppInfo.DataDir();
            SetStatus("starting", "准备 frpc…");

            System.Threading.Tasks.Task.Run(() =>
            {
                bool ok = false;
                if (FrpcEmbedded.Available())
                {
                    SafeInvoke(() => Log("首次运行：从程序内释放 frpc.exe …", SubColor));
                    var p = FrpcEmbedded.Extract(target, msg => SafeInvoke(() => Log(msg, SubColor)));
                    ok = p != null && File.Exists(p);
                }
                if (!ok)
                {
                    SafeInvoke(() => Log("程序内没有内置 frpc.exe，改为联网下载…", WarnColor));
                    ok = FrpcDownloader.Download(target, msg => SafeInvoke(() => Log(msg, SubColor)));
                }

                SafeInvoke(() =>
                {
                    _downloading = false;
                    AppInfo.ResetFrpcCache();
                    _frpc = AppInfo.FindFrpc();
                    if (ok && _frpc != null)
                    {
                        Log("frpc.exe 已就绪。", OkColor);
                        SetStatus("idle", "未启动");
                        if (_autoConnect) StartFrpc(true);
                    }
                    else
                    {
                        SetStatus("error", "缺少 frpc");
                        Log("拿不到 frpc.exe。手动办法：下载 frp_" + FrpcDownloader.FrpVersion +
                            "_windows_amd64.zip，把里面的 frpc.exe 放到 " + target, ErrColor);
                        MessageBox.Show(
                            "没能自动取得 frpc.exe，通常是网络受限。\r\n\r\n" +
                            "可手动下载 frp 压缩包，把 frpc.exe 解压到：\r\n" + target,
                            "需要 frpc.exe", MessageBoxButtons.OK, MessageBoxIcon.Warning);
                    }
                });
            });
        }

        protected override void SetVisibleCore(bool value)
        {
            if (value && _startTray && !_hideOnStartUsed)
            {
                _hideOnStartUsed = true;
                base.SetVisibleCore(false);
                if (!IsHandleCreated) CreateHandle();
                return;
            }
            base.SetVisibleCore(value);
        }

        // ================= 界面搭建 =================
        Button FlatBtn(string text, int width, bool primary = false, bool danger = false)
        {
            var b = new Button
            {
                Text = text,
                Width = width,
                Height = 32,
                FlatStyle = FlatStyle.Flat,
                Font = UiFont,
                Cursor = Cursors.Hand,
                UseVisualStyleBackColor = false,
                BackColor = primary ? AccentColor : CardColor,
                ForeColor = primary ? Color.White : (danger ? ErrColor : FgColor),
                Margin = new Padding(6, 0, 0, 0)
            };
            b.FlatAppearance.BorderSize = primary ? 0 : 1;
            b.FlatAppearance.BorderColor = BorderColor;
            b.FlatAppearance.MouseOverBackColor = primary
                ? Color.FromArgb(26, 95, 204)
                : Color.FromArgb(238, 241, 246);
            return b;
        }

        TextBox FlatTxt(bool password = false)
        {
            if (password)
                return new SecretBox { Font = UiFont, BorderStyle = BorderStyle.FixedSingle };
            return new TextBox
            {
                Font = UiFont,
                BorderStyle = BorderStyle.FixedSingle
            };
        }

        Label FieldLabel(string text)
        {
            return new Label
            {
                Text = text,
                AutoSize = false,
                Height = 16,
                Font = UiFontSm,
                ForeColor = SubColor,
                TextAlign = ContentAlignment.MiddleLeft
            };
        }

        CheckBox FlatChk(string text, bool value, EventHandler onChanged = null)
        {
            var c = new CheckBox
            {
                Text = text,
                Checked = value,
                AutoSize = true,
                Font = UiFont,
                ForeColor = FgColor,
                BackColor = CardColor,
                Cursor = Cursors.Hand,
                FlatStyle = FlatStyle.Flat,
                Padding = new Padding(4, 0, 0, 0)
            };
            if (onChanged != null) c.CheckedChanged += onChanged;
            return c;
        }

        void BuildUi()
        {
            SuspendLayout();
            AutoScaleMode = AutoScaleMode.Dpi;
            AutoScaleDimensions = new SizeF(96F, 96F);
            Text = AppInfo.Name + " v" + AppInfo.Version;
            ClientSize = new Size(940, 720);
            MinimumSize = new Size(860, 690);
            StartPosition = FormStartPosition.CenterScreen;
            BackColor = BgColor;
            Font = UiFont;
            DoubleBuffered = true;
            try { Icon = Icon.ExtractAssociatedIcon(Application.ExecutablePath); } catch { }

            // ---- 顶部 ----
            var header = new Panel { Dock = DockStyle.Top, Height = 64, BackColor = CardColor };
            var lblTitle = new Label
            {
                Text = "FRP 内网穿透", Font = UiFontTitle, ForeColor = FgColor,
                AutoSize = true, Location = new Point(18, 10)
            };
            var lblSub = new Label
            {
                Text = "改服务器信息 → 启动，把本机端口映射到公网",
                Font = UiFontSm, ForeColor = SubColor, AutoSize = true, Location = new Point(20, 40)
            };
            var rightBox = new FlowLayoutPanel
            {
                Dock = DockStyle.Right, AutoSize = true, WrapContents = false,
                FlowDirection = FlowDirection.LeftToRight, BackColor = CardColor,
                Padding = new Padding(0, 18, 16, 0)
            };
            lblLamp = new Label
            {
                Text = "●", Font = new Font("Microsoft YaHei UI", 12F),
                ForeColor = SubColor, AutoSize = true, Margin = new Padding(0, 2, 0, 0)
            };
            lblStatus = new Label
            {
                Text = "未启动", Font = UiFont, ForeColor = SubColor,
                AutoSize = true, Margin = new Padding(2, 8, 14, 0)
            };
            var btnPanel = FlatBtn("管理面板", 88);
            btnPanel.Margin = new Padding(0, 2, 0, 0);
            btnPanel.Click += (s, e) => OpenPanel();
            rightBox.Controls.Add(lblLamp);
            rightBox.Controls.Add(lblStatus);
            rightBox.Controls.Add(btnPanel);
            header.Controls.Add(rightBox);
            header.Controls.Add(lblTitle);
            header.Controls.Add(lblSub);

            // ---- 主体 ----
            var main = new Panel { Dock = DockStyle.Fill, Padding = new Padding(14) };
            var rightArea = new Panel { Dock = DockStyle.Fill, BackColor = BgColor, Padding = new Padding(14, 0, 0, 0) };
            _card = new Panel { Dock = DockStyle.Left, Width = 320, BackColor = CardColor, Padding = new Padding(16, 14, 16, 16) };
            _card.Paint += (s, e) =>
            {
                var r = new Rectangle(0, 0, _card.Width - 1, _card.Height - 1);
                ControlPaint.DrawBorder(e.Graphics, r, BorderColor, ButtonBorderStyle.Solid);
            };
            BuildCard();
            BuildProxyArea(rightArea);
            main.Controls.Add(rightArea);
            main.Controls.Add(_card);

            // ---- 日志 ----
            var logPanel = new Panel { Dock = DockStyle.Bottom, Height = 176, Padding = new Padding(14, 0, 14, 0), BackColor = BgColor };
            var logHead = new Panel { Dock = DockStyle.Top, Height = 30, BackColor = BgColor };
            var lblLog = new Label
            {
                Text = "运行日志", Font = UiFontBold, ForeColor = FgColor,
                AutoSize = true, Location = new Point(0, 7)
            };
            var logRight = new FlowLayoutPanel
            {
                Dock = DockStyle.Right, AutoSize = true, WrapContents = false,
                FlowDirection = FlowDirection.LeftToRight, BackColor = BgColor,
                Padding = new Padding(0, 3, 0, 0)
            };
            chkScroll = FlatChk("自动滚动", true);
            chkScroll.BackColor = BgColor;
            var btnClear = FlatBtn("清空", 62);
            btnClear.Height = 26;
            btnClear.Click += (s, e) => rtb.Clear();
            logRight.Controls.Add(chkScroll);
            logRight.Controls.Add(btnClear);
            logHead.Controls.Add(logRight);
            logHead.Controls.Add(lblLog);

            rtb = new RichTextBox
            {
                Dock = DockStyle.Fill,
                BackColor = LogBg,
                ForeColor = LogFg,
                Font = MonoFont,
                BorderStyle = BorderStyle.FixedSingle,
                ReadOnly = true,
                WordWrap = true,
                DetectUrls = false,
                ScrollBars = RichTextBoxScrollBars.Vertical
            };
            logPanel.Controls.Add(rtb);
            logPanel.Controls.Add(logHead);

            // ---- 底部 ----
            var footer = new Panel { Dock = DockStyle.Bottom, Height = 56, BackColor = CardColor };
            var footLeft = new FlowLayoutPanel
            {
                Dock = DockStyle.Left, AutoSize = true, WrapContents = false,
                BackColor = CardColor, Padding = new Padding(16, 16, 0, 0)
            };
            chkAuto = FlatChk("启动后自动连接", true);
            chkAuto.Margin = new Padding(0, 0, 14, 0);
            footLeft.Controls.Add(chkAuto);

            chkAutoStart = FlatChk("开机自启", AppInfo.IsAutoStartEnabled(), (s, e) =>
            {
                if (!_uiReady) return;
                if (!AppInfo.SetAutoStart(chkAutoStart.Checked))
                {
                    MessageBox.Show("设置开机自启失败（可能没有权限）。", "提示",
                        MessageBoxButtons.OK, MessageBoxIcon.Warning);
                    chkAutoStart.Checked = AppInfo.IsAutoStartEnabled();
                }
                else
                {
                    Log(chkAutoStart.Checked ? "已设置为开机自动启动。" : "已取消开机自动启动。", OkColor);
                }
            });
            chkAutoStart.Margin = new Padding(0, 0, 14, 0);
            footLeft.Controls.Add(chkAutoStart);

            chkStartTray = FlatChk("启动后收进托盘", false, (s, e) =>
            {
                if (!_uiReady) return;
                _startTray = chkStartTray.Checked;
            });
            footLeft.Controls.Add(chkStartTray);

            var footRight = new FlowLayoutPanel
            {
                Dock = DockStyle.Right, AutoSize = true, WrapContents = false,
                FlowDirection = FlowDirection.RightToLeft, BackColor = CardColor,
                Padding = new Padding(0, 12, 16, 0)
            };
            btnStop = FlatBtn("停止", 90);
            btnStop.Enabled = false;
            btnStop.Click += (s, e) => StopFrpc(true);
            btnStart = FlatBtn("启动穿透", 100, true);
            btnStart.Click += (s, e) => StartFrpc(false);
            var btnSave = FlatBtn("保存配置", 100);
            btnSave.Click += (s, e) =>
            {
                if (SaveConfig(true)) Log("配置已保存：" + _cfgPath, OkColor);
            };
            footRight.Controls.Add(btnStop);
            footRight.Controls.Add(btnStart);
            footRight.Controls.Add(btnSave);
            footer.Controls.Add(footRight);
            footer.Controls.Add(footLeft);

            Controls.Add(main);
            Controls.Add(logPanel);
            Controls.Add(footer);
            Controls.Add(header);

            _runner.LineReceived += line => SafeInvoke(() => OnFrpcLine(line));
            _runner.Exited += code => SafeInvoke(() => OnFrpcExit(code));

            FormClosing += OnFormClosing;
            Load += (s, e) =>
            {
                try { if (DeviceDpi > 0) _sc = DeviceDpi / 96f; } catch { }
                ClampToScreen();
                LayoutCard();
            };
            ResumeLayout(false);
            SetupTray();

            // 启动初始化放到消息循环之后（窗口隐藏时 Shown 不会触发）
            var initTimer = new Timer { Interval = 150 };
            initTimer.Tick += (s2, e2) =>
            {
                initTimer.Stop();
                initTimer.Dispose();
                _uiReady = true;
                EnsureFrpc();
                if (_autoConnect && _frpc != null)
                {
                    var t = new Timer { Interval = 300 };
                    t.Tick += (s3, e3) => { t.Stop(); t.Dispose(); StartFrpc(true); };
                    t.Start();
                }
            };
            initTimer.Start();
        }

        void BuildCard()
        {
            lblCardTitle = new Label
            {
                Text = "服务器设置", Font = UiFontBold, ForeColor = FgColor,
                AutoSize = false, Height = 22, TextAlign = ContentAlignment.MiddleLeft
            };
            txtAddr = FlatTxt();
            txtPort = FlatTxt();
            txtToken = FlatTxt(true);
            txtWebPort = FlatTxt();
            txtWebUser = FlatTxt();
            txtWebPass = FlatTxt(true);

            lAddr = FieldLabel("服务器地址");
            lPort = FieldLabel("服务器端口");
            lToken = FieldLabel("访问口令 token");
            lWebPort = FieldLabel("端口");
            lWebUser = FieldLabel("用户");
            lWebPass = FieldLabel("密码");

            chkWeb = FlatChk("启用本地管理面板", true, (s, e) => UpdateWebEnabled());
            chkWeb.AutoSize = false;
            chkWeb.TextAlign = ContentAlignment.MiddleLeft;

            lblHintCard = new Label
            {
                Text = "• 地址 / 端口 / token 需与服务端 frps 一致\r\n• 远程端口要在服务端 allowPorts 范围内\r\n• token 和面板密码只能输入，不显示也不能复制",
                AutoSize = false,
                Font = UiFontSm,
                ForeColor = SubColor
            };

            _card.Controls.Add(lblCardTitle);
            _card.Controls.Add(lAddr);
            _card.Controls.Add(txtAddr);
            _card.Controls.Add(lPort);
            _card.Controls.Add(txtPort);
            _card.Controls.Add(lToken);
            _card.Controls.Add(txtToken);
            _card.Controls.Add(chkWeb);
            _card.Controls.Add(lWebPort);
            _card.Controls.Add(txtWebPort);
            _card.Controls.Add(lWebUser);
            _card.Controls.Add(txtWebUser);
            _card.Controls.Add(lWebPass);
            _card.Controls.Add(txtWebPass);
            _card.Controls.Add(lblHintCard);

            // 改服务器配置（地址）时，右侧「公网访问地址」列和底部访问提示实时跟着变
            txtAddr.TextChanged += (s, e) => { if (lv != null) RefreshList(); };

            _card.Resize += (s, e) => LayoutCard();
            LayoutCard();
        }

        void LayoutCard()
        {
            if (_card == null || lblCardTitle == null) return;
            int pad = S(16);
            int w = _card.ClientSize.Width - pad * 2;
            if (w <= S(120)) return;
            int x = pad, y = S(14);

            lblCardTitle.SetBounds(x, y, w, S(22)); y += S(30);

            lAddr.SetBounds(x, y, w, S(16)); y += S(18);
            txtAddr.SetBounds(x, y, w, S(24)); y += S(38);

            int wPort = S(86);
            lPort.SetBounds(x, y, wPort, S(16));
            lToken.SetBounds(x + wPort + S(10), y, w - wPort - S(10), S(16));
            y += S(18);
            txtPort.SetBounds(x, y, wPort, S(24));
            txtToken.SetBounds(x + wPort + S(10), y, w - wPort - S(10), S(24));
            y += S(30);

            chkWeb.SetBounds(x, y, w, S(22)); y += S(30);

            int gap = S(10);
            int w1 = S(64);
            int w2 = Math.Max(S(56), (w - w1 - gap * 2) / 2);
            int x2 = x + w1 + gap;
            int x3 = x2 + w2 + gap;
            int w3 = Math.Max(S(56), w - w1 - gap * 2 - w2);
            lWebPort.SetBounds(x, y, w1, S(16));
            lWebUser.SetBounds(x2, y, w2, S(16));
            lWebPass.SetBounds(x3, y, w3, S(16));
            y += S(18);
            txtWebPort.SetBounds(x, y, w1, S(24));
            txtWebUser.SetBounds(x2, y, w2, S(24));
            txtWebPass.SetBounds(x3, y, w3, S(24));

            lblHintCard.SetBounds(x, y + S(24) + S(12), w, S(56));
            UpdateWebEnabled();
        }

        /// <summary>把窗口限制在屏幕工作区内，小屏 / 高缩放都不会超出边界。</summary>
        void ClampToScreen()
        {
            try
            {
                var wa = Screen.FromControl(this).WorkingArea;
                int maxW = (int)(wa.Width * 0.95);
                int maxH = (int)(wa.Height * 0.95);
                int w = Math.Min(Width, maxW);
                int h = Math.Min(Height, maxH);
                if (w != Width || h != Height) Size = new Size(w, h);
                MinimumSize = new Size(Math.Min(S(820), w), Math.Min(S(620), h));
                if (Left < wa.Left || Top < wa.Top || Left + Width > wa.Right || Top + Height > wa.Bottom)
                {
                    Left = Math.Max(wa.Left, Math.Min(Left, wa.Right - Width));
                    Top = Math.Max(wa.Top, Math.Min(Top, wa.Bottom - Height));
                }
            }
            catch { }
        }

        void UpdateWebEnabled()
        {
            var on = chkWeb.Checked;
            txtWebPort.Enabled = on;
            txtWebUser.Enabled = on;
            txtWebPass.Enabled = on;
        }

        void BuildProxyArea(Panel host)
        {
            var top = new Panel { Dock = DockStyle.Top, Height = 38, BackColor = BgColor };
            var lbl = new Label
            {
                Text = "端口映射", Font = UiFontBold, ForeColor = FgColor,
                AutoSize = true, Location = new Point(0, 10)
            };
            var btnBox = new FlowLayoutPanel
            {
                Dock = DockStyle.Right, AutoSize = true, WrapContents = false,
                FlowDirection = FlowDirection.RightToLeft, BackColor = BgColor,
                Padding = new Padding(0, 3, 0, 0)
            };
            var btnDel = FlatBtn("删除", 72, false, true);
            var btnEdit = FlatBtn("编辑", 72);
            var btnAdd = FlatBtn("新增", 72, true);
            btnAdd.Click += (s, e) => AddProxy();
            btnEdit.Click += (s, e) => EditProxy();
            btnDel.Click += (s, e) => DelProxy();
            btnBox.Controls.Add(btnDel);
            btnBox.Controls.Add(btnEdit);
            btnBox.Controls.Add(btnAdd);
            top.Controls.Add(btnBox);
            top.Controls.Add(lbl);

            lv = new ListView
            {
                Dock = DockStyle.Fill,
                View = View.Details,
                FullRowSelect = true,
                HideSelection = false,
                GridLines = false,
                MultiSelect = false,
                BorderStyle = BorderStyle.FixedSingle,
                Font = UiFont,
                BackColor = Color.White,
                ForeColor = FgColor
            };
            lv.Columns.Add("名称", 104);
            lv.Columns.Add("类型", 54);
            lv.Columns.Add("本地地址", 102);
            lv.Columns.Add("本地端口", 74);
            lv.Columns.Add("远程端口", 74);
            lv.Columns.Add("公网访问地址", 160);
            lv.DoubleClick += (s, e) => OnListDoubleClick();
            lv.MouseUp += OnListMouseUp;
            lv.KeyDown += (s, e) =>
            {
                if (e.Control && e.KeyCode == Keys.C) { CopyRemote(); e.Handled = true; }
            };
            lv.Resize += (s, e) => FitLastColumn();

            var hintBar = new Panel { Dock = DockStyle.Bottom, Height = 34, BackColor = BgColor };
            lblHint = new Label
            {
                Text = "", AutoSize = false, Dock = DockStyle.Fill,
                Font = UiFontSm, ForeColor = SubColor,
                TextAlign = ContentAlignment.MiddleLeft
            };
            var btnCopy = FlatBtn("复制地址", 88);
            btnCopy.Dock = DockStyle.Right;
            btnCopy.Height = 28;
            btnCopy.Margin = new Padding(0);
            btnCopy.Click += (s, e) => CopyRemote();
            hintBar.Controls.Add(lblHint);
            hintBar.Controls.Add(btnCopy);

            host.Controls.Add(lv);
            host.Controls.Add(top);
            host.Controls.Add(hintBar);
        }

        // ================= 配置读写 =================
        void LoadConfig()
        {
            var cfg = FrpConfig.Load(_cfgPath);
            foreach (var p in cfg.Proxies) _proxies.Add(p);
            txtAddr.Text = cfg.ServerAddr;
            txtPort.Text = cfg.ServerPort.ToString();
            txtToken.Text = cfg.Token;
            chkWeb.Checked = cfg.WebEnabled;
            txtWebPort.Text = (cfg.WebPort > 0 ? cfg.WebPort : 7500).ToString();
            txtWebUser.Text = string.IsNullOrEmpty(cfg.WebUser) ? "admin" : cfg.WebUser;
            txtWebPass.Text = cfg.WebPassword;
            UpdateWebEnabled();
        }

        /// <summary>把用户顺手粘进来的 http:// 、结尾斜杠之类清掉，只留主机名/IP。</summary>
        static string CleanHost(string raw)
        {
            var s = (raw ?? "").Trim();
            if (s.StartsWith("http://", StringComparison.OrdinalIgnoreCase)) s = s.Substring(7);
            else if (s.StartsWith("https://", StringComparison.OrdinalIgnoreCase)) s = s.Substring(8);
            s = s.Trim();
            while (s.EndsWith("/")) s = s.Substring(0, s.Length - 1);
            return s.Trim();
        }

        FrpConfig Collect()
        {
            var cfg = new FrpConfig
            {
                ServerAddr = CleanHost(txtAddr.Text),
                ServerPort = ToInt(txtPort.Text),
                Token = txtToken.Text.Trim(),
                WebEnabled = chkWeb.Checked,
                WebPort = ToInt(txtWebPort.Text),
                WebUser = string.IsNullOrEmpty(txtWebUser.Text.Trim()) ? "admin" : txtWebUser.Text.Trim(),
                WebPassword = txtWebPass.Text
            };
            foreach (var p in _proxies) cfg.Proxies.Add(p.Clone());
            return cfg;
        }

        static int ToInt(string s)
        {
            int v;
            return int.TryParse((s ?? "").Trim(), out v) ? v : 0;
        }

        bool SaveConfig(bool interactive)
        {
            var cfg = Collect();
            var errs = cfg.Validate();
            if (errs.Count > 0)
            {
                if (interactive)
                    MessageBox.Show(string.Join("\r\n", errs.ToArray()), "配置有问题",
                        MessageBoxButtons.OK, MessageBoxIcon.Warning);
                return false;
            }
            try
            {
                cfg.Save(_cfgPath);
                RefreshList();
                return true;
            }
            catch (Exception ex)
            {
                if (interactive)
                    MessageBox.Show("保存失败：" + ex.Message, "错误",
                        MessageBoxButtons.OK, MessageBoxIcon.Error);
                return false;
            }
        }

        // ================= 列表 =================
        void RefreshList()
        {
            lv.BeginUpdate();
            lv.Items.Clear();
            var addr = CleanHost(txtAddr.Text);
            if (addr.Length == 0) addr = "服务器地址";
            foreach (var p in _proxies)
            {
                var it = new ListViewItem(string.IsNullOrEmpty(p.Name) ? "(未命名)" : p.Name);
                it.SubItems.Add(p.Type);
                it.SubItems.Add(p.LocalIp);
                it.SubItems.Add(p.LocalPort.ToString());
                it.SubItems.Add(p.RemotePort.ToString());
                it.SubItems.Add(addr + ":" + p.RemotePort);
                lv.Items.Add(it);
            }
            lv.EndUpdate();
            FitLastColumn();
            if (_proxies.Count > 0)
                lblHint.Text = "访问方式 " + addr + ":" + _proxies[0].RemotePort +
                               "　·　双击「公网访问地址」列 / 右键 / Ctrl+C 复制";
            else
                lblHint.Text = "还没有映射，点右上「新增」添加一条，例如本地 3389 → 远程 13389";
            lblHint.ForeColor = SubColor;
        }

        void FitLastColumn()
        {
            if (lv.Columns.Count == 0) return;
            int used = 0;
            for (int i = 0; i < lv.Columns.Count - 1; i++) used += lv.Columns[i].Width;
            int last = lv.ClientSize.Width - used - 4;
            lv.Columns[lv.Columns.Count - 1].Width = Math.Max(120, last);
        }

        int SelectedIndex()
        {
            return lv.SelectedIndices.Count > 0 ? lv.SelectedIndices[0] : -1;
        }

        void AddProxy()
        {
            int suggest = 8000;
            // 新映射默认 tcp，只避开已被 tcp 映射占用的远程端口（udp 同端口号不冲突）
            while (_proxies.Exists(x => x.RemotePort == suggest && FrpConfig.NormalizeType(x.Type) == "tcp")) suggest++;
            using (var dlg = new ProxyDialog(null, suggest))
            {
                if (dlg.ShowDialog(this) == DialogResult.OK && dlg.Result != null)
                {
                    _proxies.Add(dlg.Result);
                    RefreshList();
                }
            }
        }

        void EditProxy()
        {
            int i = SelectedIndex();
            if (i < 0) { MessageBox.Show("请先在列表里选中一条映射", "提示"); return; }
            using (var dlg = new ProxyDialog(_proxies[i]))
            {
                if (dlg.ShowDialog(this) == DialogResult.OK && dlg.Result != null)
                {
                    _proxies[i] = dlg.Result;
                    RefreshList();
                }
            }
        }

        void DelProxy()
        {
            int i = SelectedIndex();
            if (i < 0) { MessageBox.Show("请先在列表里选中一条映射", "提示"); return; }
            if (MessageBox.Show("删除映射「" + _proxies[i].Name + "」？", "确认",
                    MessageBoxButtons.YesNo, MessageBoxIcon.Question) == DialogResult.Yes)
            {
                _proxies.RemoveAt(i);
                RefreshList();
            }
        }

        void OnListDoubleClick()
        {
            var pt = lv.PointToClient(Cursor.Position);
            var hit = lv.HitTest(pt);
            if (hit.Item == null) return;
            if (hit.SubItem != null && hit.Item.SubItems.IndexOf(hit.SubItem) == 5) CopyRemote();
            else EditProxy();
        }

        void OnListMouseUp(object sender, MouseEventArgs e)
        {
            if (e.Button != MouseButtons.Right) return;
            var hit = lv.HitTest(e.Location);
            if (hit.Item == null) return;
            hit.Item.Selected = true;
            var menu = new ContextMenuStrip();
            menu.Items.Add("复制公网地址", null, (s, a) => CopyRemote());
            menu.Items.Add(new ToolStripSeparator());
            menu.Items.Add("编辑这条映射", null, (s, a) => EditProxy());
            menu.Items.Add("删除这条映射", null, (s, a) => DelProxy());
            menu.Show(lv, e.Location);
        }

        void CopyRemote()
        {
            int i = SelectedIndex();
            if (i < 0) { MessageBox.Show("请先在列表里选中一条映射", "提示"); return; }
            var addr = CleanHost(txtAddr.Text) + ":" + _proxies[i].RemotePort;
            try { Clipboard.SetText(addr); }
            catch (Exception ex)
            {
                MessageBox.Show("复制失败：" + ex.Message, "提示", MessageBoxButtons.OK, MessageBoxIcon.Warning);
                return;
            }
            Log("已复制到剪贴板：" + addr, OkColor);
            FlashHint("✔ 已复制：" + addr);
        }

        void FlashHint(string text)
        {
            if (_hintTimer != null) { _hintTimer.Stop(); _hintTimer.Dispose(); }
            lblHint.Text = text;
            lblHint.ForeColor = OkColor;
            _hintTimer = new Timer { Interval = 2000 };
            _hintTimer.Tick += (s, e) =>
            {
                _hintTimer.Stop();
                _hintTimer.Dispose();
                _hintTimer = null;
                RefreshList();
            };
            _hintTimer.Start();
        }

        // ================= 启停 =================
        void SetStatus(string kind, string text)
        {
            Color c = SubColor;
            switch (kind)
            {
                case "running": c = OkColor; break;
                case "starting": c = WarnColor; break;
                case "error": c = ErrColor; break;
            }
            lblStatus.Text = text;
            lblStatus.ForeColor = c;
            lblLamp.ForeColor = c;
            UpdateTrayText(text);
            if (kind == "running" || kind == "starting")
            {
                btnStart.Enabled = false;
                btnStop.Enabled = true;
            }
            else
            {
                btnStart.Enabled = true;
                btnStop.Enabled = false;
            }
        }

        void StartFrpc(bool silent)
        {
            if (_runner.Running)
            {
                if (!silent) MessageBox.Show("frpc 已经在运行了", "提示");
                return;
            }
            if (_frpc == null)
            {
                Log("找不到 frpc.exe，无法启动。", ErrColor);
                if (!silent) MessageBox.Show("找不到 frpc.exe。", "缺少文件");
                return;
            }

            var cfg = Collect();
            var errs = cfg.Validate();
            if (errs.Count > 0)
            {
                SetStatus("idle", "未启动");
                if (silent) Log("自动连接已跳过，配置不完整：" + string.Join("；", errs.ToArray()), WarnColor);
                else MessageBox.Show(string.Join("\r\n", errs.ToArray()), "配置有问题",
                        MessageBoxButtons.OK, MessageBoxIcon.Warning);
                return;
            }

            // 启动前自检（TCP / UDP 分开查，同端口号互不影响）
            var tcpListen = Net.ListeningPorts("tcp");
            var udpListen = Net.ListeningPorts("udp");
            if (tcpListen != null)
            {
                if (cfg.WebEnabled && cfg.WebPort > 0 && tcpListen.Contains(cfg.WebPort))
                    Log("警告：本地管理面板端口 " + cfg.WebPort +
                        " 已被其他程序占用，frpc 会启动失败；请改端口或取消勾选「启用本地管理面板」", WarnColor);
            }
            foreach (var p in cfg.Proxies)
            {
                // 目标是局域网里的其它设备（如 PLC）时，本机端口检测没有意义
                var ip = (p.LocalIp ?? "").Trim();
                bool onThisMachine = ip.Length == 0 || ip == "127.0.0.1" ||
                                     ip.Equals("localhost", StringComparison.OrdinalIgnoreCase);
                if (!onThisMachine) continue;
                bool isUdp = FrpConfig.NormalizeType(p.Type) == "udp";
                var listening = isUdp ? udpListen : tcpListen;
                if (listening == null) continue;
                if (!listening.Contains(p.LocalPort))
                    Log("提示：本地端口 " + p.LocalPort + " 当前没有" + (isUdp ? " UDP " : " TCP ") +
                        "程序在监听，「" + p.Name + "」映射后访问会连不上", WarnColor);
            }

            try { cfg.Save(_cfgPath); }
            catch (Exception ex)
            {
                Log("保存配置失败：" + ex.Message, ErrColor);
                if (!silent) MessageBox.Show("保存配置失败：" + ex.Message, "错误");
                return;
            }

            Log("启 动：" + _frpc, SubColor);
            _stopping = false;
            if (!_runner.Start(_frpc, _cfgPath, _cfgDir))
            {
                SetStatus("error", "已断开");
                if (!silent) MessageBox.Show("启动失败，详见日志。", "错误");
                return;
            }
            SetStatus("starting", "连接中…");
        }

        void StopFrpc(bool manual)
        {
            if (!_runner.Running)
            {
                SetStatus("idle", "未启动");
                return;
            }
            if (manual) Log("正在停止 frpc ...", WarnColor);
            _stopping = true;
            _runner.Stop();
            SetStatus("idle", "未启动");
        }

        void OnFrpcLine(string line)
        {
            var low = line.ToLowerInvariant();
            Color? c = null;
            if (low.Contains("success")) c = OkColor;
            else if (low.Contains("error") || low.Contains("failed") || low.Contains("warn")) c = ErrColor;
            LogRaw(line, c);

            if (low.Contains("bind:") || low.Contains("only one usage"))
                LogRaw("  → 本地管理面板端口被占用，请改左侧「端口」或取消勾选「启用本地管理面板」", WarnColor);
            else if (low.Contains("already used") || low.Contains("port unavailable"))
                LogRaw("  → 该远程端口已被服务器上其他服务占用（或不可用），请换一个远程端口再试", ErrColor);
            else if (low.Contains("not allowed") && low.Contains("port"))
                LogRaw("  → 该端口不在服务端 allowPorts 白名单内，需先在服务器 frps.toml 里放行", ErrColor);

            if (low.Contains("start proxy success") || low.Contains("proxy added"))
                SetStatus("running", "穿透中");
            else if (low.Contains("login to server success"))
                SetStatus("starting", "已登录，下发规则…");
            else if (low.Contains("login to server failed") || low.Contains("connect to server error"))
                SetStatus("error", "连接失败");
        }

        void OnFrpcExit(int code)
        {
            if (_stopping)
            {
                _stopping = false;
                SetStatus("idle", "未启动");
                return;
            }
            if (code != 0) Log("frpc 已退出（代码 " + code + "）", WarnColor);
            SetStatus(code == 0 ? "idle" : "error", code == 0 ? "未启动" : "已断开");
        }

        void OpenPanel()
        {
            int port = ToInt(txtWebPort.Text);
            if (!chkWeb.Checked || port <= 0)
            {
                MessageBox.Show("本地管理面板未启用（在左侧勾选并设置端口）", "提示");
                return;
            }
            try { Process.Start("http://127.0.0.1:" + port + "/"); }
            catch (Exception ex) { MessageBox.Show(ex.Message, "打不开浏览器"); }
        }

        // ================= 日志 =================
        void SafeInvoke(Action a)
        {
            if (IsDisposed) return;
            if (InvokeRequired)
            {
                try { BeginInvoke(a); } catch { }
            }
            else a();
        }

        void Log(string msg, Color? color = null)
        {
            AppendLine("[" + DateTime.Now.ToString("HH:mm:ss") + "] " + msg, color ?? LogFg, true);
        }

        void LogRaw(string msg, Color? color = null)
        {
            AppendLine(msg, color ?? LogFg, false);
        }

        void AppendLine(string text, Color color, bool withStamp)
        {
            if (rtb.IsDisposed) return;
            if (rtb.TextLength > 400000) rtb.Clear();
            rtb.SelectionStart = rtb.TextLength;
            rtb.SelectionLength = 0;
            if (withStamp)
            {
                int cut = text.IndexOf(']');
                if (cut > 0)
                {
                    rtb.SelectionColor = Color.FromArgb(139, 147, 161);
                    rtb.AppendText(text.Substring(0, cut + 1) + " ");
                    rtb.SelectionColor = color;
                    rtb.AppendText(text.Substring(cut + 1) + "\n");
                }
                else
                {
                    rtb.SelectionColor = color;
                    rtb.AppendText(text + "\n");
                }
            }
            else
            {
                rtb.SelectionColor = color;
                rtb.AppendText(text + "\n");
            }
            rtb.SelectionColor = LogFg;
            if (chkScroll.Checked)
            {
                rtb.SelectionStart = rtb.TextLength;
                rtb.ScrollToCaret();
            }
        }

        // ================= UI 状态 =================
        void LoadUi()
        {
            try
            {
                if (!File.Exists(_uiPath)) return;
                foreach (var line in File.ReadAllLines(_uiPath))
                {
                    var kv = line.Split('=');
                    if (kv.Length != 2) continue;
                    var k = kv[0].Trim();
                    var v = kv[1].Trim();
                    if (k == "auto_connect") _autoConnect = v == "1";
                    else if (k == "start_tray") { _startTray = v == "1"; chkStartTray.Checked = _startTray; }
                    else if (k == "w") Width = Math.Max(840, ToInt(v));
                    else if (k == "h") Height = Math.Max(660, ToInt(v));
                    else if (k == "x") Left = ToInt(v);
                    else if (k == "y") Top = ToInt(v);
                }
                chkAuto.Checked = _autoConnect;
                WindowState = FormWindowState.Normal;
            }
            catch { }
        }

        void SaveUi()
        {
            try
            {
                var b = WindowState == FormWindowState.Normal ? Bounds : RestoreBounds;
                var sb = new StringBuilder();
                sb.AppendLine("auto_connect=" + (chkAuto.Checked ? "1" : "0"));
                sb.AppendLine("start_tray=" + (chkStartTray.Checked ? "1" : "0"));
                sb.AppendLine("w=" + b.Width);
                sb.AppendLine("h=" + b.Height);
                sb.AppendLine("x=" + b.Left);
                sb.AppendLine("y=" + b.Top);
                File.WriteAllText(_uiPath, sb.ToString(), new UTF8Encoding(false));
            }
            catch { }
        }

        void OnFormClosing(object sender, FormClosingEventArgs e)
        {
            // 点 X 默认只是收进托盘，穿透继续跑；真正退出走托盘菜单（或系统关机，见 SessionEnding）
            if (!_reallyExit)
            {
                e.Cancel = true;
                HideToTray();
                return;
            }

            if (_runner.Running)
            {
                if (MessageBox.Show("frpc 正在运行，退出将断开穿透。确定退出？", "退出",
                        MessageBoxButtons.YesNo, MessageBoxIcon.Question) != DialogResult.Yes)
                {
                    e.Cancel = true;
                    return;
                }
                StopFrpc(false);
            }
            SaveUi();
            if (_tray != null)
            {
                _tray.Visible = false;
                _tray.Dispose();
                _tray = null;
            }
        }

        // ================= 托盘 =================
        void SetupTray()
        {
            var menu = new ContextMenuStrip();
            menu.Items.Add("显示主界面", null, (s, e) => RestoreFromTray());
            menu.Items.Add(new ToolStripSeparator());
            menu.Items.Add("启动穿透", null, (s, e) => StartFrpc(false));
            menu.Items.Add("停止穿透", null, (s, e) => StopFrpc(true));
            menu.Items.Add(new ToolStripSeparator());
            menu.Items.Add("退出", null, (s, e) =>
            {
                _reallyExit = true;
                Close();
            });

            _tray = new NotifyIcon
            {
                Icon = Icon ?? SystemIcons.Application,
                Visible = true,
                Text = AppInfo.Name,
                ContextMenuStrip = menu
            };
            _tray.DoubleClick += (s, e) => RestoreFromTray();
            UpdateTrayText(lblStatus.Text);

            // 系统关机 / 注销时不要拦，正常退出
            try
            {
                Microsoft.Win32.SystemEvents.SessionEnding += (s, e) => { _reallyExit = true; };
            }
            catch { }
        }

        void HideToTray(bool showTip = true)
        {
            SaveUi();
            ShowInTaskbar = false;
            Hide();
            if (showTip && !_trayTipShown)
            {
                _trayTipShown = true;
                try
                {
                    _tray.ShowBalloonTip(3000, AppInfo.Name,
                        "已收进托盘，穿透继续运行。\r\n双击托盘图标可打开，右键菜单可退出。",
                        ToolTipIcon.Info);
                }
                catch { }
            }
        }

        void RestoreFromTray()
        {
            ShowInTaskbar = true;
            Show();
            if (WindowState == FormWindowState.Minimized) WindowState = FormWindowState.Normal;
            Activate();
            BringToFront();
        }

        void UpdateTrayText(string status)
        {
            if (_tray == null) return;
            var t = AppInfo.Name + " · " + status;
            if (t.Length > 63) t = t.Substring(0, 63);
            try { _tray.Text = t; } catch { }
        }
    }

    /// <summary>
    /// 口令 / 密码输入框：始终显示为圆点，只能输入（含粘贴、退格），不能查看、不能复制或剪切，
    /// 右键菜单也不提供复制入口。
    /// </summary>
    public sealed class SecretBox : TextBox
    {
        const int WM_CUT = 0x0300;
        const int WM_COPY = 0x0301;

        public SecretBox()
        {
            UseSystemPasswordChar = true;
            ContextMenuStrip = new ContextMenuStrip();
        }

        protected override void WndProc(ref Message m)
        {
            // 屏蔽 WM_COPY / WM_CUT：Ctrl+C、Ctrl+X、右键复制都会走这两条消息
            if (m.Msg == WM_COPY || m.Msg == WM_CUT)
            {
                m.Result = IntPtr.Zero;
                return;
            }
            base.WndProc(ref m);
        }
    }

    /// <summary>新增 / 编辑映射的对话框。</summary>
    public class ProxyDialog : Form
    {
        public ProxyItem Result;

        TextBox tName, tIp, tLPort, tRPort;
        ComboBox cType;

        public ProxyDialog(ProxyItem src, int suggestRemotePort = 0)
        {
            bool editing = src != null;
            var d = src ?? new ProxyItem
            {
                Name = "", Type = "tcp", LocalIp = "127.0.0.1",
                RemotePort = suggestRemotePort > 0 ? suggestRemotePort : 8000
            };

            Text = editing ? "编辑映射" : "新增映射";
            FormBorderStyle = FormBorderStyle.FixedDialog;
            StartPosition = FormStartPosition.CenterParent;
            MaximizeBox = false;
            MinimizeBox = false;
            ShowInTaskbar = false;
            AutoScaleMode = AutoScaleMode.Dpi;
            AutoScaleDimensions = new SizeF(96F, 96F);
            float sc = 1f;
            try { using (var g = CreateGraphics()) sc = g.DpiX / 96f; } catch { sc = 1f; }
            ClientSize = new Size((int)Math.Round(430 * sc), (int)Math.Round(340 * sc));
            BackColor = Color.White;
            Font = new Font("Microsoft YaHei UI", 9F);
            try { Icon = Icon.ExtractAssociatedIcon(Application.ExecutablePath); } catch { }

            var big = new Font("Microsoft YaHei UI", 9F, FontStyle.Bold);
            var sm = new Font("Microsoft YaHei UI", 8.25F);

            int x = 20, w = 240, y = 16;

            Action<string, string> hint = (t, h) =>
            {
                var l = new Label { Text = t, AutoSize = true, ForeColor = Color.FromArgb(107, 114, 128), Font = sm };
                l.Location = new Point(x + w + 14, y + 4);
                Controls.Add(l);
                var r = new Label { Text = h, AutoSize = true, ForeColor = Color.FromArgb(150, 156, 166), Font = sm };
                r.Location = new Point(x + w + 14, y + 24);
                Controls.Add(r);
            };

            Label L(string t)
            {
                var l = new Label { Text = t, AutoSize = true, ForeColor = Color.FromArgb(107, 114, 128), Font = sm };
                l.Location = new Point(x, y);
                Controls.Add(l);
                y += 18;
                return l;
            }

            L("名称");
            tName = NewTxt(d.Name, x, y, w);
            hint("", "用于区分不同映射，如 web-tcp");
            y += 32;

            L("类型");
            cType = new ComboBox
            {
                Location = new Point(x, y), Width = w, DropDownStyle = ComboBoxStyle.DropDownList,
                Font = Font
            };
            cType.Items.AddRange(new object[] { "tcp", "udp" });
            cType.SelectedItem = (d.Type == "udp") ? "udp" : "tcp";
            Controls.Add(cType);
            hint("", "内网穿透一般用 tcp");
            y += 32;

            L("本地地址");
            tIp = NewTxt(string.IsNullOrEmpty(d.LocalIp) ? "127.0.0.1" : d.LocalIp, x, y, w);
            hint("", "本机填 127.0.0.1");
            y += 32;

            L("本地端口");
            tLPort = NewTxt(d.LocalPort > 0 ? d.LocalPort.ToString() : "", x, y, w);
            hint("", "要暴露的本机服务端口");
            y += 32;

            L("远程端口");
            tRPort = NewTxt(d.RemotePort > 0 ? d.RemotePort.ToString() : "", x, y, w);
            hint("", "服务器上对外开放的端口，tcp/udp 可共用同一端口号");
            y += 38;

            var btnOk = new Button
            {
                Text = "确定", Width = 96, Height = 32,
                FlatStyle = FlatStyle.Flat, BackColor = Color.FromArgb(31, 111, 235),
                ForeColor = Color.White, Font = Font, Cursor = Cursors.Hand,
                Location = new Point(ClientSize.Width - 236, ClientSize.Height - 52),
                UseVisualStyleBackColor = false
            };
            btnOk.FlatAppearance.BorderSize = 0;
            btnOk.Click += (s, e) => Accept();

            var btnCancel = new Button
            {
                Text = "取消", Width = 96, Height = 32,
                FlatStyle = FlatStyle.Flat, BackColor = Color.White, ForeColor = Color.FromArgb(31, 35, 41),
                Font = Font, Cursor = Cursors.Hand,
                Location = new Point(ClientSize.Width - 124, ClientSize.Height - 52),
                UseVisualStyleBackColor = false
            };
            btnCancel.FlatAppearance.BorderColor = Color.FromArgb(220, 223, 230);
            btnCancel.Click += (s, e) => { DialogResult = DialogResult.Cancel; Close(); };

            Controls.Add(btnOk);
            Controls.Add(btnCancel);
            AcceptButton = btnOk;
            CancelButton = btnCancel;
        }

        TextBox NewTxt(string val, int x, int y, int w)
        {
            var t = new TextBox
            {
                Text = val, Location = new Point(x, y), Width = w,
                Font = Font, BorderStyle = BorderStyle.FixedSingle
            };
            Controls.Add(t);
            return t;
        }

        void Accept()
        {
            var name = tName.Text.Trim();
            int lp, rp;
            if (name.Length == 0)
            {
                MessageBox.Show("请填写名称", "提示", MessageBoxButtons.OK, MessageBoxIcon.Warning);
                return;
            }
            if (!int.TryParse(tLPort.Text.Trim(), out lp) || !int.TryParse(tRPort.Text.Trim(), out rp) ||
                lp <= 0 || lp > 65535 || rp <= 0 || rp > 65535)
            {
                MessageBox.Show("端口需为 1-65535 的数字", "提示", MessageBoxButtons.OK, MessageBoxIcon.Warning);
                return;
            }
            Result = new ProxyItem
            {
                Name = name,
                Type = cType.SelectedItem as string ?? "tcp",
                LocalIp = string.IsNullOrEmpty(tIp.Text.Trim()) ? "127.0.0.1" : tIp.Text.Trim(),
                LocalPort = lp,
                RemotePort = rp
            };
            DialogResult = DialogResult.OK;
            Close();
        }
    }
}
