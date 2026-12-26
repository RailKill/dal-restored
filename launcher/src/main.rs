#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
#![cfg_attr(not(windows), allow(dead_code))]

mod config;
mod ini;
mod rotation;

#[cfg(windows)]
mod windows;

use sha2::{Digest, Sha256};
use std::io::Write;
use std::net::{Ipv4Addr, SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static CONSOLE_LOG: AtomicBool = AtomicBool::new(false);

/// Expected SHA-256 of the patched client binaries shipped by xtask.
pub const EXPECTED_DAL_RUN_SHA: &str =
    "0d8ca1fa2b97a25591d3215b507630c0c81892239ca22a29594980c657166642";
pub const EXPECTED_DAL_PATCH_SHA: &str =
    "36eb50a609b654c67b47554581096cf40518321944e7d0775dbf685590dd1dd8";
pub const EXPECTED_DAL_EXE_SHA: &str =
    "8a5d8c4567f34374930f280e20233dded09a2869a5ce26ba7d613a0c6b68b159";

/// A selectable LAN IPv4 address with an adapter label for the host UI.
#[derive(Clone, Debug)]
pub struct LanCandidate {
    pub ip: String,
    pub label: String,
}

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

fn detect_route_fallback() -> Vec<LanCandidate> {
    for target in ["8.8.8.8:80", "192.168.1.1:80", "10.255.255.255:80"] {
        if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") {
            if sock.connect(target).is_ok() {
                if let Ok(SocketAddr::V4(local)) = sock.local_addr() {
                    let ip = local.ip();
                    if !ip.is_loopback() && !ip.is_unspecified() {
                        let ip = ip.to_string();
                        return vec![LanCandidate {
                            label: format!("Default route ({ip})"),
                            ip,
                        }];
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
                        let ip = ip.to_string();
                        return vec![LanCandidate {
                            label: format!("Host name ({ip})"),
                            ip,
                        }];
                    }
                }
            }
        }
    }
    Vec::new()
}

#[cfg(not(windows))]
pub fn detect_lan_candidates() -> Vec<LanCandidate> {
    detect_route_fallback()
}

#[cfg(windows)]
fn ipv4_adapter_candidates() -> Vec<LanCandidate> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetAdaptersInfo, IF_TYPE_ETHERNET_CSMACD, IF_TYPE_IEEE80211, IF_TYPE_PPP,
        IF_TYPE_SOFTWARE_LOOPBACK, IF_TYPE_TUNNEL, IP_ADAPTER_INFO,
    };

    unsafe fn fixed_cstr(bytes: &[i8]) -> String {
        let len = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        let raw: Vec<u8> = bytes[..len].iter().map(|&b| b as u8).collect();
        String::from_utf8_lossy(&raw).trim().to_string()
    }

    unsafe {
        let mut size: u32 = 0;
        let first = GetAdaptersInfo(std::ptr::null_mut(), &mut size);
        if first != 0 && size == 0 {
            return Vec::new();
        }
        if size == 0 {
            return Vec::new();
        }
        let words = (size as usize).div_ceil(4).max(1);
        let mut buf: Vec<u32> = vec![0; words];
        let mut size2 = (words * 4) as u32;
        if GetAdaptersInfo(buf.as_mut_ptr() as *mut IP_ADAPTER_INFO, &mut size2) != 0 {
            return Vec::new();
        }

        let mut scored: Vec<(i32, LanCandidate)> = Vec::new();
        let mut ptr = buf.as_ptr() as *const IP_ADAPTER_INFO;
        while !ptr.is_null() {
            let adapter = &*ptr;
            let desc = fixed_cstr(&adapter.Description);
            let name = fixed_cstr(&adapter.AdapterName);
            let haystack = format!("{desc} {name}").to_ascii_lowercase();
            let gateway = fixed_cstr(&adapter.GatewayList.IpAddress.String);
            let has_gateway =
                !gateway.is_empty() && gateway != "0.0.0.0" && gateway != "255.255.255.255";

            let mut score: i32 = match adapter.Type {
                IF_TYPE_ETHERNET_CSMACD => 60,
                IF_TYPE_IEEE80211 => 55,
                IF_TYPE_PPP => -45,
                IF_TYPE_TUNNEL => -70,
                IF_TYPE_SOFTWARE_LOOPBACK => -500,
                _ => 0,
            };
            if has_gateway {
                score += 25;
            }
            if haystack.contains("ethernet")
                || haystack.contains("wi-fi")
                || haystack.contains("wifi")
                || haystack.contains("wireless")
                || haystack.contains("wlan")
            {
                score += 20;
            }
            for keyword in [
                "tap-",
                "tap ",
                "tun",
                "wireguard",
                "openvpn",
                "eddie",
                "wintun",
                "vpn",
                "hyper-v",
                "vmware",
                "virtualbox",
                "vbox",
                "wsl",
                "vethernet",
                "loopback",
                "bluetooth",
                "zerotier",
                "tailscale",
                "ppp",
            ] {
                if haystack.contains(keyword) {
                    score -= 90;
                    break;
                }
            }

            let mut ip_node: *const windows_sys::Win32::NetworkManagement::IpHelper::IP_ADDR_STRING =
                &adapter.IpAddressList;
            while !ip_node.is_null() {
                let ip_string = fixed_cstr(&(*ip_node).IpAddress.String);
                if let Ok(ip) = ip_string.parse::<Ipv4Addr>() {
                    let octets = ip.octets();
                    let usable = !ip.is_unspecified()
                        && !ip.is_loopback()
                        && !ip.is_multicast()
                        && !ip.is_broadcast()
                        && !(octets[0] == 169 && octets[1] == 254);
                    if usable {
                        let mut s = score;
                        if ip.is_private() {
                            s += 35;
                            if octets[0] == 192 && octets[1] == 168 {
                                s += 15;
                            }
                        } else {
                            s += 5;
                        }
                        if desc.to_ascii_lowercase().contains("virtual")
                            || desc.to_ascii_lowercase().contains("pseudo")
                        {
                            s -= 70;
                        }
                        let label = if desc.is_empty() {
                            format!("Adapter ({ip})")
                        } else {
                            format!("{desc} ({ip})")
                        };
                        scored.push((
                            s,
                            LanCandidate {
                                ip: ip.to_string(),
                                label,
                            },
                        ));
                    }
                }
                ip_node = (*ip_node).Next;
            }
            ptr = adapter.Next;
        }

        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.ip.cmp(&b.1.ip)));
        scored.into_iter().map(|(_, c)| c).collect()
    }
}

#[cfg(windows)]
pub fn detect_lan_candidates() -> Vec<LanCandidate> {
    let candidates = ipv4_adapter_candidates();
    if candidates.is_empty() {
        detect_route_fallback()
    } else {
        candidates
    }
}

/// Best-effort detection of the primary LAN IPv4 address.
pub fn detect_lan_ipv4() -> String {
    detect_lan_candidates()
        .first()
        .map(|c| c.ip.clone())
        .unwrap_or_else(|| "127.0.0.1".to_string())
}

pub fn sha256_file(path: &Path) -> Result<String, String> {
    let data =
        std::fs::read(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    let digest = Sha256::digest(&data);
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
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
    rotation::rotate_if_needed(
        &path,
        rotation::DEFAULT_MAX_BYTES,
        rotation::DEFAULT_KEEP,
    );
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
