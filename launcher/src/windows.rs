use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::mem::size_of;
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DrawTextW, EndPaint, FillRect, GetStockObject,
    InvalidateRect, SelectObject, SetBkColor, SetBkMode, SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DEFAULT_GUI_FONT, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_RIGHT,
    DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, FF_MODERN, FIXED_PITCH, HBRUSH, HDC, HFONT, HGDIOBJ,
    OUT_DEFAULT_PRECIS, PAINTSTRUCT, TRANSPARENT,
};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::GdiPlus::{
    GdipAddPathArcI, GdipClosePathFigure, GdipCreateBitmapFromFile, GdipCreateFromHDC,
    GdipCreateLineBrushFromRectI, GdipCreatePath, GdipCreatePen1, GdipCreateSolidFill,
    GdipDeleteBrush, GdipDeleteGraphics, GdipDeletePath, GdipDeletePen,
    GdipDrawImageRectI, GdipDrawLineI, GdipDrawPath, GdipFillPath, GdipFillRectangleI,
    GdipSetInterpolationMode, GdipSetSmoothingMode, GdiplusStartup, GdiplusStartupInput,
    FillModeAlternate, GpBitmap, GpBrush, GpGraphics, GpImage, GpLineGradient, GpPath, GpPen,
    GpSolidFill, InterpolationModeHighQualityBicubic, LinearGradientModeVertical, Rect,
    SmoothingModeAntiAlias, UnitPixel, WrapModeTile,
};
use windows_sys::Win32::UI::Controls::{SetWindowTheme, DRAWITEMSTRUCT, ODS_DISABLED, ODS_FOCUS, ODS_GRAYED, ODS_SELECTED};
use windows_sys::Win32::System::Console::SetConsoleTitleW;
use windows_sys::Win32::System::JobObjects::*;
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, MIB_TCPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::{GetVersionExW, OSVERSIONINFOW};
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows_sys::Win32::UI::Shell::{
    IsUserAnAdmin, ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::config::{load_online_config, Ports};
use crate::rotation::{self, RotatingFile};
use crate::{
    detect_lan_candidates, log_line, resolve_ipv4, sha256_file, LanCandidate, EXPECTED_DAL_EXE_SHA,
    EXPECTED_DAL_PATCH_SHA, EXPECTED_DAL_RUN_SHA,
};

const ID_HOST_IP: i32 = 101;
const ID_JOIN_HOST: i32 = 102;
const ID_PERSIST: i32 = 103;
const ID_LAUNCH_CLIENT: i32 = 104;
const ID_HOST_ADAPTER: i32 = 105;
const ID_PORT_LOGIN: i32 = 201;
const ID_PORT_WORLD: i32 = 202;
const ID_PORT_GAME: i32 = 203;
const ID_PORT_PATCH: i32 = 204;
const ID_BTN_HOST: i32 = 301;
const ID_BTN_JOIN: i32 = 302;
const ID_BTN_FIREWALL: i32 = 303;
const ID_BTN_CANCEL: i32 = 304;
const ID_BTN_FIREWALL_HOSTING: i32 = 305;
const ID_BTN_DALCTL: i32 = 306;
const ID_BTN_CLOSE_HOSTING: i32 = 307;
const ID_BTN_PLAY_LOCAL: i32 = 308;
const ID_BTN_LAUNCH_HOSTED: i32 = 309;
const ID_BTN_ACCOUNT_HELP: i32 = 310;
const ID_LOG: i32 = 402;
const ID_ADAPTER_MENU_BASE: u32 = 1000;

const CLIENT_W: i32 = 880;
const CLIENT_H: i32 = 640;

const BG_TOP: u32 = 0xFF101720;
const BG_BOT: u32 = 0xFF0A0E14;
const CARD: u32 = 0xFF18212D;
const BORDER: u32 = 0xFF2D3B4D;
const BORDER_SOFT: u32 = 0xFF232F3F;
const TEXT: u32 = 0xFFEAF0F7;
const TEXT_MUTED: u32 = 0xFF9AA9BC;
const TEXT_DIM: u32 = 0xFF728196;
const ACCENT_CYAN: u32 = 0xFF66C8E8;
const FIELD_BG: u32 = 0xFF121A25;
const LOG_BG: u32 = 0xFF0A1017;

const BTN_BLUE_TOP: u32 = 0xFF3D8BD2;
const BTN_BLUE_BOT: u32 = 0xFF1E5A91;
const BTN_BLUE_BORDER: u32 = 0xFF78C7F2;
const BTN_GOLD_TOP: u32 = 0xFFDDBE84;
const BTN_GOLD_BOT: u32 = 0xFF9B763E;
const BTN_GOLD_BORDER: u32 = 0xFFF5DFAE;
const BTN_DARK_TOP: u32 = 0xFF2D394C;
const BTN_DARK_BOT: u32 = 0xFF1D2736;
const BTN_DARK_BORDER: u32 = 0xFF4C607A;
const BTN_DANGER_TOP: u32 = 0xFF7A3944;
const BTN_DANGER_BOT: u32 = 0xFF4E242C;
const BTN_DANGER_BORDER: u32 = 0xFFBE6470;
const BTN_HERO_TOP: u32 = 0xFF24557F;
const BTN_HERO_BOT: u32 = 0xFF102B48;
const BTN_HERO_BORDER: u32 = 0xFF57A7D6;

const TIMER_ID: usize = 1;
const EM_SETSEL_MSG: u32 = 0x00b1;
const EM_REPLACESEL_MSG: u32 = 0x00c2;
const EM_SETLIMITTEXT_MSG: u32 = 0x00c5;
const MAX_LOG_LINES: usize = 2000;
const ADMIN_PORTS: [u16; 4] = [11000, 11001, 11002, 11003];

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn init_debug_console() {
    if cfg!(debug_assertions) {
        let title = wide("DAL Restored launcher [debug build]");
        unsafe {
            SetConsoleTitleW(title.as_ptr());
        }
        eprintln!("=== DAL Restored launcher [debug build] ===");
        eprintln!(
            "Launcher logs are mirrored to this console. Release builds run without a console window."
        );
    }
}

pub fn show_error(msg: &str) {
    let text = wide(msg);
    let caption = wide("DAL Restored");
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

fn message_box(hwnd: HWND, msg: &str, flags: MESSAGEBOX_STYLE) {
    message_box_titled(hwnd, "DAL Restored", msg, flags);
}

fn message_box_titled(hwnd: HWND, title: &str, msg: &str, flags: MESSAGEBOX_STYLE) {
    let text = wide(msg);
    let caption = wide(title);
    unsafe {
        MessageBoxW(hwnd, text.as_ptr(), caption.as_ptr(), flags);
    }
}

pub struct SingleInstance {
    handle: HANDLE,
}

impl SingleInstance {
    pub fn acquire(name: &str) -> Result<Self, String> {
        let name_w = wide(name);
        unsafe {
            let handle = CreateMutexW(std::ptr::null(), 1, name_w.as_ptr());
            if handle.is_null() {
                return Err(format!(
                    "CreateMutexW failed: {}",
                    std::io::Error::last_os_error()
                ));
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(handle);
                return Err("DAL_Restored_Local.exe is already running on this PC.".into());
            }
            Ok(Self { handle })
        }
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.handle);
        }
    }
}

#[derive(Clone)]
enum Outcome {
    Join { host: String, ports: Ports },
}

enum HostEvent {
    Log(String),
    Status(String),
    Ready,
    Stopped(Option<String>),
}

struct HostShared {
    events: Mutex<VecDeque<HostEvent>>,
    stop: AtomicBool,
    launch_requested: AtomicBool,
    client_running: AtomicBool,
}

impl HostShared {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            events: Mutex::new(VecDeque::new()),
            stop: AtomicBool::new(false),
            launch_requested: AtomicBool::new(false),
            client_running: AtomicBool::new(false),
        })
    }

    fn push(&self, event: HostEvent) {
        self.events.lock().unwrap().push_back(event);
    }
}

struct HostSession {
    shared: Arc<HostShared>,
    thread: Option<JoinHandle<()>>,
}

struct UiState {
    root: PathBuf,
    hwnd: HWND,
    outcome: Option<Outcome>,
    hosting: bool,
    window_closing: bool,
    host_session: Option<HostSession>,
    host_controls: Vec<HWND>,
    hosting_controls: Vec<HWND>,
    log_hwnd: HWND,
    dalctl_btn: HWND,
    launch_btn: HWND,
    launch_hosted_btn: HWND,
    close_btn: HWND,
    attach_proc: HANDLE,
    log_lines: usize,
    lan_candidates: Vec<LanCandidate>,
    status_text: String,
    theme: Option<Theme>,
    persist_checked: bool,
    launch_client_checked: bool,
    hosting_persist: bool,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            root: PathBuf::new(),
            hwnd: std::ptr::null_mut(),
            outcome: None,
            hosting: false,
            window_closing: false,
            host_session: None,
            host_controls: Vec::new(),
            hosting_controls: Vec::new(),
            log_hwnd: std::ptr::null_mut(),
            dalctl_btn: std::ptr::null_mut(),
            launch_btn: std::ptr::null_mut(),
            launch_hosted_btn: std::ptr::null_mut(),
            close_btn: std::ptr::null_mut(),
            attach_proc: std::ptr::null_mut(),
            log_lines: 0,
            lan_candidates: Vec::new(),
            status_text: String::new(),
            theme: None,
            persist_checked: false,
            launch_client_checked: true,
            hosting_persist: false,
        }
    }
}

thread_local! {
    static UI_STATE: RefCell<UiState> = RefCell::new(UiState::default());
}


fn argb(r: u8, g: u8, b: u8) -> u32 {
    0xFF00_0000 | ((r as u32) << 16) | ((g as u32) << 8) | b as u32
}

fn gdi_color(argb: u32) -> u32 {
    let r = (argb >> 16) & 0xff;
    let g = (argb >> 8) & 0xff;
    let b = argb & 0xff;
    r | (g << 8) | (b << 16)
}

#[derive(Clone, Copy)]
struct FontSet {
    hero_title: HFONT,
    hero_sub: HFONT,
    h2: HFONT,
    body: HFONT,
    small: HFONT,
    button: HFONT,
    input: HFONT,
    log: HFONT,
}

#[derive(Clone, Copy)]
struct Theme {
    fonts: FontSet,
    logo: *mut GpBitmap,
    icon_local: *mut GpBitmap,
    edit_brush: HBRUSH,
    log_brush: HBRUSH,
    card_brush: HBRUSH,
    bg_brush: HBRUSH,
    hero_brush: HBRUSH,
}

unsafe fn make_font(px: i32, weight: i32, face: &str, pitch: u32) -> HFONT {
    let name = wide(face);
    CreateFontW(
        -px,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        CLEARTYPE_QUALITY as u32,
        pitch,
        name.as_ptr(),
    )
}

fn asset_candidates(root: &Path, name: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let rel = Path::new("assets").join("images").join(name);
    out.push(root.join(&rel));
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            out.push(dir.join(&rel));
        }
    }
    out.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join(&rel));
    out
}

fn find_asset(root: &Path, name: &str) -> Option<PathBuf> {
    asset_candidates(root, name).into_iter().find(|p| p.is_file())
}

