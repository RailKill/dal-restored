//! TCP listener setup and the accept-per-thread loop.

use std::io;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;

use crate::log;

/// Default bind address for server client listeners (`--bind` overrides it;
/// use `127.0.0.1` for local-only play with no LAN exposure/firewall prompt).
pub const DEFAULT_BIND: &str = "0.0.0.0";

/// Handler invoked on a separate thread for every accepted connection.
pub type ConnectionHandler = Arc<dyn Fn(TcpStream, SocketAddr) + Send + Sync>;

/// Bind `port`, exiting with the same friendly diagnostics as the Python mock
/// when the port is already taken.
pub fn bind_listener(port: u16, name: &str, bind: &str) -> TcpListener {
    let addr = format!("{bind}:{port}");
    let listener = match TcpListener::bind(&addr) {
        Ok(listener) => listener,
        Err(err) => {
            log::log(&format!("[init] !! cannot bind {name} port {port}: {err}"));
            log::log(&format!(
                "[init]    Something else is already using port {port} \
                 (another mock instance? a leftover test server?)."
            ));
            log::log("[init]    Find and kill it:");
            log::log("[init]      WSL/Linux : ss -lptn 'sport = :<port>'");
            log::log("[init]      Windows   : netstat -ano | findstr :<port>");
            std::process::exit(1);
        }
    };
    log::log(&format!("[init] {name} listening on {addr}"));
    listener
}

/// Accept connections forever, running `handler` on one thread each.
///
/// Returns only if the listener breaks; connection threads are detached, so
/// the process lives until Ctrl+C, exactly like the Python originals.
pub fn accept_loop(
    listener: TcpListener,
    name: &str,
    handler: ConnectionHandler,
) -> io::Result<()> {
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                stream.set_nodelay(true).ok();
                let addr = stream
                    .peer_addr()
                    .unwrap_or_else(|_| SocketAddr::from(([0, 0, 0, 0], 0)));
                let handler = Arc::clone(&handler);
                std::thread::spawn(move || handler(stream, addr));
            }
            Err(err) => {
                log::log(&format!("[{name}] accept failed: {err}"));
                return Err(err);
            }
        }
    }
    Ok(())
}
