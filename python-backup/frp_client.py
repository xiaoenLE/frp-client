# -*- coding: utf-8 -*-
"""
FRP 内网穿透 · 客户端管理器（GUI）

功能：
  1. 图形化修改服务器地址 / 端口 / token、本地管理面板、端口映射；
  2. 一键保存配置到 frpc.toml（标准 frpc 0.5x+ TOML 格式，也可手改）；
  3. 一键启动 / 停止 frpc，日志实时显示；
  4. 勾选“启动后自动连接”后，双击本程序即完成穿透。

打包：PyInstaller --onefile --windowed，内嵌 frpc.exe
"""
from __future__ import annotations

import json
import os
import queue
import re
import shutil
import subprocess
import sys
import threading
import tkinter as tk
import tkinter.font as tkfont
from datetime import datetime
from tkinter import ttk, messagebox

try:
    import tomllib  # Python 3.11+
except ImportError:  # pragma: no cover
    tomllib = None

ANSI_RE = re.compile(r"\x1b\[[0-9;?]*[A-Za-z]")

APP_NAME = "FRP 客户端"
APP_VER = "1.0.0"
CFG_NAME = "frpc.toml"
UI_NAME = "frp_client_ui.json"
# 程序与配置的固定安装目录（C 盘），可在运行时改为其它位置
INSTALL_DIR = "C:" + chr(92) + "tools_frp"  # C:\tools_frp

# ---------------- 配色 ----------------
BG = "#f3f4f6"
CARD = "#ffffff"
FG = "#1f2329"
SUB = "#6b7280"
BORDER = "#dcdfe6"
ACCENT = "#1f6feb"
ACCENT_HOVER = "#1a5fcc"
OK = "#0f9d58"
ERR = "#d93025"
WARN = "#e8890c"
LOG_BG = "#1c1f26"
LOG_FG = "#d5d9e0"

DPI_SCALE = 1.0


# ---------------- 路径与配置 ----------------
def base_dir() -> str:
    """程序所在目录（打包后为 exe 所在目录）。"""
    if getattr(sys, "frozen", False):
        return os.path.dirname(os.path.abspath(sys.executable))
    return os.path.dirname(os.path.abspath(__file__))


def resource_dir() -> str:
    return getattr(sys, "_MEIPASS", base_dir())


def _search_dirs() -> list[str]:
    """找 frpc.exe / frpc.toml 的目录顺序：C 盘安装目录 → 本程序目录 → 内嵌资源。"""
    out = []
    for d in (INSTALL_DIR, base_dir(), resource_dir()):
        if d and all(os.path.normcase(d) != os.path.normcase(x) for x in out):
            out.append(d)
    return out


def find_frpc() -> str | None:
    """优先用 C 盘安装目录里的 frpc.exe（方便单独升级 frp），
    其次程序同目录；都没有时把内嵌的释放到安装目录，避免占用临时解压目录。"""
    for d in (INSTALL_DIR, base_dir()):
        p = os.path.join(d, "frpc.exe")
        if os.path.isfile(p):
            return p
    bundled = os.path.join(resource_dir(), "frpc.exe")
    if os.path.isfile(bundled):
        for d in (INSTALL_DIR, base_dir()):
            try:
                os.makedirs(d, exist_ok=True)
                target = os.path.join(d, "frpc.exe")
                shutil.copy2(bundled, target)
                return target
            except Exception:
                continue
        return bundled
    return None


def runtime_dir() -> str:
    """配置目录：C 盘安装目录优先（有配置就用它），其次程序目录，最后回退 %APPDATA%。"""
    for d in (INSTALL_DIR, base_dir()):
        if os.path.isfile(os.path.join(d, CFG_NAME)):
            return d
    try:
        os.makedirs(INSTALL_DIR, exist_ok=True)
        probe = os.path.join(INSTALL_DIR, ".write_test")
        with open(probe, "w", encoding="utf-8") as f:
            f.write("1")
        os.remove(probe)
        return INSTALL_DIR
    except Exception:
        alt = os.path.join(os.environ.get("APPDATA", os.path.expanduser("~")), "FrpClient")
        os.makedirs(alt, exist_ok=True)
        return alt


def default_state() -> dict:
    return {
        "serverAddr": "",
        "serverPort": 7000,
        "token": "",
        "webEnabled": True,
        "webPort": 7500,
        "webUser": "admin",
        "webPassword": "",
        "proxies": [],
    }


def _q(s) -> str:
    """生成 TOML 基本字符串（JSON 转义与 TOML 兼容）。"""
    return json.dumps(str(s), ensure_ascii=False)


def build_toml(st: dict) -> str:
    lines = [
        "# 本文件由 FRP 客户端自动生成，也可手工编辑（注意保存为 UTF-8）",
        "serverAddr = %s" % _q(st["serverAddr"]),
        "serverPort = %d" % int(st["serverPort"]),
        "",
        'auth.method = "token"',
        "auth.token = %s" % _q(st["token"]),
        "",
    ]
    if st.get("webEnabled") and int(st.get("webPort") or 0) > 0:
        lines += [
            "# 本地管理面板：浏览器访问 http://127.0.0.1:%d 查看 frpc 状态" % int(st["webPort"]),
            'webServer.addr = "127.0.0.1"',
            "webServer.port = %d" % int(st["webPort"]),
            "webServer.user = %s" % _q(st["webUser"] or "admin"),
            "webServer.password = %s" % _q(st["webPassword"] or ""),
            "",
        ]
    for p in st["proxies"]:
        lines += [
            "[[proxies]]",
            "name = %s" % _q(p["name"]),
            "type = %s" % _q(p.get("type") or "tcp"),
            'localIP = %s' % _q(p.get("localIP") or "127.0.0.1"),
            "localPort = %d" % int(p["localPort"]),
            "remotePort = %d" % int(p["remotePort"]),
            "",
        ]
    return "\n".join(lines)


