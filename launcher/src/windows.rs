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
    CreateFontW, GetStockObject, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET,
    DEFAULT_GUI_FONT, FF_MODERN, FIXED_PITCH, FW_NORMAL, HBRUSH, HGDIOBJ, OUT_DEFAULT_PRECIS,
};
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
const ID_STATUS: i32 = 401;
const ID_LOG: i32 = 402;
const ID_HINT: i32 = 403;

const TIMER_ID: usize = 1;
const EM_SETSEL_MSG: u32 = 0x00b1;
const EM_REPLACESEL_MSG: u32 = 0x00c2;
const EM_SETLIMITTEXT_MSG: u32 = 0x00c5;
const MAX_LOG_LINES: usize = 2000;
const ADMIN_PORTS: [u16; 3] = [11000, 11001, 11003];

const BM_GETCHECK_VALUE: u32 = 0x00f0;
const BM_SETCHECK_MSG: u32 = 0x00f1;
const BST_CHECKED_VALUE: usize = 1;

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
    let text = wide(msg);
    let caption = wide("DAL Restored");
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
    outcome: Option<Outcome>,
    hosting: bool,
    window_closing: bool,
    host_session: Option<HostSession>,
    host_controls: Vec<HWND>,
    hosting_controls: Vec<HWND>,
    log_hwnd: HWND,
    status_hwnd: HWND,
    dalctl_btn: HWND,
    launch_btn: HWND,
    launch_hosted_btn: HWND,
    close_btn: HWND,
    attach_proc: HANDLE,
    log_lines: usize,
    lan_candidates: Vec<LanCandidate>,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            root: PathBuf::new(),
            outcome: None,
            hosting: false,
            window_closing: false,
            host_session: None,
            host_controls: Vec::new(),
            hosting_controls: Vec::new(),
            log_hwnd: std::ptr::null_mut(),
            status_hwnd: std::ptr::null_mut(),
            dalctl_btn: std::ptr::null_mut(),
            launch_btn: std::ptr::null_mut(),
            launch_hosted_btn: std::ptr::null_mut(),
            close_btn: std::ptr::null_mut(),
            attach_proc: std::ptr::null_mut(),
            log_lines: 0,
            lan_candidates: Vec::new(),
        }
    }
}

thread_local! {
    static UI_STATE: RefCell<UiState> = RefCell::new(UiState::default());
}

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
    status_hwnd: HWND,
    dalctl_btn: HWND,
    launch_btn: HWND,
    launch_hosted_btn: HWND,
    close_btn: HWND,
}

