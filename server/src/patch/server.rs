//! The patch server itself: serves `FILELIST.DAT`, `PatchStop.txt` and any
//! other file the launcher asks for out of the game directory.

use std::fs;
use std::io;
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::Parser;
use serde_json::{json, Value};

use crate::admin::{self, AdminHandler};
use crate::log;
use crate::net;
use crate::patch::filelist::{self, VERIFY_FILES};
use crate::patch::http::{self, Request, Response};

/// Default port for the HTTP patch server. The client reads `PATCH_PORT`
/// from `DUEL.INI` (default 10002) after the client port patch.
pub const DEFAULT_PORT: u16 = 10002;

/// CLI for `patch_server`.
#[derive(Parser, Debug)]
#[command(name = "patch_server", about = "Mock DAL patch (HTTP) server")]
pub struct Args {
    /// TCP port to listen on (the client reads PATCH_PORT from DUEL.INI).
    #[arg(default_value_t = DEFAULT_PORT)]
    pub port: u16,

    /// Bind address for the HTTP listener (127.0.0.1 = local only).
    #[arg(long, env = "DAL_BIND", default_value = "0.0.0.0")]
    pub bind: String,

    /// Directory holding DUEL.INI / DALPatch.run / DAL.exe.
    #[arg(long, default_value = ".")]
    pub game_dir: PathBuf,

    /// Where to write the generated FILELIST.DAT debug copy.
    #[arg(long)]
    pub filelist: Option<PathBuf>,

    /// Joiner-facing DUEL.INI to serve and hash into FILELIST.DAT instead of
    /// game_dir/DUEL.INI (the host's local copy points at 127.0.0.1).
    #[arg(long)]
    pub duel_ini: Option<PathBuf>,

    /// Admin control port on 127.0.0.1 for log subscription/status.
    #[arg(long, env = "ADMIN_PORT", default_value_t = 11002)]
    pub admin_port: u16,

    /// Admin bind address (keep 127.0.0.1 unless you know what you are doing).
    #[arg(long, env = "ADMIN_BIND", default_value = "127.0.0.1")]
    pub admin_bind: String,

    /// Optional token required in admin requests.
    #[arg(long, env = "ADMIN_TOKEN")]
    pub admin_token: Option<String>,
}

/// Serve one request.
fn handle(
    request: &Request,
    peer: SocketAddr,
    game_dir: &Path,
    filelist: &Path,
    duel_ini: Option<&Path>,
) -> Response {
    let base = request.base_name();
    log::log(&format!(
        "[req] {} {} from {}  -> base='{base}'",
        request.method, request.target, peer
    ));

    if base == "PATCHSTOP.TXT" {
        // 404 means "patching may continue"; serve the file only if one exists.
        return match fs::read(game_dir.join("PatchStop.txt")) {
            Ok(body) => Response::ok("text/plain", body),
            Err(_) => Response::not_found("PatchStop.txt not present"),
        };
    }

    if base == "FILELIST.DAT" {
        return serve_filelist(game_dir, filelist, duel_ini);
    }

    if base == "DUEL.INI" {
        if let Some(path) = duel_ini {
            return match fs::read(path) {
                Ok(body) => {
                    log::log(&format!(
                        "[req] serving joiner DUEL.INI: {}",
                        path.display()
                    ));
                    Response::ok("text/plain", body)
                }
                Err(err) => {
                    log::log(&format!(
                        "[req] !! cannot read joiner DUEL.INI {}: {err}",
                        path.display()
                    ));
                    Response::not_found("DUEL.INI")
                }
            };
        }
    }

    // Fallback: serve a real local file so any follow-up download
    // ("DUEL.INI", "DALPatch.run", "DAL.exe", ...) yields valid bytes.
    match request.segments().last().and_then(|name| {
        let path = game_dir.join(name);
        fs::read(&path).ok().map(|body| (path, body))
    }) {
        Some((path, body)) => {
            log::log(&format!("[req] serving local fallback: {}", path.display()));
            Response::ok("application/octet-stream", body)
        }
        None => {
            log::log(&format!("[req] 404 {}", request.target));
            Response::not_found("Not Found PATCH")
        }
    }
}