def load_state(path: str) -> dict:
    st = default_state()
    if not (os.path.isfile(path) and tomllib):
        return st
    try:
        with open(path, "rb") as f:
            data = tomllib.load(f)
    except Exception:
        return st
    st["serverAddr"] = str(data.get("serverAddr") or "")
    try:
        st["serverPort"] = int(data.get("serverPort") or 7000)
    except Exception:
        st["serverPort"] = 7000
    auth = data.get("auth") or {}
    st["token"] = str(auth.get("token") or "")
    ws = data.get("webServer") or {}
    if ws.get("port"):
        st["webEnabled"] = True
        try:
            st["webPort"] = int(ws.get("port"))
        except Exception:
            st["webPort"] = 7500
        st["webUser"] = str(ws.get("user") or "admin")
        st["webPassword"] = str(ws.get("password") or "")
    else:
        st["webEnabled"] = False
        st["webPort"] = 0
    for p in data.get("proxies") or []:
        try:
            st["proxies"].append({
                "name": str(p.get("name") or ""),
                "type": str(p.get("type") or "tcp"),
                "localIP": str(p.get("localIP") or "127.0.0.1"),
                "localPort": int(p.get("localPort") or 0),
                "remotePort": int(p.get("remotePort") or 0),
            })
        except Exception:
            continue
    return st


def validate(st: dict) -> list[str]:
    errs = []
    if not str(st["serverAddr"]).strip():
        errs.append("服务器地址不能为空")
    if not (0 < int(st["serverPort"]) <= 65535):
        errs.append("服务器端口需在 1-65535 之间")
    if not st["proxies"]:
        errs.append("至少需要一条端口映射")
    names = set()
    rports = {}
    for i, p in enumerate(st["proxies"], 1):
        n = str(p.get("name") or "").strip()
        if not n:
            errs.append("第 %d 条映射缺少名称" % i)
        elif n in names:
            errs.append("映射名称重复：%s" % n)
        names.add(n)
        if not (0 < int(p["localPort"]) <= 65535):
            errs.append("「%s」本地端口无效" % (n or i))
        if not (0 < int(p["remotePort"]) <= 65535):
            errs.append("「%s」远程端口无效" % (n or i))
        else:
            rp = int(p["remotePort"])
            if rp in rports:
                errs.append("远程端口 %d 被「%s」和「%s」重复使用，请换一个端口"
                            % (rp, rports[rp], n or i))
            else:
                rports[rp] = n or i
    if st.get("webEnabled") and int(st.get("webPort") or 0) > 0:
        wp = int(st["webPort"])
        for p in st["proxies"]:
            if int(p["remotePort"]) == wp:
                errs.append("「%s」的远程端口 %d 与本地管理面板端口相同，请换一个"
                            % (p.get("name") or "?", wp))
    return errs


def local_listening_ports() -> set[int] | None:
    """本机处于 LISTENING 的 TCP 端口（用于提示端口是否被占用 / 本地服务是否开着）。"""
    try:
        out = subprocess.run(["netstat", "-ano", "-p", "tcp"], capture_output=True,
                             timeout=6, text=True, encoding="mbcs", errors="ignore").stdout
    except Exception:
        return None
    ports = set()
    for line in out.splitlines():
        if "LISTENING" not in line:
            continue
        parts = line.split()
        if len(parts) >= 2:
            port = parts[1].rsplit(":", 1)[-1]
            if port.isdigit():
                ports.add(int(port))
    return ports


# ---------------- 单实例 ----------------
_MUTEX = None


def ensure_single_instance() -> bool:
    global _MUTEX
    if sys.platform != "win32":
        return True
    try:
        import ctypes
        _MUTEX = ctypes.windll.kernel32.CreateMutexW(None, False, "Local\\FrpClientGuiXiaoen")
        if ctypes.windll.kernel32.GetLastError() == 183:  # ERROR_ALREADY_EXISTS
            ctypes.windll.user32.MessageBoxW(0, "FRP 客户端已经在运行了。", APP_NAME, 0x40)
            return False
    except Exception:
        pass
    return True