unsafe fn init_theme(root: &Path) -> Theme {
    let input = GdiplusStartupInput {
        GdiplusVersion: 1,
        DebugEventCallback: 0,
        SuppressBackgroundThread: 0,
        SuppressExternalCodecs: 0,
    };
    let mut token: usize = 0;
    let _ = GdiplusStartup(&mut token, &input, std::ptr::null_mut());
    let load = |name: &str| -> *mut GpBitmap {
        let Some(path) = find_asset(root, name) else {
            return std::ptr::null_mut();
        };
        let w = wide(&path.to_string_lossy());
        let mut bmp: *mut GpBitmap = std::ptr::null_mut();
        if GdipCreateBitmapFromFile(w.as_ptr(), &mut bmp) == 0 {
            bmp
        } else {
            std::ptr::null_mut()
        }
    };
    let logo = load("logo_alt.png");
    let icon_local = load("icon_local.png");
    let fallback = GetStockObject(DEFAULT_GUI_FONT) as HFONT;
    let mk = |px: i32, weight: i32, face: &str| {
        let f = make_font(px, weight, face, 0);
        if f.is_null() { fallback } else { f }
    };
    let log_font = make_font(13, 400, "Consolas", (FIXED_PITCH | FF_MODERN) as u32);
    let fonts = FontSet {
        hero_title: mk(28, 600, "Segoe UI"),
        hero_sub: mk(14, 400, "Segoe UI"),
        h2: mk(20, 600, "Segoe UI"),
        body: mk(14, 400, "Segoe UI"),
        small: mk(12, 400, "Segoe UI"),
        button: mk(14, 600, "Segoe UI"),
        input: mk(14, 400, "Segoe UI"),
        log: if log_font.is_null() { fallback } else { log_font },
    };
    Theme {
        fonts,
        logo,
        icon_local,
        edit_brush: CreateSolidBrush(gdi_color(FIELD_BG)),
        log_brush: CreateSolidBrush(gdi_color(LOG_BG)),
        card_brush: CreateSolidBrush(gdi_color(CARD)),
        bg_brush: CreateSolidBrush(gdi_color(BG_BOT)),
        hero_brush: CreateSolidBrush(gdi_color(argb(14, 20, 28))),
    }
}

unsafe fn load_window_icon(root: &Path) -> HICON {
    if let Some(path) = find_asset(root, "icon_local.ico") {
        let w = wide(&path.to_string_lossy());
        let h = LoadImageW(
            std::ptr::null_mut(),
            w.as_ptr(),
            IMAGE_ICON,
            0,
            0,
            LR_LOADFROMFILE,
        );
        if !h.is_null() {
            return h as HICON;
        }
    }
    let h = LoadIconW(GetModuleHandleW(std::ptr::null()), 1usize as *const u16);
    if !h.is_null() { h } else { std::ptr::null_mut() }
}

#[allow(clippy::too_many_arguments)]
unsafe fn gp_round_rect(
    g: *mut GpGraphics,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    radius: i32,
    top: u32,
    bottom: u32,
    border: u32,
) {
    if w <= 0 || h <= 0 {
        return;
    }
    if radius <= 0 {
        let mut brush: *mut GpSolidFill = std::ptr::null_mut();
        if GdipCreateSolidFill(top, &mut brush) == 0 {
            GdipFillRectangleI(g, brush as *mut GpBrush, x, y, w, h);
            GdipDeleteBrush(brush as *mut GpBrush);
        }
        return;
    }
    let mut path: *mut GpPath = std::ptr::null_mut();
    if GdipCreatePath(FillModeAlternate, &mut path) != 0 || path.is_null() {
        return;
    }
    let d = if radius <= 0 { 0 } else { (radius * 2).min(w).min(h) };
    if d > 0 {
        GdipAddPathArcI(path, x, y, d, d, 180.0, 90.0);
        GdipAddPathArcI(path, x + w - d, y, d, d, 270.0, 90.0);
        GdipAddPathArcI(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
        GdipAddPathArcI(path, x, y + h - d, d, d, 90.0, 90.0);
        GdipClosePathFigure(path);
    } else {
        GdipAddPathArcI(path, x, y, 1, 1, 0.0, 0.0);
    }
    if top == bottom {
        let mut brush: *mut GpSolidFill = std::ptr::null_mut();
        if GdipCreateSolidFill(top, &mut brush) == 0 {
            GdipFillPath(g, brush as *mut GpBrush, path);
            GdipDeleteBrush(brush as *mut GpBrush);
        }
    } else {
        let rect = Rect { X: x, Y: y, Width: w, Height: h };
        let mut brush: *mut GpLineGradient = std::ptr::null_mut();
        if GdipCreateLineBrushFromRectI(
            &rect,
            top,
            bottom,
            LinearGradientModeVertical,
            WrapModeTile,
            &mut brush,
        ) == 0
        {
            GdipFillPath(g, brush as *mut GpBrush, path);
            GdipDeleteBrush(brush as *mut GpBrush);
        }
    }
    if border != 0 {
        let mut pen: *mut GpPen = std::ptr::null_mut();
        if GdipCreatePen1(border, 1.0, UnitPixel, &mut pen) == 0 {
            GdipDrawPath(g, pen, path);
            GdipDeletePen(pen);
        }
    }
    GdipDeletePath(path);
}


#[allow(clippy::too_many_arguments)]
unsafe fn draw_text_gdi(
    hdc: HDC,
    text: &str,
    font: HFONT,
    color: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    flags: u32,
) {
    let old = SelectObject(hdc, font as HGDIOBJ);
    SetBkMode(hdc, TRANSPARENT as i32);
    SetTextColor(hdc, gdi_color(color));
    let mut rc = RECT { left: x, top: y, right: x + w, bottom: y + h };
    let mut text_w = wide(text);
    DrawTextW(hdc, text_w.as_mut_ptr(), -1, &mut rc, flags | DT_NOPREFIX);
    SelectObject(hdc, old);
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_text_center(
    hdc: HDC,
    text: &str,
    font: HFONT,
    color: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) {
    draw_text_gdi(
        hdc,
        text,
        font,
        color,
        x,
        y,
        w,
        h,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );
}

unsafe fn control_text(hwnd: HWND) -> String {
    let len = GetWindowTextLengthW(hwnd).max(0) as usize;
    let mut buf = vec![0u16; len + 1];
    let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), (len + 1) as i32);
    if n <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

unsafe fn draw_bitmap_in(
    g: *mut GpGraphics,
    bmp: *mut GpBitmap,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) {
    if bmp.is_null() {
        return;
    }
    GdipSetInterpolationMode(g, InterpolationModeHighQualityBicubic);
    GdipDrawImageRectI(g, bmp as *mut GpImage, x, y, w, h);
}

#[allow(clippy::too_many_arguments)]
unsafe fn add_control(
    parent: HWND,
    class: &str,
    text: &str,
    style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: i32,
    font: HGDIOBJ,
) -> HWND {
    let class_w = wide(class);
    let text_w = wide(text);
    let hwnd = CreateWindowExW(
        0,
        class_w.as_ptr(),
        text_w.as_ptr(),
        WS_CHILD | WS_VISIBLE | style,
        x,
        y,
        w,
        h,
        parent,
        id as usize as HMENU,
        GetModuleHandleW(std::ptr::null()),
        std::ptr::null(),
    );
    if !hwnd.is_null() {
        SendMessageW(hwnd, WM_SETFONT, font as usize, 1);
        if class == "BUTTON" && (style & (BS_OWNERDRAW as u32)) != 0 {
            // Prevent the system theme from drawing a rectangular button frame
            // behind our rounded owner-drawn surface.
            let empty = wide("");
            SetWindowTheme(hwnd, empty.as_ptr(), empty.as_ptr());
        }
    }
    hwnd
}

unsafe fn get_item_text(parent: HWND, id: i32) -> String {
    let ctrl = GetDlgItem(parent, id);
    if ctrl.is_null() {
        return String::new();
    }
    let len = GetWindowTextLengthW(ctrl).max(0) as usize;
    let mut buf = vec![0u16; len + 1];
    let n = GetWindowTextW(ctrl, buf.as_mut_ptr(), (len + 1) as i32);
    if n <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n as usize])
}

unsafe fn read_ports(hwnd: HWND) -> Result<Ports, String> {
    fn parse(hwnd: HWND, id: i32, name: &str) -> Result<u16, String> {
        let raw = unsafe { get_item_text(hwnd, id) };
        raw.trim()
            .parse::<u16>()
            .map_err(|_| format!("{name} port must be a number between 1 and 65535"))
    }
    let ports = Ports {
        login: parse(hwnd, ID_PORT_LOGIN, "Login")?,
        world: parse(hwnd, ID_PORT_WORLD, "World")?,
        game: parse(hwnd, ID_PORT_GAME, "Game")?,
        patch: parse(hwnd, ID_PORT_PATCH, "Patch")?,
    };
    ports.validate()?;
    Ok(ports)
}

struct CreatedUi {
    hwnd: HWND,
    lan_candidates: Vec<LanCandidate>,
    host_controls: Vec<HWND>,
    hosting_controls: Vec<HWND>,
    log_hwnd: HWND,
    dalctl_btn: HWND,
    launch_btn: HWND,
    launch_hosted_btn: HWND,
    close_btn: HWND,
    theme: Theme,
}

