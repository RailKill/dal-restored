//! `dalctl` -- central admin TUI, log multiplexer and process supervisor.

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use clap::{ArgAction, Args as ClapArgs, Parser, Subcommand};
use crossterm::cursor::{self, MoveTo};
use crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use crossterm::terminal::{self, Clear, ClearType};
use crossterm::{execute, queue};
use serde_json::{json, Value};

use dal_servers::admin::AdminClient;
use dal_servers::config::parse_bool_flag;

const DEFAULT_LOGIN_ADMIN: &str = "127.0.0.1:11000";
/// Matches the server-side replay ring capacity so an attach console can show
/// the full current server run.
const TUI_LOG_CAPACITY: usize = 10_000;
const DEFAULT_WORLD_ADMIN: &str = "127.0.0.1:11001";
const DEFAULT_GAME_ADMIN: &str = "127.0.0.1:11003";
const DEFAULT_PATCH_ADMIN: &str = "127.0.0.1:11002";

static STOP: AtomicBool = AtomicBool::new(false);

const RESET: &str = "\x1b[0m";
const DIM: &str = "\x1b[90m";
const BOLD: &str = "\x1b[1m";
const RED: &str = "\x1b[31m";
const CYAN: &str = "\x1b[36m";
const GREEN: &str = "\x1b[32m";
const YELLOW: &str = "\x1b[33m";
const BLUE: &str = "\x1b[34m";
const MAGENTA: &str = "\x1b[35m";
const WHITE: &str = "\x1b[37m";

#[derive(Parser, Debug)]
#[command(name = "dalctl", about = "DAL central admin TUI / supervisor")]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Spawn servers from this binary's directory, aggregate logs and open TUI.
    Up(UpArgs),
    /// Attach TUI to already running servers.
    Attach(EndpointArgs),
    /// Execute one admin command and print the JSON response.
    Cmd(CmdArgs),
}

#[derive(ClapArgs, Debug, Clone)]
struct EndpointArgs {
    #[arg(long, env = "ADMIN_LOGIN", default_value = DEFAULT_LOGIN_ADMIN)]
    login: String,
    #[arg(long, env = "ADMIN_WORLD", default_value = DEFAULT_WORLD_ADMIN)]
    world: String,
    #[arg(long, env = "ADMIN_GAME", default_value = DEFAULT_GAME_ADMIN)]
    game: String,
    #[arg(long, env = "ADMIN_PATCH", default_value = DEFAULT_PATCH_ADMIN)]
    patch: String,
    #[arg(long, env = "ADMIN_TOKEN")]
    token: Option<String>,
}

#[derive(ClapArgs, Debug)]
struct UpArgs {
    /// PERSIST value for the spawned servers (0/1, default 0 for LAN/demo).
    #[arg(long, default_value = "0", value_parser = parse_bool_flag, action = ArgAction::Set)]
    persist: bool,
    /// Database URL when --persist 1 (default dal.sqlite).
    #[arg(long)]
    db_url: Option<String>,
    /// Run without the interactive TUI (plain prefixed log aggregation).
    #[arg(long)]
    headless: bool,
    #[arg(long, default_value_t = 10000)]
    login_port: u16,
    #[arg(long, default_value_t = 10001)]
    world_port: u16,
    #[arg(long, default_value_t = 10003)]
    game_port: u16,
    #[arg(long, default_value_t = 11000)]
    admin_login_port: u16,
    #[arg(long, default_value_t = 11001)]
    admin_world_port: u16,
    #[arg(long, default_value_t = 11003)]
    admin_game_port: u16,
    #[arg(long, default_value_t = 11002)]
    admin_patch_port: u16,
    #[arg(long, env = "ADMIN_TOKEN")]
    admin_token: Option<String>,
    /// IP advertised to clients for the world/game servers (1003/1004 payloads).
    #[arg(long)]
    ip: Option<String>,
    /// Game-server IP(s) advertised in the 1004 channel rows (comma-separated).
    #[arg(long)]
    channel_ips: Option<String>,
    /// Also spawn patch_server (requires --game-dir).
    #[arg(long)]
    with_patch: bool,
    #[arg(long, default_value_t = 10002)]
    patch_port: u16,
    #[arg(long)]
    game_dir: Option<PathBuf>,
    /// Joiner-facing DUEL.INI for patch_server (host LAN IP + ports).
    #[arg(long)]
    patch_duel_ini: Option<PathBuf>,
    /// Client-facing listener bind address (127.0.0.1 = local only).
    #[arg(long, default_value = "0.0.0.0")]
    bind: String,
    /// Start with verbose protocol payload logging enabled (runtime-toggleable).
    #[arg(long)]
    verbose: bool,
    /// Also tee raw server output to this file with size-based rotation.
    #[arg(long)]
    log_file: Option<PathBuf>,
}

#[derive(ClapArgs, Debug)]
struct CmdArgs {
    /// Target server: login, world or game.
    server: String,
    /// Command text, e.g. `create_user alice secret` or a JSON request.
    command: Vec<String>,
    #[command(flatten)]
    endpoints: EndpointArgs,
}

#[derive(Clone)]
struct LogLine {
    server: String,
    timestamp: Option<String>,
    message: String,
}

#[derive(Clone, Copy)]
struct ScrollMetrics {
    cols: usize,
    log_rows: usize,
    show_scrollbar: bool,
    thumb_top: usize,
    thumb_h: usize,
    max_scroll: usize,
}

fn scroll_from_thumb_row(metrics: &ScrollMetrics, row: usize) -> usize {
    if metrics.max_scroll == 0 || metrics.log_rows <= metrics.thumb_h {
        return 0;
    }
    let thumb_top = row
        .saturating_sub(metrics.thumb_h / 2)
        .min(metrics.log_rows - metrics.thumb_h);
    let window_start = thumb_top * metrics.max_scroll / (metrics.log_rows - metrics.thumb_h);
    metrics.max_scroll.saturating_sub(window_start)
}

struct ScreenLayout {
    metrics: ScrollMetrics,
    visible_lines: Vec<String>,
}

fn selection_range(
    anchor: (usize, usize),
    cursor: (usize, usize),
) -> ((usize, usize), (usize, usize)) {
    if anchor <= cursor {
        (anchor, cursor)
    } else {
        (cursor, anchor)
    }
}

fn extract_selection(lines: &[String], anchor: (usize, usize), cursor: (usize, usize)) -> String {
    let (start, end) = selection_range(anchor, cursor);
    let mut out = String::new();
    for row in start.0..=end.0.min(lines.len().saturating_sub(1)) {
        let chars: Vec<char> = lines
            .get(row)
            .map(|s| s.chars().collect())
            .unwrap_or_default();
        let from = if row == start.0 { start.1 } else { 0 }.min(chars.len());
        let to = if row == end.0 {
            end.1.saturating_add(1)
        } else {
            chars.len()
        }
        .min(chars.len());
        if from < to {
            out.extend(&chars[from..to]);
        }
        if row < end.0 {
            out.push('\n');
        }
    }
    out
}

fn render_highlighted(plain: &str, start: usize, end: usize) -> String {
    let chars: Vec<char> = plain.chars().collect();
    if chars.is_empty() {
        return String::new();
    }
    let s = start.min(chars.len());
    let e = end.saturating_add(1).min(chars.len());
    if s >= e {
        return plain.to_string();
    }
    let mut out = String::new();
    for (i, ch) in chars.iter().enumerate() {
        if i == s {
            out.push_str("\x1b[7m");
        }
        if i == e {
            out.push_str("\x1b[27m");
        }
        out.push(*ch);
    }
    if e >= chars.len() {
        out.push_str("\x1b[27m");
    }
    out.push_str(RESET);
    out
}