unsafe fn create_local_window() -> Result<CreatedUi, String> {
    let hinst = GetModuleHandleW(std::ptr::null());
    let class_name = wide("DalRestoredLauncherW");
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: std::ptr::null_mut(),
        hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
        hbrBackground: 6 as HBRUSH, // COLOR_WINDOW + 1
        lpszMenuName: std::ptr::null(),
        lpszClassName: class_name.as_ptr(),
        hIconSm: std::ptr::null_mut(),
    };
    let _ = RegisterClassExW(&wc); // ignore ERROR_CLASS_ALREADY_EXISTS
    let title = wide("DAL Restored - Local / LAN");
    let hwnd = CreateWindowExW(
        0,
        class_name.as_ptr(),
        title.as_ptr(),
        WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
        140,
        100,
        640,
        600,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        hinst,
        std::ptr::null(),
    );
    if hwnd.is_null() {
        return Err("failed to create launcher window".into());
    }

    let font = GetStockObject(DEFAULT_GUI_FONT);
    let candidates = detect_lan_candidates();
    let detected = candidates
        .first()
        .map(|c| c.ip.clone())
        .unwrap_or_else(|| "127.0.0.1".to_string());
    let mut host_controls = Vec::new();
    let mut hosting_controls = Vec::new();

    let mut host =
        |class: &str, text: &str, style: u32, x: i32, y: i32, w: i32, h: i32, id: i32| -> HWND {
            let ctrl = add_control(hwnd, class, text, style, x, y, w, h, id, font);
            host_controls.push(ctrl);
            ctrl
        };

    host(
        "BUTTON",
        "Play Local (single PC, 127.0.0.1 only)",
        WS_TABSTOP | (BS_DEFPUSHBUTTON as u32),
        20,
        14,
        560,
        42,
        ID_BTN_PLAY_LOCAL,
    );
    host(
        "STATIC",
        "Starts the servers and game client on this PC only; no LAN exposure and no firewall prompt.",
        0,
        20,
        62,
        560,
        18,
        0,
    );

    host(
        "BUTTON",
        "Host LAN Server",
        BS_GROUPBOX as u32,
        20,
        88,
        560,
        182,
        0,
    );
    host(
        "STATIC",
        "LAN IPv4 to advertise (pick an adapter or type):",
        0,
        36,
        108,
        420,
        18,
        0,
    );
    host(
        "EDIT",
        &detected,
        WS_BORDER | WS_TABSTOP | (ES_AUTOHSCROLL as u32),
        36,
        128,
        220,
        24,
        ID_HOST_IP,
    );
    let adapter_combo = host(
        "COMBOBOX",
        "",
        WS_TABSTOP | (CBS_DROPDOWNLIST as u32) | WS_VSCROLL,
        264,
        128,
        300,
        200,
        ID_HOST_ADAPTER,
    );
    if !adapter_combo.is_null() {
        for candidate in &candidates {
            let label = wide(&candidate.label);
            SendMessageW(adapter_combo, CB_ADDSTRING, 0, label.as_ptr() as isize);
        }
        if !candidates.is_empty() {
            SendMessageW(adapter_combo, CB_SETCURSEL, 0, 0);
        }
    }
    host(
        "BUTTON",
        "Save progress on this PC (SQLite, PERSIST=1)",
        WS_TABSTOP | (BS_AUTOCHECKBOX as u32),
        36,
        160,
        380,
        22,
        ID_PERSIST,
    );
    host(
        "STATIC",
        "Pre-TLS release: LAN traffic is unencrypted. Use PERSIST=0 unless you trust the network.",
        0,
        36,
        184,
        520,
        18,
        0,
    );
    host(
        "BUTTON",
        "Start Hosting LAN Server",
        WS_TABSTOP | (BS_PUSHBUTTON as u32),
        36,
        214,
        200,
        30,
        ID_BTN_HOST,
    );
    let launch_btn = host(
        "BUTTON",
        "Launch game client on this PC",
        WS_TABSTOP | (BS_AUTOCHECKBOX as u32),
        248,
        218,
        300,
        22,
        ID_LAUNCH_CLIENT,
    );
    if !launch_btn.is_null() {
        SendMessageW(launch_btn, BM_SETCHECK_MSG, BST_CHECKED_VALUE, 0);
    }

    host(
        "BUTTON",
        "Join LAN Server",
        BS_GROUPBOX as u32,
        20,
        280,
        560,
        98,
        0,
    );
    host(
        "STATIC",
        "Join a LAN host (IPv4 or hostname):",
        0,
        36,
        300,
        300,
        18,
        0,
    );
    host(
        "EDIT",
        "",
        WS_BORDER | WS_TABSTOP | (ES_AUTOHSCROLL as u32),
        36,
        322,
        260,
        24,
        ID_JOIN_HOST,
    );
    host(
        "BUTTON",
        "Join LAN Server",
        WS_TABSTOP | (BS_PUSHBUTTON as u32),
        308,
        318,
        200,
        30,
        ID_BTN_JOIN,
    );

    host(
        "BUTTON",
        "Advanced ports",
        BS_GROUPBOX as u32,
        20,
        388,
        560,
        112,
        0,
    );
    let port_fields = [
        ("Login", ID_PORT_LOGIN, 36, 10000),
        ("World", ID_PORT_WORLD, 156, 10001),
        ("Game", ID_PORT_GAME, 276, 10003),
        ("Patch", ID_PORT_PATCH, 396, 10002),
    ];
    for (label, id, x, default_port) in port_fields {
        host("STATIC", label, 0, x, 410, 100, 18, 0);
        host(
            "EDIT",
            &default_port.to_string(),
            WS_BORDER | WS_TABSTOP | (ES_AUTOHSCROLL as u32),
            x,
            430,
            100,
            24,
            id,
        );
    }

    host(
        "BUTTON",
        "Allow LAN Through Firewall",
        WS_TABSTOP | (BS_PUSHBUTTON as u32),
        20,
        516,
        250,
        30,
        ID_BTN_FIREWALL,
    );
    host(
        "BUTTON",
        "Cancel",
        WS_TABSTOP | (BS_PUSHBUTTON as u32),
        440,
        516,
        140,
        30,
        ID_BTN_CANCEL,
    );

    // Hosting view controls (hidden until local play or LAN hosting starts).
    let mut hosting =
        |class: &str, text: &str, style: u32, x: i32, y: i32, w: i32, h: i32, id: i32| -> HWND {
            let ctrl = add_control(hwnd, class, text, style, x, y, w, h, id, font);
            if !ctrl.is_null() {
                ShowWindow(ctrl, SW_HIDE);
            }
            hosting_controls.push(ctrl);
            ctrl
        };

    let status_hwnd = hosting(
        "STATIC",
        "Starting local servers...",
        0,
        20,
        16,
        560,
        44,
        ID_STATUS,
    );
    let log_hwnd = hosting(
        "EDIT",
        "",
        WS_BORDER
            | WS_VSCROLL
            | WS_HSCROLL
            | WS_TABSTOP
            | (ES_MULTILINE as u32)
            | (ES_READONLY as u32)
            | (ES_AUTOVSCROLL as u32)
            | (ES_AUTOHSCROLL as u32),
        20,
        68,
        560,
        310,
        ID_LOG,
    );
    if !log_hwnd.is_null() {
        SendMessageW(log_hwnd, EM_SETLIMITTEXT_MSG, 1_000_000, 0);
        // Monospace log pane (the rest of the dialog keeps the UI font).
        let face = wide("Consolas");
        let mono = CreateFontW(
            -13,
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            (FIXED_PITCH | FF_MODERN) as u32,
            face.as_ptr(),
        );
        if !mono.is_null() {
            SendMessageW(log_hwnd, WM_SETFONT, mono as usize, 1);
        }
    }
    hosting(
        "STATIC",
        "Servers keep running independently of the game client. Closing this window stops them. Logs are saved to logs\\server.log (rotated).",
        0,
        20,
        382,
        560,
        32,
        ID_HINT,
    );
    let launch_hosted_btn = hosting(
        "BUTTON",
        "Launch game client",
        WS_TABSTOP | (BS_PUSHBUTTON as u32),
        20,
        424,
        170,
        32,
        ID_BTN_LAUNCH_HOSTED,
    );
    let dalctl_btn = hosting(
        "BUTTON",
        "Open dalctl Console",
        WS_TABSTOP | (BS_PUSHBUTTON as u32),
        200,
        424,
        180,
        32,
        ID_BTN_DALCTL,
    );
    let close_btn = hosting(
        "BUTTON",
        "Stop hosting",
        WS_TABSTOP | (BS_PUSHBUTTON as u32),
        440,
        424,
        140,
        32,
        ID_BTN_CLOSE_HOSTING,
    );
    hosting(
        "BUTTON",
        "Allow LAN Through Firewall",
        WS_TABSTOP | (BS_PUSHBUTTON as u32),
        20,
        468,
        240,
        30,
        ID_BTN_FIREWALL_HOSTING,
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
        status_hwnd,
        dalctl_btn,
        launch_btn,
        launch_hosted_btn,
        close_btn,
    })
}