unsafe fn create_local_window(root: &Path) -> Result<CreatedUi, String> {
    let hinst = GetModuleHandleW(std::ptr::null());
    let theme = init_theme(root);
    let win_icon = load_window_icon(root);
    let class_name = wide("DalRestoredLauncherW");
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: win_icon,
        hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: class_name.as_ptr(),
        hIconSm: win_icon,
    };
    let _ = RegisterClassExW(&wc); // ignore ERROR_CLASS_ALREADY_EXISTS
    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN | WS_MINIMIZEBOX;
    let mut wr = RECT { left: 0, top: 0, right: CLIENT_W, bottom: CLIENT_H };
    AdjustWindowRectEx(&mut wr, style, 0, 0);
    let win_w = (wr.right - wr.left).max(CLIENT_W);
    let win_h = (wr.bottom - wr.top).max(CLIENT_H);
    let screen_w = GetSystemMetrics(SM_CXSCREEN);
    let screen_h = GetSystemMetrics(SM_CYSCREEN);
    let win_x = ((screen_w - win_w) / 2).max(0);
    let win_y = ((screen_h - win_h) / 2).max(0);
    let title = wide("DAL Restored - Local & LAN");
    let hwnd = CreateWindowExW(
        0,
        class_name.as_ptr(),
        title.as_ptr(),
        style,
        win_x,
        win_y,
        win_w,
        win_h,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        hinst,
        std::ptr::null(),
    );
    if hwnd.is_null() {
        return Err("failed to create launcher window".into());
    }
    if !win_icon.is_null() {
        SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, win_icon as isize);
        SendMessageW(hwnd, WM_SETICON, ICON_SMALL as usize, win_icon as isize);
    }
    // Dark title bar on Windows 10 20H1+ / Windows 11 (ignored elsewhere).
    let dark_title: i32 = 1;
    let _ = DwmSetWindowAttribute(
        hwnd,
        20,
        &dark_title as *const i32 as *const std::ffi::c_void,
        size_of::<i32>() as u32,
    );

    let fonts = theme.fonts;
    let candidates = detect_lan_candidates();
    let detected = candidates
        .first()
        .map(|c| c.ip.clone())
        .unwrap_or_else(|| "127.0.0.1".to_string());
    let mut host_controls = Vec::new();
    let mut hosting_controls = Vec::new();

    let mut host =
        |class: &str, text: &str, style: u32, x: i32, y: i32, w: i32, h: i32, id: i32, font: HFONT| -> HWND {
            let ctrl = add_control(hwnd, class, text, style, x, y, w, h, id, font as HGDIOBJ);
            host_controls.push(ctrl);
            ctrl
        };
    let mut hosting =
        |class: &str, text: &str, style: u32, x: i32, y: i32, w: i32, h: i32, id: i32, font: HFONT| -> HWND {
            let ctrl = add_control(hwnd, class, text, style, x, y, w, h, id, font as HGDIOBJ);
            if !ctrl.is_null() {
                ShowWindow(ctrl, SW_HIDE);
            }
            hosting_controls.push(ctrl);
            ctrl
        };

    // ----- main view controls -----
    host(
        "BUTTON",
        "Play Solo",
        WS_TABSTOP | (BS_OWNERDRAW as u32),
        28,
        122,
        824,
        86,
        ID_BTN_PLAY_LOCAL,
        fonts.button,
    );
    host(
        "EDIT",
        &detected,
        WS_TABSTOP | (ES_AUTOHSCROLL as u32),
        50,
        318,
        212,
        26,
        ID_HOST_IP,
        fonts.input,
    );
    host(
        "BUTTON",
        "Adapters",
        WS_TABSTOP | (BS_OWNERDRAW as u32),
        276,
        312,
        140,
        38,
        ID_HOST_ADAPTER,
        fonts.button,
    );
    host(
        "BUTTON",
        "Store accounts & progress on this PC (SQLite)",
        WS_TABSTOP | (BS_OWNERDRAW as u32),
        44,
        360,
        344,
        26,
        ID_PERSIST,
        fonts.body,
    );
    host(
        "BUTTON",
        "?",
        WS_TABSTOP | (BS_OWNERDRAW as u32),
        392,
        360,
        24,
        26,
        ID_BTN_ACCOUNT_HELP,
        fonts.button,
    );
    host(
        "BUTTON",
        "Allow LAN Through Firewall",
        WS_TABSTOP | (BS_OWNERDRAW as u32),
        44,
        396,
        372,
        36,
        ID_BTN_FIREWALL,
        fonts.button,
    );
    host(
        "BUTTON",
        "Start Hosting LAN Server",
        WS_TABSTOP | (BS_OWNERDRAW as u32),
        44,
        442,
        372,
        40,
        ID_BTN_HOST,
        fonts.button,
    );
    let launch_btn = host(
        "BUTTON",
        "Launch game client",
        WS_TABSTOP | (BS_OWNERDRAW as u32),
        44,
        490,
        372,
        24,
        ID_LAUNCH_CLIENT,
        fonts.body,
    );
    host(
        "EDIT",
        "",
        WS_TABSTOP | (ES_AUTOHSCROLL as u32),
        470,
        306,
        214,
        26,
        ID_JOIN_HOST,
        fonts.input,
    );
    host(
        "BUTTON",
        "Join LAN Server",
        WS_TABSTOP | (BS_OWNERDRAW as u32),
        698,
        300,
        138,
        38,
        ID_BTN_JOIN,
        fonts.button,
    );
    let port_fields = [
        ("Login", ID_PORT_LOGIN, 464, 10000),
        ("World", ID_PORT_WORLD, 559, 10001),
        ("Game", ID_PORT_GAME, 654, 10003),
        ("Patch", ID_PORT_PATCH, 749, 10002),
    ];
    for (_label, id, x, default_port) in port_fields {
        host(
            "EDIT",
            &default_port.to_string(),
            WS_TABSTOP | (ES_AUTOHSCROLL as u32),
            x + 6,
            461,
            73,
            26,
            id,
            fonts.input,
        );
    }
    host(
        "BUTTON",
        "Close",
        WS_TABSTOP | (BS_OWNERDRAW as u32),
        746,
        572,
        106,
        38,
        ID_BTN_CANCEL,
        fonts.button,
    );

    // ----- hosting view controls -----
    let log_hwnd = hosting(
        "EDIT",
        "",
        WS_VSCROLL
            | WS_HSCROLL
            | WS_TABSTOP
            | (ES_MULTILINE as u32)
            | (ES_READONLY as u32)
            | (ES_AUTOVSCROLL as u32)
            | (ES_AUTOHSCROLL as u32),
        44,
        212,
        792,
        304,
        ID_LOG,
        fonts.log,
    );
    if !log_hwnd.is_null() {
        SendMessageW(log_hwnd, EM_SETLIMITTEXT_MSG, 1_000_000, 0);
    }
    let launch_hosted_btn = hosting(
        "BUTTON",
        "Launch Game Client",
        WS_TABSTOP | (BS_OWNERDRAW as u32),
        28,
        544,
        180,
        42,
        ID_BTN_LAUNCH_HOSTED,
        fonts.button,
    );
    let dalctl_btn = hosting(
        "BUTTON",
        "Open dalctl Console",
        WS_TABSTOP | (BS_OWNERDRAW as u32),
        220,
        544,
        196,
        42,
        ID_BTN_DALCTL,
        fonts.button,
    );
    hosting(
        "BUTTON",
        "Allow LAN Through Firewall",
        WS_TABSTOP | (BS_OWNERDRAW as u32),
        428,
        544,
        232,
        42,
        ID_BTN_FIREWALL_HOSTING,
        fonts.button,
    );
    let close_btn = hosting(
        "BUTTON",
        "Stop Hosting",
        WS_TABSTOP | (BS_OWNERDRAW as u32),
        674,
        544,
        178,
        42,
        ID_BTN_CLOSE_HOSTING,
        fonts.button,
    );
    if !dalctl_btn.is_null() {
        EnableWindow(dalctl_btn, 0);
    }

    ShowWindow(hwnd, SW_SHOW);
    Ok(CreatedUi {
        hwnd,
        lan_candidates: candidates,
        host_controls,
        hosting_controls,
        log_hwnd,
        dalctl_btn,
        launch_btn,
        launch_hosted_btn,
        close_btn,
        theme,
    })
}

fn set_ui_status(ui: &mut UiState, text: String) {
    ui.status_text = text;
}