#[cfg(windows)]
fn copy_to_clipboard(text: &str) -> Result<(), String> {
    use std::ffi::c_void;
    #[link(name = "user32")]
    extern "system" {
        fn OpenClipboard(hwnd: *mut c_void) -> i32;
        fn EmptyClipboard() -> i32;
        fn SetClipboardData(format: u32, h: *mut c_void) -> *mut c_void;
        fn CloseClipboard() -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalAlloc(flags: u32, bytes: usize) -> *mut c_void;
        fn GlobalLock(h: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(h: *mut c_void) -> i32;
        fn GlobalFree(h: *mut c_void) -> *mut c_void;
    }
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    let bytes = wide.len() * 2;
    unsafe {
        let handle = GlobalAlloc(0x0002, bytes);
        if handle.is_null() {
            return Err("GlobalAlloc failed".into());
        }
        let ptr = GlobalLock(handle);
        if ptr.is_null() {
            GlobalFree(handle);
            return Err("GlobalLock failed".into());
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, ptr as *mut u8, bytes);
        GlobalUnlock(handle);
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            GlobalFree(handle);
            return Err("OpenClipboard failed".into());
        }
        EmptyClipboard();
        if SetClipboardData(13, handle).is_null() {
            CloseClipboard();
            GlobalFree(handle);
            return Err("SetClipboardData failed".into());
        }
        CloseClipboard();
    }
    Ok(())
}

#[cfg(not(windows))]
fn copy_to_clipboard(text: &str) -> Result<(), String> {
    // OSC 52 clipboard escape (works in Windows Terminal, xterm, kitty, etc.)
    const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes = text.as_bytes();
    let mut encoded = String::with_capacity((bytes.len() + 2) / 3 * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        encoded.push(B64[((n >> 18) & 63) as usize] as char);
        encoded.push(B64[((n >> 12) & 63) as usize] as char);
        encoded.push(if chunk.len() > 1 {
            B64[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        encoded.push(if chunk.len() > 2 {
            B64[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    let mut out = io::stdout();
    write!(out, "\x1b]52;c;{encoded}\x07").map_err(|e| e.to_string())?;
    out.flush().map_err(|e| e.to_string())
}

#[derive(Clone)]
struct ReplayRecord {
    server: String,
    pid: Option<u64>,
    seq: Option<u64>,
    line: String,
}

enum UiEvent {
    Log { server: String, line: String },
    /// One endpoint's replayed snapshot, delivered once after `replay_end`
    /// (or once with an empty list if subscribing failed).
    Replay { lines: Vec<ReplayRecord> },
    Response(String),
}

fn log_timestamp_key(line: &str) -> &str {
    if let Some(rest) = line.strip_prefix('[') {
        if let Some(end) = rest.find(']') {
            return &rest[..end];
        }
    }
    "\u{7f}"
}

/// Reassemble replay snapshots from multiple process log rings:
/// - lines from one process (`pid`) are ordered by their ring sequence, which
///   exactly matches the order that process wrote to stdout;
/// - different processes are interleaved by log timestamp, preserving each
///   process's internal sequence while merging them chronologically.
fn merge_replay_records(records: Vec<ReplayRecord>) -> Vec<ReplayRecord> {
    if records.len() <= 1 {
        return records;
    }
    let mut keys: Vec<String> = Vec::new();
    let mut groups: Vec<Vec<ReplayRecord>> = Vec::new();
    for record in records {
        let key = match record.pid {
            Some(pid) => format!("pid:{pid}"),
            None => format!("srv:{}", record.server),
        };
        let idx = match keys.iter().position(|k| *k == key) {
            Some(idx) => idx,
            None => {
                keys.push(key);
                groups.push(Vec::new());
                groups.len() - 1
            }
        };
        groups[idx].push(record);
    }
    for group in &mut groups {
        group.sort_by_key(|r| r.seq.unwrap_or(u64::MAX));
    }
    let mut indices = vec![0usize; groups.len()];
    let mut merged = Vec::with_capacity(groups.iter().map(Vec::len).sum());
    loop {
        let mut best_group: Option<usize> = None;
        let mut best_ts: Option<String> = None;
        for (idx, group) in groups.iter().enumerate() {
            if let Some(record) = group.get(indices[idx]) {
                let ts = log_timestamp_key(&record.line).to_string();
                if best_ts.as_deref().map_or(true, |best| ts.as_str() < best) {
                    best_ts = Some(ts);
                    best_group = Some(idx);
                }
            }
        }
        let Some(group_idx) = best_group else {
            break;
        };
        let record = groups[group_idx][indices[group_idx]].clone();
        indices[group_idx] += 1;
        merged.push(record);
    }
    merged
}

fn main() {
    let cli = Cli::parse();
    let result = match cli.command.unwrap_or(Commands::Attach(EndpointArgs {
        login: DEFAULT_LOGIN_ADMIN.to_string(),
        world: DEFAULT_WORLD_ADMIN.to_string(),
        game: DEFAULT_GAME_ADMIN.to_string(),
        patch: DEFAULT_PATCH_ADMIN.to_string(),
        token: None,
    })) {
        Commands::Up(args) => run_up(args),
        Commands::Attach(endpoints) => run_attach(endpoints),
        Commands::Cmd(args) => run_cmd(args),
    };
    if let Err(err) = result {
        eprintln!("dalctl: {err}");
        std::process::exit(1);
    }
}

fn endpoint_for(ep: &EndpointArgs, server: &str) -> Option<String> {
    match server {
        "login" => Some(ep.login.clone()),
        "world" => Some(ep.world.clone()),
        "game" => Some(ep.game.clone()),
        _ => None,
    }
}

fn run_cmd(args: CmdArgs) -> io::Result<()> {
    let input = args.command.join(" ");
    let (server, req) = build_request(&args.server, &input)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let addr = endpoint_for(&args.endpoints, &server)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "unknown server"))?;
    let client = AdminClient::new(addr, args.endpoints.token.clone());
    let resp = client.command(req)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&resp).unwrap_or_else(|_| resp.to_string())
    );
    Ok(())
}

fn exe_path(name: &str) -> PathBuf {
    let mut path = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("."));
    path.pop();
    let bin = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    path.join(bin)
}

#[cfg(windows)]
fn hide_console(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_console(_cmd: &mut Command) {}

const LOG_MAX_BYTES: u64 = 10 * 1024 * 1024;
const LOG_KEEP: usize = 5;

fn rotated_path(path: &Path, index: usize) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "dalctl.log".to_string());
    path.with_file_name(format!("{name}.{index}"))
}

fn rotate_log_file(path: &Path, keep: usize) {
    let _ = fs::remove_file(rotated_path(path, keep));
    for index in (1..keep).rev() {
        let from = rotated_path(path, index);
        let to = rotated_path(path, index + 1);
        if from.exists() {
            let _ = fs::rename(&from, &to);
        }
    }
    if path.exists() {
        let _ = fs::rename(path, rotated_path(path, 1));
    }
}

struct RotatingLog {
    path: PathBuf,
    file: Option<File>,
    written: u64,
    max_bytes: u64,
    keep: usize,
}

impl RotatingLog {
    fn open(path: PathBuf, max_bytes: u64, keep: usize) -> io::Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        if fs::metadata(&path).map(|m| m.len()).unwrap_or(0) >= max_bytes {
            rotate_log_file(&path, keep);
        }
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let written = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok(Self {
            path,
            file: Some(file),
            written,
            max_bytes,
            keep,
        })
    }

    fn rotate(&mut self) -> io::Result<()> {
        self.file = None;
        rotate_log_file(&self.path, self.keep);
        self.file = Some(OpenOptions::new().create(true).append(true).open(&self.path)?);
        self.written = 0;
        Ok(())
    }

    fn write_line(&mut self, line: &str) -> io::Result<()> {
        let bytes = line.len() as u64 + 1;
        if self.written > 0 && self.written.saturating_add(bytes) > self.max_bytes {
            let _ = self.rotate();
        }
        let file = self
            .file
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::Other, "log file not open"))?;
        writeln!(file, "{line}")?;
        file.flush()?;
        self.written = self.written.saturating_add(bytes);
        Ok(())
    }
}