# ---------------- 映射编辑弹窗 ----------------
class ProxyDialog(tk.Toplevel):
    def __init__(self, master, data: dict | None = None, title: str = "新增映射"):
        super().__init__(master)
        self.result = None
        self.title(title)
        self.configure(bg=CARD)
        self.resizable(False, False)
        self.transient(master)

        d = data or {"name": "", "type": "tcp", "localIP": "127.0.0.1",
                     "localPort": "", "remotePort": ""}

        body = tk.Frame(self, bg=CARD, padx=int(18 * DPI_SCALE), pady=int(14 * DPI_SCALE))
        body.pack(fill="both", expand=True)

        self.v_name = tk.StringVar(value=str(d["name"]))
        self.v_type = tk.StringVar(value=str(d.get("type") or "tcp"))
        self.v_ip = tk.StringVar(value=str(d.get("localIP") or "127.0.0.1"))
        self.v_lport = tk.StringVar(value=str(d["localPort"]))
        self.v_rport = tk.StringVar(value=str(d["remotePort"]))

        rows = [
            ("名称", ttk.Entry(body, textvariable=self.v_name, width=26), "用于区分不同映射，如 web-tcp"),
            ("类型", ttk.Combobox(body, textvariable=self.v_type, values=("tcp", "udp"),
                                 state="readonly", width=24), "内网穿透一般用 tcp"),
            ("本地地址", ttk.Entry(body, textvariable=self.v_ip, width=26), "本机填 127.0.0.1"),
            ("本地端口", ttk.Entry(body, textvariable=self.v_lport, width=26), "要暴露的本机服务端口"),
            ("远程端口", ttk.Entry(body, textvariable=self.v_rport, width=26), "服务器上对外开放的端口"),
        ]
        for i, (label, widget, hint) in enumerate(rows):
            tk.Label(body, text=label, bg=CARD, fg=FG, font=FONT).grid(
                row=i * 2, column=0, sticky="w", pady=(6, 0))
            widget.grid(row=i * 2 + 1, column=0, sticky="w", pady=(2, 0))
            tk.Label(body, text=hint, bg=CARD, fg=SUB, font=FONT_SM).grid(
                row=i * 2 + 1, column=1, sticky="w", padx=(12, 0), pady=(2, 0))

        btns = tk.Frame(self, bg=CARD, padx=int(18 * DPI_SCALE), pady=int(12 * DPI_SCALE))
        btns.pack(fill="x")
        ttk.Button(btns, text="取消", command=self.destroy).pack(side="right")
        ttk.Button(btns, text="确定", style="Accent.TButton",
                   command=self._ok).pack(side="right", padx=(0, 8))

        self.bind("<Return>", lambda e: self._ok())
        self.bind("<Escape>", lambda e: self.destroy())
        self.update_idletasks()
        self._center(master)
        self.grab_set()
        self.wait_window(self)

    def _center(self, master):
        try:
            x = master.winfo_rootx() + (master.winfo_width() - self.winfo_width()) // 2
            y = master.winfo_rooty() + (master.winfo_height() - self.winfo_height()) // 3
            self.geometry("+%d+%d" % (max(x, 0), max(y, 0)))
        except Exception:
            pass

    def _ok(self):
        name = self.v_name.get().strip()
        try:
            lp = int(self.v_lport.get().strip() or 0)
            rp = int(self.v_rport.get().strip() or 0)
        except ValueError:
            messagebox.showwarning("提示", "端口必须是数字", parent=self)
            return
        if not name:
            messagebox.showwarning("提示", "请填写名称", parent=self)
            return
        if not (0 < lp <= 65535 and 0 < rp <= 65535):
            messagebox.showwarning("提示", "端口需在 1-65535 之间", parent=self)
            return
        ip = self.v_ip.get().strip() or "127.0.0.1"
        self.result = {"name": name, "type": self.v_type.get().strip() or "tcp",
                       "localIP": ip, "localPort": lp, "remotePort": rp}
        self.destroy()


