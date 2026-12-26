//! Local admin/control protocol used by every server and the `dalctl` TUI.
//!
//! Wire format is newline-delimited JSON over TCP. Requests look like
//! `{"cmd":"create_user","username":"alice","password":"secret"}`. Responses
//! are `{"ok":true,"data":...}` or `{"ok":false,"error":"..."}`.
//! A client can also request `{"cmd":"subscribe_logs"}`; the server then
//! streams `{"event":"log","line":"..."}` objects until the socket closes.

use std::io::{self, BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};

use crate::log;

pub type AdminHandler = Arc<dyn Fn(&Value) -> Result<Value, String> + Send + Sync>;

/// Decide whether a log line belongs to this admin endpoint. In `dal_all`
/// the process has three admin ports sharing one log bus; untagged process
/// lines (e.g. startup banners) are delivered only to the `login` endpoint so
/// an attaching supervisor sees them once instead of once per service. A
/// standalone `patch_server` has no other endpoint, so its untagged `[init]`/
/// `[req]` lines belong to its `patch` endpoint.
fn line_belongs_to(server_name: &str, line: &str) -> bool {
    match log::line_service(line) {
        Some(service) => service == server_name,
        None => server_name == "login" || server_name == "patch",
    }
}



/// Shared admin handler for `set_verbose` / `verbose` requests.
pub fn set_verbose(req: &Value, service: &str) -> Result<Value, String> {
    let enabled = req
        .get("enabled")
        .or_else(|| req.get("verbose"))
        .and_then(Value::as_bool)
        .ok_or_else(|| "enabled (true/false) is required".to_string())?;
    log::set_debug_protocol(enabled);
    log::log(&format!(
        "[{service}] admin verbose payload logging -> {enabled}"
    ));
    Ok(json!({"verbose": enabled}))
}

/// Bind and start the admin listener on a background thread.
pub fn start(
    server_name: &'static str,
    bind: &str,
    port: u16,
    token: Option<String>,
    handler: AdminHandler,
) -> io::Result<()> {
    if port == 0 {
        return Ok(());
    }
    let addr = format!("{bind}:{port}");
    let listener = TcpListener::bind(&addr)
        .map_err(|e| io::Error::new(e.kind(), format!("admin bind {addr}: {e}")))?;
    log::log(&format!(
        "[{server_name}] admin listener on {addr} (loopback only unless configured)"
    ));
    thread::spawn(move || {
        for stream in listener.incoming() {
            match stream {
                Ok(stream) => {
                    let handler = Arc::clone(&handler);
                    let token = token.clone();
                    thread::spawn(move || {
                        if let Err(err) = handle_client(stream, server_name, handler, token) {
                            log::log(&format!("[{server_name}] admin client error: {err}"));
                        }
                    });
                }
                Err(err) => {
                    log::log(&format!("[{server_name}] admin accept failed: {err}"));
                    break;
                }
            }
        }
    });
    Ok(())
}

fn handle_client(
    stream: TcpStream,
    server_name: &'static str,
    handler: AdminHandler,
    token: Option<String>,
) -> io::Result<()> {
    stream.set_nodelay(true).ok();
    let mut writer = stream.try_clone()?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            return Ok(());
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(err) => {
                let resp = json!({"ok": false, "error": format!("bad json: {err}")});
                writeln!(writer, "{resp}")?;
                writer.flush()?;
                continue;
            }
        };
        if let Some(expected) = &token {
            let got = req.get("token").and_then(Value::as_str).unwrap_or("");
            if got != expected {
                let resp = json!({"ok": false, "error": "invalid admin token"});
                writeln!(writer, "{resp}")?;
                writer.flush()?;
                continue;
            }
        }
        let cmd = req.get("cmd").and_then(Value::as_str).unwrap_or("");
        if cmd == "subscribe_logs" {
            let (snapshot, rx) = log::subscribe();
            // Acknowledge, then replay the current run's buffered lines before
            // streaming live lines. Filtering matches the live path below.
            let ack = json!({"ok": true, "data": {"subscribed": true}});
            writeln!(writer, "{ack}")?;
            writer.flush()?;
            let pid = std::process::id();
            for entry in snapshot {
                if !line_belongs_to(server_name, &entry.line) {
                    continue;
                }
                let event = json!({
                    "event": "log",
                    "line": entry.line,
                    "seq": entry.seq,
                    "pid": pid,
                });
                if writeln!(writer, "{event}").is_err() || writer.flush().is_err() {
                    return Ok(());
                }
            }
            let end = json!({"event": "replay_end"});
            if writeln!(writer, "{end}").is_err() || writer.flush().is_err() {
                return Ok(());
            }
            loop {
                match rx.recv_timeout(Duration::from_millis(500)) {
                    Ok(line) => {
                        // In `dal_all` all three services share one in-process
                        // log bus; only forward this endpoint's service lines.
                        if !line_belongs_to(server_name, &line) {
                            continue;
                        }
                        let event = json!({"event": "log", "line": line});
                        if writeln!(writer, "{event}").is_err() || writer.flush().is_err() {
                            return Ok(());
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        // Detect client disconnect with a zero-byte write? Instead
                        // rely on send error when next log arrives; periodic comment
                        // keeps connection checked.
                        if writer.write_all(b"").is_err() {
                            return Ok(());
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                }
            }
        }
        let response = match handler(&req) {
            Ok(data) => json!({"ok": true, "data": data}),
            Err(err) => json!({"ok": false, "error": err}),
        };
        writeln!(writer, "{response}")?;
        writer.flush()?;
    }
}

/// Blocking client used by `dalctl` and tests.
pub struct AdminClient {
    pub addr: String,
    pub token: Option<String>,
}

impl AdminClient {
    pub fn new(addr: impl Into<String>, token: Option<String>) -> Self {
        Self {
            addr: addr.into(),
            token,
        }
    }

    /// Send one command and wait for the JSON response.
    pub fn command(&self, mut req: Value) -> io::Result<Value> {
        let mut stream = TcpStream::connect(&self.addr)?;
        stream.set_nodelay(true).ok();
        if let Some(token) = &self.token {
            if let Some(obj) = req.as_object_mut() {
                obj.insert("token".to_string(), json!(token));
            }
        }
        let mut line = serde_json::to_string(&req).map_err(io::Error::other)?;
        line.push('\n');
        stream.write_all(line.as_bytes())?;
        stream.flush()?;
        let mut reader = BufReader::new(stream);
        let mut resp = String::new();
        reader.read_line(&mut resp)?;
        serde_json::from_str(&resp).map_err(|e| io::Error::other(format!("bad admin response: {e} ({resp})")))
    }

    /// Open a log subscription and return the `BufReader` yielding JSON events.
    pub fn subscribe_logs(&self) -> io::Result<BufReader<TcpStream>> {
        let mut stream = TcpStream::connect(&self.addr)?;
        stream.set_nodelay(true).ok();
        let mut req = json!({"cmd": "subscribe_logs"});
        if let Some(token) = &self.token {
            req["token"] = json!(token);
        }
        let mut line = serde_json::to_string(&req).map_err(io::Error::other)?;
        line.push('\n');
        stream.write_all(line.as_bytes())?;
        stream.flush()?;
        Ok(BufReader::new(stream))
    }
}