unsafe fn paint_launcher(_hwnd: HWND, hdc: HDC, ui: &UiState) {
    let Some(theme) = ui.theme else {
        return;
    };
    let mut g: *mut GpGraphics = std::ptr::null_mut();
    if GdipCreateFromHDC(hdc, &mut g) != 0 || g.is_null() {
        return;
    }
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    let mut client = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    GetClientRect(_hwnd, &mut client);
    // Guaranteed opaque base fill before GDI+ draws the gradient.
    FillRect(hdc, &client, theme.bg_brush);
    let cw = (client.right - client.left).max(CLIENT_W);
    let ch = (client.bottom - client.top).max(CLIENT_H);
    let rect = Rect { X: 0, Y: 0, Width: cw, Height: ch };
    let mut bg: *mut GpLineGradient = std::ptr::null_mut();
    if GdipCreateLineBrushFromRectI(
        &rect,
        BG_TOP,
        BG_BOT,
        LinearGradientModeVertical,
        WrapModeTile,
        &mut bg,
    ) == 0
    {
        GdipFillRectangleI(g, bg as *mut GpBrush, 0, 0, cw, ch);
        GdipDeleteBrush(bg as *mut GpBrush);
    }
    // Header branding
    draw_bitmap_in(g, theme.logo, 28, 16, 330, 89);
    draw_text_gdi(
        hdc,
        "LOCAL PLAY / LAN HOSTING",
        theme.fonts.small,
        TEXT_DIM,
        620,
        42,
        232,
        18,
        DT_RIGHT | DT_SINGLELINE,
    );
    draw_text_gdi(
        hdc,
        "Darkness and Light Unofficial Community Preservation Project",
        theme.fonts.small,
        TEXT_DIM,
        470,
        62,
        382,
        18,
        DT_RIGHT | DT_SINGLELINE,
    );

    let fonts = theme.fonts;
    if !ui.hosting {
        // Cards
        gp_round_rect(g, 28, 224, 404, 302, 12, CARD, CARD, BORDER);
        gp_round_rect(g, 448, 224, 404, 146, 12, CARD, CARD, BORDER);
        gp_round_rect(g, 448, 380, 404, 146, 12, CARD, CARD, BORDER);

        // Host card text
        draw_text_gdi(hdc, "Host a LAN Server", fonts.h2, TEXT, 44, 236, 360, 26, DT_LEFT | DT_SINGLELINE);
        draw_text_gdi(hdc, "Play together on your local network.", fonts.small, TEXT_MUTED, 44, 264, 360, 18, DT_LEFT | DT_SINGLELINE);
        draw_text_gdi(hdc, "LAN IP to advertise:", fonts.small, TEXT_MUTED, 44, 290, 220, 18, DT_LEFT | DT_SINGLELINE);
        gp_round_rect(g, 44, 312, 224, 38, 8, FIELD_BG, FIELD_BG, BORDER);

        // Join card text
        draw_text_gdi(hdc, "Join a LAN Server", fonts.h2, TEXT, 464, 236, 360, 26, DT_LEFT | DT_SINGLELINE);
        draw_text_gdi(hdc, "Connect to a friend's hosted game.", fonts.small, TEXT_MUTED, 464, 264, 360, 18, DT_LEFT | DT_SINGLELINE);
        gp_round_rect(g, 464, 300, 226, 38, 8, FIELD_BG, FIELD_BG, BORDER);
        draw_text_gdi(hdc, "Enter the host's IPv4 address or hostname.", fonts.small, TEXT_DIM, 464, 344, 372, 18, DT_LEFT | DT_SINGLELINE);

        // Advanced card text
        draw_text_gdi(hdc, "Advanced Ports", fonts.h2, TEXT, 464, 394, 360, 26, DT_LEFT | DT_SINGLELINE);
        draw_text_gdi(hdc, "Login", fonts.small, TEXT_MUTED, 464, 438, 85, 16, DT_LEFT | DT_SINGLELINE);
        draw_text_gdi(hdc, "World", fonts.small, TEXT_MUTED, 559, 438, 85, 16, DT_LEFT | DT_SINGLELINE);
        draw_text_gdi(hdc, "Game", fonts.small, TEXT_MUTED, 654, 438, 85, 16, DT_LEFT | DT_SINGLELINE);
        draw_text_gdi(hdc, "Patch", fonts.small, TEXT_MUTED, 749, 438, 85, 16, DT_LEFT | DT_SINGLELINE);
        for x in [464, 559, 654, 749] {
            gp_round_rect(g, x, 456, 85, 36, 8, FIELD_BG, FIELD_BG, BORDER);
        }
        draw_text_gdi(hdc, "Change only if a port is already in use.", fonts.small, TEXT_DIM, 464, 500, 372, 16, DT_LEFT | DT_SINGLELINE);

        // Footer
        draw_text_gdi(
            hdc,
            "Pre-TLS release: LAN traffic is unencrypted. Logs: logs\\server.log",
            fonts.small,
            TEXT_DIM,
            28,
            582,
            690,
            22,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
    } else {
        // Status card
        gp_round_rect(g, 28, 124, 824, 64, 12, CARD, CARD, BORDER);
        let mut lines = ui.status_text.lines();
        let first = lines.next().unwrap_or("Starting local servers...");
        draw_text_gdi(hdc, first, fonts.button, TEXT, 44, 136, 792, 22, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS);
        let second = lines.next().unwrap_or("");
        if !second.is_empty() {
            draw_text_gdi(hdc, second, fonts.small, TEXT_MUTED, 44, 158, 792, 18, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS);
        }

        // Log card
        gp_round_rect(g, 28, 196, 824, 336, 12, CARD, CARD, BORDER);
        gp_round_rect(g, 40, 208, 800, 312, 8, LOG_BG, LOG_BG, BORDER_SOFT);

        // Footer: when SQLite persistence is on, point the host at the account
        // creation command (accounts live in the database, not in-memory).
        let footer = if ui.hosting_persist {
            "SQLite accounts; open dalctl console and run: login create_user <username> <password>"
        } else {
            "The game client can be exited and relaunched while the servers keep running."
        };
        draw_text_gdi(
            hdc,
            footer,
            fonts.small,
            TEXT_DIM,
            28,
            600,
            824,
            20,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
    }
    GdipDeleteGraphics(g);
}

unsafe fn draw_owner_button(item: &DRAWITEMSTRUCT) {
    let id = item.CtlID as i32;
    let hdc = item.hDC;
    // Use the control's full client rect (0,0,w,h) rather than trusting the
    // item rect origin; this prevents unpainted top/left strips on first paint.
    let mut client_rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    GetClientRect(item.hwndItem, &mut client_rc);
    let (x, y, w, h) = if client_rc.right > 0 && client_rc.bottom > 0 {
        (0, 0, client_rc.right, client_rc.bottom)
    } else {
        let rc = item.rcItem;
        (rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top)
    };
    let Some(theme) = UI_STATE.with(|s| s.borrow().theme) else {
        return;
    };
    let fonts = theme.fonts;
    let disabled = (item.itemState & (ODS_DISABLED | ODS_GRAYED)) != 0;
    let pressed = (item.itemState & ODS_SELECTED) != 0;
    // Opaque, pixel-aligned GDI fill first so no light system background can
    // show through the top/left edge on the very first paint.
    let base_brush = match id {
        ID_BTN_PLAY_LOCAL => theme.hero_brush,
        ID_PERSIST
        | ID_LAUNCH_CLIENT
        | ID_BTN_ACCOUNT_HELP
        | ID_BTN_HOST
        | ID_BTN_JOIN
        | ID_HOST_ADAPTER
        | ID_BTN_FIREWALL => theme.card_brush,
        _ => theme.bg_brush,
    };
    let fill_rc = RECT { left: x, top: y, right: x + w, bottom: y + h };
    FillRect(hdc, &fill_rc, base_brush);
    let mut g: *mut GpGraphics = std::ptr::null_mut();
    if GdipCreateFromHDC(hdc, &mut g) != 0 || g.is_null() {
        return;
    }
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);

    // Checkboxes are owner-drawn buttons with manual check state.
    if id == ID_PERSIST || id == ID_LAUNCH_CLIENT {
        let checked = UI_STATE.with(|s| {
            let ui = s.borrow();
            if id == ID_PERSIST { ui.persist_checked } else { ui.launch_client_checked }
        });
        let box_size = 18;
        let by = y + (h - box_size) / 2;
        let bx = x + 1;
        let (fill, border) = if disabled {
            (argb(30, 38, 50), argb(55, 68, 86))
        } else if checked {
            (argb(42, 104, 154), ACCENT_CYAN)
        } else {
            (FIELD_BG, BORDER)
        };
        gp_round_rect(g, bx, by, box_size, box_size, 3, fill, fill, border);
        if checked && !disabled {
            let mut pen: *mut GpPen = std::ptr::null_mut();
            if GdipCreatePen1(0xFFFFFFFF, 2.0, UnitPixel, &mut pen) == 0 {
                GdipDrawLineI(g, pen, bx + 4, by + 9, bx + 8, by + 13);
                GdipDrawLineI(g, pen, bx + 8, by + 13, bx + 14, by + 5);
                GdipDeletePen(pen);
            }
        }
        let text = control_text(item.hwndItem);
        let color = if disabled { argb(96, 108, 124) } else { TEXT };
        draw_text_gdi(
            hdc,
            &text,
            fonts.body,
            color,
            x + 28,
            y,
            w - 28,
            h,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
        GdipDeleteGraphics(g);
        return;
    }

    let (top, bottom, border, text_color, text) = match id {
        ID_BTN_PLAY_LOCAL => {
            if pressed {
                (argb(24, 64, 100), argb(12, 34, 58), BTN_HERO_BORDER, TEXT, String::new())
            } else {
                (BTN_HERO_TOP, BTN_HERO_BOT, BTN_HERO_BORDER, TEXT, String::new())
            }
        }
        ID_BTN_HOST => (BTN_GOLD_TOP, BTN_GOLD_BOT, BTN_GOLD_BORDER, argb(28, 21, 10), control_text(item.hwndItem)),
        ID_BTN_JOIN | ID_BTN_LAUNCH_HOSTED => (BTN_BLUE_TOP, BTN_BLUE_BOT, BTN_BLUE_BORDER, TEXT, control_text(item.hwndItem)),
        ID_BTN_CLOSE_HOSTING => (BTN_DANGER_TOP, BTN_DANGER_BOT, BTN_DANGER_BORDER, TEXT, control_text(item.hwndItem)),
        _ => (BTN_DARK_TOP, BTN_DARK_BOT, BTN_DARK_BORDER, TEXT, control_text(item.hwndItem)),
    };
    let (top, bottom, border, text_color) = if disabled {
        (
            argb(31, 37, 47),
            argb(24, 29, 37),
            argb(46, 56, 70),
            argb(96, 108, 124),
        )
    } else if pressed {
        (bottom, top, border, text_color)
    } else {
        (top, bottom, border, text_color)
    };
    // Draw the rounded surface (only the inner card/window fill is needed now
    // that the base FillRect covered the full control client area).
    gp_round_rect(g, x + 1, y + 1, w - 2, h - 2, 6, top, bottom, border);

    if id == ID_BTN_PLAY_LOCAL {
        let icon = theme.icon_local;
        draw_bitmap_in(g, icon, x + 22, y + (h - 56) / 2, 56, 56);
        draw_text_gdi(hdc, "Play Solo", fonts.hero_title, TEXT, x + 96, y + 12, 420, 36, DT_LEFT | DT_SINGLELINE);
        draw_text_gdi(
            hdc,
            "Single PC  |  127.0.0.1 only  |  no firewall prompts  |  no persistence",
            fonts.hero_sub,
            argb(184, 220, 242),
            x + 98,
            y + 50,
            520,
            22,
            DT_LEFT | DT_SINGLELINE,
        );
    } else if id == ID_HOST_ADAPTER {
        draw_text_center(hdc, &format!("{text}  v"), fonts.button, text_color, x, y, w, h);
    } else {
        draw_text_center(hdc, &text, fonts.button, text_color, x, y, w, h);
    }
    if (item.itemState & ODS_FOCUS) != 0 && !disabled {
        // Subtle keyboard focus outline.
        gp_round_rect(g, x + 4, y + 4, w - 8, h - 8, 5, 0, 0, argb(150, 200, 235));
    }
    GdipDeleteGraphics(g);
}

fn show_local_dialog(root: &Path) -> Result<Option<Outcome>, String> {
    let created = unsafe { create_local_window(root)? };
    let existing_db = root
        .join("data")
        .join("dal.sqlite")
        .metadata()
        .map(|m| m.is_file() && m.len() > 0)
        .unwrap_or(false);
    UI_STATE.with(|state| {
        let mut s = state.borrow_mut();
        s.root = root.to_path_buf();
        s.hwnd = created.hwnd;
        s.outcome = None;
        s.hosting = false;
        s.window_closing = false;
        s.host_session = None;
        s.host_controls = created.host_controls;
        s.hosting_controls = created.hosting_controls;
        s.attach_proc = std::ptr::null_mut();
        s.log_lines = 0;
        s.lan_candidates = created.lan_candidates;
        s.log_hwnd = created.log_hwnd;
        s.status_text = String::new();
        s.theme = Some(created.theme);
        s.persist_checked = existing_db;
        s.launch_client_checked = true;
        s.hosting_persist = false;
        s.dalctl_btn = created.dalctl_btn;
        s.launch_btn = created.launch_btn;
        s.launch_hosted_btn = created.launch_hosted_btn;
        s.close_btn = created.close_btn;
    });
    if !created.hwnd.is_null() {
        unsafe {
            InvalidateRect(created.hwnd, std::ptr::null_mut(), 0);
        }
    }
    unsafe {
        SetTimer(created.hwnd, TIMER_ID, 100, None);
        let mut msg: MSG = std::mem::zeroed();
        loop {
            let r = GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0);
            if r <= 0 {
                break;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    Ok(UI_STATE.with(|state| state.borrow_mut().outcome.take()))
}

unsafe fn append_log_line(hwnd_log: HWND, line: &str, mut log_lines: usize) -> usize {
    if hwnd_log.is_null() {
        return log_lines;
    }
    if log_lines >= MAX_LOG_LINES {
        let notice = wide("--- earlier log lines trimmed ---\r\n");
        SetWindowTextW(hwnd_log, notice.as_ptr());
        log_lines = 1;
    }
    let text = wide(&format!("{line}\r\n"));
    let len = GetWindowTextLengthW(hwnd_log).max(0) as usize;
    SendMessageW(hwnd_log, EM_SETSEL_MSG, len, len as isize);
    SendMessageW(hwnd_log, EM_REPLACESEL_MSG, 0, text.as_ptr() as isize);
    log_lines + 1
}

unsafe fn stop_attach_console(ui: &mut UiState) {
    if !ui.attach_proc.is_null() {
        let _ = TerminateProcess(ui.attach_proc, 1);
        let _ = WaitForSingleObject(ui.attach_proc, 1000);
        CloseHandle(ui.attach_proc);
        ui.attach_proc = std::ptr::null_mut();
    }
    if !ui.dalctl_btn.is_null() {
        EnableWindow(ui.dalctl_btn, 0);
    }
}

fn spawn_attach_console(root: &Path) -> Result<HANDLE, String> {
    let exe = root.join("server").join("dalctl.exe");
    if !exe.is_file() {
        return Err(format!("missing dalctl binary {}", exe.display()));
    }
    let exe_w = wide(&exe.to_string_lossy());
    let params = format!(
        "\"{}\" attach --login 127.0.0.1:11000 --world 127.0.0.1:11001 --game 127.0.0.1:11003 --patch 127.0.0.1:11002",
        exe.to_string_lossy()
    );
    let mut cmdline = wide(&params);
    let cwd = wide(&root.to_string_lossy());
    unsafe {
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        let ok = CreateProcessW(
            exe_w.as_ptr(),
            cmdline.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            CREATE_NEW_CONSOLE,
            std::ptr::null(),
            cwd.as_ptr(),
            &si,
            &mut pi,
        );
        if ok == 0 {
            return Err(format!(
                "failed to start dalctl console: {}",
                std::io::Error::last_os_error()
            ));
        }
        CloseHandle(pi.hThread);
        Ok(pi.hProcess)
    }
}

unsafe fn start_hosting(hwnd: HWND) {
    let ip = get_item_text(hwnd, ID_HOST_IP).trim().to_string();
    if ip.parse::<Ipv4Addr>().is_err() {
        message_box(
            hwnd,
            "The host LAN IP must be a valid IPv4 address (for example 192.168.1.10).",
            MB_OK | MB_ICONERROR,
        );
        return;
    }
    let ports = match read_ports(hwnd) {
        Ok(p) => p,
        Err(e) => {
            message_box(hwnd, &e, MB_OK | MB_ICONERROR);
            return;
        }
    };
    let (persist, launch_client) = UI_STATE.with(|state| {
        let ui = state.borrow();
        (ui.persist_checked, ui.launch_client_checked)
    });
    start_hosting_session(hwnd, &ip, ports, persist, launch_client, false);
}

unsafe fn start_local(hwnd: HWND) {
    let ports = match read_ports(hwnd) {
        Ok(p) => p,
        Err(e) => {
            message_box(hwnd, &e, MB_OK | MB_ICONERROR);
            return;
        }
    };
    // Play Solo is always an ephemeral in-memory run (PERSIST=0), regardless
    // of the SQLite checkbox state.
    start_hosting_session(hwnd, "127.0.0.1", ports, false, true, true);
}

unsafe fn start_hosting_session(
    hwnd: HWND,
    ip: &str,
    ports: Ports,
    persist: bool,
    launch_client: bool,
    local_only: bool,
) {
    let root = UI_STATE.with(|state| state.borrow().root.clone());
    if let Err(err) = crate::ini::write_duel_ini(&root, "127.0.0.1", &ports) {
        message_box(hwnd, &err, MB_OK | MB_ICONERROR);
        return;
    }

    let shared = HostShared::new();
    let shared_clone = Arc::clone(&shared);
    let root_clone = root.clone();
    let ip_owned = ip.to_string();
    let thread = thread::spawn(move || {
        host_worker(
            root_clone,
            ip_owned,
            ports,
            persist,
            launch_client,
            local_only,
            shared_clone,
        );
    });

    let base = base_status(ip, &ports, persist, local_only);
    let (host_controls, hosting_controls, hwnd_main, log_hwnd, dalctl_btn, launch_hosted_btn, close_btn) =
        UI_STATE.with(|state| {
            let mut ui = state.borrow_mut();
            ui.host_session = Some(HostSession {
                shared,
                thread: Some(thread),
            });
            ui.hosting = true;
            ui.window_closing = false;
            ui.log_lines = 0;
            ui.hosting_persist = persist;
            set_ui_status(&mut ui, format!("{base}\r\nStarting local servers..."));
            (
                ui.host_controls.clone(),
                ui.hosting_controls.clone(),
                ui.hwnd,
                ui.log_hwnd,
                ui.dalctl_btn,
                ui.launch_hosted_btn,
                ui.close_btn,
            )
        });
    unsafe {
        for ctrl in &host_controls {
            ShowWindow(*ctrl, SW_HIDE);
        }
        for ctrl in &hosting_controls {
            ShowWindow(*ctrl, SW_SHOW);
        }
        if !log_hwnd.is_null() {
            SetWindowTextW(log_hwnd, wide("").as_ptr());
        }
        if !dalctl_btn.is_null() {
            EnableWindow(dalctl_btn, 0);
        }
        if !launch_hosted_btn.is_null() {
            EnableWindow(launch_hosted_btn, 1);
        }
        if !close_btn.is_null() {
            EnableWindow(close_btn, 1);
        }
        if !hwnd_main.is_null() {
            InvalidateRect(hwnd_main, std::ptr::null_mut(), 0);
        }
    }
}

fn base_status(lan_ip: &str, ports: &Ports, persist: bool, local_only: bool) -> String {
    format!(
        "{} on {lan_ip}  |  ports {} / {} / {} / {}  |  {}",
        if local_only { "Local only" } else { "Hosting" },
        ports.login,
        ports.world,
        ports.game,
        ports.patch,
        if persist { "SQLite persistence" } else { "in-memory" }
    )
}

fn handle_host_stopped(hwnd: HWND, error: Option<String>) {
    let (session, closing, host_controls, hosting_controls, hwnd_main, log_hwnd, attach, dalctl_btn) =
        UI_STATE.with(|state| {
            let mut ui = state.borrow_mut();
            let session = ui.host_session.take();
            let closing = ui.window_closing;
            let attach = std::mem::replace(&mut ui.attach_proc, std::ptr::null_mut());
            ui.hosting = false;
            ui.window_closing = false;
            ui.log_lines = 0;
            ui.hosting_persist = false;
            ui.status_text.clear();
            (
                session,
                closing,
                ui.host_controls.clone(),
                ui.hosting_controls.clone(),
                ui.hwnd,
                ui.log_hwnd,
                attach,
                ui.dalctl_btn,
            )
        });
    unsafe {
        if !attach.is_null() {
            let _ = TerminateProcess(attach, 1);
            let _ = WaitForSingleObject(attach, 1000);
            CloseHandle(attach);
        }
        if !dalctl_btn.is_null() {
            EnableWindow(dalctl_btn, 0);
        }
        for ctrl in &host_controls {
            ShowWindow(*ctrl, SW_SHOW);
        }
        for ctrl in &hosting_controls {
            ShowWindow(*ctrl, SW_HIDE);
        }
        if !log_hwnd.is_null() {
            SetWindowTextW(log_hwnd, wide("").as_ptr());
        }
        if !hwnd_main.is_null() {
            InvalidateRect(hwnd_main, std::ptr::null_mut(), 0);
        }
    }
    if let Some(session) = session {
        if let Some(thread) = session.thread {
            let _ = thread.join();
        }
    }
    if let Some(err) = error {
        if !closing {
            message_box(
                hwnd,
                &format!("Hosting stopped with an error:\n\n{err}"),
                MB_OK | MB_ICONERROR,
            );
        }
    }
    if closing {
        unsafe {
            DestroyWindow(hwnd);
        }
    }
}

unsafe fn process_ui_events(hwnd: HWND) {
    let shared = UI_STATE.with(|state| {
        state
            .borrow()
            .host_session
            .as_ref()
            .map(|session| Arc::clone(&session.shared))
    });
    if let Some(shared) = shared {
        let mut events = Vec::new();
        {
            let mut queue = shared.events.lock().unwrap();
            while events.len() < 400 {
                match queue.pop_front() {
                    Some(event) => events.push(event),
                    None => break,
                }
            }
        }
        for event in events {
            match event {
                HostEvent::Log(line) => {
                    let (hwnd_log, log_lines) = UI_STATE.with(|state| {
                        let ui = state.borrow();
                        (ui.log_hwnd, ui.log_lines)
                    });
                    let new_count = unsafe { append_log_line(hwnd_log, &line, log_lines) };
                    UI_STATE.with(|state| {
                        state.borrow_mut().log_lines = new_count;
                    });
                }
                HostEvent::Status(text) => {
                    let hwnd_main = UI_STATE.with(|state| {
                        let mut ui = state.borrow_mut();
                        set_ui_status(&mut ui, text);
                        ui.hwnd
                    });
                    if !hwnd_main.is_null() {
                        unsafe {
                            InvalidateRect(hwnd_main, std::ptr::null_mut(), 0);
                        }
                    }
                }
                HostEvent::Ready => {
                    let (dalctl_btn, launch_btn) = UI_STATE.with(|state| {
                        let ui = state.borrow();
                        (ui.dalctl_btn, ui.launch_hosted_btn)
                    });
                    unsafe {
                        if !dalctl_btn.is_null() {
                            EnableWindow(dalctl_btn, 1);
                        }
                        if !launch_btn.is_null() {
                            EnableWindow(launch_btn, 1);
                        }
                    }
                }
                HostEvent::Stopped(error) => {
                    handle_host_stopped(hwnd, error);
                    break;
                }
            }
        }
    }
    let (client_running, attach_proc, dalctl_btn, launch_btn) = UI_STATE.with(|state| {
        let ui = state.borrow();
        let running = ui
            .host_session
            .as_ref()
            .map(|session| session.shared.client_running.load(Ordering::SeqCst));
        (running, ui.attach_proc, ui.dalctl_btn, ui.launch_hosted_btn)
    });
    unsafe {
        if !attach_proc.is_null() && WaitForSingleObject(attach_proc, 0) == WAIT_OBJECT_0 {
            CloseHandle(attach_proc);
            let btn = UI_STATE.with(|state| {
                let mut ui = state.borrow_mut();
                ui.attach_proc = std::ptr::null_mut();
                ui.dalctl_btn
            });
            if !btn.is_null() {
                EnableWindow(btn, 1);
            }
        }
        if let Some(running) = client_running {
            if !launch_btn.is_null() {
                EnableWindow(launch_btn, if running { 0 } else { 1 });
            }
        }
    }
    let _ = (dalctl_btn, hwnd);
}

unsafe fn show_adapter_menu(hwnd: HWND) {
    let candidates = UI_STATE.with(|state| state.borrow().lan_candidates.clone());
    if candidates.is_empty() {
        message_box(
            hwnd,
            "No LAN IPv4 adapters were detected. Type the host IP address manually.",
            MB_OK | MB_ICONINFORMATION,
        );
        return;
    }
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    for (index, candidate) in candidates.iter().enumerate() {
        let label = wide(&format!("{}  —  {}", candidate.ip, candidate.label));
        AppendMenuW(
            menu,
            MF_STRING,
            (ID_ADAPTER_MENU_BASE + index as u32) as usize,
            label.as_ptr(),
        );
    }
    let btn = GetDlgItem(hwnd, ID_HOST_ADAPTER);
    let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    GetWindowRect(btn, &mut rc);
    let cmd = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_LEFTALIGN | TPM_TOPALIGN,
        rc.left,
        rc.bottom,
        0,
        hwnd,
        std::ptr::null(),
    );
    DestroyMenu(menu);
    if cmd >= ID_ADAPTER_MENU_BASE as i32 {
        let index = (cmd - ID_ADAPTER_MENU_BASE as i32) as usize;
        if let Some(candidate) = candidates.get(index) {
            let edit = GetDlgItem(hwnd, ID_HOST_IP);
            let text = wide(&candidate.ip);
            SetWindowTextW(edit, text.as_ptr());
        }
    }
}

unsafe fn handle_command(hwnd: HWND, wparam: WPARAM) {
    let id = (wparam & 0xffff) as i32;
    let code = ((wparam >> 16) & 0xffff) as u32;
    if code != BN_CLICKED {
        return;
    }
    if id == ID_HOST_ADAPTER {
        show_adapter_menu(hwnd);
        return;
    }
    if id == ID_PERSIST || id == ID_LAUNCH_CLIENT {
        let ctrl = GetDlgItem(hwnd, id);
        UI_STATE.with(|state| {
            let mut ui = state.borrow_mut();
            if id == ID_PERSIST {
                ui.persist_checked = !ui.persist_checked;
            } else {
                ui.launch_client_checked = !ui.launch_client_checked;
            }
        });
        if !ctrl.is_null() {
            InvalidateRect(ctrl, std::ptr::null_mut(), 0);
        }
        return;
    }
    match id {
        ID_BTN_CANCEL => {
            DestroyWindow(hwnd);
        }
        ID_BTN_PLAY_LOCAL => {
            start_local(hwnd);
        }
        ID_BTN_LAUNCH_HOSTED => {
            UI_STATE.with(|state| {
                let ui = state.borrow();
                if ui.hosting && !ui.window_closing {
                    if let Some(session) = &ui.host_session {
                        session.shared.launch_requested.store(true, Ordering::SeqCst);
                    }
                }
            });
        }
        ID_BTN_ACCOUNT_HELP => {
            message_box_titled(
                hwnd,
                "DAL Restored - SQLite Help",
                "Storing accounts and progress in SQLite (PERSIST=1) makes the server enforce proper login checks. You'll have to use admin commands to create player accounts first. Start hosting, click \"Open dalctl Console\", and type:\n\n\
                 login create_user <username> <password>\n\n\
                 Additional player account commands:\n\n\
                 login set_password <username> <password>\n\
                 login delete_user <username>\n\
                 login list_users\n\n\
                 Without SQLite (PERSIST=0), any username/password is accepted and accounts/progress are discarded when hosting stops.",
                MB_OK | MB_ICONINFORMATION,
            );
        }
        ID_BTN_HOST => {
            start_hosting(hwnd);
        }
        ID_BTN_JOIN => {
            let host = get_item_text(hwnd, ID_JOIN_HOST).trim().to_string();
            if host.is_empty() {
                message_box(
                    hwnd,
                    "Enter the LAN host's IPv4 address or hostname.",
                    MB_OK | MB_ICONERROR,
                );
                return;
            }
            if host.chars().any(|c| c.is_whitespace()) {
                message_box(
                    hwnd,
                    "The host address must not contain spaces.",
                    MB_OK | MB_ICONERROR,
                );
                return;
            }
            let ports = match read_ports(hwnd) {
                Ok(p) => p,
                Err(e) => {
                    message_box(hwnd, &e, MB_OK | MB_ICONERROR);
                    return;
                }
            };
            UI_STATE.with(|state| {
                state.borrow_mut().outcome = Some(Outcome::Join { host, ports });
            });
            DestroyWindow(hwnd);
        }
        ID_BTN_FIREWALL | ID_BTN_FIREWALL_HOSTING => {
            let root = UI_STATE.with(|state| state.borrow().root.clone());
            match run_firewall_elevated(&root) {
                Ok(()) => message_box(
                    hwnd,
                    "Firewall rules added for the DAL Restored servers on private/domain networks.\n\n\
                     Make sure the active network profile is set to Private in Windows.",
                    MB_OK | MB_ICONINFORMATION,
                ),
                Err(e) => message_box(hwnd, &e, MB_OK | MB_ICONERROR),
            }
        }
        ID_BTN_DALCTL => {
            let already_open = UI_STATE.with(|state| !state.borrow().attach_proc.is_null());
            if already_open {
                return;
            }
            let root = UI_STATE.with(|state| state.borrow().root.clone());
            match spawn_attach_console(&root) {
                Ok(handle) => {
                    let btn = UI_STATE.with(|state| {
                        let mut ui = state.borrow_mut();
                        ui.attach_proc = handle;
                        ui.dalctl_btn
                    });
                    if !btn.is_null() {
                        EnableWindow(btn, 0);
                    }
                }
                Err(e) => message_box(hwnd, &e, MB_OK | MB_ICONERROR),
            }
        }
        ID_BTN_CLOSE_HOSTING => {
            stop_hosting(hwnd);
        }
        _ => {}
    }
}

unsafe fn stop_hosting(hwnd: HWND) {
    let (hosting, closing, root) = UI_STATE.with(|state| {
        let ui = state.borrow();
        (ui.hosting, ui.window_closing, ui.root.clone())
    });
    if !hosting || closing {
        return;
    }
    log_line(&root, "hosting stop requested by user");
    let (hwnd_main, controls) = UI_STATE.with(|state| {
        let mut ui = state.borrow_mut();
        if let Some(session) = &ui.host_session {
            session.shared.stop.store(true, Ordering::SeqCst);
        }
        set_ui_status(&mut ui, "Stopping local servers...".to_string());
        (ui.hwnd, [ui.close_btn, ui.dalctl_btn, ui.launch_hosted_btn])
    });
    unsafe {
        for ctrl in controls {
            if !ctrl.is_null() {
                EnableWindow(ctrl, 0);
            }
        }
        if !hwnd_main.is_null() {
            InvalidateRect(hwnd_main, std::ptr::null_mut(), 0);
        }
    }
    let _ = hwnd;
}

unsafe fn handle_window_close(hwnd: HWND) {
    let (hosting, closing, root) = UI_STATE.with(|state| {
        let ui = state.borrow();
        (ui.hosting, ui.window_closing, ui.root.clone())
    });
    if !hosting || closing {
        if !hosting {
            DestroyWindow(hwnd);
        }
        return;
    }
    let answer = MessageBoxW(
        hwnd,
        wide("Stop Hosting and disconnect all players?").as_ptr(),
        wide("DAL Restored").as_ptr(),
        MB_YESNO | MB_ICONQUESTION,
    );
    if answer != IDYES {
        return;
    }
    log_line(&root, "hosting close requested by user");
    let (hwnd_main, close_btn, dalctl_btn) = UI_STATE.with(|state| {
        let mut ui = state.borrow_mut();
        ui.window_closing = true;
        if let Some(session) = &ui.host_session {
            session.shared.stop.store(true, Ordering::SeqCst);
        }
        set_ui_status(&mut ui, "Stopping local servers...".to_string());
        (ui.hwnd, ui.close_btn, ui.dalctl_btn)
    });
    unsafe {
        if !close_btn.is_null() {
            EnableWindow(close_btn, 0);
        }
        if !dalctl_btn.is_null() {
            EnableWindow(dalctl_btn, 0);
        }
        if !hwnd_main.is_null() {
            InvalidateRect(hwnd_main, std::ptr::null_mut(), 0);
        }
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_COMMAND => {
            handle_command(hwnd, wparam);
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            UI_STATE.with(|state| {
                let ui = state.borrow();
                unsafe {
                    paint_launcher(hwnd, hdc, &ui);
                }
            });
            EndPaint(hwnd, &ps);
            0
        }
        WM_DRAWITEM => {
            if lparam != 0 {
                let item = &*(lparam as *const DRAWITEMSTRUCT);
                draw_owner_button(item);
                1
            } else {
                0
            }
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
            let hdc = wparam as HDC;
            let ctrl = lparam as HWND;
            UI_STATE.with(|state| {
                let ui = state.borrow();
                let Some(theme) = ui.theme else {
                    return 0;
                };
                unsafe {
                    if ctrl == ui.log_hwnd {
                        SetTextColor(hdc, gdi_color(argb(214, 226, 238)));
                        SetBkColor(hdc, gdi_color(LOG_BG));
                        theme.log_brush as LRESULT
                    } else {
                        SetTextColor(hdc, gdi_color(TEXT));
                        SetBkColor(hdc, gdi_color(FIELD_BG));
                        theme.edit_brush as LRESULT
                    }
                }
            })
        }
        WM_CTLCOLORBTN => {
            let hdc = wparam as HDC;
            let ctrl = lparam as HWND;
            let id = GetDlgCtrlID(ctrl);
            UI_STATE.with(|state| {
                let ui = state.borrow();
                let Some(theme) = ui.theme else {
                    return 0;
                };
                let on_window_bg = matches!(
                    id,
                    ID_BTN_PLAY_LOCAL
                        | ID_BTN_LAUNCH_HOSTED
                        | ID_BTN_DALCTL
                        | ID_BTN_FIREWALL_HOSTING
                        | ID_BTN_CLOSE_HOSTING
                        | ID_BTN_CANCEL
                );
                unsafe {
                    SetBkColor(hdc, gdi_color(if on_window_bg { BG_BOT } else { CARD }));
                    SetTextColor(hdc, gdi_color(TEXT));
                }
                if on_window_bg {
                    theme.bg_brush as LRESULT
                } else {
                    theme.card_brush as LRESULT
                }
            })
        }
        WM_TIMER => {
            if wparam == TIMER_ID {
                process_ui_events(hwnd);
            }
            0
        }
        WM_CLOSE => {
            handle_window_close(hwnd);
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, TIMER_ID);
            UI_STATE.with(|state| {
                let mut ui = state.borrow_mut();
                if let Some(session) = &ui.host_session {
                    session.shared.stop.store(true, Ordering::SeqCst);
                }
                unsafe {
                    stop_attach_console(&mut ui);
                }
            });
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn run_local(root: &Path) -> Result<(), String> {
    ensure_client(root)?;
    let Some(outcome) = show_local_dialog(root)? else {
        log_line(root, "local dialog closed");
        return Ok(());
    };
    match outcome {
        Outcome::Join { host, ports } => run_join(root, &host, ports),
    }
}

pub fn run_online(root: &Path) -> Result<(), String> {
    let cfg = load_online_config(root)?;
    if cfg.host.trim().is_empty() {
        return Err(
            "Online server is not configured. Set [online] host in launcher.toml next to the launcher."
                .into(),
        );
    }
    let ip = resolve_ipv4(&cfg.host)?;
    log_line(root, &format!("online {} resolved to {}", cfg.host, ip));
    crate::ini::write_duel_ini(root, &ip, &cfg.ports)?;

    let job = Job::new(false)?;
    spawn_and_track_client(root, &job)
}

fn ensure_client(root: &Path) -> Result<PathBuf, String> {
    let client = root.join("client");
    let files = [
        ("DAL.exe", EXPECTED_DAL_EXE_SHA),
        ("DALPatch.run", EXPECTED_DAL_PATCH_SHA),
        ("DAL.run", EXPECTED_DAL_RUN_SHA),
    ];
    for (name, expected) in files {
        let path = client.join(name);
        if !path.is_file() {
            return Err(format!(
                "missing client file {}\n\nExtract the complete release folder, including client/{name}.",
                path.display()
            ));
        }
        let actual = sha256_file(&path)?;
        if !actual.eq_ignore_ascii_case(expected) {
            return Err(format!(
                "client file {name} does not match this launcher release.\n\n\
                 This usually means the client folder came from a different/older package.\n\
                 Replace the whole client folder from the same release package.\n\n\
                 File: {}\nExpected SHA-256: {expected}\nActual SHA-256:   {actual}",
                path.display()
            ));
        }
    }
    Ok(client)
}

fn check_ports_free(ports: &Ports) -> Result<(), String> {
    let all = [
        ("login", ports.login),
        ("world", ports.world),
        ("game", ports.game),
        ("patch", ports.patch),
    ];
    for (name, port) in all {
        if port_in_use(port) {
            return Err(format!(
                "port {port} ({name}) is already in use on this PC. Choose different ports under Advanced Ports or close the other program."
            ));
        }
    }
    Ok(())
}

fn wait_for_ports(
    child: &mut Child,
    ports: &Ports,
    timeout: Duration,
    stop: &AtomicBool,
) -> Result<bool, String> {
    let start = Instant::now();
    loop {
        if stop.load(Ordering::SeqCst) {
            return Ok(false);
        }
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!(
                "local server supervisor exited unexpectedly ({status}); see logs/server.log"
            ));
        }
        let all = [ports.login, ports.world, ports.game, ports.patch];
        let mut ready = true;
        for port in all {
            if !port_in_use(port) {
                ready = false;
                break;
            }
        }
        if ready {
            return Ok(true);
        }
        if start.elapsed() > timeout {
            return Err(format!(
                "timed out waiting for local servers on ports {}/{}/{}/{}; see logs/server.log",
                ports.login, ports.world, ports.game, ports.patch
            ));
        }
        thread::sleep(Duration::from_millis(120));
    }
}

fn send_admin_shutdown(port: u16) {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    if let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(250)) {
        let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
        let _ = stream.write_all(b"{\"cmd\":\"shutdown\"}\n");
        let _ = stream.flush();
        let mut buf = [0u8; 256];
        let _ = stream.read(&mut buf);
    }
}

fn graceful_shutdown_servers() {
    for port in ADMIN_PORTS {
        send_admin_shutdown(port);
    }
    thread::sleep(Duration::from_millis(200));
}

fn spawn_log_reader<R: Read + Send + 'static>(
    reader: R,
    log_file: Arc<Mutex<RotatingFile>>,
    shared: Arc<HostShared>,
) {
    thread::spawn(move || {
        let mut reader = BufReader::new(reader);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    let text = line.trim_end_matches(['\r', '\n']).to_string();
                    if let Ok(mut file) = log_file.lock() {
                        let _ = file.write_line(&text);
                    }
                    shared.push(HostEvent::Log(text));
                }
                Err(_) => break,
            }
        }
    });
}