fn spawn_server(
    name: &'static str,
    exe: &str,
    args: Vec<String>,
    tx: Sender<UiEvent>,
    children: &mut Vec<Child>,
    log_sink: &Option<Arc<Mutex<RotatingLog>>>,
) -> io::Result<()> {
    let path = exe_path(exe);
    if !path.exists() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("missing binary {}", path.display()),
        ));
    }
    let mut cmd = Command::new(&path);
    cmd.args(&args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hide_console(&mut cmd);
    let mut child = cmd.spawn()?;
    if let Some(stdout) = child.stdout.take() {
        spawn_reader(name, stdout, tx.clone(), log_sink.clone());
    }
    if let Some(stderr) = child.stderr.take() {
        spawn_reader(name, stderr, tx.clone(), log_sink.clone());
    }
    children.push(child);
    Ok(())
}

fn spawn_reader<R: Read + Send + 'static>(
    name: &'static str,
    stream: R,
    tx: Sender<UiEvent>,
    log_sink: Option<Arc<Mutex<RotatingLog>>>,
) {
    thread::spawn(move || {
        let reader = BufReader::new(stream);
        for line in reader.lines().map_while(Result::ok) {
            if let Some(file) = &log_sink {
                if let Ok(mut log) = file.lock() {
                    let _ = log.write_line(&line);
                }
            }
            let _ = tx.send(UiEvent::Log {
                server: name.to_string(),
                line,
            });
        }
    });
}

fn run_up(args: UpArgs) -> io::Result<()> {
    STOP.store(false, Ordering::SeqCst);
    let _ = ctrlc::set_handler(|| {
        STOP.store(true, Ordering::SeqCst);
    });
    let (tx, rx) = mpsc::channel();
    let mut children = Vec::new();
    let log_sink = match &args.log_file {
        Some(path) => Some(Arc::new(Mutex::new(RotatingLog::open(
            path.clone(),
            LOG_MAX_BYTES,
            LOG_KEEP,
        )?))),
        None => None,
    };
    if let Some(sink) = &log_sink {
        if let Ok(mut log) = sink.lock() {
            let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
            let _ = log.write_line(&format!(
                "=== dalctl up session at {now} ports login={} world={} game={} patch={} persist={} bind={} ===",
                args.login_port,
                args.world_port,
                args.game_port,
                args.patch_port,
                args.persist,
                args.bind
            ));
        }
    }

    let common_args = |port: u16, admin_port: u16| -> Vec<String> {
        let mut a = vec![
            port.to_string(),
            "--persist".to_string(),
            if args.persist { "1" } else { "0" }.to_string(),
            "--admin-port".to_string(),
            admin_port.to_string(),
        ];
        if let Some(db) = &args.db_url {
            a.push("--db-url".to_string());
            a.push(db.clone());
        }
        if let Some(token) = &args.admin_token {
            a.push("--admin-token".to_string());
            a.push(token.clone());
        }
        if let Some(ip) = &args.ip {
            a.push("--ip".to_string());
            a.push(ip.clone());
        }
        if let Some(channel_ips) = &args.channel_ips {
            a.push("--channel-ips".to_string());
            a.push(channel_ips.clone());
        }
        a.push("--bind".to_string());
        a.push(args.bind.clone());
        if args.verbose {
            a.push("--debug-protocol".to_string());
        }
        a
    };

    if args.persist {
        // Split processes share the SQLite/Postgres database.
        spawn_server(
            "login",
            "login_server",
            common_args(args.login_port, args.admin_login_port),
            tx.clone(),
            &mut children,
            &log_sink,
        )?;
        spawn_server(
            "world",
            "world_server",
            common_args(args.world_port, args.admin_world_port),
            tx.clone(),
            &mut children,
            &log_sink,
        )?;
        spawn_server(
            "game",
            "game_server",
            common_args(args.game_port, args.admin_game_port),
            tx.clone(),
            &mut children,
            &log_sink,
        )?;
    } else {
        // PERSIST=0 is in-memory: login/world/game MUST share one process's
        // MemoryStore, so run the all-in-one binary instead of three
        // isolated processes that cannot see each other's accounts/sessions.
        let mut all_args = vec![
            "--persist".to_string(),
            "0".to_string(),
            "--login-port".to_string(),
            args.login_port.to_string(),
            "--world-port".to_string(),
            args.world_port.to_string(),
            "--game-port".to_string(),
            args.game_port.to_string(),
            "--admin-login-port".to_string(),
            args.admin_login_port.to_string(),
            "--admin-world-port".to_string(),
            args.admin_world_port.to_string(),
            "--admin-game-port".to_string(),
            args.admin_game_port.to_string(),
            "--bind".to_string(),
            args.bind.clone(),
        ];
        if args.verbose {
            all_args.push("--debug-protocol".to_string());
        }
        if let Some(token) = &args.admin_token {
            all_args.push("--admin-token".to_string());
            all_args.push(token.clone());
        }
        if let Some(ip) = &args.ip {
            all_args.push("--ip".to_string());
            all_args.push(ip.clone());
            all_args.push("--channel-ips".to_string());
            all_args.push(args.channel_ips.clone().unwrap_or_else(|| ip.clone()));
        } else if let Some(channel_ips) = &args.channel_ips {
            all_args.push("--channel-ips".to_string());
            all_args.push(channel_ips.clone());
        }
        spawn_server(
            "all",
            "dal_all",
            all_args,
            tx.clone(),
            &mut children,
            &log_sink,
        )?;
    }
    if args.with_patch {
        let Some(game_dir) = &args.game_dir else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "--with-patch requires --game-dir",
            ));
        };
        let mut patch_args = vec![
            args.patch_port.to_string(),
            "--game-dir".to_string(),
            game_dir.display().to_string(),
        ];
        if let Some(duel_ini) = &args.patch_duel_ini {
            patch_args.push("--duel-ini".to_string());
            patch_args.push(duel_ini.display().to_string());
        }
        patch_args.push("--bind".to_string());
        patch_args.push(args.bind.clone());
        patch_args.push("--admin-port".to_string());
        patch_args.push(args.admin_patch_port.to_string());
        if let Some(token) = &args.admin_token {
            patch_args.push("--admin-token".to_string());
            patch_args.push(token.clone());
        }
        spawn_server(
            "patch",
            "patch_server",
            patch_args,
            tx.clone(),
            &mut children,
            &log_sink,
        )?;
    }
    drop(tx);

    let endpoints = EndpointArgs {
        login: format!("127.0.0.1:{}", args.admin_login_port),
        world: format!("127.0.0.1:{}", args.admin_world_port),
        game: format!("127.0.0.1:{}", args.admin_game_port),
        patch: format!("127.0.0.1:{}", args.admin_patch_port),
        token: args.admin_token.clone(),
    };

    if args.headless {
        run_headless(rx, &mut children, &endpoints)
    } else {
        thread::sleep(Duration::from_millis(350));
        run_tui(rx, endpoints, Some(children), 0)
    }
}