/// Build `FILELIST.DAT` from the game directory on every request.
///
/// The launcher rewrites `DUEL.INI` on each run, so a cached manifest would
/// go stale immediately after an upgrade or configuration change. Re-hashing
/// the three verified files is cheap; the generated copy is still written to
/// `filelist` for debugging/inspection.
fn serve_filelist(game_dir: &Path, filelist: &Path, duel_ini: Option<&Path>) -> Response {
    match filelist::build_with_duel_ini(game_dir, duel_ini) {
        Ok(body) => {
            if let Err(err) = fs::write(filelist, &body) {
                log::log(&format!("[req] !! cannot write FILELIST.DAT: {err}"));
            }
            Response::ok("application/octet-stream", body)
        }
        Err(err) => {
            log::log(&format!("[req] !! cannot build FILELIST.DAT: {err}"));
            Response::not_found("FILELIST.DAT")
        }
    }
}

fn on_connection(
    stream: TcpStream,
    addr: SocketAddr,
    game_dir: &Path,
    filelist: &Path,
    duel_ini: Option<&Path>,
) {
    let mut stream = stream;
    match http::read_request(&mut stream) {
        Ok(Some(request)) => {
            // The launcher uses GET and HEAD interchangeably; both get the body.
            let response = handle(&request, addr, game_dir, filelist, duel_ini);
            if let Err(err) = http::write_response(&mut stream, &response) {
                log::log(&format!("[req] write failed: {err}"));
            }
        }
        Ok(None) => log::log("[req] empty request line"),
        Err(err) => log::log(&format!("[req] read failed: {err}")),
    }
    http::drain(&mut stream);
}

/// Write the generated FILELIST.DAT next to the binary and log the MD5s the
/// launcher will compare against, exactly like the Python mock's startup.
fn write_debug_filelist(args: &Args) -> io::Result<()> {
    let data = filelist::build_with_duel_ini(&args.game_dir, args.duel_ini.as_deref())?;
    let path = args
        .filelist
        .clone()
        .unwrap_or_else(|| PathBuf::from("FILELIST.DAT"));
    fs::write(&path, &data)?;
    log::log(&format!(
        "[init] wrote {} ({} bytes)",
        path.display(),
        data.len()
    ));
    for file_name in VERIFY_FILES {
        let path = match (file_name, args.duel_ini.as_deref()) {
            ("DUEL.INI", Some(override_path)) => override_path.to_path_buf(),
            _ => args.game_dir.join(file_name),
        };
        match filelist::md5_file(&path) {
            Ok(digest) => {
                let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
                log::log(&format!("[init] md5({file_name}) = {hex}"));
            }
            Err(_) => log::log(&format!("[warn] missing {}", path.display())),
        }
    }
    Ok(())
}

/// Run the patch server until the process is killed.
pub fn run(args: Args) -> io::Result<()> {
    write_debug_filelist(&args)?;
    let admin_port = args.port;
    let admin_bind = args.bind.clone();
    let handler: AdminHandler = Arc::new(move |req: &Value| -> Result<Value, String> {
        let cmd = req.get("cmd").and_then(Value::as_str).unwrap_or("");
        match cmd {
            "status" => Ok(json!({
                "service": "patch",
                "port": admin_port,
                "bind": admin_bind,
            })),
            "shutdown" | "kick_all" => Ok(json!({"shutdown": true})),
            _ => Err(format!("unknown patch admin command: {cmd}")),
        }
    });
    admin::start(
        "patch",
        &args.admin_bind,
        args.admin_port,
        args.admin_token.clone(),
        handler,
    )?;
    let listener = net::bind_listener(args.port, "PATCH", &args.bind);
    let game_dir = Arc::new(args.game_dir);
    let filelist = Arc::new(
        args.filelist
            .clone()
            .unwrap_or_else(|| PathBuf::from("FILELIST.DAT")),
    );
    let duel_ini = Arc::new(args.duel_ini);
    let handler: net::listener::ConnectionHandler = Arc::new(move |stream, addr| {
        on_connection(stream, addr, &game_dir, &filelist, duel_ini.as_deref());
    });
    net::listener::accept_loop(listener, "PATCH", handler)
}