# ---------------- 主窗口 ----------------
class App:
    def __init__(self, root: tk.Tk):
        self.root = root
        self.work_dir = runtime_dir()
        self.cfg_path = os.path.join(self.work_dir, CFG_NAME)
        self.ui_path = os.path.join(self.work_dir, UI_NAME)
        self.proc: subprocess.Popen | None = None
        self.q: queue.Queue = queue.Queue()
        self.state = "idle"  # idle / starting / running
        self._stopping = False
        self._hint_timer = None
        self.frpc = find_frpc()

        st = load_state(self.cfg_path)
        self.proxies = st["proxies"]
        self.web_enabled = tk.BooleanVar(value=bool(st["webEnabled"]))
        self.auto_connect = tk.BooleanVar(value=True)

        self._load_ui()
        self._build_style()
        self._build_widgets()

        self.v_addr.set(st["serverAddr"])
        self.v_sport.set(str(st["serverPort"]))
        self.v_token.set(st["token"])
        self.v_wport.set(str(st["webPort"] or 7500))
        self.v_wuser.set(st["webUser"] or "admin")
        self.v_wpass.set(st["webPassword"])

        self._refresh_tree()
        self._set_status("idle")
        self.root.protocol("WM_DELETE_WINDOW", self.on_close)
        self.root.after(100, self._poll)

        if not self.frpc:
            self.log("未找到 frpc.exe：请把它放在本程序同一目录。", "err")
        if self.web_enabled.get():
            self.on_web_toggle()

        if self.auto_connect.get() and "--shot" not in sys.argv:
            self.root.after(400, lambda: self.start(silent=True))

    # ---------- 样式 ----------
    def _build_style(self):
        style = ttk.Style(self.root)
        style.theme_use("clam")
        style.configure(".", background=BG, foreground=FG, font=FONT)
        style.configure("TFrame", background=BG)
        style.configure("Card.TFrame", background=CARD)
        style.configure("TLabel", background=BG, foreground=FG)
        style.configure("Card.TLabel", background=CARD, foreground=FG)
        style.configure("Sub.TLabel", background=CARD, foreground=SUB, font=FONT_SM)
        style.configure("Head.TLabel", background=CARD, foreground=FG, font=FONT_H1)
        style.configure("TButton", padding=(int(10 * DPI_SCALE), int(5 * DPI_SCALE)), borderwidth=1)
        style.configure("Accent.TButton", background=ACCENT, foreground="#ffffff",
                        borderwidth=0, focusthickness=0, focuscolor=ACCENT)
        style.map("Accent.TButton",
                  background=[("active", ACCENT_HOVER), ("disabled", "#a8c4ee")],
                  foreground=[("disabled", "#f2f6fd")])
        style.configure("Ghost.TButton", background=CARD, foreground=FG)
        style.map("Ghost.TButton", background=[("active", "#eef1f6")])
        style.configure("TLabelframe", background=BG, bordercolor=BORDER, relief="solid")
        style.configure("TLabelframe.Label", background=BG, foreground=FG, font=FONT_BOLD)
        style.configure("TEntry", padding=int(4 * DPI_SCALE), fieldbackground="#ffffff",
                        bordercolor=BORDER, lightcolor=BORDER, darkcolor=BORDER)
        style.configure("TCheckbutton", background=BG, foreground=FG)
        style.map("TCheckbutton", background=[("active", BG)])
        style.configure("Treeview", background="#ffffff", fieldbackground="#ffffff",
                        foreground=FG, rowheight=int(26 * DPI_SCALE), borderwidth=1)
        style.configure("Treeview.Heading", font=FONT_BOLD, background="#f7f8fa",
                        foreground=FG, relief="flat", padding=(int(6 * DPI_SCALE), int(5 * DPI_SCALE)))
        style.map("Treeview", background=[("selected", "#dbe9ff")], foreground=[("selected", FG)])

    # ---------- 布局 ----------
    def _build_widgets(self):
        root = self.root
        root.configure(bg=BG)
        root.title("%s v%s" % (APP_NAME, APP_VER))
        root.grid_rowconfigure(1, weight=3)
        root.grid_rowconfigure(3, weight=2)
        root.grid_columnconfigure(0, weight=1)

        pad = int(12 * DPI_SCALE)

        # 顶部
        header = tk.Frame(root, bg=CARD, padx=int(16 * DPI_SCALE), pady=int(10 * DPI_SCALE))
        header.grid(row=0, column=0, sticky="ew")
        header.grid_columnconfigure(1, weight=1)
        tk.Label(header, text="FRP 内网穿透", bg=CARD, fg=FG, font=FONT_H1).grid(row=0, column=0, sticky="w")
        tk.Label(header, text="修改服务器信息 → 保存 → 启动，即可把本机端口映射到公网",
                 bg=CARD, fg=SUB, font=FONT_SM).grid(row=1, column=0, sticky="w", pady=(2, 0))

        right = tk.Frame(header, bg=CARD)
        right.grid(row=0, column=2, rowspan=2, sticky="e")
        self.lamp = tk.Label(right, text="●", bg=CARD, fg=SUB, font=(FONT[0], int(13 * DPI_SCALE)))
        self.lamp.pack(side="left")
        self.status_lbl = tk.Label(right, text="未启动", bg=CARD, fg=SUB, font=FONT)
        self.status_lbl.pack(side="left", padx=(2, int(12 * DPI_SCALE)))
        ttk.Button(right, text="管理面板", style="Ghost.TButton",
                   command=self.open_panel).pack(side="left")

        # 主体
        body = tk.Frame(root, bg=BG, padx=pad, pady=pad)
        body.grid(row=1, column=0, sticky="nsew")
        body.grid_columnconfigure(1, weight=1)
        body.grid_rowconfigure(0, weight=1)

        # 左：服务器
        card = tk.Frame(body, bg=CARD, padx=int(16 * DPI_SCALE), pady=int(12 * DPI_SCALE),
                        highlightbackground=BORDER, highlightthickness=1)
        card.grid(row=0, column=0, sticky="nsew", padx=(0, pad))
        tk.Label(card, text="服务器设置", bg=CARD, fg=FG, font=FONT_BOLD).grid(
            row=0, column=0, columnspan=3, sticky="w", pady=(0, int(8 * DPI_SCALE)))

        self.v_addr = tk.StringVar()
        self.v_sport = tk.StringVar()
        self.v_token = tk.StringVar()
        self.v_wport = tk.StringVar()
        self.v_wuser = tk.StringVar()
        self.v_wpass = tk.StringVar()

        def field(row, label, var, width=24, show=None):
            tk.Label(card, text=label, bg=CARD, fg=SUB, font=FONT_SM).grid(
                row=row, column=0, columnspan=3, sticky="w", pady=(int(6 * DPI_SCALE), 0))
            e = ttk.Entry(card, textvariable=var, width=width, show=show)
            e.grid(row=row + 1, column=0, columnspan=3, sticky="we", pady=(int(2 * DPI_SCALE), 0))
            return e

        field(1, "服务器地址", self.v_addr, 28)
        r = 3
        tk.Label(card, text="服务器端口", bg=CARD, fg=SUB, font=FONT_SM).grid(
            row=r, column=0, sticky="w", pady=(int(6 * DPI_SCALE), 0))
        tk.Label(card, text="访问口令 token", bg=CARD, fg=SUB, font=FONT_SM).grid(
            row=r, column=1, columnspan=2, sticky="w", pady=(int(6 * DPI_SCALE), 0))
        ttk.Entry(card, textvariable=self.v_sport, width=8).grid(row=r + 1, column=0, sticky="w",
                                                                pady=(int(2 * DPI_SCALE), 0))
        self.e_token = ttk.Entry(card, textvariable=self.v_token, width=14, show="\u2022")
        self.e_token.grid(row=r + 1, column=1, columnspan=2, sticky="we",
                          padx=(int(8 * DPI_SCALE), 0), pady=(int(2 * DPI_SCALE), 0))
        # 口令显示开关（token 与面板密码同时控制）
        self.show_secret = tk.BooleanVar(value=False)
        tk.Checkbutton(card, text="显示口令", variable=self.show_secret, command=self.on_show_toggle,
                       bg=CARD, activebackground=CARD, fg=SUB, selectcolor="#ffffff",
                       font=FONT_SM, bd=0, highlightthickness=0, anchor="w",
                       cursor="hand2").grid(row=5, column=0, columnspan=3, sticky="w",
                                            pady=(int(4 * DPI_SCALE), 0))
        # 管理面板
        chk = tk.Checkbutton(card, text="启用本地管理面板", variable=self.web_enabled,
                             command=self.on_web_toggle, bg=CARD, activebackground=CARD,
                             fg=FG, selectcolor="#ffffff", font=FONT, bd=0,
                             highlightthickness=0, anchor="w", cursor="hand2")
        chk.grid(row=6, column=0, columnspan=3, sticky="w", pady=(int(12 * DPI_SCALE), 0))
        self.web_box = tk.Frame(card, bg=CARD)
        self.web_box.grid(row=7, column=0, columnspan=3, sticky="we")
        tk.Label(self.web_box, text="端口", bg=CARD, fg=SUB, font=FONT_SM).grid(row=0, column=0, sticky="w")
        tk.Label(self.web_box, text="用户", bg=CARD, fg=SUB, font=FONT_SM).grid(
            row=0, column=1, sticky="w", padx=(int(10 * DPI_SCALE), 0))
        tk.Label(self.web_box, text="密码", bg=CARD, fg=SUB, font=FONT_SM).grid(
            row=0, column=2, sticky="w", padx=(int(10 * DPI_SCALE), 0))
        self.e_wport = ttk.Entry(self.web_box, textvariable=self.v_wport, width=7)
        self.e_wport.grid(row=1, column=0, sticky="w")
        self.e_wuser = ttk.Entry(self.web_box, textvariable=self.v_wuser, width=9)
        self.e_wuser.grid(row=1, column=1, sticky="w", padx=(int(10 * DPI_SCALE), 0))
        self.e_wpass = ttk.Entry(self.web_box, textvariable=self.v_wpass, width=9, show="\u2022")
        self.e_wpass.grid(row=1, column=2, sticky="w", padx=(int(10 * DPI_SCALE), 0))

        card.grid_rowconfigure(8, weight=1)
        tk.Label(card, text="• 地址 / 端口 / token 需与服务端 frps 一致\n"
                            "• 远程端口要在服务端 allowPorts 范围内",
                 bg=CARD, fg=SUB, font=FONT_SM, justify="left",
                 anchor="sw").grid(row=9, column=0, columnspan=3, sticky="sw",
                                   pady=(int(16 * DPI_SCALE), 0))

        # 右：端口映射
        rt = tk.Frame(body, bg=BG)
        rt.grid(row=0, column=1, sticky="nsew")
        rt.grid_columnconfigure(0, weight=1)
        rt.grid_rowconfigure(1, weight=1)

        head = tk.Frame(rt, bg=BG)
        head.grid(row=0, column=0, sticky="ew", pady=(0, int(6 * DPI_SCALE)))
        tk.Label(head, text="端口映射", bg=BG, fg=FG, font=FONT_BOLD).pack(side="left")
        ttk.Button(head, text="删除", command=self.del_proxy).pack(side="right")
        ttk.Button(head, text="编辑", command=self.edit_proxy).pack(side="right", padx=(0, 6))
        ttk.Button(head, text="新增", style="Accent.TButton",
                   command=self.add_proxy).pack(side="right", padx=(0, 6))

        cols = ("name", "type", "local", "lport", "rport", "remote")
        self.tree = ttk.Treeview(rt, columns=cols, show="headings", height=6, selectmode="browse")
        for c, t, w, a in (
            ("name", "名称", 120, "w"), ("type", "类型", 60, "center"),
            ("local", "本地地址", 110, "center"), ("lport", "本地端口", 80, "center"),
            ("rport", "远程端口", 80, "center"), ("remote", "公网访问地址", 180, "w"),
        ):
            self.tree.heading(c, text=t)
            self.tree.column(c, width=int(w * DPI_SCALE), anchor=a,
                             stretch=(c in ("name", "remote")))
        self.tree.grid(row=1, column=0, sticky="nsew")
        sb = ttk.Scrollbar(rt, orient="vertical", command=self.tree.yview)
        sb.grid(row=1, column=1, sticky="ns")
        self.tree.configure(yscrollcommand=sb.set)
        self.tree.bind("<Double-1>", self._on_tree_double)
        self.tree.bind("<Button-3>", self._on_tree_right)
        self.tree.bind("<Control-c>", lambda e: self.copy_remote())
        self.tree.bind("<Motion>", self._on_tree_motion)

        hintbar = tk.Frame(rt, bg=BG)
        hintbar.grid(row=2, column=0, columnspan=2, sticky="ew", pady=(int(6 * DPI_SCALE), 0))
        self.hint = tk.Label(hintbar, text="", bg=BG, fg=SUB, font=FONT_SM, anchor="w", justify="left")
        self.hint.pack(side="left", fill="x", expand=True)
        ttk.Button(hintbar, text="复制地址", command=self.copy_remote).pack(side="right")

        # 日志
        logf = tk.Frame(root, bg=BG, padx=pad)
        logf.grid(row=3, column=0, sticky="nsew", pady=(0, int(6 * DPI_SCALE)))
        logf.grid_rowconfigure(1, weight=1)
        logf.grid_columnconfigure(0, weight=1)
        lhead = tk.Frame(logf, bg=BG)
        lhead.grid(row=0, column=0, columnspan=2, sticky="ew", pady=(0, int(4 * DPI_SCALE)))
        tk.Label(lhead, text="运行日志", bg=BG, fg=FG, font=FONT_BOLD).pack(side="left")
        ttk.Button(lhead, text="清空", command=self.clear_log).pack(side="right")
        self.auto_scroll = tk.BooleanVar(value=True)
        tk.Checkbutton(lhead, text="自动滚动", variable=self.auto_scroll, bg=BG,
                       activebackground=BG, fg=FG, selectcolor="#ffffff", font=FONT,
                       bd=0, highlightthickness=0, cursor="hand2").pack(side="right", padx=(0, 6))

        wrap = tk.Frame(logf, bg=LOG_BG, highlightbackground=BORDER, highlightthickness=1)
        wrap.grid(row=1, column=0, sticky="nsew")
        wrap.grid_rowconfigure(0, weight=1)
        wrap.grid_columnconfigure(0, weight=1)
        self.log_text = tk.Text(wrap, bg=LOG_BG, fg=LOG_FG, insertbackground=LOG_FG,
                                relief="flat", bd=0, wrap="word", height=8,
                                font=FONT_MONO, padx=int(8 * DPI_SCALE), pady=int(6 * DPI_SCALE),
                                state="disabled")
        self.log_text.grid(row=0, column=0, sticky="nsew")
        lsb = ttk.Scrollbar(wrap, orient="vertical", command=self.log_text.yview)
        lsb.grid(row=0, column=1, sticky="ns")
        self.log_text.configure(yscrollcommand=lsb.set)
        for tag, color in (("ok", "#41c46b"), ("err", "#ff6b6b"), ("warn", "#ffb454"),
                           ("info", "#7fb2ff"), ("dim", "#8b93a1")):
            self.log_text.tag_configure(tag, foreground=color)

        # 底部
        foot = tk.Frame(root, bg=CARD, padx=int(16 * DPI_SCALE), pady=int(10 * DPI_SCALE))
        foot.grid(row=4, column=0, sticky="ew")
        tk.Checkbutton(foot, text="启动程序后自动连接（双击即穿透）", variable=self.auto_connect,
                       bg=CARD, activebackground=CARD, fg=FG, selectcolor="#ffffff", font=FONT,
                       bd=0, highlightthickness=0, cursor="hand2").pack(side="left")
        self.btn_stop = ttk.Button(foot, text="停止", command=self.stop, state="disabled")
        self.btn_stop.pack(side="right")
        self.btn_start = ttk.Button(foot, text="启动穿透", style="Accent.TButton", command=self.start)
        self.btn_start.pack(side="right", padx=(0, 8))
        ttk.Button(foot, text="保存配置", command=self.save_cfg_only).pack(side="right", padx=(0, 8))

        self.log("配置目录：%s" % self.work_dir, "dim")
        self.log("frpc：%s" % (self.frpc or "未找到，请把 frpc.exe 放到 %s" % INSTALL_DIR), "dim")
        if os.path.isfile(self.cfg_path):
            self.log("已加载配置：%s" % self.cfg_path, "dim")

    # ---------- 状态 ----------
    def _load_ui(self):
        try:
            with open(self.ui_path, "r", encoding="utf-8") as f:
                ui = json.load(f)
            self.auto_connect.set(bool(ui.get("auto_connect", True)))
            geo = ui.get("geometry")
        except Exception:
            geo = None
        w, h = int(920 * DPI_SCALE), int(760 * DPI_SCALE)
        if geo:
            try:
                self.root.geometry(geo)
                return
            except Exception:
                pass
        sw, sh = self.root.winfo_screenwidth(), self.root.winfo_screenheight()
        x = max((sw - w) // 2, 0)
        y = max((sh - h) // 3, 0)
        self.root.geometry("%dx%d+%d+%d" % (w, h, x, y))
        self.root.minsize(int(820 * DPI_SCALE), int(640 * DPI_SCALE))

    def _save_ui(self):
        try:
            with open(self.ui_path, "w", encoding="utf-8") as f:
                json.dump({"auto_connect": self.auto_connect.get(),
                           "geometry": self.root.geometry()}, f, ensure_ascii=False, indent=2)
        except Exception:
            pass

    def _set_status(self, kind: str, text: str | None = None):
        self.state = kind
        m = {"idle": ("未启动", SUB), "starting": ("连接中…", WARN),
             "running": ("穿透中", OK), "error": ("已断开", ERR)}
        t, c = m.get(kind, ("未启动", SUB))
        self.status_lbl.configure(text=text or t, fg=c)
        self.lamp.configure(fg=c)
        if kind == "running":
            self.btn_start.configure(state="disabled")
            self.btn_stop.configure(state="normal")
        elif kind == "starting":
            self.btn_start.configure(state="disabled")
            self.btn_stop.configure(state="normal")
        else:
            self.btn_start.configure(state="normal")
            self.btn_stop.configure(state="disabled")

    # ---------- 映射表 ----------
    def _collect(self) -> dict:
        try:
            sport = int(self.v_sport.get().strip() or 0)
        except ValueError:
            sport = 0
        try:
            wport = int(self.v_wport.get().strip() or 0)
        except ValueError:
            wport = 0
        return {
            "serverAddr": self.v_addr.get().strip(),
            "serverPort": sport,
            "token": self.v_token.get().strip(),
            "webEnabled": bool(self.web_enabled.get()),
            "webPort": wport,
            "webUser": self.v_wuser.get().strip() or "admin",
            "webPassword": self.v_wpass.get(),
            "proxies": [dict(p) for p in self.proxies],
        }

    def _refresh_tree(self):
        self.tree.delete(*self.tree.get_children())
        addr = self.v_addr.get().strip() or "服务器"
        for i, p in enumerate(self.proxies):
            self.tree.insert("", "end", iid=str(i), values=(
                p["name"], p.get("type", "tcp"), p.get("localIP", "127.0.0.1"),
                p["localPort"], p["remotePort"], "%s:%s" % (addr, p["remotePort"])))
        self.hint.configure(text=self._hint_text(), fg=SUB)

    def _hint_text(self) -> str:
        if not self.proxies:
            return "还没有映射，点右上「新增」添加一条，例如本地 3389 → 远程 13389"
        addr = self.v_addr.get().strip() or "服务器地址"
        return "访问方式 %s:%s　·　双击「公网访问地址」列 / 右键 / Ctrl+C 均可复制" % (
            addr, self.proxies[0]["remotePort"])

    def _flash_hint(self, text: str):
        if self._hint_timer:
            try:
                self.root.after_cancel(self._hint_timer)
            except Exception:
                pass
        self.hint.configure(text=text, fg=OK)
        self._hint_timer = self.root.after(2000, lambda: (
            setattr(self, "_hint_timer", None),
            self.hint.configure(text=self._hint_text(), fg=SUB)))

    # ---- 复制公网地址 ----
    def copy_remote(self):
        sel = self.tree.selection()
        if not sel:
            messagebox.showinfo("提示", "请先在列表里选中一条映射", parent=self.root)
            return
        i = int(sel[0])
        addr = "%s:%s" % (self.v_addr.get().strip() or "服务器地址", self.proxies[i]["remotePort"])
        try:
            self.root.clipboard_clear()
            self.root.clipboard_append(addr)
            self.root.update_idletasks()
        except Exception as e:
            messagebox.showwarning("复制失败", str(e), parent=self.root)
            return
        self.log("已复制到剪贴板：%s" % addr, "ok")
        self._flash_hint("✔ 已复制：%s" % addr)

    def _on_tree_double(self, event):
        if not self.tree.identify_row(event.y):
            return
        if self.tree.identify_column(event.x) == "#6":
            self.copy_remote()
        else:
            self.edit_proxy()

    def _on_tree_right(self, event):
        row = self.tree.identify_row(event.y)
        if not row:
            return
        self.tree.selection_set(row)
        m = tk.Menu(self.root, tearoff=0)
        m.add_command(label="复制公网地址", command=self.copy_remote)
        m.add_separator()
        m.add_command(label="编辑这条映射", command=self.edit_proxy)
        m.add_command(label="删除这条映射", command=self.del_proxy)
        try:
            m.tk_popup(event.x_root, event.y_root)
        finally:
            m.grab_release()

    def _on_tree_motion(self, event):
        on_addr = self.tree.identify_column(event.x) == "#6" and self.tree.identify_row(event.y)
        self.tree.configure(cursor="hand2" if on_addr else "")

    def on_show_toggle(self):
        ch = "" if self.show_secret.get() else "\u2022"
        self.e_token.configure(show=ch)
        self.e_wpass.configure(show=ch)

    def _sel_index(self) -> int | None:
        sel = self.tree.selection()
        if not sel:
            messagebox.showinfo("提示", "请先在列表里选中一条映射", parent=self.root)
            return None
        return int(sel[0])

    def add_proxy(self):
        d = ProxyDialog(self.root, None, "新增映射")
        if d.result:
            self.proxies.append(d.result)
            self._refresh_tree()

    def edit_proxy(self):
        i = self._sel_index()
        if i is None:
            return
        d = ProxyDialog(self.root, self.proxies[i], "编辑映射")
        if d.result:
            self.proxies[i] = d.result
            self._refresh_tree()

    def del_proxy(self):
        i = self._sel_index()
        if i is None:
            return
        if messagebox.askyesno("确认", "删除映射「%s」？" % self.proxies[i]["name"], parent=self.root):
            self.proxies.pop(i)
            self._refresh_tree()

    def on_web_toggle(self):
        state = "normal" if self.web_enabled.get() else "disabled"
        for w in (self.e_wport, self.e_wuser, self.e_wpass):
            w.configure(state=state)

    # ---------- 日志 ----------
    def log(self, text: str, tag: str = ""):
        self.log_text.configure(state="normal")
        stamp = datetime.now().strftime("%H:%M:%S")
        if text.startswith("\t"):
            self.log_text.insert("end", text[1:] + "\n", tag or "")
        else:
            self.log_text.insert("end", "[%s] " % stamp, "dim")
            self.log_text.insert("end", text + "\n", tag)
        # 截断
        lines = int(self.log_text.index("end-1c").split(".")[0])
        if lines > 3000:
            self.log_text.delete("1.0", "%d.0" % (lines - 2500))
        self.log_text.configure(state="disabled")
        if self.auto_scroll.get():
            self.log_text.see("end")

    def clear_log(self):
        self.log_text.configure(state="normal")
        self.log_text.delete("1.0", "end")
        self.log_text.configure(state="disabled")

    # ---------- 保存 / 启动 / 停止 ----------
    def save_cfg_only(self) -> bool:
        st = self._collect()
        errs = validate(st)
        if errs:
            messagebox.showwarning("配置有问题", "\n".join(errs), parent=self.root)
            return False
        try:
            with open(self.cfg_path, "w", encoding="utf-8", newline="\n") as f:
                f.write(build_toml(st))
        except Exception as e:
            messagebox.showerror("保存失败", str(e), parent=self.root)
            return False
        self.log("配置已保存：%s" % self.cfg_path, "ok")
        self._refresh_tree()
        return True

    def start(self, silent: bool = False):
        if self.proc and self.proc.poll() is None:
            if not silent:
                messagebox.showinfo("提示", "frpc 已经在运行了", parent=self.root)
            return
        if not self.frpc:
            self.log("找不到 frpc.exe，无法启动。", "err")
            if not silent:
                messagebox.showerror("缺少文件", "找不到 frpc.exe，请把它放在本程序同一目录。",
                                     parent=self.root)
            return
        st = self._collect()
        errs = validate(st)
        if errs:
            self._set_status("idle")
            if silent:
                self.log("自动连接已跳过，配置不完整：%s" % "；".join(errs), "warn")
            else:
                messagebox.showwarning("配置有问题", "\n".join(errs), parent=self.root)
            return

        # 启动前自检：面板端口是否被占、本地服务是否真的在监听
        listening = local_listening_ports()
        if listening is not None:
            if st.get("webEnabled") and st["webPort"] and int(st["webPort"]) in listening:
                self.log("警告：本地管理面板端口 %d 已被其他程序占用，frpc 会启动失败；"
                         "请改端口或取消勾选「启用本地管理面板」" % int(st["webPort"]), "warn")
            for p in st["proxies"]:
                if int(p["localPort"]) not in listening:
                    self.log("提示：本地端口 %d 当前没有程序在监听，「%s」映射后访问会连不上"
                             % (int(p["localPort"]), p["name"]), "warn")
        try:
            with open(self.cfg_path, "w", encoding="utf-8", newline="\n") as f:
                f.write(build_toml(st))
        except Exception as e:
            messagebox.showerror("保存失败", str(e), parent=self.root)
            return

        self._stopping = False
        self.log("启 动：%s -c %s" % (os.path.basename(self.frpc), self.cfg_path), "info")
        flags = 0x08000000 if sys.platform == "win32" else 0  # CREATE_NO_WINDOW
        try:
            self.proc = subprocess.Popen(
                [self.frpc, "-c", self.cfg_path],
                cwd=self.work_dir, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                stdin=subprocess.DEVNULL, bufsize=0, creationflags=flags)
        except Exception as e:
            self.log("启动失败：%s" % e, "err")
            self._set_status("error")
            if not silent:
                messagebox.showerror("启动失败", str(e), parent=self.root)
            return
        self._set_status("starting")
        threading.Thread(target=self._reader, args=(self.proc,), daemon=True).start()

    def _reader(self, proc: subprocess.Popen):
        try:
            for raw in iter(proc.stdout.readline, b""):
                line = raw.decode("utf-8", "replace").rstrip("\r\n")
                if line:
                    self.q.put(("line", line))
        except Exception as e:
            self.q.put(("line", "读取日志出错：%s" % e))
        self.q.put(("eof", proc.poll()))

    def _poll(self):
        try:
            while True:
                kind, payload = self.q.get_nowait()
                if kind == "line":
                    self._on_line(payload)
                elif kind == "eof":
                    self._on_eof(payload)
        except queue.Empty:
            pass
        self.root.after(120, self._poll)

    def _on_line(self, line: str):
        line = ANSI_RE.sub("", line).rstrip()  # frpc 带颜色码，日志框不解析，先剥掉
        if not line:
            return
        low = line.lower()
        tag = ""
        if "success" in low or "start proxy" in low:
            tag = "ok"
        elif "error" in low or "failed" in low or "warn" in low:
            tag = "err"
        self.log("\t" + line, tag)
        if "bind:" in low or "only one usage" in low:
            self.log("\t→ 本地管理面板端口被占用，请改左侧「端口」或取消勾选「启用本地管理面板」", "warn")
        elif "already used" in low or "port unavailable" in low:
            self.log("\t→ 该远程端口已被服务器上其他服务占用（或不可用），请换一个远程端口再试", "err")
        elif "not allowed" in low and "port" in low:
            self.log("\t→ 该端口不在服务端 allowPorts 白名单内，需先在服务器 frps.toml 里放行", "err")
        if "start proxy success" in low or "proxy added" in low:
            self._set_status("running")
        elif "login to server success" in low:
            self._set_status("starting", "已登录，下发规则…")
        elif "login to server failed" in low or "connect to server error" in low:
            self._set_status("error")

    def _on_eof(self, code):
        if self._stopping:  # 用户主动停止，不要把退出码当成故障
            self._stopping = False
            self.proc = None
            self._set_status("idle")
            return
        if self.state in ("running", "starting"):
            self.log("frpc 已退出（代码 %s）" % code, "warn" if code else "dim")
        self._set_status("idle" if not code else "error")
        self.proc = None

    def stop(self):
        if not (self.proc and self.proc.poll() is None):
            self._set_status("idle")
            return
        self.log("正在停止 frpc ...", "warn")
        self._stopping = True
        try:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                self.proc.kill()
        except Exception as e:
            self.log("停止时出错：%s" % e, "err")
        self.proc = None
        self._set_status("idle")

    # ---------- 杂项 ----------
    def open_panel(self):
        try:
            port = int(self.v_wport.get().strip() or 0)
        except ValueError:
            port = 0
        if not (self.web_enabled.get() and port):
            messagebox.showinfo("提示", "本地管理面板未启用（在左侧勾选并设置端口）", parent=self.root)
            return
        import webbrowser
        webbrowser.open("http://127.0.0.1:%d/" % port)

    def on_close(self):
        running = self.proc and self.proc.poll() is None
        if running:
            if not messagebox.askyesno("退出", "frpc 正在运行，退出将断开穿透。确定退出？",
                                       parent=self.root):
                return
            self.stop()
        self._save_ui()
        self.root.destroy()


# ---------------- 入口 ----------------
def _init_dpi(root: tk.Tk):
    global DPI_SCALE
    if sys.platform != "win32":
        return
    try:
        import ctypes
        ctypes.windll.shcore.SetProcessDpiAwareness(1)
        dpi = ctypes.windll.user32.GetDpiForSystem()
        DPI_SCALE = max(1.0, dpi / 96.0)
    except Exception:
        DPI_SCALE = 1.0
    try:
        root.tk.call("tk", "scaling", 1.3333 * DPI_SCALE)
    except Exception:
        pass


def main():
    root = tk.Tk()
    _init_dpi(root)
    for name, fn in (("app.png", "iconphoto"), ("app.ico", "iconbitmap")):
        path = os.path.join(resource_dir(), name)
        if not os.path.isfile(path):
            continue
        try:
            if fn == "iconphoto":
                _icon = tk.PhotoImage(file=path)  # noqa: F841 需保留引用
                root.iconphoto(True, _icon)
            else:
                root.iconbitmap(path)
            break
        except Exception:
            continue

    global FONT, FONT_SM, FONT_BOLD, FONT_H1, FONT_MONO
    base = "Microsoft YaHei UI" if sys.platform == "win32" else "sans-serif"
    FONT = (base, int(10 * DPI_SCALE))
    FONT_SM = (base, int(9 * DPI_SCALE))
    FONT_BOLD = (base, int(10 * DPI_SCALE), "bold")
    FONT_H1 = (base, int(14 * DPI_SCALE), "bold")
    FONT_MONO = ("Consolas", int(9 * DPI_SCALE))

    App(root)

    # 自检模式：截图后退出（打包前验证界面用）
    if "--shot" in sys.argv:
        idx = sys.argv.index("--shot")
        out = sys.argv[idx + 1] if len(sys.argv) > idx + 1 else "shot.png"
        def snap():
            try:
                root.update()
                from PIL import ImageGrab
                x, y = root.winfo_rootx(), root.winfo_rooty()
                w, h = root.winfo_width(), root.winfo_height()
                ImageGrab.grab(bbox=(x, y, x + w, y + h)).save(out)
                print("saved", out)
            except Exception as e:
                print("shot failed:", e)
            root.destroy()
        root.after(1200, snap)

    root.mainloop()


FONT = ("Microsoft YaHei UI", 10)
FONT_SM = ("Microsoft YaHei UI", 9)
FONT_BOLD = ("Microsoft YaHei UI", 10, "bold")
FONT_H1 = ("Microsoft YaHei UI", 14, "bold")
FONT_MONO = ("Consolas", 9)


if __name__ == "__main__":
    if not ensure_single_instance():
        sys.exit(0)
    main()
