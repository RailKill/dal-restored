//! Timestamped console logging shared by every server.
//!
//! Also fans lines out to admin-protocol log subscribers (the `dalctl` TUI
//! and `run_all` supervisor).

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Mutex, OnceLock};

/// Number of recent log lines retained in memory for late `dalctl attach`
/// consoles (per server process; `dal_all` shares one bus across services).
pub const RING_CAPACITY: usize = 10_000;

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

#[derive(Clone, Debug)]
pub struct ReplayLine {
    pub seq: u64,
    pub line: String,
}

struct LogBus {
    ring: VecDeque<ReplayLine>,
    next_seq: u64,
    subscribers: Vec<Sender<String>>,
}

fn bus() -> &'static Mutex<LogBus> {
    static BUS: OnceLock<Mutex<LogBus>> = OnceLock::new();
    BUS.get_or_init(|| {
        Mutex::new(LogBus {
            ring: VecDeque::with_capacity(RING_CAPACITY),
            next_seq: 0,
            subscribers: Vec::new(),
        })
    })
}

/// Register a log subscriber and atomically snapshot the current run's buffered
/// lines. Returning the snapshot while holding the same lock that late lines
/// are appended under guarantees replay + live stream have no gap or duplicate.
pub fn subscribe() -> (Vec<ReplayLine>, Receiver<String>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let snapshot = match bus().lock() {
        Ok(mut guard) => {
            guard.subscribers.push(tx);
            guard.ring.iter().cloned().collect()
        }
        Err(_) => Vec::new(),
    };
    (snapshot, rx)
}

/// Print one timestamped log line to stdout, retain it in the replay ring, and
/// notify subscribers.
pub fn log(message: &str) {
    let timestamp = chrono::Local::now().format("%H:%M:%S%.3f");
    let line = format!("[{timestamp}] {message}");
    if let Ok(mut guard) = bus().lock() {
        // Serialize stdout and ring insertion under one lock so the replay
        // sequence order matches exactly what the supervisor/UI sees on stdout.
        {
            let stdout = io::stdout();
            let mut out = stdout.lock();
            let _ = writeln!(out, "{line}");
        }
        let seq = guard.next_seq;
        guard.next_seq = guard.next_seq.wrapping_add(1);
        if guard.ring.len() >= RING_CAPACITY {
            guard.ring.pop_front();
        }
        guard.ring.push_back(ReplayLine {
            seq,
            line: line.clone(),
        });
        guard.subscribers.retain(|tx| tx.send(line.clone()).is_ok());
    } else {
        let stdout = io::stdout();
        let mut out = stdout.lock();
        let _ = writeln!(out, "{line}");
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

/// Opcodes whose payloads can contain passwords or session tokens. These are
/// never hexdumped, even in verbose mode.
pub fn is_sensitive_payload_opcode(opcode: u16) -> bool {
    matches!(
        opcode,
        crate::protocol::opcodes::OP_CREDENTIALS
            | crate::protocol::opcodes::OP_KEY_EXCHANGE
            | crate::protocol::opcodes::OP_GAME_REDIRECT
    )
}

/// Log a packet payload hexdump when verbose protocol logging is enabled,
/// redacting credential/token-bearing payloads by opcode.
pub fn log_payload_if(opcode: u16, data: &[u8]) {
    if !debug_protocol_enabled() {
        return;
    }
    if is_sensitive_payload_opcode(opcode) {
        service_log(&format!(
            "        <payload redacted: opcode {opcode} credentials/token, {} bytes>",
            data.len()
        ));
        return;
    }
    for line in hexdump(data).lines() {
        service_log(line);
    }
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