fn host_worker(
    root: PathBuf,
    lan_ip: String,
    ports: Ports,
    persist: bool,
    launch_client: bool,
    local_only: bool,
    shared: Arc<HostShared>,
) {
    let result = host_worker_inner(
        &root,
        &lan_ip,
        ports,
        persist,
        launch_client,
        local_only,
        &shared,
    );
    if let Err(err) = &result {
        log_line(&root, &format!("hosting error: {err}"));
    }
    shared.push(HostEvent::Stopped(result.err()));
}

struct HostClientTrack {
    start: Instant,
    saw_chain: bool,
    saw_game: bool,
    absent_since: Option<Instant>,
}

impl HostClientTrack {
    fn new() -> Self {
        Self {
            start: Instant::now(),
            saw_chain: false,
            saw_game: false,
            absent_since: None,
        }
    }

    /// `Some(true)` = game chain exited after `DAL.run` was seen;
    /// `Some(false)` = chain ended without starting the game; `None` = running.
    fn poll(&mut self, job: &Job) -> Option<bool> {
        let mut chain_alive = false;
        let mut game_alive = false;
        for pid in job.pids() {
            if let Some(name) = process_basename(pid) {
                match name.to_ascii_lowercase().as_str() {
                    "dal.run" => {
                        game_alive = true;
                        chain_alive = true;
                    }
                    "dal.exe" | "dalpatch.run" => {
                        chain_alive = true;
                    }
                    _ => {}
                }
            }
        }
        if game_alive {
            self.saw_game = true;
            self.saw_chain = true;
            self.absent_since = None;
            None
        } else if chain_alive {
            self.saw_chain = true;
            self.absent_since = None;
            None
        } else if self.saw_game {
            Some(true)
        } else if self.saw_chain {
            let t = *self.absent_since.get_or_insert_with(Instant::now);
            if t.elapsed() > Duration::from_millis(1500) {
                Some(false)
            } else {
                None
            }
        } else if self.start.elapsed() > Duration::from_secs(8) {
            Some(false)
        } else {
            None
        }
    }
}

