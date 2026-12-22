//! Timestamped console logging shared by every server.
//!
//! Mirrors the Python mocks: `[HH:MM:SS.mmm] message`, flushed per line so
//! output stays live when the servers are piped to a file.

use std::io::{self, Write};

/// Print one timestamped log line to stdout.
pub fn log(message: &str) {
    let timestamp = chrono::Local::now().format("%H:%M:%S%.3f");
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let _ = writeln!(out, "[{timestamp}] {message}");
}

/// Log a formatted message: `logf!("opcode {}", op)`.
#[macro_export]
macro_rules! logf {
    ($($arg:tt)*) => { $crate::log::log(&format!($($arg)*)) };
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
