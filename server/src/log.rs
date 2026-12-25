//! Timestamped console logging shared by every server.
//!
//! Also fans lines out to admin-protocol log subscribers (the `dalctl` TUI
//! and `run_all` supervisor).

use std::cell::RefCell;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Mutex, OnceLock};

static DEBUG_PROTOCOL: AtomicBool = AtomicBool::new(false);

thread_local! {
    static THREAD_SERVICE: RefCell<Option<&'static str>> = const { RefCell::new(None) };
}

/// Tag logs emitted by helper functions (e.g. `net::write_packet`) with the
/// service handling the current connection thread.
pub fn set_thread_service(name: &'static str) {
    THREAD_SERVICE.with(|slot| *slot.borrow_mut() = Some(name));
}

pub fn thread_service() -> Option<&'static str> {
    THREAD_SERVICE.with(|slot| *slot.borrow())
}

/// Log a message, prefixing it with the current thread's service tag when set.
pub fn service_log(message: &str) {
    match thread_service() {
        Some(service) => log(&format!("[{service}] {message}")),
        None => log(message),
    }
}

/// Enable/disable protocol payload hexdumps globally.
pub fn set_debug_protocol(enabled: bool) {
    DEBUG_PROTOCOL.store(enabled, Ordering::Relaxed);
}

pub fn debug_protocol_enabled() -> bool {
    DEBUG_PROTOCOL.load(Ordering::Relaxed)
}

fn subscribers() -> &'static Mutex<Vec<Sender<String>>> {
    static SUBS: OnceLock<Mutex<Vec<Sender<String>>>> = OnceLock::new();
    SUBS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Register a log subscriber. The returned receiver yields formatted lines.
pub fn subscribe() -> std::sync::mpsc::Receiver<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    if let Ok(mut subs) = subscribers().lock() {
        subs.push(tx);
    }
    rx
}

/// Print one timestamped log line to stdout and notify subscribers.
pub fn log(message: &str) {
    let timestamp = chrono::Local::now().format("%H:%M:%S%.3f");
    let line = format!("[{timestamp}] {message}");
    {
        let stdout = io::stdout();
        let mut out = stdout.lock();
        let _ = writeln!(out, "{line}");
    }
    if let Ok(mut subs) = subscribers().lock() {
        subs.retain(|tx| tx.send(line.clone()).is_ok());
    }
}

/// Log a formatted message: `logf!("opcode {}", op)`.
#[macro_export]
macro_rules! logf {
    ($($arg:tt)*) => { $crate::log::log(&format!($($arg)*)) };
}

/// Extract the service tag from a formatted log line, e.g.
/// `[22:29:49.798] [world] >> pushing channel list` -> `Some("world")`.
/// Used by the admin log subscription to keep `dal_all`'s shared log bus
/// from sending every service's lines to every admin endpoint.
pub fn line_service(line: &str) -> Option<&'static str> {
    let message = if let Some(end) = line.find("] ") {
        let candidate = line.strip_prefix('[').map(|rest| &rest[..end.saturating_sub(1)]);
        if candidate.is_some_and(|c| c.contains(':') || c.contains('.')) {
            &line[end + 2..]
        } else {
            line
        }
    } else {
        line
    };
    for service in ["login", "world", "game", "patch"] {
        if message.starts_with(&format!("[{service}] ")) {
            return Some(service);
        }
    }
    if let Some(rest) = message.strip_prefix("[init] ") {
        for service in ["login", "world", "game"] {
            if rest.starts_with(&format!("{service} ")) {
                return Some(service);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::line_service;

    #[test]
    fn extracts_service_tag_from_log_lines() {
        assert_eq!(
            line_service("[22:29:49.798] [world] >> pushing channel list (1004) #1"),
            Some("world")
        );
        assert_eq!(
            line_service("[22:29:49.798]   --> SEND opcode=1004 (0x3EC) len=570"),
            None
        );
        assert_eq!(
            line_service(r#"[22:29:46.900] [init] world listening on 0.0.0.0:10001"#),
            Some("world")
        );
        assert_eq!(line_service("[login] connection from 127.0.0.1"), Some("login"));
    }
}

/// Render `data` as an offset/hex/ASCII dump, one line per 16 bytes.
///
/// Column layout matches the Python mock's `hexdump`: `0000  aa bb .. |ascii|`.
pub fn hexdump(data: &[u8]) -> String {
    let mut out = String::new();
    for (index, chunk) in data.chunks(16).enumerate() {
        let hex: Vec<String> = chunk.iter().map(|b| format!("{b:02x}")).collect();
        let ascii: String = chunk
            .iter()
            .map(|&b| {
                if (32..127).contains(&b) {
                    b as char
                } else {
                    '.'
                }
            })
            .collect();
        out.push_str(&format!(
            "        {:04x}  {:<47}  |{}|\n",
            index * 16,
            hex.join(" "),
            ascii
        ));
    }
    out
}

/// Log a payload as an indented hexdump block.
pub fn log_hexdump(data: &[u8]) {
    for line in hexdump(data).lines() {
        log(line);
    }
}

/// Log a full hexdump only when protocol tracing is enabled.
pub fn log_hexdump_if(enabled: bool, data: &[u8]) {
    if enabled {
        for line in hexdump(data).lines() {
            service_log(line);
        }
    }
}
