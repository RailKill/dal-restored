#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
#![cfg_attr(not(windows), allow(dead_code))]

mod config;
mod ini;

#[cfg(windows)]
mod windows;

use std::io::Write;
use std::net::{Ipv4Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static CONSOLE_LOG: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Local,
    Online,
}

struct Args {
    root: Option<PathBuf>,
    mode: Option<Mode>,
    console: bool,
    firewall_helper: Option<PathBuf>,
}

fn parse_args() -> Result<Args, String> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let mut out = Args {
        root: None,
        mode: None,
        console: false,
        firewall_helper: None,
    };
    let mut i = 0;
    while i < raw.len() {
        match raw[i].as_str() {
            "--root" => {
                i += 1;
                let v = raw.get(i).ok_or("--root requires a value")?;
                out.root = Some(PathBuf::from(v));
            }
            "--mode" => {
                i += 1;
                let v = raw.get(i).ok_or("--mode requires a value")?;
                out.mode = Some(match v.to_ascii_lowercase().as_str() {
                    "local" => Mode::Local,
                    "online" => Mode::Online,
                    other => {
                        return Err(format!("unknown mode {other} (expected local or online)"))
                    }
                });
            }
            "--console" => out.console = true,
            "--firewall-helper" => {
                i += 1;
                let v = raw.get(i).ok_or("--firewall-helper requires a root path")?;
                out.firewall_helper = Some(PathBuf::from(v));
            }
            other => return Err(format!("unknown argument {other}")),
        }
        i += 1;
    }
    Ok(out)
}

fn resolve_root(root: Option<PathBuf>) -> PathBuf {
    let p = root
        .or_else(|| std::env::var_os("DAL_RESTORED_ROOT").map(PathBuf::from))
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(Path::to_path_buf))
        })
        .unwrap_or_else(|| PathBuf::from("."));
    std::fs::canonicalize(&p).unwrap_or(p)
}

fn resolve_mode(mode: Option<Mode>) -> Result<Mode, String> {
    if let Some(m) = mode {
        return Ok(m);
    }
    let name = std::env::current_exe()
        .ok()
        .and_then(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().to_ascii_lowercase())
        })
        .unwrap_or_default();
    if name.contains("online") {
        Ok(Mode::Online)
    } else if name.contains("local") {
        Ok(Mode::Local)
    } else {
        Err("cannot determine launcher mode from executable name; pass --mode local|online".into())
    }
}

/// Resolve a hostname or IPv4 literal to a dotted-quad IPv4 string
/// (the game client only accepts IPv4 literals via inet_addr).
pub fn resolve_ipv4(host: &str) -> Result<String, String> {
    let host = host.trim();
    if host.is_empty() {
        return Err("server address is empty".into());
    }
    if let Ok(v4) = host.parse::<Ipv4Addr>() {
        return Ok(v4.to_string());
    }
    let addrs = (host, 80u16)
        .to_socket_addrs()
        .map_err(|e| format!("cannot resolve {host}: {e}"))?;
    for addr in addrs {
        if let SocketAddr::V4(v4) = addr {
            return Ok(v4.ip().to_string());
        }
    }
    Err(format!("{host} did not resolve to an IPv4 address"))
}

/// Best-effort detection of the primary LAN IPv4 address.
pub fn detect_lan_ipv4() -> String {
    for target in ["8.8.8.8:80", "192.168.1.1:80", "10.255.255.255:80"] {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
            if sock.connect(target).is_ok() {
                if let Ok(SocketAddr::V4(local)) = sock.local_addr() {
                    let ip = local.ip();
                    if !ip.is_loopback() && !ip.is_unspecified() {
                        return ip.to_string();
                    }
                }
            }
        }
    }
    if let Ok(name) = std::env::var("COMPUTERNAME") {
        if let Ok(addrs) = (name.as_str(), 0u16).to_socket_addrs() {
            for addr in addrs {
                if let SocketAddr::V4(v4) = addr {
                    let ip = v4.ip();
                    if !ip.is_loopback() && !ip.is_unspecified() {
                        return ip.to_string();
                    }
                }
            }
        }
    }
    "127.0.0.1".to_string()
}

pub fn log_line(root: &Path, msg: &str) {
    if CONSOLE_LOG.load(Ordering::Relaxed) || cfg!(all(windows, debug_assertions)) {
        eprintln!("{msg}");
    }
    let dir = root.join("logs");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = dir.join("launcher.log");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(f, "[{ts}] {msg}");
    }
}

fn main() {
    let args = match parse_args() {
        Ok(a) => a,
        Err(err) => {
            fail_early(&err);
            return;
        }
    };

    CONSOLE_LOG.store(args.console, Ordering::Relaxed);

    if let Some(root) = args.firewall_helper {
        let root = resolve_root(Some(root));
        #[cfg(windows)]
        {
            std::process::exit(windows::firewall_helper(&root));
        }
        #[cfg(not(windows))]
        {
            let _ = root;
            eprintln!("firewall helper is Windows-only");
            std::process::exit(1);
        }
    }

    #[cfg(windows)]
    windows::init_debug_console();

    let root = resolve_root(args.root);
    let mode = match resolve_mode(args.mode) {
        Ok(m) => m,
        Err(err) => {
            report_error(&root, &err);
            std::process::exit(2);
        }
    };

    log_line(
        &root,
        &format!("launcher start (mode={mode:?}, root={})", root.display()),
    );

    #[cfg(windows)]
    let _single_instance = if mode == Mode::Local {
        match windows::SingleInstance::acquire("Local\\DAL_Restored_Local_Launcher") {
            Ok(instance) => Some(instance),
            Err(err) => {
                report_error(&root, &err);
                std::process::exit(2);
            }
        }
    } else {
        None
    };

    let result: Result<(), String> = match mode {
        Mode::Local => {
            #[cfg(windows)]
            {
                windows::run_local(&root)
            }
            #[cfg(not(windows))]
            {
                Err("DAL_Restored launchers are Windows-only".into())
            }
        }
        Mode::Online => {
            #[cfg(windows)]
            {
                windows::run_online(&root)
            }
            #[cfg(not(windows))]
            {
                Err("DAL_Restored launchers are Windows-only".into())
            }
        }
    };

    if let Err(err) = result {
        report_error(&root, &err);
        std::process::exit(1);
    }
    log_line(&root, "launcher exit ok");
}

fn report_error(root: &Path, err: &str) {
    log_line(root, &format!("error: {err}"));
    let log_path = root.join("logs").join("launcher.log");
    let msg = format!("DAL Restored\n\n{err}\n\nLog file: {}", log_path.display());
    #[cfg(windows)]
    {
        let _ = root;
        windows::show_error(&msg);
    }
    #[cfg(not(windows))]
    {
        eprintln!("{msg}");
    }
}

fn fail_early(err: &str) {
    #[cfg(windows)]
    {
        windows::show_error(&format!("DAL Restored\n\n{err}"));
    }
    #[cfg(not(windows))]
    {
        eprintln!("DAL Restored: {err}");
    }
}
