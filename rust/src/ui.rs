//! 原生 Win32 图形界面（不依赖任何 GUI 框架，内存占用极低）。
//! 功能与旧版 C# 客户端一一对应：服务器设置、端口映射表、运行日志、托盘、开机自启。

use std::collections::{HashMap, VecDeque};
use std::mem::size_of;
use std::path::PathBuf;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, LoadLibraryW};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::Controls::RichEdit::*;
use windows_sys::Win32::UI::HiDpi::{SetProcessDpiAwareness, PROCESS_SYSTEM_DPI_AWARE};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetKeyState, IsWindowEnabled, SetFocus, VK_CONTROL};
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::client::{self, ClientEvent, ClientHandle, LogColor, SharedState};
use crate::config::{
    clean_host, is_autostart_enabled, normalize_protocol, parse_int, set_autostart, split_list,
    FrpConfig, ProxyItem, UiState, APP_NAME, APP_VERSION, CFG_NAME, UI_NAME,
};
use crate::netcheck;

// ================= 配色 =================
fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}
const C_BG: u32 = 0x00F6_F4F3; // #F3F4F6
const C_CARD: u32 = 0x00FF_FFFF;
const C_FG: u32 = 0x0029_231F; // #1F2329
const C_SUB: u32 = 0x0080_746B; // #6B7280
const C_BORDER: u32 = 0x00E6_E0DC; // #DCE0E6
const C_ACCENT: u32 = 0x00EB_6F1F; // #1F6FEB
const C_ACCENT_DIS: u32 = 0x00D9_C1A8;
const C_OK: u32 = 0x0058_9D0F; // #0F9D58
const C_ERR: u32 = 0x0025_30D9; // #D93025
const C_WARN: u32 = 0x000A_82E0; // #E0820A
const C_LOG_BG: u32 = 0x0026_1F1C; // #1C1F26
const C_LOG_FG: u32 = 0x00E0_D9D5; // #D5D9E0
const C_LOG_DIM: u32 = 0x00A1_938B;

// ================= 控件 ID =================
const ID_ADDR: usize = 1001;
const ID_PORT: usize = 1002;
const ID_TOKEN: usize = 1003;
const ID_CHKWEB: usize = 1004;
const ID_WEBPORT: usize = 1005;
const ID_WEBUSER: usize = 1006;
const ID_WEBPASS: usize = 1007;
const ID_BTN_ADD: usize = 1010;
const ID_BTN_EDIT: usize = 1011;
const ID_BTN_DEL: usize = 1012;
const ID_BTN_COPY: usize = 1013;
const ID_BTN_PANEL: usize = 1014;
const ID_BTN_SAVE: usize = 1015;
const ID_BTN_START: usize = 1016;
const ID_BTN_STOP: usize = 1017;
const ID_BTN_CLEAR: usize = 1018;
const ID_CHK_AUTO: usize = 1020;
const ID_CHK_AUTOSTART: usize = 1021;
const ID_CHK_TRAY: usize = 1022;
const ID_CHK_SCROLL: usize = 1023;
const ID_LIST: usize = 1030;
const ID_LOG: usize = 1031;

const WM_APP_EVENT: u32 = WM_APP + 1;
const WM_APP_TRAY: u32 = WM_APP + 2;

const CF_UNICODETEXT: u32 = 13;
const LVM_SETITEMSTATE: u32 = 0x102B;

// ================= 跨线程事件队列 =================
enum UiEvent {
    Log(String, LogColor),
    Status(u8, String),
    ProxyReady(String, String),
    Finished(i32),
}

/// 计算某条映射的公网访问地址（tcp/udp 为 IP:端口；http/https 为 协议://域名[:端口]）。
/// `remote` 是服务端 NewProxyResp 返回的 remote_addr（http/https 会给出实际域名与 vhost 端口）。
fn public_addrs(p: &ProxyItem, server_addr: &str, remote: Option<&str>) -> Vec<String> {
    let ty = p.normalized_type();
    match ty.as_str() {
        "tcp" | "udp" => vec![format!("{}:{}", server_addr, p.remote_port)],
        "http" | "https" => {
            if let Some(ra) = remote {
                if !ra.trim().is_empty() {
                    let v: Vec<String> = ra
                        .split(',')
                        .map(|x| x.trim())
                        .filter(|x| !x.is_empty())
                        .map(|a| format!("{}://{}", ty, a))
                        .collect();
                    if !v.is_empty() {
                        return v;
                    }
                }
            }
            let domains = split_list(&p.custom_domains);
            if !domains.is_empty() {
                return domains.iter().map(|d| format!("{}://{}", ty, d)).collect();
            }
            let sub = p.subdomain.trim();
            if !sub.is_empty() {
                return vec![format!("{}://{}", ty, sub)];
            }
            Vec::new()
        }
        _ => Vec::new(),
    }
}
static UI_QUEUE: OnceLock<Mutex<VecDeque<UiEvent>>> = OnceLock::new();
static UI_HWND: AtomicIsize = AtomicIsize::new(0);
static OLD_SECRET_PROC: AtomicIsize = AtomicIsize::new(0);
static OLD_LIST_PROC: AtomicIsize = AtomicIsize::new(0);

fn ui_queue() -> &'static Mutex<VecDeque<UiEvent>> {
    UI_QUEUE.get_or_init(|| Mutex::new(VecDeque::new()))
}

fn post_ui_event(ev: UiEvent) {
    ui_queue().lock().unwrap().push_back(ev);
    let h = UI_HWND.load(Ordering::Relaxed);
    if h != 0 {
        unsafe {
            PostMessageW(h, WM_APP_EVENT, 0, 0);
        }
    }
}

// ================= 小工具 =================
fn wstr(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn get_text(hwnd: HWND) -> String {
    let len = GetWindowTextLengthW(hwnd);
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; len as usize + 1];
    let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), len + 1);
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

unsafe fn set_text(hwnd: HWND, s: &str) {
    let w = wstr(s);
    SetWindowTextW(hwnd, w.as_ptr());
}

unsafe fn msg_box(owner: HWND, text: &str, caption: &str, flags: u32) -> i32 {
    let t = wstr(text);
    let c = wstr(caption);
    MessageBoxW(owner, t.as_ptr(), c.as_ptr(), flags)
}

unsafe fn checked(hwnd: HWND) -> bool {
    SendMessageW(hwnd, BM_GETCHECK, 0, 0) != 0
}

unsafe fn set_checked(hwnd: HWND, on: bool) {
    SendMessageW(hwnd, BM_SETCHECK, if on { 1 } else { 0 }, 0);
}

#[derive(Clone, Copy)]
struct CtrlLook {
    fg: u32,
    bg: u32,
    brush: HBRUSH,
}

struct BtnMeta {
    kind: u8, // 0 普通 1 主色 2 危险
}

pub struct App {
    hwnd: HWND,
    hinst: HMODULE,
    sc: f32,
    cfg_path: PathBuf,
    ui_path: PathBuf,

    proxies: Vec<ProxyItem>,
    client: Option<ClientHandle>,
    shared: SharedState,
    stopping: bool,
    ui_ready: bool,
    really_exit: bool,
    auto_connect: bool,
    start_tray: bool,

    // 控件
    h_title: HWND,
    h_sub: HWND,
    h_lamp: HWND,
    h_status: HWND,
    h_btn_panel: HWND,
    h_lbl_addr: HWND,
    h_edit_addr: HWND,
    h_lbl_port: HWND,
    h_edit_port: HWND,
    h_lbl_token: HWND,
    h_edit_token: HWND,
    h_chk_web: HWND,
    h_lbl_proto: HWND,
    h_combo_proto: HWND,
    h_lbl_webport: HWND,
    h_edit_webport: HWND,
    h_lbl_webuser: HWND,
    h_edit_webuser: HWND,
    h_lbl_webpass: HWND,
    h_edit_webpass: HWND,
    h_hint_card: HWND,
    h_lbl_proxy: HWND,
    h_btn_add: HWND,
    h_btn_edit: HWND,
    h_btn_del: HWND,
    h_list: HWND,
    h_hint: HWND,
    h_btn_copy: HWND,
    h_lbl_log: HWND,
    h_chk_scroll: HWND,
    h_btn_clear: HWND,
    h_log: HWND,
    h_chk_auto: HWND,
    h_chk_autostart: HWND,
    h_chk_tray: HWND,
    h_btn_save: HWND,
    h_btn_start: HWND,
    h_btn_stop: HWND,

    // 资源
    font_ui: HFONT,
    font_small: HFONT,
    font_bold: HFONT,
    font_title: HFONT,
    font_mono: HFONT,
    font_lamp: HFONT,
    br_bg: HBRUSH,
    br_white: HBRUSH,
    br_logbg: HBRUSH,
    ctrl_look: HashMap<isize, CtrlLook>,
    btn_meta: HashMap<isize, BtnMeta>,
    icon: HICON,

    tray_added: bool,
    tray_tip_shown: bool,
    status_kind: u8,
    status_text: String,
    log_chars: usize,
    remote_addrs: HashMap<String, String>,
    hint_flash_until: Option<std::time::Instant>,
    hint_base: String,
    card_rect: RECT,
}

unsafe impl Send for App {}

impl App {
    fn s(&self, v: i32) -> i32 {
        (v as f32 * self.sc).round() as i32
    }