fn run_attach(endpoints: EndpointArgs) -> io::Result<()> {
    let (tx, rx) = mpsc::channel();
    for (name, addr) in [
        ("login", endpoints.login.clone()),
        ("world", endpoints.world.clone()),
        ("game", endpoints.game.clone()),
        ("patch", endpoints.patch.clone()),
    ] {
        let tx = tx.clone();
        let token = endpoints.token.clone();
        thread::spawn(move || {
            let client = AdminClient::new(addr.clone(), token);
            match client.subscribe_logs() {
                Ok(reader) => {
                    let mut replay_lines = Vec::new();
                    let mut in_replay = true;
                    let mut replay_sent = false;
                    for line in reader.lines().map_while(Result::ok) {
                        let Ok(val) = serde_json::from_str::<Value>(&line) else {
                            continue;
                        };
                        if val.get("event").and_then(Value::as_str) == Some("replay_end") {
                            if in_replay {
                                in_replay = false;
                                let _ = tx.send(UiEvent::Replay {
                                    lines: std::mem::take(&mut replay_lines),
                                });
                                replay_sent = true;
                            }
                            continue;
                        }
                        if let Some(log_line) = val.get("line").and_then(Value::as_str) {
                            if in_replay {
                                replay_lines.push(ReplayRecord {
                                    server: name.to_string(),
                                    pid: val.get("pid").and_then(Value::as_u64),
                                    seq: val.get("seq").and_then(Value::as_u64),
                                    line: log_line.to_string(),
                                });
                            } else {
                                let _ = tx.send(UiEvent::Log {
                                    server: name.to_string(),
                                    line: log_line.to_string(),
                                });
                            }
                        }
                    }
                    if !replay_sent {
                        let _ = tx.send(UiEvent::Replay {
                            lines: std::mem::take(&mut replay_lines),
                        });
                    }
                }
                Err(err) => {
                    let _ = tx.send(UiEvent::Replay { lines: Vec::new() });
                    let _ = tx.send(UiEvent::Log {
                        server: name.to_string(),
                        line: format!("!! log subscription failed: {err}"),
                    });
                }
            }
        });
    }
    drop(tx);
    run_tui(rx, endpoints, None, 4)
}

fn graceful_shutdown_children(endpoints: &EndpointArgs) {
    // Ask every service to disconnect its clients cleanly before the
    // supervisor terminates the child processes. `dal_all` exposes all three
    // admin ports in one process; the extra calls fail harmlessly once it exits.
    for addr in [
        &endpoints.login,
        &endpoints.world,
        &endpoints.game,
        &endpoints.patch,
    ] {
        let client = AdminClient::new(addr.clone(), endpoints.token.clone());
        let _ = client.command(json!({"cmd": "shutdown"}));
    }
    thread::sleep(Duration::from_millis(150));
}

fn run_headless(
    rx: Receiver<UiEvent>,
    children: &mut Vec<Child>,
    endpoints: &EndpointArgs,
) -> io::Result<()> {
    loop {
        while let Ok(event) = rx.recv_timeout(Duration::from_millis(100)) {
            if let UiEvent::Log { server, line } = event {
                println!("{}", plain_log_line(&parse_log_line(&server, &line)));
            }
        }
        if STOP.load(Ordering::SeqCst) {
            println!(">> stopping all server processes...");
            graceful_shutdown_children(endpoints);
            for child in children.iter_mut() {
                let _ = child.kill();
                let _ = child.wait();
            }
            break;
        }
        let mut alive = false;
        for child in children.iter_mut() {
            if let Ok(None) = child.try_wait() {
                alive = true;
            }
        }
        if !alive {
            break;
        }
    }
    Ok(())
}

/// Commands typed at `[login >]` go to `login` without repeating the server
/// name; an explicit `login ...` / `world ...` / `game ...` prefix still works
/// and switches the active target.
fn resolve_command_target(current: &str, line: &str) -> (String, String) {
    let mut parts = line.splitn(2, ' ');
    let first = parts.next().unwrap_or("");
    let rest = parts.next().unwrap_or("");
    if matches!(first, "login" | "world" | "game") {
        (first.to_string(), rest.to_string())
    } else {
        (current.to_string(), line.to_string())
    }
}

fn build_request(server: &str, input: &str) -> Result<(String, Value), String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("empty command".to_string());
    }
    if trimmed.starts_with('{') {
        let req: Value = serde_json::from_str(trimmed).map_err(|e| format!("bad json: {e}"))?;
        return Ok((server.to_string(), req));
    }
    let parts: Vec<&str> = trimmed.split_whitespace().collect();
    let cmd = parts.first().copied().unwrap_or("");
    let mut req = json!({"cmd": cmd});
    match (server, cmd) {
        ("login", "create_user") | ("login", "set_password") => {
            if parts.len() < 3 {
                return Err(format!("usage: login {cmd} <username> <password>"));
            }
            req["username"] = json!(parts[1]);
            req["password"] = json!(parts[2]);
        }
        ("login", "delete_user") => {
            if parts.len() < 2 {
                return Err("usage: login delete_user <username>".into());
            }
            req["username"] = json!(parts[1]);
        }
        ("login", "ban_user") | ("login", "ban") => {
            if parts.len() < 2 {
                return Err("usage: login ban_user <username> [days]".into());
            }
            req["cmd"] = json!("ban_user");
            req["username"] = json!(parts[1]);
            let days = if let Some(raw) = parts.get(2) {
                raw.parse::<u64>()
                    .map_err(|_| "days must be an integer between 1 and 36500")?
            } else {
                1
            };
            if !(1..=36_500).contains(&days) {
                return Err("days must be between 1 and 36500".into());
            }
            req["days"] = json!(days);
        }
        ("login", "unban_user") | ("login", "unban") => {
            if parts.len() < 2 {
                return Err("usage: login unban_user <username>".into());
            }
            req["cmd"] = json!("unban_user");
            req["username"] = json!(parts[1]);
        }
        ("world", "set_cra") => {
            if parts.len() < 3 {
                return Err("usage: world set_cra <username> <amount> [character]".into());
            }
            req["username"] = json!(parts[1]);
            let amount: u64 = parts[2].parse().map_err(|_| "amount must be an integer")?;
            req["amount"] = json!(amount);
            if let Some(character) = parts.get(3) {
                req["character"] = json!(character);
            }
        }
        ("world", "set_rank") => {
            if parts.len() < 3 {
                return Err("usage: world set_rank <username> <rank> [character]".into());
            }
            req["username"] = json!(parts[1]);
            let rank: u64 = parts[2].parse().map_err(|_| "rank must be an integer")?;
            req["rank"] = json!(rank);
            if let Some(character) = parts.get(3) {
                req["character"] = json!(character);
            }
        }
        ("world", "list_characters")
        | ("world", "create_character")
        | ("world", "delete_character") => {
            if parts.len() < 2 {
                return Err(format!("usage: world {cmd} <username> [name]"));
            }
            req["username"] = json!(parts[1]);
            if cmd != "list_characters" {
                let Some(name) = parts.get(2) else {
                    return Err(format!("usage: world {cmd} <username> <name>"));
                };
                req["name"] = json!(name);
            }
        }
        ("game", "kick") => {
            if parts.len() < 2 {
                return Err("usage: game kick <username-or-character>".into());
            }
            if parts.len() >= 3 && parts[1] == "username" {
                req["username"] = json!(parts[2]);
            } else if parts.len() >= 3 && parts[1] == "character" {
                req["character"] = json!(parts[2]);
            } else {
                req["username"] = json!(parts[1]);
                req["character"] = json!(parts[1]);
            }
        }
        ("game", "broadcast") => {
            if parts.len() < 2 {
                return Err("usage: game broadcast <message...>".into());
            }
            req["message"] = json!(parts[1..].join(" "));
        }
        ("login" | "world" | "game", "set_verbose" | "verbose") => {
            let Some(value) = parts.get(1) else {
                return Err(format!("usage: {server} set_verbose on|off"));
            };
            let enabled = parse_bool_flag(value)?;
            req["cmd"] = json!("set_verbose");
            req["enabled"] = json!(enabled);
        }
        _ => {}
    }
    Ok((server.to_string(), req))
}