fn launch_hosted_client(
    root: &Path,
    client: &Path,
    job: &Job,
    shared: &Arc<HostShared>,
    base: &str,
) -> Result<HostClientTrack, String> {
    shared.push(HostEvent::Status(format!(
        "{base}\r\nServers ready — launching game client..."
    )));
    let mut ccmd = Command::new(client.join("DAL.exe"));
    ccmd.current_dir(client)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let child = ccmd
        .spawn()
        .map_err(|e| format!("failed to start DAL.exe: {e}"))?;
    job.assign(child.as_raw_handle())?;
    log_line(root, &format!("started DAL.exe (pid {})", child.id()));
    shared.client_running.store(true, Ordering::SeqCst);
    shared.push(HostEvent::Status(format!(
        "{base}\r\nGame client running. Servers stay up when it exits; use Open dalctl Console for admin commands."
    )));
    Ok(HostClientTrack::new())
}

fn host_worker_inner(
    root: &Path,
    lan_ip: &str,
    ports: Ports,
    persist: bool,
    launch_client: bool,
    local_only: bool,
    shared: &Arc<HostShared>,
) -> Result<(), String> {
    let client = ensure_client(root)?;
    let dalctl = root.join("server").join("dalctl.exe");
    if !dalctl.is_file() {
        return Err(format!("missing server supervisor {}", dalctl.display()));
    }
    ports.validate()?;
    cleanup_stale_servers(root, &ports);
    check_ports_free(&ports)?;

    let data_dir = root.join("data");
    let logs_dir = root.join("logs");
    fs::create_dir_all(&data_dir).map_err(|e| format!("mkdir {}: {e}", data_dir.display()))?;
    fs::create_dir_all(&logs_dir).map_err(|e| format!("mkdir {}: {e}", logs_dir.display()))?;
    let log_path = logs_dir.join("server.log");
    let mut logfile = RotatingFile::open(
        log_path.clone(),
        rotation::DEFAULT_MAX_BYTES,
        rotation::DEFAULT_KEEP,
    )
    .map_err(|e| format!("open {}: {e}", log_path.display()))?;
    let unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let _ = logfile.write_line(&format!(
        "=== hosting session started (unix {unix}) {} lan_ip={lan_ip} persist={persist} ports={}/{}/{}/{} ===",
        if local_only { "LOCAL-ONLY(bind=127.0.0.1)" } else { "LAN(bind=0.0.0.0)" },
        ports.login,
        ports.world,
        ports.game,
        ports.patch
    ));
    let log_file = Arc::new(Mutex::new(logfile));

    let joiner_ini = data_dir.join("DUEL.JOINER.INI");
    crate::ini::write_duel_ini_to(root, &joiner_ini, lan_ip, &ports)?;

    let base = base_status(lan_ip, &ports, persist, local_only);
    shared.push(HostEvent::Status(format!(
        "{base}\r\nStarting local servers..."
    )));

    let mut cmd = Command::new(&dalctl);
    cmd.arg("up")
        .arg("--headless")
        .arg("--persist")
        .arg(if persist { "1" } else { "0" })
        .arg("--login-port")
        .arg(ports.login.to_string())
        .arg("--world-port")
        .arg(ports.world.to_string())
        .arg("--game-port")
        .arg(ports.game.to_string())
        .arg("--patch-port")
        .arg(ports.patch.to_string())
        .arg("--ip")
        .arg(lan_ip)
        .arg("--channel-ips")
        .arg(lan_ip)
        .arg("--bind")
        .arg(if local_only { "127.0.0.1" } else { "0.0.0.0" })
        .arg("--with-patch")
        .arg("--game-dir")
        .arg(client.as_os_str())
        .arg("--patch-duel-ini")
        .arg(&joiner_ini);
    if persist {
        cmd.arg("--db-url").arg(data_dir.join("dal.sqlite"));
    }
    cmd.current_dir(&data_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);

    log_line(
        root,
        &format!(
            "hosting: local_only={local_only} lan_ip={lan_ip} persist={persist} launch_client={launch_client} ports={}/{}/{}/{}",
            ports.login, ports.world, ports.game, ports.patch
        ),
    );
    let mut dalctl_child = cmd
        .spawn()
        .map_err(|e| format!("failed to start {}: {e}", dalctl.display()))?;

    let job = Job::new(true)?;
    job.assign(dalctl_child.as_raw_handle())?;

    if let Some(stdout) = dalctl_child.stdout.take() {
        spawn_log_reader(stdout, Arc::clone(&log_file), Arc::clone(shared));
    }
    if let Some(stderr) = dalctl_child.stderr.take() {
        spawn_log_reader(stderr, Arc::clone(&log_file), Arc::clone(shared));
    }

    let wait_result = wait_for_ports(
        &mut dalctl_child,
        &ports,
        Duration::from_secs(20),
        &shared.stop,
    );
    match wait_result {
        Ok(true) => {}
        Ok(false) => {
            log_line(root, "hosting startup cancelled");
            graceful_shutdown_servers();
            job.terminate();
            let _ = dalctl_child.wait();
            return Ok(());
        }
        Err(err) => {
            job.terminate();
            let _ = dalctl_child.wait();
            return Err(err);
        }
    }

    if shared.stop.load(Ordering::SeqCst) {
        graceful_shutdown_servers();
        job.terminate();
        let _ = dalctl_child.wait();
        return Ok(());
    }

    log_line(root, "local servers ready");
    shared.push(HostEvent::Ready);

    if launch_client {
        shared.launch_requested.store(true, Ordering::SeqCst);
    } else {
        shared.push(HostEvent::Status(format!(
            "{base}\r\nServers ready — hosting without launching the game client. Use Launch Game Client when ready."
        )));
    }
    let mut client_track: Option<HostClientTrack> = None;

    loop {
        if shared.stop.load(Ordering::SeqCst) {
            shared.push(HostEvent::Status("Stopping local servers...".into()));
            log_line(root, "hosting stop requested");
            break;
        }
        if let Ok(Some(status)) = dalctl_child.try_wait() {
            return Err(format!(
                "local server supervisor exited unexpectedly ({status}); see logs/server.log"
            ));
        }
        if let Some(track) = client_track.as_mut() {
            if let Some(had_game) = track.poll(&job) {
                client_track = None;
                shared.client_running.store(false, Ordering::SeqCst);
                if shared.stop.load(Ordering::SeqCst) {
                    shared.push(HostEvent::Status("Stopping local servers...".into()));
                    log_line(root, "hosting stop requested");
                    break;
                }
                if had_game {
                    log_line(root, "game client exited; servers still running");
                    shared.push(HostEvent::Status(format!(
                        "{base}\r\nGame client exited — servers still running. Launch it again or Stop Hosting."
                    )));
                } else {
                    log_line(root, "launcher chain ended without starting DAL.run");
                    shared.push(HostEvent::Status(format!(
                        "{base}\r\nGame client did not start — servers still running."
                    )));
                }
            }
        }
        let requested = shared.launch_requested.swap(false, Ordering::SeqCst);
        if requested && client_track.is_none() && !shared.client_running.load(Ordering::SeqCst) {
            match launch_hosted_client(root, &client, &job, shared, &base) {
                Ok(track) => client_track = Some(track),
                Err(err) => {
                    log_line(root, &format!("client launch failed: {err}"));
                    shared.push(HostEvent::Status(format!(
                        "{base}\r\nServers running, but the game client could not start: {err}"
                    )));
                }
            }
        }
        thread::sleep(Duration::from_millis(120));
    }

    graceful_shutdown_servers();
    job.terminate();
    let _ = dalctl_child.wait();
    Ok(())
}