    unsafe fn reg_ctrl(&mut self, h: HWND, fg: u32, bg: u32) {
        let brush = match bg {
            C_BG => self.br_bg,
            C_LOG_BG => self.br_logbg,
            _ => self.br_white,
        };
        self.ctrl_look.insert(h, CtrlLook { fg, bg, brush });
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn mk(
        &mut self,
        class: &str,
        text: &str,
        style: u32,
        ex_style: u32,
        id: usize,
        fg: u32,
        bg: u32,
        font: HFONT,
    ) -> HWND {
        let c = wstr(class);
        let t = wstr(text);
        let h = CreateWindowExW(
            ex_style,
            c.as_ptr(),
            t.as_ptr(),
            WS_CHILD | WS_VISIBLE | style,
            0,
            0,
            10,
            10,
            self.hwnd,
            id as HMENU,
            self.hinst,
            std::ptr::null(),
        );
        if font != 0 {
            SendMessageW(h, WM_SETFONT, font as usize, 1);
        }
        self.reg_ctrl(h, fg, bg);
        h
    }

    unsafe fn mk_label(&mut self, text: &str, fg: u32, bg: u32, font: HFONT) -> HWND {
        self.mk("STATIC", text, 0x200, 0, 0, fg, bg, font) // SS_CENTERIMAGE
    }

    unsafe fn mk_btn(&mut self, text: &str, id: usize, kind: u8, bg: u32) -> HWND {
        let h = self.mk(
            "BUTTON",
            text,
            WS_TABSTOP | (BS_OWNERDRAW as u32),
            0,
            id,
            C_FG,
            bg,
            self.font_ui,
        );
        self.btn_meta.insert(h, BtnMeta { kind });
        h
    }

    unsafe fn mk_check(&mut self, text: &str, id: usize, bg: u32) -> HWND {
        self.mk(
            "BUTTON",
            text,
            WS_TABSTOP | (BS_AUTOCHECKBOX as u32),
            0,
            id,
            C_FG,
            bg,
            self.font_ui,
        )
    }

    unsafe fn mk_edit(&mut self, id: usize, password: bool) -> HWND {
        let mut style = WS_TABSTOP | (ES_AUTOHSCROLL as u32) | 0x80; // ES_AUTOHSCROLL | ES_LEFT
        if password {
            style |= ES_PASSWORD as u32;
        }
        let h = self.mk(
            "EDIT",
            "",
            style,
            WS_EX_CLIENTEDGE,
            id,
            C_FG,
            C_CARD,
            self.font_ui,
        );
        if password {
            SendMessageW(h, EM_SETPASSWORDCHAR, '*' as usize, 0);
            let old = SetWindowLongPtrW(h, GWLP_WNDPROC, secret_edit_proc as *const () as usize as isize);
            OLD_SECRET_PROC.store(old, Ordering::Relaxed);
        }
        SendMessageW(h, 0x00C5 /* EM_LIMITTEXT */, 512, 0);
        h
    }

    unsafe fn create_children(&mut self) {
        self.h_title = self.mk_label("FRP 内网穿透", C_FG, C_CARD, self.font_title);
        self.h_sub = self.mk_label(
            "改服务器信息 → 启动，把本机端口映射到公网",
            C_SUB,
            C_CARD,
            self.font_small,
        );
        self.h_lamp = self.mk_label("●", C_SUB, C_CARD, self.font_lamp);
        self.h_status = self.mk_label("未启动", C_SUB, C_CARD, self.font_ui);
        self.h_btn_panel = self.mk_btn("管理面板", ID_BTN_PANEL, 0, C_CARD);

        // 左侧卡片
        let l_addr = self.mk_label("服务器地址", C_SUB, C_CARD, self.font_small);
        let e_addr = self.mk_edit(ID_ADDR, false);
        let l_port = self.mk_label("服务器端口", C_SUB, C_CARD, self.font_small);
        let e_port = self.mk_edit(ID_PORT, false);
        let l_token = self.mk_label("访问口令 token", C_SUB, C_CARD, self.font_small);
        let e_token = self.mk_edit(ID_TOKEN, true);
        let chk_web = self.mk_check("启用本地管理面板", ID_CHKWEB, C_CARD);
        let l_webport = self.mk_label("端口", C_SUB, C_CARD, self.font_small);
        let e_webport = self.mk_edit(ID_WEBPORT, false);
        let l_webuser = self.mk_label("用户", C_SUB, C_CARD, self.font_small);
        let e_webuser = self.mk_edit(ID_WEBUSER, false);
        let l_webpass = self.mk_label("密码", C_SUB, C_CARD, self.font_small);
        let e_webpass = self.mk_edit(ID_WEBPASS, true);

        // 传输协议（连接 frps 的方式）
        let l_proto = self.mk_label("传输协议", C_SUB, C_CARD, self.font_small);
        let combo_cls = wstr("COMBOBOX");
        let combo = CreateWindowExW(
            0,
            combo_cls.as_ptr(),
            std::ptr::null(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | (CBS_DROPDOWNLIST as u32) | WS_VSCROLL,
            0,
            0,
            10,
            10,
            self.hwnd,
            0,
            self.hinst,
            std::ptr::null(),
        );
        SendMessageW(combo, WM_SETFONT, self.font_ui as usize, 1);
        for t in ["tcp（默认直连）", "websocket", "wss（HTTPS 反代）"] {
            let w = wstr(t);
            SendMessageW(combo, 0x0143 /*CB_ADDSTRING*/, 0, w.as_ptr() as isize);
        }
        SendMessageW(combo, 0x014E /*CB_SETCURSEL*/, 0, 0);
        self.reg_ctrl(combo, C_FG, C_CARD);
        self.h_lbl_proto = l_proto;
        self.h_combo_proto = combo;

        let hint_card = self.mk(
            "STATIC",
            "• 地址 / 端口 / token 需与服务端 frps 一致\r\n• 远程端口要在服务端 allowPorts 范围内\r\n• token 和面板密码只能输入，不显示也不能复制",
            0,
            0,
            0,
            C_SUB,
            C_CARD,
            self.font_small,
        );
        self.h_lbl_addr = l_addr;
        self.h_edit_addr = e_addr;
        self.h_lbl_port = l_port;
        self.h_edit_port = e_port;
        self.h_lbl_token = l_token;
        self.h_edit_token = e_token;
        self.h_chk_web = chk_web;
        self.h_lbl_webport = l_webport;
        self.h_edit_webport = e_webport;
        self.h_lbl_webuser = l_webuser;
        self.h_edit_webuser = e_webuser;
        self.h_lbl_webpass = l_webpass;
        self.h_edit_webpass = e_webpass;
        self.h_hint_card = hint_card;
        self.h_lbl_proxy = self.mk_label("端口映射", C_FG, C_BG, self.font_bold);

        // 右侧按钮
        let bg = C_BG;
        self.h_btn_add = self.mk_btn("新增", ID_BTN_ADD, 1, bg);
        self.h_btn_edit = self.mk_btn("编辑", ID_BTN_EDIT, 0, bg);
        self.h_btn_del = self.mk_btn("删除", ID_BTN_DEL, 2, bg);
        self.h_btn_copy = self.mk_btn("复制地址", ID_BTN_COPY, 0, bg);

        // 列表
        let cls = wstr("SysListView32");
        let list = CreateWindowExW(
            WS_EX_CLIENTEDGE,
            cls.as_ptr(),
            std::ptr::null(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | 0x1 /*LVS_REPORT*/ | 0x4 /*LVS_SINGLESEL*/ | 0x8 /*LVS_SHOWSELALWAYS*/,
            0,
            0,
            10,
            10,
            self.hwnd,
            ID_LIST as HMENU,
            self.hinst,
            std::ptr::null(),
        );
        SendMessageW(list, WM_SETFONT, self.font_ui as usize, 1);
        let ex = (LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER) as usize;
        SendMessageW(list, LVM_SETEXTENDEDLISTVIEWSTYLE, ex, ex as isize);
        let cols: [(&str, i32); 6] = [
            ("名称", 96),
            ("类型", 50),
            ("本地地址", 96),
            ("本地端口", 66),
            ("远程端口", 66),
            ("公网访问地址", 170),
        ];
        for (i, (name, w)) in cols.iter().enumerate() {
            let wn = wstr(name);
            let mut col: LVCOLUMNW = std::mem::zeroed();
            col.mask = 0x1 | 0x2 | 0x4; // LVCF_FMT | LVCF_WIDTH | LVCF_TEXT
            col.fmt = LVCFMT_LEFT;
            col.cx = self.s(*w);
            col.pszText = wn.as_ptr() as *mut u16;
            SendMessageW(list, LVM_INSERTCOLUMNW, i, &col as *const _ as isize);
        }
        {
            let old = SetWindowLongPtrW(list, GWLP_WNDPROC, list_proc as *const () as usize as isize);
            OLD_LIST_PROC.store(old, Ordering::Relaxed);
        }
        self.h_list = list;
        self.reg_ctrl(list, C_FG, C_CARD);

        self.h_hint = self.mk_label("", C_SUB, C_BG, self.font_small);

        // 日志区
        self.h_lbl_log = self.mk_label("运行日志", C_FG, C_BG, self.font_bold);
        self.h_chk_scroll = self.mk_check("自动滚动", ID_CHK_SCROLL, C_BG);
        self.h_btn_clear = self.mk_btn("清空", ID_BTN_CLEAR, 0, C_BG);

        let edit_cls = wstr("RICHEDIT50W");
        let log = CreateWindowExW(
            0,
            edit_cls.as_ptr(),
            std::ptr::null(),
            WS_CHILD | WS_VISIBLE | WS_BORDER | WS_VSCROLL | (ES_MULTILINE as u32)
                | (ES_READONLY as u32) | (ES_AUTOVSCROLL as u32) | (ES_NOHIDESEL as u32),
            0,
            0,
            10,
            10,
            self.hwnd,
            ID_LOG as HMENU,
            self.hinst,
            std::ptr::null(),
        );
        SendMessageW(log, WM_SETFONT, self.font_mono as usize, 1);
        SendMessageW(log, EM_SETBKGNDCOLOR, 0, C_LOG_BG as isize);
        SendMessageW(log, EM_EXLIMITTEXT, 0, 400_000);
        self.h_log = log;
        self.reg_ctrl(log, C_LOG_FG, C_LOG_BG);

        // 底部
        self.h_chk_auto = self.mk_check("启动后自动连接", ID_CHK_AUTO, C_CARD);
        self.h_chk_autostart = self.mk_check("开机自启", ID_CHK_AUTOSTART, C_CARD);
        self.h_chk_tray = self.mk_check("启动后收进托盘", ID_CHK_TRAY, C_CARD);
        self.h_btn_save = self.mk_btn("保存配置", ID_BTN_SAVE, 0, C_CARD);
        self.h_btn_start = self.mk_btn("启动穿透", ID_BTN_START, 1, C_CARD);
        self.h_btn_stop = self.mk_btn("停止", ID_BTN_STOP, 0, C_CARD);

        set_checked(self.h_chk_scroll, true);
        set_checked(self.h_chk_auto, self.auto_connect);
        set_checked(self.h_chk_autostart, is_autostart_enabled());
        set_checked(self.h_chk_tray, self.start_tray);
    }

    unsafe fn relayout(&mut self) {
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(self.hwnd, &mut rc);
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        if w <= 0 || h <= 0 {
            return;
        }
        let s = |v: i32| (v as f32 * self.sc).round() as i32;
        let mv = |hwnd: HWND, x: i32, y: i32, cw: i32, ch: i32| {
            MoveWindow(hwnd, x, y, cw, ch, 1);
        };

        // 头部
        mv(self.h_title, s(18), s(8), s(300), s(30));
        mv(self.h_sub, s(20), s(40), s(420), s(18));
        let panel_w = s(88);
        let panel_x = w - s(16) - panel_w;
        mv(self.h_btn_panel, panel_x, s(18), panel_w, s(32));
        let st_w = s(110);
        let st_x = panel_x - s(8) - st_w;
        mv(self.h_status, st_x, s(14), st_w, s(24));
        mv(self.h_lamp, st_x - s(22), s(14), s(20), s(24));

        // 底部
        let fy = h - s(56);
        mv(self.h_chk_auto, s(16), fy + s(17), s(132), s(22));
        mv(self.h_chk_autostart, s(156), fy + s(17), s(90), s(22));
        mv(self.h_chk_tray, s(252), fy + s(17), s(140), s(22));
        let bh = s(32);
        let by = fy + s(12);
        let stop_x = w - s(16) - s(90);
        let start_x = stop_x - s(6) - s(100);
        let save_x = start_x - s(6) - s(100);
        mv(self.h_btn_stop, stop_x, by, s(90), bh);
        mv(self.h_btn_start, start_x, by, s(100), bh);
        mv(self.h_btn_save, save_x, by, s(100), bh);

        // 日志区
        let log_y = fy - s(176);
        mv(self.h_lbl_log, s(14), log_y + s(7), s(120), s(18));
        mv(self.h_btn_clear, w - s(14) - s(62), log_y + s(2), s(62), s(26));
        mv(self.h_chk_scroll, w - s(14) - s(62) - s(6) - s(108), log_y + s(4), s(108), s(22));
        mv(self.h_log, s(14), log_y + s(30), w - s(28), s(176) - s(30));

        // 主区域
        let main_y = s(78);
        let main_h = log_y - s(14) - main_y;
        let card_w = s(320);
        self.card_rect = RECT { left: s(14), top: main_y, right: s(14) + card_w, bottom: main_y + main_h };

        // 卡片内部
        let cx = s(14 + 16);
        let cw = card_w - s(32);
        let mut cy = main_y + s(14);
        // 卡片标题：h_lbl_proxy 前面的那张卡里没有单独变量，用 h_btn_panel? 不，卡片标题用 h_lbl_addr 上方留白。
        // 卡片标题通过 h_lbl_cardtitle 绘制在 WM_PAINT 中，占 (cx, cy, cw, 22)
        cy += s(30);
        mv(self.h_lbl_addr, cx, cy, cw, s(16));
        cy += s(18);
        mv(self.h_edit_addr, cx, cy, cw, s(24));
        cy += s(38);
        let w_port = s(86);
        mv(self.h_lbl_port, cx, cy, w_port, s(16));
        mv(self.h_lbl_token, cx + w_port + s(10), cy, cw - w_port - s(10), s(16));
        cy += s(18);
        mv(self.h_edit_port, cx, cy, w_port, s(24));
        mv(self.h_edit_token, cx + w_port + s(10), cy, cw - w_port - s(10), s(24));
        cy += s(30);
        mv(self.h_chk_web, cx, cy, cw, s(22));
        cy += s(30);
        let gap = s(10);
        let w1 = s(64);
        let w2 = std::cmp::max(s(56), (cw - w1 - gap * 2) / 2);
        let x2 = cx + w1 + gap;
        let x3 = x2 + w2 + gap;
        let w3 = std::cmp::max(s(56), cw - w1 - gap * 2 - w2);
        mv(self.h_lbl_webport, cx, cy, w1, s(16));
        mv(self.h_lbl_webuser, x2, cy, w2, s(16));
        mv(self.h_lbl_webpass, x3, cy, w3, s(16));
        cy += s(18);
        mv(self.h_edit_webport, cx, cy, w1, s(24));
        mv(self.h_edit_webuser, x2, cy, w2, s(24));
        mv(self.h_edit_webpass, x3, cy, w3, s(24));
        let proto_y = cy + s(24) + s(14);
        mv(self.h_lbl_proto, cx, proto_y, s(64), s(20));
        mv(self.h_combo_proto, cx + s(70), proto_y - s(3), cw - s(70), s(120));
        mv(self.h_hint_card, cx, proto_y + s(28), cw, s(56));

        // 右侧
        let rx = s(14) + card_w + s(14);
        let ry = main_y;
        let rw = w - rx - s(14);
        let rh = main_h;
        mv(self.h_lbl_proxy, rx, ry + s(10), s(140), s(22));
        let bw = s(72);
        let bhh = s(32);
        let b_y = ry + s(3);
        let add_x = rx + rw - bw;
        let edit_x = add_x - s(6) - bw;
        let del_x = edit_x - s(6) - bw;
        mv(self.h_btn_del, del_x, b_y, bw, bhh);
        mv(self.h_btn_edit, edit_x, b_y, bw, bhh);
        mv(self.h_btn_add, add_x, b_y, bw, bhh);
        let list_y = ry + s(38);
        let list_h = rh - s(38) - s(34);
        mv(self.h_list, rx, list_y, rw, list_h.max(s(60)));
        mv(self.h_btn_copy, rx + rw - s(88), ry + rh - s(30), s(88), s(28));
        mv(self.h_hint, rx, ry + rh - s(30), (rw - s(96)).max(s(80)), s(28));

        self.fit_last_column();
        // 让静态文本区域刷新
        InvalidateRect(self.hwnd, std::ptr::null(), 0);
    }

    unsafe fn fit_last_column(&self) {
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(self.h_list, &mut rc);
        let total = rc.right - rc.left;
        let mut used = 0;
        for i in 0..5 {
            used += SendMessageW(self.h_list, LVM_GETCOLUMNWIDTH, i, 0) as i32;
        }
        let last = std::cmp::max(self.s(120), total - used - self.s(4));
        SendMessageW(self.h_list, LVM_SETCOLUMNWIDTH, 5, last as isize);
    }

    // ================= 配置 =================
    unsafe fn load_config(&mut self) {
        let cfg = FrpConfig::load(&self.cfg_path);
        self.proxies = cfg.proxies.clone();
        set_text(self.h_edit_addr, &cfg.server_addr);
        set_text(self.h_edit_port, &cfg.server_port.to_string());
        set_text(self.h_edit_token, &cfg.token);
        set_checked(self.h_chk_web, cfg.web_enabled);
        set_text(
            self.h_edit_webport,
            &(if cfg.web_port > 0 { cfg.web_port } else { 7500 }).to_string(),
        );
        let user = if cfg.web_user.trim().is_empty() {
            "admin".to_string()
        } else {
            cfg.web_user.clone()
        };
        set_text(self.h_edit_webuser, &user);
        set_text(self.h_edit_webpass, &cfg.web_password);
        let proto_idx = match normalize_protocol(&cfg.protocol).as_str() {
            "websocket" => 1,
            "wss" => 2,
            _ => 0,
        };
        SendMessageW(self.h_combo_proto, 0x014E /*CB_SETCURSEL*/, proto_idx, 0);
        self.update_web_enabled();
        self.remote_addrs.clear();
    }

    unsafe fn selected_protocol(&self) -> String {
        let sel = SendMessageW(self.h_combo_proto, 0x0147 /*CB_GETCURSEL*/, 0, 0) as i32;
        match sel {
            1 => "websocket".to_string(),
            2 => "wss".to_string(),
            _ => "tcp".to_string(),
        }
    }

    unsafe fn update_web_enabled(&self) {
        let on = checked(self.h_chk_web);
        for h in [self.h_edit_webport, self.h_edit_webuser, self.h_edit_webpass] {
            EnableWindow(h, if on { 1 } else { 0 });
            InvalidateRect(h, std::ptr::null(), 1);
        }
    }

    unsafe fn collect(&self) -> FrpConfig {
        let web_user = get_text(self.h_edit_webuser);
        FrpConfig {
            server_addr: clean_host(&get_text(self.h_edit_addr)),
            server_port: parse_int(&get_text(self.h_edit_port)),
            token: get_text(self.h_edit_token).trim().to_string(),
            web_enabled: checked(self.h_chk_web),
            web_port: parse_int(&get_text(self.h_edit_webport)),
            web_user: if web_user.trim().is_empty() {
                "admin".to_string()
            } else {
                web_user.trim().to_string()
            },
            web_password: get_text(self.h_edit_webpass),
            protocol: self.selected_protocol(),
            proxies: self.proxies.clone(),
        }
    }

    unsafe fn save_config(&mut self, interactive: bool) -> bool {
        let cfg = self.collect();
        let errs = cfg.validate();
        if !errs.is_empty() {
            if interactive {
                msg_box(self.hwnd, &errs.join("\r\n"), "配置有问题", MB_OK | MB_ICONWARNING);
            }
            return false;
        }
        match cfg.save(&self.cfg_path) {
            Ok(_) => {
                self.refresh_list();
                true
            }
            Err(e) => {
                if interactive {
                    msg_box(self.hwnd, &format!("保存失败：{}", e), "错误", MB_OK | MB_ICONERROR);
                }
                false
            }
        }
    }

    // ================= 列表 =================
    unsafe fn refresh_list(&mut self) {
        SendMessageW(self.h_list, LVM_DELETEALLITEMS, 0, 0);
        let addr_raw = clean_host(&get_text(self.h_edit_addr));
        let addr = if addr_raw.is_empty() {
            "服务器地址".to_string()
        } else {
            addr_raw
        };
        for (i, p) in self.proxies.iter().enumerate() {
            let name = if p.name.trim().is_empty() {
                "(未命名)".to_string()
            } else {
                p.name.clone()
            };
            // 名称从原始列表项取（用于查服务端返回的 remote_addr）
            let key = self.proxies[i].name.clone();
            let ty = p.normalized_type();
            let addrs = public_addrs(p, &addr, self.remote_addrs.get(&key).map(|x| x.as_str()));
            let addr_col = addrs.first().cloned().unwrap_or_else(|| "-".to_string());
            let rport_col = if ty == "tcp" || ty == "udp" {
                p.remote_port.to_string()
            } else {
                "-".to_string()
            };
            let rows = [
                name,
                ty,
                p.local_ip.clone(),
                p.local_port.to_string(),
                rport_col,
                addr_col,
            ];
            let w0 = wstr(&rows[0]);
            let mut it: LVITEMW = std::mem::zeroed();
            it.mask = LVIF_TEXT;
            it.iItem = i as i32;
            it.iSubItem = 0;
            it.pszText = w0.as_ptr() as *mut u16;
            let idx = SendMessageW(self.h_list, LVM_INSERTITEMW, 0, &it as *const _ as isize);
            for sub in 1..6 {
                let wsub = wstr(&rows[sub]);
                let mut it2: LVITEMW = std::mem::zeroed();
                it2.iSubItem = sub as i32;
                it2.pszText = wsub.as_ptr() as *mut u16;
                SendMessageW(
                    self.h_list,
                    LVM_SETITEMTEXTW,
                    idx as usize,
                    &it2 as *const _ as isize,
                );
            }
        }
        self.fit_last_column();
        if self.proxies.is_empty() {
            self.hint_base = "还没有映射，点右上「新增」添加一条，例如本地 3389 → 远程 13389".to_string();
        } else {
            let first = &self.proxies[0];
            let fty = first.normalized_type();
            if fty == "http" || fty == "https" {
                self.hint_base =
                    "http/https 映射由服务端 vhost 端口按域名/路径对外提供　·　双击公网地址复制"
                        .to_string();
            } else {
                self.hint_base = format!(
                    "访问方式 {}:{}　·　双击「公网访问地址」列 / 右键 / Ctrl+C 复制",
                    addr, first.remote_port
                );
            }
        }
        if self.hint_flash_until.is_none() {
            set_text(self.h_hint, &self.hint_base);
        }
        self.set_hint_color(C_SUB);
    }

    unsafe fn set_hint_color(&mut self, color: u32) {
        if let Some(v) = self.ctrl_look.get_mut(&self.h_hint) {
            v.fg = color;
        }
        InvalidateRect(self.h_hint, std::ptr::null(), 1);
    }

    unsafe fn selected_index(&self) -> i32 {
        SendMessageW(self.h_list, LVM_GETNEXTITEM, (-1isize) as usize, LVNI_SELECTED as isize) as i32
    }

    unsafe fn copy_remote(&mut self) {
        let i = self.selected_index();
        if i < 0 {
            msg_box(self.hwnd, "请先在列表里选中一条映射", "提示", MB_OK);
            return;
        }
        let Some(p) = self.proxies.get(i as usize) else { return };
        let server_addr = clean_host(&get_text(self.h_edit_addr));
        let addrs = public_addrs(p, &server_addr, self.remote_addrs.get(&p.name).map(|x| x.as_str()));
        let Some(addr) = addrs.first().cloned() else {
            msg_box(self.hwnd, "这条映射还没有公网地址（请先填写域名并启动穿透）", "提示", MB_OK);
            return;
        };
        if !set_clipboard(self.hwnd, &addr) {
            msg_box(self.hwnd, "复制失败：无法访问剪贴板", "提示", MB_OK | MB_ICONWARNING);
            return;
        }
        self.log_color(&format!("已复制到剪贴板：{}", addr), LogColor::Ok);
        // 提示栏闪烁 2 秒
        set_text(self.h_hint, &format!("✔ 已复制：{}", addr));
        self.set_hint_color(C_OK);
        self.hint_flash_until = Some(std::time::Instant::now() + std::time::Duration::from_secs(2));
        SetTimer(self.hwnd, 2, 2000, None);
    }

    unsafe fn add_proxy(&mut self) {
        let mut suggest = 8000i32;
        while self
            .proxies
            .iter()
            .any(|x| x.remote_port == suggest && x.normalized_type() == "tcp")
        {
            suggest += 1;
        }
        if let Some(item) = self.proxy_dialog(None, suggest) {
            self.proxies.push(item);
            self.refresh_list();
        }
    }

    unsafe fn edit_proxy(&mut self) {
        let i = self.selected_index();
        if i < 0 {
            msg_box(self.hwnd, "请先在列表里选中一条映射", "提示", MB_OK);
            return;
        }
        let src = self.proxies[i as usize].clone();
        if let Some(item) = self.proxy_dialog(Some(&src), 0) {
            self.proxies[i as usize] = item;
            self.refresh_list();
        }
    }

    unsafe fn del_proxy(&mut self) {
        let i = self.selected_index();
        if i < 0 {
            msg_box(self.hwnd, "请先在列表里选中一条映射", "提示", MB_OK);
            return;
        }
        let name = self.proxies[i as usize].name.clone();
        if msg_box(
            self.hwnd,
            &format!("删除映射「{}」？", name),
            "确认",
            MB_YESNO | MB_ICONQUESTION,
        ) == IDYES
        {
            self.proxies.remove(i as usize);
            self.refresh_list();
        }
    }

    // ================= 状态 / 日志 =================
    unsafe fn set_status(&mut self, kind: u8, text: &str) {
        let color = match kind {
            2 => C_OK,
            1 => C_WARN,
            3 => C_ERR,
            _ => C_SUB,
        };
        self.status_kind = kind;
        self.status_text = text.to_string();
        set_text(self.h_status, text);
        if let Some(v) = self.ctrl_look.get_mut(&self.h_status) {
            v.fg = color;
        }
        if let Some(v) = self.ctrl_look.get_mut(&self.h_lamp) {
            v.fg = color;
        }
        InvalidateRect(self.h_status, std::ptr::null(), 1);
        InvalidateRect(self.h_lamp, std::ptr::null(), 1);
        let running = kind == 1 || kind == 2;
        EnableWindow(self.h_btn_start, if running { 0 } else { 1 });
        EnableWindow(self.h_btn_stop, if running { 1 } else { 0 });
        InvalidateRect(self.h_btn_start, std::ptr::null(), 1);
        InvalidateRect(self.h_btn_stop, std::ptr::null(), 1);
        self.tray_set_tip(&format!("{} · {}", APP_NAME, text));
    }

    unsafe fn log_color(&mut self, msg: &str, color: LogColor) {
        let c = match color {
            LogColor::Ok => C_OK,
            LogColor::Warn => C_WARN,
            LogColor::Err => C_ERR,
            LogColor::Sub => C_LOG_DIM,
            LogColor::Normal => C_LOG_FG,
        };
        let mut st: SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut st);
        let stamp = format!("[{:02}:{:02}:{:02}] ", st.wHour, st.wMinute, st.wSecond);
        self.append_seg(&stamp, C_LOG_DIM);
        self.append_seg(&format!("{}\r\n", msg), c);
    }

    unsafe fn log_raw(&mut self, msg: &str, color: LogColor) {
        let c = match color {
            LogColor::Ok => C_OK,
            LogColor::Warn => C_WARN,
            LogColor::Err => C_ERR,
            LogColor::Sub => C_LOG_DIM,
            LogColor::Normal => C_LOG_FG,
        };
        self.append_seg(&format!("{}\r\n", msg), c);
    }

    unsafe fn append_seg(&mut self, text: &str, color: u32) {
        if self.log_chars > 400_000 {
            set_text(self.h_log, "");
            self.log_chars = 0;
        }
        // 光标移到末尾
        SendMessageW(self.h_log, EM_SETSEL, (-1isize) as usize, -1);
        let mut cf: CHARFORMAT2W = std::mem::zeroed();
        cf.Base.cbSize = size_of::<CHARFORMAT2W>() as u32;
        cf.Base.dwMask = CFM_COLOR;
        cf.Base.crTextColor = color;
        SendMessageW(self.h_log, EM_SETCHARFORMAT, SCF_SELECTION as usize, &cf as *const _ as isize);
        let w = wstr(text);
        SendMessageW(self.h_log, EM_REPLACESEL, 0, w.as_ptr() as isize);
        self.log_chars += text.chars().count();
        if checked(self.h_chk_scroll) {
            SendMessageW(self.h_log, EM_SCROLLCARET, 0, 0);
        }
    }

    // ================= 启停 =================
    unsafe fn start_tunnel(&mut self, silent: bool) {
        if self.client.is_some() {
            if !silent {
                msg_box(self.hwnd, "穿透已经在运行了", "提示", MB_OK);
            }
            return;
        }
        let cfg = self.collect();
        let errs = cfg.validate();
        if !errs.is_empty() {
            self.set_status(0, "未启动");
            if silent {
                self.log_color(
                    &format!("自动连接已跳过，配置不完整：{}", errs.join("；")),
                    LogColor::Warn,
                );
            } else {
                msg_box(self.hwnd, &errs.join("\r\n"), "配置有问题", MB_OK | MB_ICONWARNING);
            }
            return;
        }

        // 启动前端口自检（TCP / UDP 分开查）
        let tcp_listen = netcheck::listening_ports(false);
        let udp_listen = netcheck::listening_ports(true);
        if let Some(set) = &tcp_listen {
            if cfg.web_enabled
                && cfg.web_port > 0
                && set.contains(&(cfg.web_port as u16))
            {
                self.log_color(
                    &format!(
                        "警告：本地管理面板端口 {} 已被其他程序占用，管理面板会启动失败；请改端口或取消勾选「启用本地管理面板」",
                        cfg.web_port
                    ),
                    LogColor::Warn,
                );
            }
        }
        for p in &cfg.proxies {
            let ip = p.local_ip.trim();
            let on_this_machine = ip.is_empty()
                || ip == "127.0.0.1"
                || ip.eq_ignore_ascii_case("localhost");
            if !on_this_machine {
                continue;
            }
            let is_udp = p.normalized_type() == "udp";
            let listening = if is_udp { &udp_listen } else { &tcp_listen };
            if let Some(set) = listening {
                if !set.contains(&(p.local_port as u16)) {
                    self.log_color(
                        &format!(
                            "提示：本地端口 {} 当前没有{}程序在监听，「{}」映射暂时不可用（会跳过该映射，不影响其他映射；启动本地服务后自动恢复）",
                            p.local_port,
                            if is_udp { " UDP " } else { " TCP " },
                            p.name
                        ),
                        LogColor::Warn,
                    );
                }
            }
        }

        if let Err(e) = cfg.save(&self.cfg_path) {
            self.log_color(&format!("保存配置失败：{}", e), LogColor::Err);
            if !silent {
                msg_box(self.hwnd, &format!("保存配置失败：{}", e), "错误", MB_OK | MB_ICONERROR);
            }
            return;
        }

        self.log_color(
            &format!(
                "启 动：原生 Rust 客户端 v{}（兼容 frp 0.71 / 0.72，无需 frpc.exe）",
                APP_VERSION
            ),
            LogColor::Sub,
        );
        self.stopping = false;
        self.remote_addrs.clear();
        let sink: client::Sink = Arc::new(|ev: ClientEvent| match ev {
            ClientEvent::Log(text, color) => post_ui_event(UiEvent::Log(text, color)),
            ClientEvent::Status(kind, text) => post_ui_event(UiEvent::Status(kind, text)),
            ClientEvent::ProxyReady(name, addr) => post_ui_event(UiEvent::ProxyReady(name, addr)),
            ClientEvent::Finished(code) => post_ui_event(UiEvent::Finished(code)),
        });
        let handle = client::start(&cfg, self.shared.clone(), sink);
        self.client = Some(handle);
        self.set_status(1, "连接中…");
    }

    unsafe fn stop_tunnel(&mut self, manual: bool) {
        if self.client.is_none() {
            self.set_status(0, "未启动");
            return;
        }
        if manual {
            self.log_color("正在停止 frp 客户端 ...", LogColor::Warn);
        }
        self.stopping = true;
        if let Some(mut h) = self.client.take() {
            h.stop();
        }
        self.set_status(0, "未启动");
    }

    unsafe fn on_client_event(&mut self, ev: UiEvent) {
        match ev {
            UiEvent::Log(text, color) => self.log_raw(&text, color),
            UiEvent::Status(kind, text) => self.set_status(kind, &text),
            UiEvent::ProxyReady(name, addr) => {
                self.remote_addrs.insert(name, addr);
                self.refresh_list();
            }
            UiEvent::Finished(code) => {
                self.client = None;
                if self.stopping {
                    self.stopping = false;
                    self.set_status(0, "未启动");
                } else {
                    if code != 0 {
                        self.log_color(&format!("客户端已退出（代码 {}）", code), LogColor::Warn);
                    }
                    self.set_status(
                        if code == 0 { 0 } else { 3 },
                        if code == 0 { "未启动" } else { "已断开" },
                    );
                }
            }
        }
    }

    unsafe fn open_panel(&self) {
        let port = parse_int(&get_text(self.h_edit_webport));
        if !checked(self.h_chk_web) || port <= 0 {
            msg_box(self.hwnd, "本地管理面板未启用（在左侧勾选并设置端口）", "提示", MB_OK);
            return;
        }
        let url = format!("http://127.0.0.1:{}/", port);
        let op = wstr("open");
        let u = wstr(&url);
        let r = ShellExecuteW(
            self.hwnd,
            op.as_ptr(),
            u.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        );
        if (r as isize) <= 32 {
            msg_box(self.hwnd, &format!("打不开浏览器：{}", url), "打不开浏览器", MB_OK | MB_ICONWARNING);
        }
    }

    // ================= 界面状态记忆 =================
    unsafe fn save_ui(&self) {
        let mut wr: RECT = std::mem::zeroed();
        let (mut x, mut y, mut w, mut h) = (0, 0, 0, 0);
        if GetWindowRect(self.hwnd, &mut wr) != 0 {
            // 存的是窗口外框尺寸（与旧版 Form.Bounds 一致）
            x = wr.left;
            y = wr.top;
            w = wr.right - wr.left;
            h = wr.bottom - wr.top;
        }
        let st = UiState {
            auto_connect: checked(self.h_chk_auto),
            start_tray: checked(self.h_chk_tray),
            w,
            h,
            x,
            y,
        };
        st.save(&self.ui_path);
    }

    // ================= 托盘 =================
    unsafe fn tray_icon(&self) -> HICON {
        if self.icon != 0 {
            self.icon
        } else {
            LoadIconW(0, IDI_APPLICATION)
        }
    }

    unsafe fn tray_fill(&self, nid: &mut NOTIFYICONDATAW) {
        nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = self.hwnd;
        nid.uID = 1;
        nid.uCallbackMessage = WM_APP_TRAY;
        nid.hIcon = self.tray_icon();
    }

    unsafe fn tray_add(&mut self) {
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        self.tray_fill(&mut nid);
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        let tip = wstr(&format!("{} · {}", APP_NAME, self.status_text));
        let n = tip.len().min(127);
        nid.szTip[..n].copy_from_slice(&tip[..n]);
        Shell_NotifyIconW(NIM_ADD, &nid);
        self.tray_added = true;
    }

    unsafe fn tray_remove(&mut self) {
        if self.tray_added {
            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            self.tray_fill(&mut nid);
            Shell_NotifyIconW(NIM_DELETE, &nid);
            self.tray_added = false;
        }
    }

    unsafe fn tray_set_tip(&mut self, text: &str) {
        if !self.tray_added {
            return;
        }
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        self.tray_fill(&mut nid);
        nid.uFlags = NIF_TIP;
        let tip = wstr(text);
        let n = tip.len().min(127);
        nid.szTip[..n].copy_from_slice(&tip[..n]);
        Shell_NotifyIconW(NIM_MODIFY, &nid);
    }

    unsafe fn tray_balloon(&self, title: &str, body: &str) {
        if !self.tray_added {
            return;
        }
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        self.tray_fill(&mut nid);
        nid.uFlags = NIF_INFO;
        let t = wstr(title);
        let n = t.len().min(63);
        nid.szInfoTitle[..n].copy_from_slice(&t[..n]);
        let b = wstr(body);
        let n = b.len().min(255);
        nid.szInfo[..n].copy_from_slice(&b[..n]);
        nid.dwInfoFlags = NIIF_INFO;
        nid.Anonymous.uTimeout = 3000;
        Shell_NotifyIconW(NIM_MODIFY, &nid);
    }

    unsafe fn hide_to_tray(&mut self, show_tip: bool) {
        self.save_ui();
        ShowWindow(self.hwnd, SW_HIDE);
        if show_tip && !self.tray_tip_shown {
            self.tray_tip_shown = true;
            self.tray_balloon(
                APP_NAME,
                "已收进托盘，穿透继续运行。\r\n双击托盘图标可打开，右键菜单可退出。",
            );
        }
    }

    unsafe fn restore_from_tray(&mut self) {
        ShowWindow(self.hwnd, SW_SHOW);
        ShowWindow(self.hwnd, SW_RESTORE);
        SetForegroundWindow(self.hwnd);
        BringWindowToTop(self.hwnd);
    }

    unsafe fn tray_menu(&mut self) {
        let menu = CreatePopupMenu();
        let items: [(&str, usize); 4] = [
            ("显示主界面", 1),
            ("启动穿透", 2),
            ("停止穿透", 3),
            ("退出", 4),
        ];
        for (i, (text, id)) in items.iter().enumerate() {
            if i == 1 || i == 3 {
                AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
            }
            let w = wstr(text);
            AppendMenuW(menu, MF_STRING, *id, w.as_ptr());
        }
        let mut pt: POINT = std::mem::zeroed();
        GetCursorPos(&mut pt);
        SetForegroundWindow(self.hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_RETURNCMD,
            pt.x,
            pt.y,
            0,
            self.hwnd,
            std::ptr::null(),
        );
        PostMessageW(self.hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
        match cmd {
            1 => self.restore_from_tray(),
            2 => self.start_tunnel(false),
            3 => self.stop_tunnel(true),
            4 => {
                self.really_exit = true;
                PostMessageW(self.hwnd, WM_CLOSE, 0, 0);
            }
            _ => {}
        }
    }

    // ================= 绘制 =================
    unsafe fn on_paint(&mut self) {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let hdc = BeginPaint(self.hwnd, &mut ps);
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(self.hwnd, &mut rc);
        let w = rc.right;
        let h = rc.bottom;

        // 先铺满整窗底色。WM_ERASEBKGND 直接返回 1 不擦背景，如果这里不铺满，
        // 窗口尺寸变化 / 控件重新布局后旧位置不会重绘，Win11 下会留下复选框等残影。
        FillRect(hdc, &rc, self.br_bg);

        // 头部白底
        let head = RECT { left: 0, top: 0, right: w, bottom: self.s(64) };
        FillRect(hdc, &head, self.br_white);
        // 底部白底
        let foot = RECT { left: 0, top: h - self.s(56), right: w, bottom: h };
        FillRect(hdc, &foot, self.br_white);
        // 左侧卡片白底 + 边框
        FillRect(hdc, &self.card_rect, self.br_white);
        let pen = CreatePen(PS_SOLID, 1, C_BORDER);
        let old_pen = SelectObject(hdc, pen);
        let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH));
        Rectangle(hdc, self.card_rect.left, self.card_rect.top, self.card_rect.right, self.card_rect.bottom);
        SelectObject(hdc, old_brush);
        SelectObject(hdc, old_pen);
        DeleteObject(pen);

        // 卡片标题
        SetBkMode(hdc, TRANSPARENT);
        SelectObject(hdc, self.font_bold);
        SetTextColor(hdc, C_FG);
        let mut trc = RECT {
            left: self.card_rect.left + self.s(16),
            top: self.card_rect.top + self.s(14),
            right: self.card_rect.right - self.s(16),
            bottom: self.card_rect.top + self.s(36),
        };
        let title = wstr("服务器设置");
        DrawTextW(hdc, title.as_ptr(), -1, &mut trc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);

        EndPaint(self.hwnd, &ps);
    }

    unsafe fn on_draw_item(&mut self, dis: *const DRAWITEMSTRUCT) {
        let d = &*dis;
        let id = d.CtlID as usize;
        let kind = self.btn_meta.get(&d.hwndItem).map(|m| m.kind).unwrap_or(0);
        let disabled = (d.itemState & ODS_DISABLED) != 0;
        let hdc = d.hDC;
        let r = d.rcItem;

        // 先铺底色（按钮所在区域背景）
        let bg = if id == ID_BTN_ADD || id == ID_BTN_EDIT || id == ID_BTN_DEL || id == ID_BTN_COPY {
            C_BG
        } else {
            C_CARD
        };
        let bg_brush = if bg == C_BG { self.br_bg } else { self.br_white };
        FillRect(hdc, &r, bg_brush);

        let (fill, border, text_color) = match kind {
            1 => (
                if disabled { C_ACCENT_DIS } else { C_ACCENT },
                if disabled { C_ACCENT_DIS } else { C_ACCENT },
                if disabled { C_BG } else { rgb(255, 255, 255) },
            ),
            2 => (C_CARD, C_BORDER, if disabled { C_SUB } else { C_ERR }),
            _ => (C_CARD, C_BORDER, if disabled { C_SUB } else { C_FG }),
        };

        let brush = CreateSolidBrush(fill);
        let pen = CreatePen(PS_SOLID, 1, border);
        let old_brush = SelectObject(hdc, brush);
        let old_pen = SelectObject(hdc, pen);
        let rad = self.s(8);
        RoundRect(hdc, r.left, r.top, r.right, r.bottom, rad, rad);
        SelectObject(hdc, old_brush);
        SelectObject(hdc, old_pen);
        DeleteObject(brush);
        DeleteObject(pen);

        SelectObject(hdc, self.font_ui);
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, text_color);
        let text = get_text(d.hwndItem);
        let wt = wstr(&text);
        let mut tr = r;
        DrawTextW(
            hdc,
            wt.as_ptr(),
            -1,
            &mut tr,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    unsafe fn on_ctlcolor(&self, hdc: HDC, ctrl: HWND) -> LRESULT {
        let look = self.ctrl_look.get(&ctrl).copied().unwrap_or(CtrlLook {
            fg: C_FG,
            bg: C_BG,
            brush: self.br_bg,
        });
        let mut fg = look.fg;
        if IsWindowEnabled(ctrl) == 0 && look.bg == C_CARD && ctrl != self.h_status {
            // 禁用状态的输入框用灰字
            let cls = get_class(ctrl);
            if cls.eq_ignore_ascii_case("EDIT") {
                fg = C_SUB;
            }
        }
        SetTextColor(hdc, fg);
        SetBkColor(hdc, look.bg);
        look.brush as isize
    }

    // ================= 消息处理 =================
    unsafe fn on_command(&mut self, wparam: WPARAM, lparam: LPARAM) {
        let id = (wparam & 0xFFFF) as usize;
        let code = ((wparam >> 16) & 0xFFFF) as u32;
        let _ = lparam;
        match id {
            ID_ADDR => {
                if code == 0x0300 {
                    // EN_CHANGE
                    self.refresh_list();
                }
            }
            ID_CHKWEB => {
                if code == 0 {
                    self.update_web_enabled();
                }
            }
            ID_CHK_AUTOSTART => {
                if code == 0 && self.ui_ready {
                    let on = checked(self.h_chk_autostart);
                    if !set_autostart(on) {
                        msg_box(self.hwnd, "设置开机自启失败（可能没有权限）。", "提示", MB_OK | MB_ICONWARNING);
                        set_checked(self.h_chk_autostart, is_autostart_enabled());
                    } else {
                        self.log_color(
                            if on {
                                "已设置为开机自动启动。"
                            } else {
                                "已取消开机自动启动。"
                            },
                            LogColor::Ok,
                        );
                    }
                }
            }
            ID_BTN_SAVE => {
                if code == 0 && self.save_config(true) {
                    let p = self.cfg_path.display().to_string();
                    self.log_color(&format!("配置已保存：{}", p), LogColor::Ok);
                }
            }
            ID_BTN_START => {
                if code == 0 {
                    self.start_tunnel(false);
                }
            }
            ID_BTN_STOP => {
                if code == 0 {
                    self.stop_tunnel(true);
                }
            }
            ID_BTN_ADD => {
                if code == 0 {
                    self.add_proxy();
                }
            }
            ID_BTN_EDIT => {
                if code == 0 {
                    self.edit_proxy();
                }
            }
            ID_BTN_DEL => {
                if code == 0 {
                    self.del_proxy();
                }
            }
            ID_BTN_COPY => {
                if code == 0 {
                    self.copy_remote();
                }
            }
            ID_BTN_PANEL => {
                if code == 0 {
                    self.open_panel();
                }
            }
            ID_BTN_CLEAR => {
                if code == 0 {
                    set_text(self.h_log, "");
                    self.log_chars = 0;
                }
            }
            ID_CHK_TRAY => {}
            ID_CHK_AUTO => {}
            ID_CHK_SCROLL => {}
            _ => {}
        }
    }

    unsafe fn on_notify(&mut self, lparam: LPARAM) {
        let nmh = lparam as *const NMHDR;
        if nmh.is_null() {
            return;
        }
        let hwnd_from = (*nmh).hwndFrom;
        let code = (*nmh).code as i32;
        if hwnd_from == self.h_list {
            let nm = lparam as *const NMITEMACTIVATE;
            if code == NM_DBLCLK as i32 {
                if (*nm).iItem >= 0 {
                    if (*nm).iSubItem == 5 {
                        self.copy_remote();
                    } else {
                        self.edit_proxy();
                    }
                }
            } else if code == NM_RCLICK as i32 {
                if (*nm).iItem >= 0 {
                    // 选中右键的那一行
                    let mut it: LVITEMW = std::mem::zeroed();
                    it.stateMask = LVIS_SELECTED | LVIS_FOCUSED;
                    it.state = LVIS_SELECTED | LVIS_FOCUSED;
                    SendMessageW(self.h_list, LVM_SETITEMSTATE, (*nm).iItem as usize, &it as *const _ as isize);
                    let menu = CreatePopupMenu();
                    let m1 = wstr("复制公网地址");
                    AppendMenuW(menu, MF_STRING, 1, m1.as_ptr());
                    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
                    let m2 = wstr("编辑这条映射");
                    let m3 = wstr("删除这条映射");
                    AppendMenuW(menu, MF_STRING, 2, m2.as_ptr());
                    AppendMenuW(menu, MF_STRING, 3, m3.as_ptr());
                    let mut pt: POINT = std::mem::zeroed();
                    GetCursorPos(&mut pt);
                    SetForegroundWindow(self.hwnd);
                    let cmd = TrackPopupMenu(
                        menu,
                        TPM_RIGHTBUTTON | TPM_RETURNCMD,
                        pt.x,
                        pt.y,
                        0,
                        self.hwnd,
                        std::ptr::null(),
                    );
                    PostMessageW(self.hwnd, WM_NULL, 0, 0);
                    DestroyMenu(menu);
                    match cmd {
                        1 => self.copy_remote(),
                        2 => self.edit_proxy(),
                        3 => self.del_proxy(),
                        _ => {}
                    }
                }
            }
        }
    }

    unsafe fn on_tray(&mut self, lparam: LPARAM) {
        let ev = (lparam & 0xFFFF) as u32;
        if ev == WM_LBUTTONDBLCLK {
            self.restore_from_tray();
        } else if ev == WM_RBUTTONUP || ev == WM_CONTEXTMENU {
            self.tray_menu();
        }
    }

    unsafe fn on_close(&mut self) -> LRESULT {
        if !self.really_exit {
            self.hide_to_tray(true);
            return 0;
        }
        if self.client.is_some() {
            let yes = msg_box(
                self.hwnd,
                "穿透正在运行，退出将断开连接。确定退出？",
                "退出",
                MB_YESNO | MB_ICONQUESTION,
            );
            if yes != IDYES {
                return 0;
            }
            self.stop_tunnel(false);
        }
        self.save_ui();
        self.tray_remove();
        DestroyWindow(self.hwnd);
        0
    }

    unsafe fn on_timer(&mut self, id: usize) {
        match id {
            1 => {
                KillTimer(self.hwnd, 1);
                self.ui_ready = true;
                let cfg = self.collect();
                if self.auto_connect && cfg.validate().is_empty() {
                    self.start_tunnel(true);
                }
            }
            2 => {
                KillTimer(self.hwnd, 2);
                self.hint_flash_until = None;
                set_text(self.h_hint, &self.hint_base);
                self.set_hint_color(C_SUB);
            }
            _ => {}
        }
    }

    unsafe fn handle(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_SIZE => {
                self.relayout();
                0
            }
            WM_GETMINMAXINFO => {
                let mmi = lp as *mut MINMAXINFO;
                if !mmi.is_null() {
                    (*mmi).ptMinTrackSize.x = self.s(840);
                    (*mmi).ptMinTrackSize.y = self.s(680);
                }
                0
            }
            WM_PAINT => {
                self.on_paint();
                0
            }
            WM_ERASEBKGND => 1,
            WM_CTLCOLORSTATIC | WM_CTLCOLORBTN | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
                self.on_ctlcolor(wp as HDC, lp as HWND)
            }
            WM_COMMAND => {
                self.on_command(wp, lp);
                0
            }
            WM_NOTIFY => {
                self.on_notify(lp);
                0
            }
            WM_DRAWITEM => {
                self.on_draw_item(lp as *const DRAWITEMSTRUCT);
                1
            }
            WM_TIMER => {
                self.on_timer(wp);
                0
            }
            WM_APP_EVENT => {
                loop {
                    let ev = { ui_queue().lock().unwrap().pop_front() };
                    match ev {
                        Some(e) => self.on_client_event(e),
                        None => break,
                    }
                }
                0
            }
            WM_APP_TRAY => {
                self.on_tray(lp);
                0
            }
            WM_CLOSE => self.on_close(),
            WM_QUERYENDSESSION => {
                self.really_exit = true;
                1
            }
            WM_ENDSESSION => {
                if wp != 0 {
                    self.really_exit = true;
                    self.save_ui();
                    self.stop_tunnel(false);
                    self.tray_remove();
                    DestroyWindow(self.hwnd);
                }
                0
            }
            WM_DESTROY => {
                KillTimer(self.hwnd, 1);
                KillTimer(self.hwnd, 2);
                self.tray_remove();
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(self.hwnd, msg, wp, lp),
        }
    }
}

// 取窗口类名
unsafe fn get_class(hwnd: HWND) -> String {
    let mut buf = [0u16; 64];
    let n = GetClassNameW(hwnd, buf.as_mut_ptr(), 64);
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

unsafe fn set_clipboard(owner: HWND, text: &str) -> bool {
    if OpenClipboard(owner) == 0 {
        return false;
    }
    EmptyClipboard();
    let w = wstr(text);
    let bytes = w.len() * 2;
    let h = GlobalAlloc(GMEM_MOVEABLE, bytes);
    if h == 0 {
        CloseClipboard();
        return false;
    }
    let p = GlobalLock(h) as *mut u16;
    if p.is_null() {
        CloseClipboard();
        return false;
    }
    std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
    GlobalUnlock(h);
    let ok = SetClipboardData(CF_UNICODETEXT, h) != 0;
    CloseClipboard();
    ok
}

// ================= 窗口过程 =================
unsafe extern "system" fn main_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let app = &mut *ptr;
    app.handle(msg, wp, lp)
}

/// 口令输入框：屏蔽复制 / 剪切 / 右键菜单，只能输入（含粘贴、退格）。
unsafe extern "system" fn secret_edit_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    const WM_COPY_U: u32 = 0x0301;
    const WM_CUT_U: u32 = 0x0300;
    const WM_CONTEXTMENU_U: u32 = 0x007B;
    if msg == WM_COPY_U || msg == WM_CUT_U || msg == WM_CONTEXTMENU_U {
        return 0;
    }
    let old = OLD_SECRET_PROC.load(Ordering::Relaxed);
    if old != 0 {
        let f: WNDPROC = std::mem::transmute(old);
        return CallWindowProcW(f, hwnd, msg, wp, lp);
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

/// 列表控件：Ctrl+C 复制公网地址。
unsafe extern "system" fn list_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_KEYDOWN && wp == 'C' as usize {
        let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
        if ctrl {
            PostMessageW(GetParent(hwnd), WM_COMMAND, ID_BTN_COPY, 0);
            return 0;
        }
    }
    let old = OLD_LIST_PROC.load(Ordering::Relaxed);
    if old != 0 {
        let f: WNDPROC = std::mem::transmute(old);
        return CallWindowProcW(f, hwnd, msg, wp, lp);
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

// ================= 新增 / 编辑映射 对话框 =================
const C_HINT: u32 = 0x009C_938C; // 浅一点的提示文字

const MASK_TCPUDP: u8 = 1;
const MASK_DOMAIN: u8 = 2;
const MASK_HTTP: u8 = 4;

struct DialogRow {
    label: HWND,
    hint: HWND,
    ctrl: HWND,
    mask: u8,
    combo: bool,
}

struct DialogState {
    hwnd: HWND,
    sc: f32,
    client_w: i32,
    outer_w: i32,
    nc_h: i32,
    rows: Vec<DialogRow>,
    t_name: HWND,
    c_type: HWND,
    t_ip: HWND,
    t_lport: HWND,
    t_rport: HWND,
    t_domains: HWND,
    t_subdomain: HWND,
    t_locations: HWND,
    t_httpuser: HWND,
    t_httppwd: HWND,
    t_hostrewrite: HWND,
    btn_ok: HWND,
    btn_cancel: HWND,
    result: Option<ProxyItem>,
}

unsafe fn dlg_mk(
    hwnd: HWND,
    hinst: HMODULE,
    class: &str,
    text: &str,
    style: u32,
    ex: u32,
    id: usize,
    font: HFONT,
) -> HWND {
    let c = wstr(class);
    let t = wstr(text);
    let h = CreateWindowExW(
        ex,
        c.as_ptr(),
        t.as_ptr(),
        WS_CHILD | WS_VISIBLE | style,
        0,
        0,
        10,
        10,
        hwnd,
        id as HMENU,
        hinst,
        std::ptr::null(),
    );
    if font != 0 {
        SendMessageW(h, WM_SETFONT, font as usize, 1);
    }
    h
}

/// 按当前选中的映射类型重新排布对话框：tcp/udp 显示远程端口；http/https 显示域名；http 额外显示路径/认证/Host 重写。
unsafe fn dlg_relayout(st: &mut DialogState) {
    let ty_idx = SendMessageW(st.c_type, 0x0147 /*CB_GETCURSEL*/, 0, 0) as i32;
    let s = |v: i32| -> i32 { (v as f32 * st.sc).round() as i32 };
    let x0 = s(20);
    let fw = s(250);
    let w = st.client_w;
    let hx = x0 + fw + s(14);
    let hint_w = std::cmp::max(s(80), w - hx - s(12));
    let mut y = s(14);
    for row in &st.rows {
        let vis = match row.mask {
            0 => true,
            MASK_TCPUDP => ty_idx <= 1,
            MASK_DOMAIN => ty_idx >= 2,
            MASK_HTTP => ty_idx == 2,
            _ => true,
        };
        for h in [row.label, row.hint, row.ctrl] {
            if h != 0 {
                ShowWindow(h, if vis { SW_SHOW } else { SW_HIDE });
            }
        }
        if !vis {
            continue;
        }
        MoveWindow(row.label, x0, y, fw, s(16), 1);
        if row.combo {
            // 下拉框窗口高度要含展开列表；收起时只显示顶部一条，下面的控件在 Z 序上盖住空白区，不影响观感
            MoveWindow(row.ctrl, x0, y + s(18), fw, s(96), 1);
        } else {
            MoveWindow(row.ctrl, x0, y + s(18), fw, s(24), 1);
        }
        MoveWindow(row.hint, hx, y + s(1), hint_w, s(32), 1);
        y += s(48);
    }
    let client_h = y + s(72);
    let outer_h = client_h + st.nc_h;
    SetWindowPos(
        st.hwnd,
        0,
        0,
        0,
        st.outer_w,
        outer_h,
        SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
    );
    MoveWindow(st.btn_ok, w - s(236), client_h - s(52), s(96), s(32), 1);
    MoveWindow(st.btn_cancel, w - s(124), client_h - s(52), s(96), s(32), 1);
}

unsafe fn dlg_accept(st: &mut DialogState) {
    let hwnd = st.hwnd;
    let name = get_text(st.t_name).trim().to_string();
    if name.is_empty() {
        msg_box(hwnd, "请填写名称", "提示", MB_OK | MB_ICONWARNING);
        return;
    }
    let sel = SendMessageW(st.c_type, 0x0147 /*CB_GETCURSEL*/, 0, 0) as i32;
    let ptype = match sel {
        1 => "udp",
        2 => "http",
        3 => "https",
        _ => "tcp",
    };
    let lp = parse_int(&get_text(st.t_lport));
    if lp <= 0 || lp > 65535 {
        msg_box(hwnd, "本地端口需为 1-65535 的数字", "提示", MB_OK | MB_ICONWARNING);
        return;
    }
    let rp = parse_int(&get_text(st.t_rport));
    if ptype == "tcp" || ptype == "udp" {
        if rp <= 0 || rp > 65535 {
            msg_box(hwnd, "远程端口需为 1-65535 的数字", "提示", MB_OK | MB_ICONWARNING);
            return;
        }
    }
    let domains = get_text(st.t_domains).trim().to_string();
    let subdomain = get_text(st.t_subdomain).trim().to_string();
    let locations = get_text(st.t_locations).trim().to_string();
    if ptype == "http" || ptype == "https" {
        if split_list(&domains).is_empty() && subdomain.is_empty() {
            msg_box(
                hwnd,
                "http / https 映射至少要填写一个自定义域名或子域名",
                "提示",
                MB_OK | MB_ICONWARNING,
            );
            return;
        }
        if subdomain.contains('.') || subdomain.contains('*') {
            msg_box(
                hwnd,
                "子域名不能包含 . 或 *，只填前缀（如 dev）；完整域名请填在自定义域名里",
                "提示",
                MB_OK | MB_ICONWARNING,
            );
            return;
        }
        if ptype == "http" {
            for loc in split_list(&locations) {
                if !loc.starts_with('/') {
                    msg_box(
                        hwnd,
                        &format!("访问路径「{}」需以 / 开头（例如 /api）", loc),
                        "提示",
                        MB_OK | MB_ICONWARNING,
                    );
                    return;
                }
            }
        }
    }
    let ip = get_text(st.t_ip).trim().to_string();
    st.result = Some(ProxyItem {
        name,
        ptype: ptype.to_string(),
        local_ip: if ip.is_empty() { "127.0.0.1".to_string() } else { ip },
        local_port: lp,
        remote_port: if ptype == "tcp" || ptype == "udp" { rp } else { 0 },
        custom_domains: domains,
        subdomain,
        locations: if ptype == "http" { locations } else { String::new() },
        http_user: if ptype == "http" {
            get_text(st.t_httpuser).trim().to_string()
        } else {
            String::new()
        },
        http_pwd: if ptype == "http" { get_text(st.t_httppwd) } else { String::new() },
        host_header_rewrite: if ptype == "http" {
            get_text(st.t_hostrewrite).trim().to_string()
        } else {
            String::new()
        },
    });
    DestroyWindow(hwnd);
}

unsafe extern "system" fn dialog_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DialogState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let st = &mut *ptr;
    match msg {
        WM_COMMAND => {
            let id = (wp & 0xFFFF) as usize;
            let code = ((wp >> 16) & 0xFFFF) as u32;
            if id == IDOK as usize {
                dlg_accept(st);
                return 0;
            } else if id == IDCANCEL as usize {
                DestroyWindow(hwnd);
                return 0;
            } else if id == 202 && code == 1 {
                // 类型下拉框切换：显示/隐藏对应字段并调整窗口高度
                dlg_relayout(st);
                return 0;
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORBTN => {
            let hdc = wp as HDC;
            let ctrl = lp as HWND;
            let lk = DIALOG_LOOK.lock().unwrap();
            let fg = lk.get(&ctrl).copied().unwrap_or(C_SUB);
            drop(lk);
            SetTextColor(hdc, fg);
            SetBkColor(hdc, C_CARD);
            GetStockObject(WHITE_BRUSH) as LRESULT
        }
        WM_CTLCOLORLISTBOX => {
            // 下拉列表白底
            let hdc = wp as HDC;
            SetTextColor(hdc, C_FG);
            SetBkColor(hdc, C_CARD);
            GetStockObject(WHITE_BRUSH) as LRESULT
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

static DIALOG_LOOK: std::sync::LazyLock<Mutex<HashMap<isize, u32>>> = std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));
static DLG_FONTS: Mutex<Vec<HFONT>> = Mutex::new(Vec::new());

unsafe fn run_proxy_dialog(
    parent: HWND,
    hinst: HMODULE,
    sc: f32,
    src: Option<&ProxyItem>,
    suggest: i32,
) -> Option<ProxyItem> {
    let s = |v: i32| -> i32 { (v as f32 * sc).round() as i32 };
    let client_w = s(500);
    let d = src.cloned().unwrap_or(ProxyItem {
        ptype: "tcp".to_string(),
        local_ip: "127.0.0.1".to_string(),
        remote_port: if suggest > 0 { suggest } else { 8000 },
        ..Default::default()
    });
    let ty_idx = match d.normalized_type().as_str() {
        "udp" => 1,
        "http" => 2,
        "https" => 3,
        _ => 0,
    };
    // 初始可见行数（用于居中）：始终 4 行 + 对应类型字段
    let rows_visible = 4
        + if ty_idx <= 1 { 1 } else { 2 }
        + if ty_idx == 2 { 4 } else { 0 };
    let init_client_h = s(14) + (rows_visible as i32) * s(48) + s(72);

    let ex = WS_EX_DLGMODALFRAME | WS_EX_CONTROLPARENT;
    let style = WS_POPUP | WS_CAPTION | WS_SYSMENU;
    let mut rc = RECT { left: 0, top: 0, right: client_w, bottom: init_client_h };
    AdjustWindowRectEx(&mut rc, style, 0, ex);
    let outer_w = rc.right - rc.left;
    let outer_h = rc.bottom - rc.top;
    let nc_h = outer_h - init_client_h;
    let mut pr: RECT = std::mem::zeroed();
    GetWindowRect(parent, &mut pr);
    let x = pr.left + ((pr.right - pr.left) - outer_w) / 2;
    let y = pr.top + ((pr.bottom - pr.top) - outer_h) / 2;

    let cls = wstr("FrpClientDialog");
    let title = wstr(if src.is_some() { "编辑映射" } else { "新增映射" });
    let hwnd = CreateWindowExW(
        ex,
        cls.as_ptr(),
        title.as_ptr(),
        style,
        x,
        y,
        outer_w,
        outer_h,
        parent,
        0,
        hinst,
        std::ptr::null(),
    );
    if hwnd == 0 {
        return None;
    }

    let mk_font = |px: i32, weight: i32| -> HFONT {
        let face = wstr("Microsoft YaHei UI");
        CreateFontW(-((px as f32 * sc).round() as i32), 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr())
    };
    let font = mk_font(12, 400);
    let font_bold = mk_font(12, 700);
    let font_small = mk_font(11, 400);
    DLG_FONTS.lock().unwrap().extend([font, font_bold, font_small]);

    let mk_label = |text: &str, f: HFONT, color: u32, wrap: bool| -> HWND {
        let l = dlg_mk(
            hwnd,
            hinst,
            "STATIC",
            text,
            if wrap { 0 } else { 0x200 },
            0,
            0,
            f,
        );
        DIALOG_LOOK.lock().unwrap().insert(l, color);
        l
    };
    let mk_edit = |text: &str, id: usize| -> HWND {
        let e = dlg_mk(
            hwnd,
            hinst,
            "EDIT",
            text,
            WS_TABSTOP | 0x80,
            WS_EX_CLIENTEDGE,
            id,
            font,
        );
        SendMessageW(e, 0x00C5 /*EM_LIMITTEXT*/, 512, 0);
        DIALOG_LOOK.lock().unwrap().insert(e, C_FG);
        e
    };

    // ---- 创建所有控件 ----
    let t_name = mk_edit(&d.name, 201);
    let c_type = dlg_mk(
        hwnd,
        hinst,
        "COMBOBOX",
        "",
        WS_TABSTOP | (CBS_DROPDOWNLIST as u32) | WS_VSCROLL,
        0,
        202,
        font,
    );
    for (i, t) in ["tcp", "udp", "http", "https"].iter().enumerate() {
        let w = wstr(t);
        SendMessageW(c_type, 0x0143 /*CB_ADDSTRING*/, 0, w.as_ptr() as isize);
        let _ = i;
    }
    SendMessageW(c_type, 0x014E /*CB_SETCURSEL*/, ty_idx as usize, 0);

    let ip_default = if d.local_ip.trim().is_empty() { "127.0.0.1" } else { d.local_ip.trim() };
    let t_ip = mk_edit(ip_default, 203);
    let lp = if d.local_port > 0 { d.local_port.to_string() } else { String::new() };
    let t_lport = mk_edit(&lp, 204);
    let rp = if d.remote_port > 0 { d.remote_port.to_string() } else { String::new() };
    let t_rport = mk_edit(&rp, 205);
    let t_domains = mk_edit(&d.custom_domains, 206);
    let t_subdomain = mk_edit(&d.subdomain, 207);
    let t_locations = mk_edit(&d.locations, 208);
    let t_httpuser = mk_edit(&d.http_user, 209);
    let t_httppwd = mk_edit(&d.http_pwd, 210);
    let t_hostrewrite = mk_edit(&d.host_header_rewrite, 211);

    let btn_ok = dlg_mk(
        hwnd,
        hinst,
        "BUTTON",
        "确定",
        WS_TABSTOP | (BS_DEFPUSHBUTTON as u32),
        0,
        IDOK as usize,
        font_bold,
    );
    let btn_cancel = dlg_mk(
        hwnd,
        hinst,
        "BUTTON",
        "取消",
        WS_TABSTOP | (BS_PUSHBUTTON as u32),
        0,
        IDCANCEL as usize,
        font,
    );

    // ---- 行定义：标签 / 输入框 / 提示 / 可见条件 ----
    let rows = vec![
        DialogRow {
            label: mk_label("名称", font_small, C_SUB, false),
            hint: mk_label("用于区分不同映射，如 web-tcp", font_small, C_HINT, true),
            ctrl: t_name,
            mask: 0,
            combo: false,
        },
        DialogRow {
            label: mk_label("类型", font_small, C_SUB, false),
            hint: mk_label("tcp/udp 走端口；http/https 走域名", font_small, C_HINT, true),
            ctrl: c_type,
            mask: 0,
            combo: true,
        },
        DialogRow {
            label: mk_label("本地地址", font_small, C_SUB, false),
            hint: mk_label("本机服务填 127.0.0.1；其他设备填其内网 IP", font_small, C_HINT, true),
            ctrl: t_ip,
            mask: 0,
            combo: false,
        },
        DialogRow {
            label: mk_label("本地端口", font_small, C_SUB, false),
            hint: mk_label("要暴露的本机服务端口", font_small, C_HINT, true),
            ctrl: t_lport,
            mask: 0,
            combo: false,
        },
        DialogRow {
            label: mk_label("远程端口", font_small, C_SUB, false),
            hint: mk_label("服务器对外端口，tcp/udp 可共用同一端口号", font_small, C_HINT, true),
            ctrl: t_rport,
            mask: MASK_TCPUDP,
            combo: false,
        },
        DialogRow {
            label: mk_label("自定义域名", font_small, C_SUB, false),
            hint: mk_label("多个用逗号分隔，如 a.example.com, b.example.com", font_small, C_HINT, true),
            ctrl: t_domains,
            mask: MASK_DOMAIN,
            combo: false,
        },
        DialogRow {
            label: mk_label("子域名", font_small, C_SUB, false),
            hint: mk_label("配合服务端 subDomainHost，只填前缀如 dev", font_small, C_HINT, true),
            ctrl: t_subdomain,
            mask: MASK_DOMAIN,
            combo: false,
        },
        DialogRow {
            label: mk_label("访问路径", font_small, C_SUB, false),
            hint: mk_label("可选，多个用逗号分隔，如 /api, /web（都要 / 开头）", font_small, C_HINT, true),
            ctrl: t_locations,
            mask: MASK_HTTP,
            combo: false,
        },
        DialogRow {
            label: mk_label("HTTP 用户名", font_small, C_SUB, false),
            hint: mk_label("可选，访问时需输入该用户名（Basic 认证）", font_small, C_HINT, true),
            ctrl: t_httpuser,
            mask: MASK_HTTP,
            combo: false,
        },
        DialogRow {
            label: mk_label("HTTP 密码", font_small, C_SUB, false),
            hint: mk_label("可选，与用户名配套的访问密码", font_small, C_HINT, true),
            ctrl: t_httppwd,
            mask: MASK_HTTP,
            combo: false,
        },
        DialogRow {
            label: mk_label("Host 重写", font_small, C_SUB, false),
            hint: mk_label("可选，转发时改写 Host，如 127.0.0.1:8080", font_small, C_HINT, true),
            ctrl: t_hostrewrite,
            mask: MASK_HTTP,
            combo: false,
        },
    ];

    let mut st = Box::new(DialogState {
        hwnd,
        sc,
        client_w,
        outer_w,
        nc_h,
        rows,
        t_name,
        c_type,
        t_ip,
        t_lport,
        t_rport,
        t_domains,
        t_subdomain,
        t_locations,
        t_httpuser,
        t_httppwd,
        t_hostrewrite,
        btn_ok,
        btn_cancel,
        result: None,
    });
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, &mut *st as *mut DialogState as isize);
    dlg_relayout(&mut *st);

    ShowWindow(hwnd, SW_SHOW);
    SetFocus(t_name);
    SendMessageW(t_name, 0x00B1 /*EM_SETSEL*/, 0, -1);

    // 模态消息循环
    EnableWindow(parent, 0);
    let mut msg: MSG = std::mem::zeroed();
    while IsWindow(hwnd) != 0 {
        if GetMessageW(&mut msg, 0, 0, 0) <= 0 {
            break;
        }
        if IsDialogMessageW(hwnd, &msg) == 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    EnableWindow(parent, 1);
    SetForegroundWindow(parent);

    {
        let mut fonts = DLG_FONTS.lock().unwrap();
        for f in fonts.drain(..) {
            DeleteObject(f);
        }
    }
    DIALOG_LOOK.lock().unwrap().clear();
    let result = st.result.clone();
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
    drop(st);
    result
}

impl App {
    unsafe fn proxy_dialog(&mut self, src: Option<&ProxyItem>, suggest: i32) -> Option<ProxyItem> {
        run_proxy_dialog(self.hwnd, self.hinst, self.sc, src, suggest)
    }
}

// ================= 入口 =================
pub fn run() {
    unsafe {
        let _ = SetProcessDpiAwareness(PROCESS_SYSTEM_DPI_AWARE);

        // 单实例
        let mname = wstr("Local\\FrpClientRustXiaoen");
        let m = CreateMutexW(std::ptr::null(), 0, mname.as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let t = wstr("FRP 客户端已经在运行了。");
            let c = wstr(APP_NAME);
            MessageBoxW(0, t.as_ptr(), c.as_ptr(), MB_OK | MB_ICONINFORMATION);
            if m != 0 {
                CloseHandle(m);
            }
            return;
        }

        // RichEdit 控件库
        let rich = wstr("Msftedit.dll");
        LoadLibraryW(rich.as_ptr());

        let icc = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: (ICC_LISTVIEW_CLASSES | ICC_STANDARD_CLASSES) as u32,
        };
        InitCommonControlsEx(&icc);

        let hinst = GetModuleHandleW(std::ptr::null());

        // DPI
        let hdc_screen = GetDC(0);
        let dpi = GetDeviceCaps(hdc_screen, 88 /* LOGPIXELSX */).max(96);
        ReleaseDC(0, hdc_screen);
        let sc = dpi as f32 / 96.0;

        // 图标
        let icon = {
            let ic = LoadIconW(hinst, 1usize as *const u16);
            if ic == 0 {
                LoadIconW(0, IDI_APPLICATION)
            } else {
                ic
            }
        };

        // 类注册
        let cursor = LoadCursorW(0, IDC_ARROW);
        let class_name = wstr("FrpClientMainRust");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(main_wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: icon,
            hCursor: cursor,
            hbrBackground: CreateSolidBrush(C_BG),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class_name.as_ptr(),
        };
        RegisterClassW(&wc);

        let dlg_class = wstr("FrpClientDialog");
        let wc2 = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(dialog_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: icon,
            hCursor: cursor,
            hbrBackground: CreateSolidBrush(C_CARD),
            lpszMenuName: std::ptr::null(),
            lpszClassName: dlg_class.as_ptr(),
        };
        RegisterClassW(&wc2);

        // 初始尺寸
        let cfg_dir = crate::config::config_dir();
        let cfg_path = cfg_dir.join(CFG_NAME);
        let ui_path = cfg_dir.join(UI_NAME);
        let ui_state = UiState::load(&ui_path);
        let mut init_w = if ui_state.w > 0 { ui_state.w } else { (940.0 * sc).round() as i32 };
        let mut init_h = if ui_state.h > 0 { ui_state.h } else { (720.0 * sc).round() as i32 };
        // 屏幕工作区限制
        let mut wa: RECT = std::mem::zeroed();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut wa as *mut _ as *mut _, 0);
        let wa_w = wa.right - wa.left;
        let wa_h = wa.bottom - wa.top;
        if init_w > (wa_w as f32 * 0.95) as i32 {
            init_w = (wa_w as f32 * 0.95) as i32;
        }
        if init_h > (wa_h as f32 * 0.95) as i32 {
            init_h = (wa_h as f32 * 0.95) as i32;
        }
        let mut init_x = if ui_state.x != 0 { ui_state.x } else { wa.left + (wa_w - init_w) / 2 };
        let mut init_y = if ui_state.y != 0 { ui_state.y } else { wa.top + (wa_h - init_h) / 2 };
        if init_x < wa.left {
            init_x = wa.left;
        }
        if init_y < wa.top {
            init_y = wa.top;
        }
        if init_x + init_w > wa.right {
            init_x = wa.right - init_w;
        }
        if init_y + init_h > wa.bottom {
            init_y = wa.bottom - init_h;
        }

        let style = WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN;
        let ex = WS_EX_CONTROLPARENT;
        let title = wstr(&format!("{} v{}", APP_NAME, APP_VERSION));
        let hwnd = CreateWindowExW(
            ex,
            class_name.as_ptr(),
            title.as_ptr(),
            style,
            init_x,
            init_y,
            init_w,
            init_h,
            0,
            0,
            hinst,
            std::ptr::null(),
        );
        if hwnd == 0 {
            return;
        }

        // 创建 App
        let font_ui = CreateFontW(-(12.0 * sc).round() as i32, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, wstr("Microsoft YaHei UI").as_ptr());
        let font_small = CreateFontW(-(11.0 * sc).round() as i32, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, wstr("Microsoft YaHei UI").as_ptr());
        let font_bold = CreateFontW(-(12.0 * sc).round() as i32, 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 5, 0, wstr("Microsoft YaHei UI").as_ptr());
        let font_title = CreateFontW(-(19.0 * sc).round() as i32, 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 5, 0, wstr("Microsoft YaHei UI").as_ptr());
        let font_mono = CreateFontW(-(12.0 * sc).round() as i32, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, wstr("Consolas").as_ptr());
        let font_lamp = CreateFontW(-(16.0 * sc).round() as i32, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, wstr("Microsoft YaHei UI").as_ptr());

        let mut app = Box::new(App {
            hwnd,
            hinst,
            sc,
            cfg_path: cfg_path.clone(),
            ui_path: ui_path.clone(),
            proxies: Vec::new(),
            client: None,
            shared: SharedState::default(),
            stopping: false,
            ui_ready: false,
            really_exit: false,
            auto_connect: ui_state.auto_connect,
            start_tray: ui_state.start_tray,
            h_title: 0,
            h_sub: 0,
            h_lamp: 0,
            h_status: 0,
            h_btn_panel: 0,
            h_lbl_addr: 0,
            h_edit_addr: 0,
            h_lbl_port: 0,
            h_edit_port: 0,
            h_lbl_token: 0,
            h_edit_token: 0,
            h_chk_web: 0,
            h_lbl_proto: 0,
            h_combo_proto: 0,
            h_lbl_webport: 0,
            h_edit_webport: 0,
            h_lbl_webuser: 0,
            h_edit_webuser: 0,
            h_lbl_webpass: 0,
            h_edit_webpass: 0,
            h_hint_card: 0,
            h_lbl_proxy: 0,
            h_btn_add: 0,
            h_btn_edit: 0,
            h_btn_del: 0,
            h_list: 0,
            h_hint: 0,
            h_btn_copy: 0,
            h_lbl_log: 0,
            h_chk_scroll: 0,
            h_btn_clear: 0,
            h_log: 0,
            h_chk_auto: 0,
            h_chk_autostart: 0,
            h_chk_tray: 0,
            h_btn_save: 0,
            h_btn_start: 0,
            h_btn_stop: 0,
            font_ui,
            font_small,
            font_bold,
            font_title,
            font_mono,
            font_lamp,
            br_bg: CreateSolidBrush(C_BG),
            br_white: CreateSolidBrush(C_CARD),
            br_logbg: CreateSolidBrush(C_LOG_BG),
            ctrl_look: HashMap::new(),
            btn_meta: HashMap::new(),
            icon,
            tray_added: false,
            tray_tip_shown: false,
            status_kind: 0,
            status_text: "未启动".to_string(),
            log_chars: 0,
            remote_addrs: HashMap::new(),
            hint_flash_until: None,
            hint_base: String::new(),
            card_rect: RECT { left: 0, top: 0, right: 0, bottom: 0 },
        });

        app.create_children();
        let app_ptr: *mut App = &mut *app;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, app_ptr as isize);
        UI_HWND.store(hwnd, Ordering::Relaxed);

        // 初始化数据
        app.load_config();
        app.refresh_list();
        app.set_status(0, "未启动");
        app.tray_add();
        app.log_color(
            &format!("配置目录：{}", cfg_dir.display()),
            LogColor::Sub,
        );
        app.log_color(
            &format!(
                "客户端：原生 Rust 实现 v{}（内置 frp 协议，无需 frpc.exe / .NET）",
                APP_VERSION
            ),
            LogColor::Sub,
        );
        app.relayout();

        if app.start_tray {
            // 直接进托盘，不弹窗口
        } else {
            ShowWindow(hwnd, SW_SHOW);
            UpdateWindow(hwnd);
        }
        SetTimer(hwnd, 1, 150, None);

        // 消息循环
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, 0, 0, 0) > 0 {
            if IsDialogMessageW(hwnd, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        UI_HWND.store(0, Ordering::Relaxed);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        drop(app);
        if m != 0 {
            CloseHandle(m);
        }
    }
}