fn parse_log_line(server: &str, raw: &str) -> LogLine {
    let trimmed = raw.trim_end();
    let (timestamp, mut message) = if trimmed.starts_with('[') {
        if let Some(end) = trimmed.find(']') {
            let candidate = &trimmed[1..end];
            if candidate.matches(':').count() >= 2 || candidate.matches('.').count() >= 1 {
                (
                    Some(candidate.to_string()),
                    trimmed[end + 1..].trim_start().to_string(),
                )
            } else {
                (None, trimmed.to_string())
            }
        } else {
            (None, trimmed.to_string())
        }
    } else {
        (None, trimmed.to_string())
    };
    // Detect a service tag embedded in the line (needed for `dal_all`, where
    // one process logs for all three services).
    let mut resolved_server = server.to_string();
    for tag in ["all", "login", "world", "game", "patch"] {
        let marker = format!("[{tag}] ");
        if let Some(rest) = message.strip_prefix(&marker) {
            if tag == "all" || resolved_server == "all" {
                resolved_server = tag.to_string();
            }
            message = rest.to_string();
            break;
        }
    }
    // Compact `[init]` / `[dump]` prefixes into `init:` style.
    if let Some(rest) = message.strip_prefix("[init] ") {
        message = format!("init: {rest}");
    } else if let Some(rest) = message.strip_prefix("[dump] ") {
        message = format!("dump: {rest}");
    }
    // `init: login listening on ...` -> server=login, message=listening on ...
    if let Some(rest) = message.strip_prefix("init: ") {
        for tag in ["login", "world", "game"] {
            let prefix = format!("{tag} ");
            if let Some(after) = rest.strip_prefix(&prefix) {
                if resolved_server == "all" {
                    resolved_server = tag.to_string();
                }
                message = format!("init: {after}");
                break;
            }
        }
    }
    LogLine {
        server: resolved_server,
        timestamp,
        message,
    }
}

fn server_color(server: &str) -> &'static str {
    match server {
        "login" => CYAN,
        "world" => GREEN,
        "game" => YELLOW,
        "patch" => BLUE,
        _ => MAGENTA,
    }
}

fn server_prefix(server: &str) -> String {
    format!("[{:<5}]", server)
}

fn visible_len(text: &str) -> usize {
    text.chars().count()
}

fn truncate_chars(text: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    if text.chars().count() <= max {
        text.to_string()
    } else {
        text.chars().take(max.saturating_sub(1)).collect::<String>() + "…"
    }
}

fn plain_log_line(log: &LogLine) -> String {
    let prefix = server_prefix(&log.server);
    match &log.timestamp {
        Some(ts) => format!("{} [{ts}] {}", prefix, log.message),
        None => format!("{} {}", prefix, log.message),
    }
}

fn styled_log_line(log: &LogLine, width: usize) -> String {
    let prefix = server_prefix(&log.server);
    let color = server_color(&log.server);
    let ts = log
        .timestamp
        .as_ref()
        .map(|t| format!("{DIM}[{t}]{RESET} "))
        .unwrap_or_default();
    let prefix_len = visible_len(&prefix) + 1;
    let ts_len = log
        .timestamp
        .as_ref()
        .map(|t| t.chars().count() + 3)
        .unwrap_or(0);
    let avail = width.saturating_sub(prefix_len + ts_len).max(1);
    let msg = truncate_chars(&log.message, avail);
    let msg_color = if log.message.contains("!!")
        || log.message.to_ascii_lowercase().contains("error")
        || log.message.to_ascii_lowercase().contains("failed")
    {
        RED
    } else if log.message.starts_with("-->") || log.message.starts_with("<--") {
        DIM
    } else {
        ""
    };
    format!("{color}{prefix}{RESET} {ts}{msg_color}{msg}{RESET}")
}

fn wrap_line(text: &str, width: usize) -> Vec<String> {
    let width = width.max(10);
    let mut out = Vec::new();
    let mut current = String::new();
    let mut count = 0usize;
    for ch in text.chars() {
        if count >= width {
            out.push(std::mem::take(&mut current));
            count = 0;
        }
        current.push(ch);
        count += 1;
    }
    if !current.is_empty() || out.is_empty() {
        out.push(current);
    }
    out
}