fn process_image_path(pid: u32) -> Option<PathBuf> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut buf = vec![0u16; 1024];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut size);
        CloseHandle(handle);
        if ok == 0 || size == 0 {
            return None;
        }
        let full = OsString::from_wide(&buf[..size as usize])
            .to_string_lossy()
            .to_string();
        Some(PathBuf::from(full))
    }
}

fn process_basename(pid: u32) -> Option<String> {
    let full = process_image_path(pid)?;
    Some(
        full.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default(),
    )
}

fn normalise_path_for_compare(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('/', "\\");
    let stripped = raw.strip_prefix("\\\\?\\").unwrap_or(&raw);
    stripped.to_ascii_lowercase()
}

fn listening_tcp_owners_checked() -> Option<Vec<(u16, u32)>> {
    let mut size: u32 = 0;
    unsafe {
        GetExtendedTcpTable(
            std::ptr::null_mut(),
            &mut size,
            0,
            2, // AF_INET
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        );
    }
    if size == 0 {
        return Some(Vec::new());
    }
    let words = (size as usize).div_ceil(4);
    let mut buf = vec![0u32; words.max(1)];
    let mut size2 = size;
    let ret = unsafe {
        GetExtendedTcpTable(
            buf.as_mut_ptr() as *mut std::ffi::c_void,
            &mut size2,
            0,
            2,
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        )
    };
    if ret != 0 {
        return None;
    }
    let mut out = Vec::new();
    unsafe {
        let table = buf.as_ptr() as *const MIB_TCPTABLE_OWNER_PID;
        let count = (*table).dwNumEntries as usize;
        let rows = (*table).table.as_ptr();
        for index in 0..count {
            let row = &*rows.add(index);
            let port = u16::from_be((row.dwLocalPort & 0xffff) as u16);
            out.push((port, row.dwOwningPid));
        }
    }
    Some(out)
}

fn listening_tcp_owners() -> Vec<(u16, u32)> {
    listening_tcp_owners_checked().unwrap_or_default()
}

/// Passive listener check used for port preflight/readiness. Unlike a TCP
/// connect probe, this creates no short-lived client connection on the server.
fn port_in_use(port: u16) -> bool {
    if let Some(owners) = listening_tcp_owners_checked() {
        return owners.iter().any(|(p, _)| *p == port);
    }
    // Fallback only if the TCP table API is unavailable.
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok()
}

fn cleanup_stale_servers(root: &Path, ports: &Ports) {
    let configured = [ports.login, ports.world, ports.game, ports.patch];
    let server_dir = normalise_path_for_compare(&root.join("server"));
    let mut targets: Vec<(u32, String)> = Vec::new();
    let owners = listening_tcp_owners();
    if owners.is_empty() {
        return;
    }
    for (port, pid) in owners {
        if !configured.contains(&port) || pid == 0 || pid == std::process::id() {
            continue;
        }
        let Some(name) = process_basename(pid) else {
            continue;
        };
        let lname = name.to_ascii_lowercase();
        if !matches!(
            lname.as_str(),
            "dal_all.exe" | "patch_server.exe" | "login_server.exe" | "world_server.exe" | "game_server.exe"
        ) {
            log_line(
                root,
                &format!("cleanup: port {port} is held by unrelated process {lname} (pid {pid}); leaving it alone"),
            );
            continue;
        }
        let Some(path) = process_image_path(pid) else {
            log_line(
                root,
                &format!("cleanup: cannot inspect {lname} (pid {pid}) on port {port}; leaving it alone"),
            );
            continue;
        };
        if !normalise_path_for_compare(&path).starts_with(&server_dir) {
            log_line(
                root,
                &format!(
                    "cleanup: port {port} held by {lname} (pid {pid}) from another location {}; leaving it alone",
                    path.display()
                ),
            );
            continue;
        }
        if !targets.iter().any(|(p, _)| *p == pid) {
            log_line(
                root,
                &format!("cleanup: found leftover {lname} (pid {pid}) on port {port}"),
            );
            targets.push((pid, lname));
        }
    }
    if targets.is_empty() {
        return;
    }

    // Ask stale services to disconnect clients cleanly, then force-kill any
    // that are still alive.
    for admin_port in ADMIN_PORTS {
        send_admin_shutdown(admin_port);
    }
    thread::sleep(Duration::from_millis(350));
    for (pid, name) in targets {
        unsafe {
            let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if handle.is_null() {
                log_line(
                    root,
                    &format!("cleanup: could not open {name} (pid {pid}) for termination"),
                );
                continue;
            }
            let ok = TerminateProcess(handle, 1);
            CloseHandle(handle);
            if ok != 0 {
                log_line(
                    root,
                    &format!("cleanup: terminated leftover {name} (pid {pid})"),
                );
            } else {
                log_line(
                    root,
                    &format!("cleanup: failed to terminate leftover {name} (pid {pid})"),
                );
            }
        }
    }
    thread::sleep(Duration::from_millis(250));
}

