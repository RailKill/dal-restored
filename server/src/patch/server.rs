//! The patch server itself: serves `FILELIST.DAT`, `PatchStop.txt` and any
//! other file the launcher asks for out of the game directory.

use std::fs;
use std::io;
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::Parser;

use crate::log;
use crate::net;
use crate::patch::filelist::{self, VERIFY_FILES};
use crate::patch::http::{self, Request, Response};

/// Default port: `DALPatch.run` dials `PATCH_SERVER` on hardcoded port 80.
pub const DEFAULT_PORT: u16 = 80;

/// CLI for `patch_server`.
#[derive(Parser, Debug)]
#[command(name = "patch_server", about = "Mock DAL patch (HTTP) server")]
pub struct Args {
    /// TCP port to listen on (the launcher always connects to 80).
    #[arg(default_value_t = DEFAULT_PORT)]
    pub port: u16,

    /// Directory holding DUEL.INI / DALPatch.run / DAL.exe.
    #[arg(long, default_value = ".")]
    pub game_dir: PathBuf,

    /// Where to write the generated FILELIST.DAT debug copy.
    #[arg(long)]
    pub filelist: Option<PathBuf>,
}

/// Serve one request.
fn handle(request: &Request, game_dir: &Path, filelist: &Path) -> Response {
    let base = request.base_name();
    log::log(&format!(
        "[req] {} {}  -> base='{base}'",
        request.method, request.target
    ));

    if base == "PATCHSTOP.TXT" {
        // 404 means "patching may continue"; serve the file only if one exists.
        return match fs::read(game_dir.join("PatchStop.txt")) {
            Ok(body) => Response::ok("text/plain", body),
            Err(_) => Response::not_found("PatchStop.txt not present"),
        };
    }

    if base == "FILELIST.DAT" {
        return serve_filelist(game_dir, filelist);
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

/// Serve the cached `FILELIST.DAT`, building and writing it only when missing.
///
/// The manifest is generated once (at startup, or on first request after the
/// admin deletes it) so repeated launcher requests never re-hash the game
/// directory.
fn serve_filelist(game_dir: &Path, filelist: &Path) -> Response {
    if let Ok(body) = fs::read(filelist) {
        return Response::ok("application/octet-stream", body);
    }
    match filelist::build(game_dir) {
        Ok(body) => {
            if let Err(err) = fs::write(filelist, &body) {
                log::log(&format!("[req] !! cannot cache FILELIST.DAT: {err}"));
            }
            Response::ok("application/octet-stream", body)
        }
        Err(err) => {
            log::log(&format!("[req] !! cannot build FILELIST.DAT: {err}"));
            Response::not_found("FILELIST.DAT")
        }
    }
}

fn on_connection(stream: TcpStream, _addr: SocketAddr, game_dir: &Path, filelist: &Path) {
    let mut stream = stream;
    match http::read_request(&mut stream) {
        Ok(Some(request)) => {
            // The launcher uses GET and HEAD interchangeably; both get the body.
            let response = handle(&request, game_dir, filelist);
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
    let data = filelist::build(&args.game_dir)?;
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
        let path = args.game_dir.join(file_name);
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
    let listener = net::bind_listener(args.port, "PATCH");
    let game_dir = Arc::new(args.game_dir);
    let filelist = Arc::new(
        args.filelist
            .clone()
            .unwrap_or_else(|| PathBuf::from("FILELIST.DAT")),
    );
    let handler: net::listener::ConnectionHandler = Arc::new(move |stream, addr| {
        on_connection(stream, addr, &game_dir, &filelist);
    });
    net::listener::accept_loop(listener, "PATCH", handler)
}