fn run_tui(
    rx: Receiver<UiEvent>,
    endpoints: EndpointArgs,
    mut children: Option<Vec<Child>>,
    expected_replays: usize,
) -> io::Result<()> {
    terminal::enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(
        stdout,
        terminal::EnterAlternateScreen,
        EnableBracketedPaste,
        EnableMouseCapture,
        cursor::Hide
    )?;

    let mut logs: VecDeque<LogLine> = VecDeque::new();
    let mut output_lines: VecDeque<String> = VecDeque::new();
    output_lines.push_back("ready — type `help` for commands".to_string());
    let mut input = String::new();
    let mut server_hint = "login".to_string();
    let mut history: Vec<String> = Vec::new();
    let mut history_pos: Option<usize> = None;
    let mut log_scroll: usize = 0; // lines scrolled up from the bottom (0 = follow)
    // Default on so mouse-wheel scrolling and scrollbar dragging work; drag
    // text in-app to select and Ctrl+Shift+C copies the selection. F2 turns
    // capture off for terminal-native selection.
    let mut mouse_capture = true;
    let mut dragging_scrollbar = false;
    let mut layout: Option<ScreenLayout> = None;
    let mut selection_anchor: Option<(usize, usize)> = None;
    let mut selection_cursor: Option<(usize, usize)> = None;
    let mut dragging_selection = false;
    let mut last_size = terminal::size().unwrap_or((100, 30));
    let mut pending_replays = expected_replays;
    let mut replay_lines: Vec<ReplayRecord> = Vec::new();
    let mut pending_live: VecDeque<UiEvent> = VecDeque::new();
    let mut help_active = false;
    let mut quit_armed_until: Option<Instant> = None;
    let mut quit_previous_output: Option<VecDeque<String>> = None;
    let mut quit_previous_help = false;

    let (ui_tx, ui_rx) = mpsc::channel::<UiEvent>();
    let forward_tx = ui_tx.clone();
    thread::spawn(move || {
        for event in rx {
            let _ = forward_tx.send(event);
        }
    });

    let result = (|| -> io::Result<()> {
        let mut dirty = true;
        loop {
            if STOP.load(Ordering::SeqCst) {
                return Ok(());
            }
            if let Some(deadline) = quit_armed_until {
                if Instant::now() >= deadline {
                    quit_armed_until = None;
                    if let Some(prev) = quit_previous_output.take() {
                        output_lines = prev;
                        help_active = quit_previous_help;
                        dirty = true;
                    }
                }
            }
            // Drain inbound events without blocking.
            let mut drained = 0;
            while drained < 200 {
                match ui_rx.try_recv() {
                    Ok(event) => {
                        drained += 1;
                        dirty = true;
                        match event {
                            UiEvent::Log { server, line } if pending_replays > 0 => {
                                pending_live.push_back(UiEvent::Log { server, line });
                            }
                            UiEvent::Log { server, line } => {
                                logs.push_back(parse_log_line(&server, &line));
                                // Keep a selection (and its anchor) stable while logs
                                // stream in by holding the current viewport.
                                if log_scroll > 0 || selection_anchor.is_some() {
                                    log_scroll = log_scroll.saturating_add(1);
                                }
                                while logs.len() > TUI_LOG_CAPACITY {
                                    logs.pop_front();
                                    if log_scroll > 0 {
                                        log_scroll = log_scroll.saturating_sub(1);
                                    }
                                }
                            }
                            UiEvent::Replay { lines } => {
                                if pending_replays > 0 {
                                    pending_replays -= 1;
                                    replay_lines.extend(lines);
                                    if pending_replays == 0 {
                                        let merged = merge_replay_records(std::mem::take(&mut replay_lines));
                                        for record in merged {
                                            logs.push_back(parse_log_line(
                                                &record.server,
                                                &record.line,
                                            ));
                                        }
                                        while let Some(ev) = pending_live.pop_front() {
                                            match ev {
                                                UiEvent::Log { server, line } => {
                                                    logs.push_back(parse_log_line(&server, &line));
                                                }
                                                UiEvent::Response(resp) => {
                                                    push_output(&mut output_lines, &resp);
                                                }
                                                UiEvent::Replay { .. } => {}
                                            }
                                        }
                                        while logs.len() > TUI_LOG_CAPACITY {
                                            logs.pop_front();
                                        }
                                    }
                                }
                            }
                            UiEvent::Response(resp) => {
                                push_output(&mut output_lines, &resp);
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
            let size = terminal::size().unwrap_or((100, 30));
            if size != last_size {
                last_size = size;
                dirty = true;
            }
            let mut handled_terminal = false;
            let mut read_count = 0usize;
            while read_count < 256 && event::poll(Duration::from_millis(0))? {
                read_count += 1;
                handled_terminal = true;
                dirty = true;
                let ev = event::read()?;
                match ev {
                    Event::Paste(text) => {
                        input.push_str(&text.replace(['\r', '\n'], " "));
                    }
                    Event::Mouse(mouse) => match mouse.kind {
                        MouseEventKind::ScrollUp => {
                            selection_anchor = None;
                            selection_cursor = None;
                            log_scroll = log_scroll.saturating_add(3);
                            dirty = true;
                        }
                        MouseEventKind::ScrollDown => {
                            selection_anchor = None;
                            selection_cursor = None;
                            log_scroll = log_scroll.saturating_sub(3);
                            dirty = true;
                        }
                        MouseEventKind::Down(MouseButton::Left) => {
                            if let Some(l) = layout.as_ref() {
                                let m = l.metrics;
                                let col = mouse.column as usize;
                                let row = mouse.row as usize;
                                if m.show_scrollbar
                                    && col == m.cols.saturating_sub(1)
                                    && row < m.log_rows
                                {
                                    dragging_scrollbar = true;
                                    dragging_selection = false;
                                    selection_anchor = None;
                                    selection_cursor = None;
                                    if row < m.thumb_top {
                                        log_scroll = log_scroll.saturating_add(m.log_rows);
                                    } else if row >= m.thumb_top + m.thumb_h {
                                        log_scroll = log_scroll.saturating_sub(m.log_rows);
                                    } else {
                                        log_scroll = scroll_from_thumb_row(&m, row);
                                    }
                                    dirty = true;
                                } else if row < m.log_rows && col < m.cols.saturating_sub(1) {
                                    let col = col.min(m.cols.saturating_sub(2));
                                    dragging_scrollbar = false;
                                    dragging_selection = true;
                                    selection_anchor = Some((row, col));
                                    selection_cursor = Some((row, col));
                                    dirty = true;
                                } else {
                                    selection_anchor = None;
                                    selection_cursor = None;
                                    dragging_selection = false;
                                    dirty = true;
                                }
                            }
                        }
                        MouseEventKind::Drag(MouseButton::Left) => {
                            if dragging_scrollbar {
                                if let Some(m) = layout.as_ref().map(|l| l.metrics) {
                                    if m.show_scrollbar && m.log_rows > 0 {
                                        let row = (mouse.row as usize).min(m.log_rows - 1);
                                        log_scroll = scroll_from_thumb_row(&m, row);
                                        dirty = true;
                                    }
                                }
                            } else if dragging_selection {
                                if let Some(l) = layout.as_ref() {
                                    let m = l.metrics;
                                    if m.log_rows > 0 {
                                        let row = (mouse.row as usize).min(m.log_rows - 1);
                                        let col =
                                            (mouse.column as usize).min(m.cols.saturating_sub(2));
                                        selection_cursor = Some((row, col));
                                        dirty = true;
                                    }
                                }
                            }
                        }
                        MouseEventKind::Up(MouseButton::Left) => {
                            if dragging_selection {
                                dragging_selection = false;
                                dirty = true;
                            }
                            dragging_scrollbar = false;
                        }
                        _ => {}
                    },
                    Event::Key(key) => {
                        if key.kind != KeyEventKind::Press && key.kind != KeyEventKind::Repeat {
                            continue;
                        }
                        let copy_selection = match key.code {
                            KeyCode::Char(c)
                                if c.eq_ignore_ascii_case(&'c')
                                    && key.modifiers.contains(KeyModifiers::CONTROL)
                                    && key.modifiers.contains(KeyModifiers::SHIFT) =>
                            {
                                true
                            }
                            KeyCode::Insert if key.modifiers.contains(KeyModifiers::CONTROL) => true,
                            _ => false,
                        };
                        if copy_selection {
                            if let (Some(l), Some(anchor), Some(cursor)) =
                                (layout.as_ref(), selection_anchor, selection_cursor)
                            {
                                let text = extract_selection(&l.visible_lines, anchor, cursor);
                                if !text.is_empty() {
                                    let copied = text.chars().count();
                                    match copy_to_clipboard(&text) {
                                        Ok(()) => push_output(
                                            &mut output_lines,
                                            &format!("copied {copied} chars to clipboard"),
                                        ),
                                        Err(err) => push_output(
                                            &mut output_lines,
                                            &format!("clipboard copy failed: {err}"),
                                        ),
                                    }
                                    dirty = true;
                                }
                            }
                            continue;
                        }
                        match key.code {
                            KeyCode::Char(c)
                                if c.eq_ignore_ascii_case(&'c')
                                    && key.modifiers.contains(KeyModifiers::CONTROL) =>
                            {
                                let now = Instant::now();
                                if quit_armed_until.is_some_and(|deadline| now <= deadline) {
                                    return Ok(());
                                }
                                quit_armed_until = Some(now + Duration::from_secs(3));
                                quit_previous_output = Some(output_lines.clone());
                                quit_previous_help = help_active;
                                help_active = false;
                                push_output(
                                    &mut output_lines,
                                    "Press Ctrl+C again within 3 seconds to quit (Esc cancels).\nUse Ctrl+Shift+C to copy selected text.",
                                );
                                dirty = true;
                            }
                            KeyCode::Esc => {
                                let mut changed = false;
                                if quit_armed_until.is_some() {
                                    quit_armed_until = None;
                                    if let Some(prev) = quit_previous_output.take() {
                                        output_lines = prev;
                                        help_active = quit_previous_help;
                                    }
                                    changed = true;
                                }
                                if help_active {
                                    output_lines.clear();
                                    output_lines.push_back(
                                        "ready — type `help` for commands".to_string(),
                                    );
                                    help_active = false;
                                    changed = true;
                                }
                                if selection_anchor.is_some() || selection_cursor.is_some() {
                                    selection_anchor = None;
                                    selection_cursor = None;
                                    dragging_selection = false;
                                    dragging_scrollbar = false;
                                    changed = true;
                                }
                                if changed {
                                    dirty = true;
                                }
                            }
                            KeyCode::Tab => {
                                server_hint = match server_hint.as_str() {
                                    "login" => "world",
                                    "world" => "game",
                                    _ => "login",
                                }
                                .to_string();
                            }
                            KeyCode::Up => {
                                if !history.is_empty() {
                                    let pos = match history_pos {
                                        Some(p) => p.saturating_sub(1),
                                        None => history.len() - 1,
                                    };
                                    history_pos = Some(pos);
                                    input = history[pos].clone();
                                }
                            }
                            KeyCode::Down => {
                                if let Some(pos) = history_pos {
                                    if pos + 1 < history.len() {
                                        history_pos = Some(pos + 1);
                                        input = history[pos + 1].clone();
                                    } else {
                                        history_pos = None;
                                        input.clear();
                                    }
                                }
                            }
                            KeyCode::Enter => {
                                let line = input.trim().to_string();
                                input.clear();
                                history_pos = None;
                                if line == "quit" || line == "exit" {
                                    return Ok(());
                                }
                                if line == "clear" {
                                    logs.clear();
                                    log_scroll = 0;
                                    selection_anchor = None;
                                    selection_cursor = None;
                                    output_lines.clear();
                                    help_active = false;
                                    continue;
                                }
                                if line == "help" {
                                    set_help_output(&mut output_lines);
                                    help_active = true;
                                    continue;
                                }
                                if line.is_empty() {
                                    continue;
                                }
                                help_active = false;
                                history.push(line.clone());
                                if line == "settings" || line == "verbose" || line.starts_with("verbose ") {
                                    let req = if line == "settings" {
                                        Ok(json!({"cmd": "status"}))
                                    } else {
                                        let arg = line.strip_prefix("verbose").unwrap_or("").trim();
                                        if arg.is_empty() {
                                            Err("usage: verbose on|off".to_string())
                                        } else {
                                            parse_bool_flag(arg)
                                                .map(|enabled| json!({"cmd": "set_verbose", "enabled": enabled}))
                                        }
                                    };
                                    match req {
                                        Ok(req) => {
                                            let endpoints = endpoints.clone();
                                            let ui_tx = ui_tx.clone();
                                            thread::spawn(move || {
                                                let mut parts = Vec::new();
                                                for (name, addr) in [
                                                    ("login", endpoints.login.clone()),
                                                    ("world", endpoints.world.clone()),
                                                    ("game", endpoints.game.clone()),
                                                ] {
                                                    let client = AdminClient::new(addr, endpoints.token.clone());
                                                    let text = match client.command(req.clone()) {
                                                        Ok(resp) => resp.to_string(),
                                                        Err(err) => format!("error: {err}"),
                                                    };
                                                    parts.push(format!("{name}: {text}"));
                                                }
                                                let _ = ui_tx.send(UiEvent::Response(parts.join(" | ")));
                                            });
                                        }
                                        Err(err) => {
                                            push_output(&mut output_lines, &format!("error: {err}"));
                                        }
                                    }
                                    continue;
                                }
                                let (server, rest) = resolve_command_target(&server_hint, &line);
                                server_hint = server.clone();
                                match build_request(&server, &rest) {
                                    Ok((server, req)) => {
                                        let addr = endpoint_for(&endpoints, &server).unwrap();
                                        let client =
                                            AdminClient::new(addr, endpoints.token.clone());
                                        let ui_tx = ui_tx.clone();
                                        thread::spawn(move || {
                                            let msg = match client.command(req) {
                                                Ok(resp) => serde_json::to_string(&resp)
                                                    .unwrap_or_else(|_| resp.to_string()),
                                                Err(err) => serde_json::to_string(
                                                    &json!({"ok": false, "error": err.to_string()}),
                                                )
                                                .unwrap_or_else(|_| "{\"ok\":false}".to_string()),
                                            };
                                            let _ = ui_tx.send(UiEvent::Response(msg));
                                        });
                                    }
                                    Err(err) => {
                                        push_output(&mut output_lines, &format!("error: {err}"));
                                    }
                                }
                            }
                            KeyCode::PageUp => {
                                selection_anchor = None;
                                selection_cursor = None;
                                log_scroll = log_scroll.saturating_add(10);
                            }
                            KeyCode::PageDown => {
                                selection_anchor = None;
                                selection_cursor = None;
                                log_scroll = log_scroll.saturating_sub(10);
                            }
                            KeyCode::Home if input.is_empty() => {
                                selection_anchor = None;
                                selection_cursor = None;
                                log_scroll = usize::MAX;
                            }
                            KeyCode::End if input.is_empty() => {
                                selection_anchor = None;
                                selection_cursor = None;
                                log_scroll = 0;
                            }
                            KeyCode::F(2) => {
                                mouse_capture = !mouse_capture;
                                if mouse_capture {
                                    execute!(stdout, EnableMouseCapture)?;
                                    push_output(
                                        &mut output_lines,
                                        "mouse capture ON — mouse wheel/scrollbar drag and in-TUI selection; Ctrl+Shift+C copies selection.",
                                    );
                                } else {
                                    execute!(stdout, DisableMouseCapture)?;
                                    push_output(
                                        &mut output_lines,
                                        "mouse capture OFF — terminal-native mouse selection/copy works (wheel/scrollbar disabled until F2).",
                                    );
                                }
                            }
                            KeyCode::Backspace => {
                                input.pop();
                            }
                            KeyCode::Char(c) => input.push(c),
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
            if dirty {
                layout = Some(draw_tui(
                    &mut stdout,
                    &logs,
                    &output_lines,
                    &server_hint,
                    &input,
                    &mut log_scroll,
                    dragging_scrollbar,
                    selection_anchor,
                    selection_cursor,
                    help_active,
                )?);
                dirty = false;
            }
            if !handled_terminal {
                // Sleep briefly, then handle any UI/terminal events immediately
                // without a fixed post-event delay before redrawing.
                let _ = event::poll(Duration::from_millis(15))?;
            }
        }
    })();

    let _ = terminal::disable_raw_mode();
    let _ = execute!(
        stdout,
        cursor::Show,
        DisableBracketedPaste,
        DisableMouseCapture,
        terminal::LeaveAlternateScreen
    );
    if let Some(children) = children.as_mut() {
        graceful_shutdown_children(&endpoints);
        for child in children.iter_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    result
}

fn push_output(output_lines: &mut VecDeque<String>, text: &str) {
    output_lines.clear();
    for line in text.lines().take(12) {
        output_lines.push_back(line.to_string());
    }
    if output_lines.is_empty() {
        output_lines.push_back(String::new());
    }
}

fn set_help_output(output_lines: &mut VecDeque<String>) {
    output_lines.clear();
    for line in [
        "Commands: bare = active target; prefix with login / world / game",
        "         Tab switches target | Up/Down history | Ctrl+C twice quits | Esc cancels/clears",
        "",
        "TARGET   COMMAND           ARGUMENTS               COMMAND           ARGUMENTS",
        "LOGIN    create_user       <user> <pass>           delete_user       <user>",
        "         set_password      <user> <pass>           list_users",
        "         ban_user          <user> [days]           unban_user        <user>",
        "WORLD    create_character  <user> <name>           delete_character  <user> <name>",
        "         list_characters   <user>                  set_cra           <user> <amount> [char]",
        "         set_rank          <user> <rank> [char]",
        "GAME     list_rooms                                kick              <user|character>",
        "         broadcast         <message>",
        "MISC     verbose           on|off                  settings",
        "         status                                    clear",
        "         help                                      quit",
    ] {
        output_lines.push_back(line.to_string());
    }
}

fn style_help_table_line(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let columns = [
        (0usize, 9usize, format!("{BOLD}{YELLOW}")),
        (9, 27, format!("{BOLD}{CYAN}")),
        (27, 51, format!("{WHITE}")),
        (51, 69, format!("{BOLD}{CYAN}")),
        (69, chars.len(), format!("{WHITE}")),
    ];
    let mut out = String::new();
    for (start, end, style) in columns {
        let start = start.min(chars.len());
        let end = end.min(chars.len());
        if start >= end {
            continue;
        }
        let segment: String = chars[start..end].iter().collect();
        if segment.trim().is_empty() {
            out.push_str(&segment);
        } else {
            out.push_str(&style);
            out.push_str(&segment);
            out.push_str(RESET);
        }
    }
    out
}

fn draw_tui(
    stdout: &mut io::Stdout,
    logs: &VecDeque<LogLine>,
    output_lines: &VecDeque<String>,
    server: &str,
    input: &str,
    log_scroll: &mut usize,
    scrollbar_active: bool,
    selection_anchor: Option<(usize, usize)>,
    selection_cursor: Option<(usize, usize)>,
    help_active: bool,
) -> io::Result<ScreenLayout> {
    let (cols, rows) = terminal::size().unwrap_or((100, 30));
    let cols = cols as usize;
    let rows = rows as usize;
    if rows < 8 {
        return Ok(ScreenLayout {
            metrics: ScrollMetrics {
                cols,
                log_rows: 0,
                show_scrollbar: false,
                thumb_top: 0,
                thumb_h: 0,
                max_scroll: 0,
            },
            visible_lines: Vec::new(),
        });
    }

    // Wrap output lines to the pane width and show at most 10 lines.
    let wrap_width = if help_active { cols } else { cols.saturating_sub(9) };
    let mut rendered_output: Vec<String> = Vec::new();
    for line in output_lines {
        rendered_output.extend(wrap_line(line, wrap_width));
    }
    let max_output_h = rows.saturating_sub(6).clamp(1, 16);
    if rendered_output.len() > max_output_h {
        rendered_output = rendered_output.split_off(rendered_output.len() - max_output_h);
    }
    let output_h = rendered_output.len().clamp(1, max_output_h);
    let log_rows = rows.saturating_sub(output_h + 3);
    let log_sep_row = log_rows;
    let output_start = log_sep_row + 1;
    let input_row = rows - 1;

    // Clamp scroll offset and compute the visible log window.
    let total_logs = logs.len();
    let max_scroll = total_logs.saturating_sub(log_rows);
    if *log_scroll > max_scroll {
        *log_scroll = max_scroll;
    }
    let window_end = total_logs.saturating_sub(*log_scroll);
    let window_start = window_end.saturating_sub(log_rows);
    let show_scrollbar = total_logs > log_rows;
    let log_width = if show_scrollbar {
        cols.saturating_sub(2).max(10)
    } else {
        cols.max(10)
    };
    let thumb_h = if show_scrollbar {
        ((log_rows * log_rows) / total_logs.max(1)).max(1)
    } else {
        0
    };
    let thumb_top = if show_scrollbar && max_scroll > 0 {
        window_start * (log_rows.saturating_sub(thumb_h)) / max_scroll
    } else {
        0
    };
    let metrics = ScrollMetrics {
        cols,
        log_rows,
        show_scrollbar,
        thumb_top,
        thumb_h,
        max_scroll,
    };

    let selection_bounds = match (selection_anchor, selection_cursor) {
        (Some(a), Some(c)) => Some(selection_range(a, c)),
        _ => None,
    };
    let mut visible_lines: Vec<String> = Vec::with_capacity(log_rows);
    let mut out: Vec<u8> = Vec::with_capacity(64 * 1024);
    // Synchronized-update mode (ignored by terminals that lack it) avoids
    // visible tearing/flicker while the log pane redraws.
    out.extend_from_slice(b"\x1b[?2026h");
    queue!(out, cursor::Hide)?;
    // Logs pane.
    for row in 0..log_rows {
        queue!(
            out,
            MoveTo(0, row as u16),
            Clear(ClearType::UntilNewLine)
        )?;
        let idx = window_start + row;
        let has_log = idx < window_end && idx < total_logs;
        let plain = if has_log {
            truncate_chars(&plain_log_line(&logs[idx]), log_width)
        } else {
            String::new()
        };
        let mut draw_line = String::new();
        if has_log {
            if let Some(((r1, c1), (r2, c2))) = selection_bounds {
                if row >= r1 && row <= r2 {
                    let len = plain.chars().count();
                    if len > 0 {
                        let start = if row == r1 { c1 } else { 0 }.min(len - 1);
                        let end = if row == r2 { c2 } else { len - 1 }.min(len - 1);
                        if start <= end {
                            draw_line = render_highlighted(&plain, start, end);
                        }
                    }
                }
            }
            if draw_line.is_empty() {
                draw_line = styled_log_line(&logs[idx], log_width);
            }
        }
        visible_lines.push(plain);
        if !draw_line.is_empty() {
            write!(out, "{draw_line}")?;
        }
        if show_scrollbar {
            let ch = if row >= thumb_top && row < thumb_top + thumb_h {
                if scrollbar_active {
                    format!("{BOLD}{CYAN}█{RESET}")
                } else {
                    format!("{CYAN}┃{RESET}")
                }
            } else {
                format!("{DIM}│{RESET}")
            };
            queue!(out, MoveTo(cols.saturating_sub(1) as u16, row as u16))?;
            write!(out, "{ch}")?;
        }
    }
    // Blank separator.
    queue!(
        out,
        MoveTo(0, log_sep_row as u16),
        Clear(ClearType::UntilNewLine)
    )?;
    // Command output pane.
    for offset in 0..output_h {
        let row = output_start + offset;
        queue!(
            out,
            MoveTo(0, row as u16),
            Clear(ClearType::UntilNewLine)
        )?;
        let text = rendered_output.get(offset).cloned().unwrap_or_default();
        let avail = if help_active { cols } else { cols.saturating_sub(9) };
        let text = truncate_chars(&text, avail);
        if help_active {
            if offset == 0 {
                write!(out, "{MAGENTA}[dalctl]{RESET} {text}")?;
            } else if offset >= 3
                && !text.is_empty()
                && (text.starts_with("TARGET")
                    || text.starts_with("LOGIN")
                    || text.starts_with("WORLD")
                    || text.starts_with("GAME")
                    || text.starts_with("MISC")
                    || text.starts_with("         "))
            {
                write!(out, "{}", style_help_table_line(&text))?;
            } else {
                write!(out, "{text}")?;
            }
        } else if offset == 0 {
            write!(out, "{MAGENTA}[dalctl]{RESET} {text}")?;
        } else {
            write!(out, "         {text}")?;
        }
    }
    // Blank separator before input.
    queue!(
        out,
        MoveTo(0, rows.saturating_sub(2) as u16),
        Clear(ClearType::UntilNewLine)
    )?;
    // Input line: `[login >] `.
    let prompt_plain = format!("[{server} >] ");
    let prompt_styled = format!("{BOLD}[{server} >]{RESET} ");
    let available = cols.saturating_sub(visible_len(&prompt_plain));
    let shown_input = if input.chars().count() > available {
        input
            .chars()
            .skip(input.chars().count().saturating_sub(available))
            .collect::<String>()
    } else {
        input.to_string()
    };
    queue!(
        out,
        MoveTo(0, input_row as u16),
        Clear(ClearType::UntilNewLine)
    )?;
    write!(out, "{prompt_styled}{shown_input}")?;
    let cursor_x = (visible_len(&prompt_plain) + shown_input.chars().count())
        .min(cols.saturating_sub(1)) as u16;
    queue!(out, MoveTo(cursor_x, input_row as u16), cursor::Show)?;
    out.extend_from_slice(b"\x1b[?2026l");
    stdout.write_all(&out)?;
    stdout.flush()?;
    Ok(ScreenLayout {
        metrics,
        visible_lines,
    })
}