fn track_client_chain(job: &Job, stop: &AtomicBool, root: &Path) -> bool {
    let start = Instant::now();
    let mut saw_chain = false;
    let mut saw_game = false;
    let mut absent_since: Option<Instant> = None;

    loop {
        if stop.load(Ordering::SeqCst) {
            return true;
        }
        let pids = job.pids();
        let mut chain_alive = false;
        let mut game_alive = false;
        for pid in pids {
            if let Some(name) = process_basename(pid) {
                match name.to_ascii_lowercase().as_str() {
                    "dal.run" => {
                        game_alive = true;
                        chain_alive = true;
                    }
                    "dal.exe" | "dalpatch.run" => {
                        chain_alive = true;
                    }
                    _ => {}
                }
            }
        }
        if game_alive {
            saw_game = true;
            saw_chain = true;
            absent_since = None;
        } else if chain_alive {
            saw_chain = true;
            absent_since = None;
        } else if saw_game {
            log_line(root, "game client exited");
            return false;
        } else if saw_chain {
            let t = *absent_since.get_or_insert_with(Instant::now);
            if t.elapsed() > Duration::from_millis(1500) {
                log_line(root, "launcher chain ended without starting DAL.run");
                return false;
            }
        } else if start.elapsed() > Duration::from_secs(8) {
            log_line(root, "timed out waiting for the client process to start");
            return false;
        }
        thread::sleep(Duration::from_millis(120));
    }
}

fn run_join(root: &Path, host: &str, ports: Ports) -> Result<(), String> {
    ensure_client(root)?;
    let ip = resolve_ipv4(host)?;
    ports.validate()?;

    let octets: Ipv4Addr = ip
        .parse()
        .map_err(|_| format!("internal error: resolved address {ip} is not IPv4"))?;
    for (name, port) in [("patch", ports.patch), ("login", ports.login)] {
        let addr = SocketAddr::from((octets.octets(), port));
        if TcpStream::connect_timeout(&addr, Duration::from_millis(1500)).is_err() {
            return Err(format!(
                "could not reach {ip}:{port} ({name} server).\n\n\
                 Make sure the host has started DAL_Restored_Local.exe and chosen Host Local Server, \
                 is using the same port numbers, and has allowed the ports through Windows Firewall."
            ));
        }
    }

    crate::ini::write_duel_ini(root, &ip, &ports)?;
    log_line(
        root,
        &format!(
            "joining {host} ({ip}) ports={}/{}/{}/{}",
            ports.login, ports.world, ports.game, ports.patch
        ),
    );
    let job = Job::new(false)?;
    spawn_and_track_client(root, &job)
}

fn spawn_and_track_client(root: &Path, job: &Job) -> Result<(), String> {
    let client = ensure_client(root)?;
    let mut cmd = Command::new(client.join("DAL.exe"));
    cmd.current_dir(&client)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let child = cmd
        .spawn()
        .map_err(|e| format!("failed to start DAL.exe: {e}"))?;
    job.assign(child.as_raw_handle())?;
    log_line(root, &format!("started DAL.exe (pid {})", child.id()));
    track_client_chain(job, &AtomicBool::new(false), root);
    Ok(())
}

// ---------------------------------------------------------------------------
// Job object wrapper

struct Job {
    handle: HANDLE,
}

impl Job {
    fn new(kill_on_close: bool) -> Result<Self, String> {
        unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle.is_null() {
                return Err(format!(
                    "CreateJobObject failed: {}",
                    std::io::Error::last_os_error()
                ));
            }
            if kill_on_close {
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok = SetInformationJobObject(
                    handle,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const std::ffi::c_void,
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if ok == 0 {
                    let err = std::io::Error::last_os_error();
                    CloseHandle(handle);
                    return Err(format!("SetInformationJobObject failed: {err}"));
                }
            }
            Ok(Self { handle })
        }
    }

    fn assign(&self, process: HANDLE) -> Result<(), String> {
        unsafe {
            if AssignProcessToJobObject(self.handle, process) == 0 {
                return Err(format!(
                    "AssignProcessToJobObject failed: {}",
                    std::io::Error::last_os_error()
                ));
            }
            Ok(())
        }
    }

    fn terminate(&self) {
        unsafe {
            TerminateJobObject(self.handle, 1);
        }
    }

    fn pids(&self) -> Vec<u32> {
        #[repr(C)]
        struct PidBuffer {
            assigned: u32,
            count: u32,
            pids: [usize; 256],
        }
        unsafe {
            let mut buf: PidBuffer = std::mem::zeroed();
            let ok = QueryInformationJobObject(
                self.handle,
                JobObjectBasicProcessIdList,
                &mut buf as *mut _ as *mut std::ffi::c_void,
                size_of::<PidBuffer>() as u32,
                std::ptr::null_mut(),
            );
            if ok == 0 {
                return Vec::new();
            }
            let n = (buf.count as usize).min(256);
            buf.pids[..n].iter().map(|p| *p as u32).collect()
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.handle);
        }
    }
}

// ---------------------------------------------------------------------------
// Firewall helper (elevated subprocess: `<launcher> --firewall-helper <root>`)

fn normalise_firewall_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw.to_string()
    }
}

fn is_legacy_windows() -> bool {
    unsafe {
        let mut info: OSVERSIONINFOW = std::mem::zeroed();
        info.dwOSVersionInfoSize = size_of::<OSVERSIONINFOW>() as u32;
        if GetVersionExW(&mut info) != 0 {
            info.dwMajorVersion < 6
        } else {
            false
        }
    }
}

fn netsh_output_clean(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .replace('\0', "")
        .replace(['\r', '\n'], " | ")
        .trim_matches('|')
        .trim()
        .to_string()
}

fn run_netsh(args: &str, root: &Path) -> Result<(), String> {
    log_line(root, &format!("firewall: netsh {args}"));
    let output = Command::new("netsh")
        .raw_arg(args)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("failed to run netsh: {e}"))?;
    let mut text = netsh_output_clean(&output.stdout);
    let err_text = netsh_output_clean(&output.stderr);
    if !err_text.is_empty() {
        if !text.is_empty() {
            text.push_str(" | ");
        }
        text.push_str(&err_text);
    }
    if !text.is_empty() {
        log_line(root, &format!("firewall: netsh output: {text}"));
    }
    if output.status.success() {
        Ok(())
    } else {
        let detail = if text.is_empty() {
            String::new()
        } else {
            format!(": {text}")
        };
        Err(format!("netsh exited with {}{detail}", output.status))
    }
}

pub fn firewall_helper(root: &Path) -> i32 {
    let log_path = root.join("logs");
    let _ = fs::create_dir_all(&log_path);
    let error_file = log_path.join("firewall-error.txt");
    let fail_early = |msg: String| -> i32 {
        log_line(root, &format!("firewall helper failed: {msg}"));
        let _ = fs::write(&error_file, &msg);
        1
    };

    let server_dir = root.join("server");
    if !server_dir.is_dir() {
        return fail_early(format!("missing server directory {}", server_dir.display()));
    }
    if unsafe { IsUserAnAdmin() } == 0 {
        return fail_early(
            "firewall helper is not running with administrator privileges".to_string(),
        );
    }

    let legacy = is_legacy_windows();
    log_line(
        root,
        &format!(
            "firewall helper: legacy_windows={legacy} server_dir={}",
            server_dir.display()
        ),
    );
    let candidates = [
        "patch_server.exe",
        "dal_all.exe",
        "login_server.exe",
        "world_server.exe",
        "game_server.exe",
    ];
    let mut failures: Vec<String> = Vec::new();
    for exe in candidates {
        let exe_path = server_dir.join(exe);
        if !exe_path.is_file() {
            continue;
        }
        let program = normalise_firewall_path(&exe_path);
        let rule = format!("DAL Restored - {exe}");
        if legacy {
            let delete_line = format!("firewall delete allowedprogram program=\"{program}\"");
            if let Err(err) = run_netsh(&delete_line, root) {
                log_line(root, &format!("firewall delete note for {exe}: {err}"));
            }
            let add_line = format!(
                "firewall add allowedprogram program=\"{program}\" name=\"{rule}\" mode=ENABLE scope=SUBNET"
            );
            if let Err(err) = run_netsh(&add_line, root) {
                log_line(root, &format!("firewall add failed for {exe}: {err}"));
                failures.push(format!("{exe}: {err}"));
            }
        } else {
            let delete_line = format!("advfirewall firewall delete rule name=\"{rule}\"");
            if let Err(err) = run_netsh(&delete_line, root) {
                log_line(root, &format!("firewall delete note for {exe}: {err}"));
            }
            let add_line = format!(
                "advfirewall firewall add rule name=\"{rule}\" dir=in action=allow program=\"{program}\" enable=yes profile=private,domain"
            );
            if let Err(err) = run_netsh(&add_line, root) {
                log_line(root, &format!("firewall add failed for {exe}: {err}"));
                failures.push(format!("{exe}: {err}"));
            }
        }
    }
    if failures.is_empty() {
        let _ = fs::remove_file(&error_file);
        log_line(root, "firewall helper: all rules added");
        0
    } else {
        let summary = failures.join("\n");
        let _ = fs::write(&error_file, &summary);
        log_line(
            root,
            &format!(
                "firewall helper: {} rule(s) failed: {summary}",
                failures.len()
            ),
        );
        1
    }
}

fn run_firewall_elevated(root: &Path) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let exe_w = wide(&exe.to_string_lossy());
    let verb_w = wide("runas");
    let params = format!("--firewall-helper \"{}\"", root.display());
    let params_w = wide(&params);
    let error_file = root.join("logs").join("firewall-error.txt");
    let _ = fs::remove_file(&error_file);
    let _ = fs::create_dir_all(root.join("logs"));

    unsafe {
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS;
        info.lpVerb = verb_w.as_ptr();
        info.lpFile = exe_w.as_ptr();
        info.lpParameters = params_w.as_ptr();
        info.nShow = SW_HIDE;
        if ShellExecuteExW(&mut info) == 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(1223) {
                return Err(
                    "firewall rule update cancelled (administrator approval was declined).".into(),
                );
            }
            return Err(format!(
                "could not run the firewall helper (administrator approval is required): {err}"
            ));
        }
        if info.hProcess.is_null() {
            return Err("firewall helper did not start".into());
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code: u32 = 1;
        let _ = GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hProcess);
        if code == 0 {
            Ok(())
        } else {
            let detail = fs::read_to_string(&error_file).unwrap_or_default();
            let detail = detail.trim();
            if detail.is_empty() {
                Err("firewall helper failed to add one or more rules.\n\nSee logs\\launcher.log for the netsh output.".into())
            } else {
                Err(format!(
                    "firewall helper failed to add one or more rules:\n\n{detail}\n\nSee logs\\launcher.log for the full netsh output."
                ))
            }
        }
    }
}