fn show_local_dialog(root: &Path) -> Result<Option<Outcome>, String> {
    let created = unsafe { create_local_window()? };
    UI_STATE.with(|state| {
        let mut s = state.borrow_mut();
        s.root = root.to_path_buf();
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
        s.status_hwnd = created.status_hwnd;
        s.dalctl_btn = created.dalctl_btn;
        s.launch_btn = created.launch_btn;
        s.launch_hosted_btn = created.launch_hosted_btn;
        s.close_btn = created.close_btn;
    });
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

unsafe fn append_log_line(hwnd_log: HWND, line: &str, ui: &mut UiState) {
    if hwnd_log.is_null() {
        return;
    }
    if ui.log_lines >= MAX_LOG_LINES {
        let notice = wide("--- earlier log lines trimmed ---\r\n");
        SetWindowTextW(hwnd_log, notice.as_ptr());
        ui.log_lines = 1;
    }
    let text = wide(&format!("{line}\r\n"));
    let len = GetWindowTextLengthW(hwnd_log).max(0) as usize;
    SendMessageW(hwnd_log, EM_SETSEL_MSG, len, len as isize);
    SendMessageW(hwnd_log, EM_REPLACESEL_MSG, 0, text.as_ptr() as isize);
    ui.log_lines += 1;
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

unsafe fn check_attach_console(ui: &mut UiState) {
    if !ui.attach_proc.is_null() && WaitForSingleObject(ui.attach_proc, 0) == WAIT_OBJECT_0 {
        CloseHandle(ui.attach_proc);
        ui.attach_proc = std::ptr::null_mut();
        if !ui.dalctl_btn.is_null() {
            EnableWindow(ui.dalctl_btn, 1);
        }
    }
}

fn spawn_attach_console(root: &Path) -> Result<HANDLE, String> {
    let exe = root.join("server").join("dalctl.exe");
    if !exe.is_file() {
        return Err(format!("missing dalctl binary {}", exe.display()));
    }
    let exe_w = wide(&exe.to_string_lossy());
    let params = format!(
        "\"{}\" attach --login 127.0.0.1:11000 --world 127.0.0.1:11001 --game 127.0.0.1:11003",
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
    let checked = SendMessageW(GetDlgItem(hwnd, ID_PERSIST), BM_GETCHECK_VALUE, 0, 0);
    let persist = checked as usize == BST_CHECKED_VALUE;
    let launch_checked = SendMessageW(GetDlgItem(hwnd, ID_LAUNCH_CLIENT), BM_GETCHECK_VALUE, 0, 0);
    let launch_client = launch_checked as usize == BST_CHECKED_VALUE;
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
    let checked = SendMessageW(GetDlgItem(hwnd, ID_PERSIST), BM_GETCHECK_VALUE, 0, 0);
    let persist = checked as usize == BST_CHECKED_VALUE;
    start_hosting_session(hwnd, "127.0.0.1", ports, persist, true, true);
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
    UI_STATE.with(|state| {
        let mut ui = state.borrow_mut();
        ui.host_session = Some(HostSession {
            shared,
            thread: Some(thread),
        });
        ui.hosting = true;
        ui.window_closing = false;
        ui.log_lines = 0;
        for ctrl in &ui.host_controls {
            ShowWindow(*ctrl, SW_HIDE);
        }
        for ctrl in &ui.hosting_controls {
            ShowWindow(*ctrl, SW_SHOW);
        }
        if !ui.log_hwnd.is_null() {
            SetWindowTextW(ui.log_hwnd, wide("").as_ptr());
        }
        if !ui.status_hwnd.is_null() {
            SetWindowTextW(
                ui.status_hwnd,
                wide(&format!("{base}\r\nStarting local servers...")).as_ptr(),
            );
        }
        if !ui.dalctl_btn.is_null() {
            EnableWindow(ui.dalctl_btn, 0);
        }
        if !ui.launch_hosted_btn.is_null() {
            EnableWindow(ui.launch_hosted_btn, 1);
        }
        if !ui.close_btn.is_null() {
            EnableWindow(ui.close_btn, 1);
        }
    });
}

fn base_status(lan_ip: &str, ports: &Ports, persist: bool, local_only: bool) -> String {
    format!(
        "{} on {lan_ip}  (login {}, world {}, game {}, patch {})  {}",
        if local_only {
            "Local only (loopback, nobody can join)"
        } else {
            "Hosting"
        },
        ports.login,
        ports.world,
        ports.game,
        ports.patch,
        if persist {
            "PERSIST=1 (SQLite)"
        } else {
            "PERSIST=0 (in-memory)"
        }
    )
}

fn handle_host_stopped(hwnd: HWND, error: Option<String>) {
    let (session, closing) = UI_STATE.with(|state| {
        let mut ui = state.borrow_mut();
        let session = ui.host_session.take();
        let closing = ui.window_closing;
        unsafe {
            stop_attach_console(&mut ui);
            for ctrl in &ui.host_controls {
                ShowWindow(*ctrl, SW_SHOW);
            }
            for ctrl in &ui.hosting_controls {
                ShowWindow(*ctrl, SW_HIDE);
            }
            if !ui.log_hwnd.is_null() {
                SetWindowTextW(ui.log_hwnd, wide("").as_ptr());
            }
        }
        ui.hosting = false;
        ui.window_closing = false;
        ui.log_lines = 0;
        (session, closing)
    });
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
                HostEvent::Log(line) => UI_STATE.with(|state| {
                    let mut ui = state.borrow_mut();
                    let hwnd_log = ui.log_hwnd;
                    unsafe {
                        append_log_line(hwnd_log, &line, &mut ui);
                    }
                }),
                HostEvent::Status(text) => UI_STATE.with(|state| {
                    let ui = state.borrow();
                    if !ui.status_hwnd.is_null() {
                        unsafe {
                            SetWindowTextW(ui.status_hwnd, wide(&text).as_ptr());
                        }
                    }
                }),
                HostEvent::Ready => UI_STATE.with(|state| {
                    let ui = state.borrow();
                    if !ui.dalctl_btn.is_null() {
                        unsafe {
                            EnableWindow(ui.dalctl_btn, 1);
                        }
                    }
                    if !ui.launch_hosted_btn.is_null() {
                        unsafe {
                            EnableWindow(ui.launch_hosted_btn, 1);
                        }
                    }
                }),
                HostEvent::Stopped(error) => {
                    handle_host_stopped(hwnd, error);
                    break;
                }
            }
        }
    }
    let client_running = UI_STATE.with(|state| {
        state.borrow().host_session.as_ref().map(|session| {
            session.shared.client_running.load(Ordering::SeqCst)
        })
    });
    UI_STATE.with(|state| {
        let mut ui = state.borrow_mut();
        unsafe {
            check_attach_console(&mut ui);
            if let Some(running) = client_running {
                if !ui.launch_hosted_btn.is_null() {
                    EnableWindow(ui.launch_hosted_btn, if running { 0 } else { 1 });
                }
            }
        }
    });
}

unsafe fn handle_command(hwnd: HWND, wparam: WPARAM) {
    let id = (wparam & 0xffff) as i32;
    let code = ((wparam >> 16) & 0xffff) as u32;
    if id == ID_HOST_ADAPTER && code == CBN_SELCHANGE {
        let combo = GetDlgItem(hwnd, ID_HOST_ADAPTER);
        let index = SendMessageW(combo, CB_GETCURSEL, 0, 0);
        if index >= 0 {
            let ip = UI_STATE.with(|state| {
                state
                    .borrow()
                    .lan_candidates
                    .get(index as usize)
                    .map(|c| c.ip.clone())
            });
            if let Some(ip) = ip {
                let edit = GetDlgItem(hwnd, ID_HOST_IP);
                let text = wide(&ip);
                SetWindowTextW(edit, text.as_ptr());
            }
        }
        return;
    }
    if code != BN_CLICKED {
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
                Ok(handle) => UI_STATE.with(|state| {
                    let mut ui = state.borrow_mut();
                    ui.attach_proc = handle;
                    if !ui.dalctl_btn.is_null() {
                        EnableWindow(ui.dalctl_btn, 0);
                    }
                }),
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
    UI_STATE.with(|state| {
        let ui = state.borrow();
        if let Some(session) = &ui.host_session {
            session.shared.stop.store(true, Ordering::SeqCst);
        }
        if !ui.status_hwnd.is_null() {
            SetWindowTextW(ui.status_hwnd, wide("Stopping local servers...").as_ptr());
        }
        for ctrl in [ui.close_btn, ui.dalctl_btn, ui.launch_hosted_btn] {
            if !ctrl.is_null() {
                EnableWindow(ctrl, 0);
            }
        }
    });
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
        wide("Stop hosting and disconnect all players?").as_ptr(),
        wide("DAL Restored").as_ptr(),
        MB_YESNO | MB_ICONQUESTION,
    );
    if answer != IDYES {
        return;
    }
    log_line(&root, "hosting close requested by user");
    UI_STATE.with(|state| {
        let mut ui = state.borrow_mut();
        ui.window_closing = true;
        if let Some(session) = &ui.host_session {
            session.shared.stop.store(true, Ordering::SeqCst);
        }
        if !ui.status_hwnd.is_null() {
            SetWindowTextW(ui.status_hwnd, wide("Stopping local servers...").as_ptr());
        }
        if !ui.close_btn.is_null() {
            EnableWindow(ui.close_btn, 0);
        }
        if !ui.dalctl_btn.is_null() {
            EnableWindow(ui.dalctl_btn, 0);
        }
    });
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
                "port {port} ({name}) is already in use on this PC. Choose different ports under Advanced ports or close the other program."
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
                    let text = line
                        .trim_end_matches(|c| c == '\r' || c == '\n')
                        .to_string();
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
            "{base}\r\nServers ready — hosting without launching the game client. Use Launch game client when ready."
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
                        "{base}\r\nGame client exited — servers still running. Launch it again or Stop hosting."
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
    let words = (size as usize + 3) / 4;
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
        info.nShow = SW_HIDE as i32;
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
