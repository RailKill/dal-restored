//! LOGIN server (port 10000).
//!
//! Flow: server sends 1002 challenge, client answers 2000 with obfuscated
//! username/password. In PERSIST mode the account is verified against its
//! Argon2id hash; PERSIST=0 accepts any credentials and creates an ephemeral
//! guest account + starter character. On success we issue a 128-bit session
//! token (stored hashed), send 3000 success and 1003 carrying the token in its
//! unused prefix plus the world server IP at +0x23.

use std::collections::HashMap;
use std::io;
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use clap::Parser;
use serde_json::{json, Value};

use crate::admin::{self, AdminHandler, set_verbose};
use crate::auth;
use crate::config::{AdminArgs, CommonArgs, StorageArgs, DEFAULT_SQLITE_PATH};
use crate::domain::now_unix;
use crate::log;
use crate::net;
use crate::protocol::credentials;
use crate::protocol::payload;
use crate::protocol::{
    OP_CHALLENGE, OP_CREDENTIALS, OP_ENTER_LOBBY_RES, OP_GAME_REDIRECT, OP_KEY_EXCHANGE,
    OP_LOGIN_RESULT,
};
use crate::random;
use crate::storage::{open_storage, Storage};
use crate::util::{addr_string, hex};

/// Port the client dials for `LOGIN_SERVER`.
pub const DEFAULT_PORT: u16 = 10000;
/// Default admin port for the login service.
pub const DEFAULT_ADMIN_PORT: u16 = 11000;

/// CLI for `login_server`.
#[derive(Parser, Debug)]
#[command(name = "login_server", about = "DAL login server")]
pub struct Args {
    /// TCP port to listen on.
    #[arg(default_value_t = DEFAULT_PORT)]
    pub port: u16,

    /// PERSIST mode (1/true default): verify accounts in the database.
    /// PERSIST=0 accepts any username/password (ephemeral guest mode).
    #[command(flatten)]
    pub storage: StorageArgs,

    #[command(flatten)]
    pub common: CommonArgs,

    #[command(flatten)]
    pub admin: AdminArgs,
}

fn challenge_payload(challenge: &[u8; 4]) -> Vec<u8> {
    let mut payload = Vec::with_capacity(16);
    payload.extend_from_slice(challenge);
    payload.extend_from_slice(&[0u8; 12]);
    payload
}

struct LoginState {
    storage: Arc<dyn Storage>,
    persist: bool,
    ip: String,
    connections: Mutex<HashMap<u64, Arc<Mutex<TcpStream>>>>,
    next_conn_id: AtomicU64,
}

fn handle(mut stream: TcpStream, addr: SocketAddr, state: Arc<LoginState>) {
    log::set_thread_service("login");
    log::log(&format!("[login] connection from {}", addr_string(addr)));
    let conn_id = state.next_conn_id.fetch_add(1, Ordering::Relaxed);
    let shared = match stream.try_clone() {
        Ok(clone) => Arc::new(Mutex::new(clone)),
        Err(err) => {
            log::log(&format!("[login] !! socket clone failed: {err}"));
            return;
        }
    };
    state
        .connections
        .lock()
        .unwrap()
        .insert(conn_id, Arc::clone(&shared));
    if let Err(err) = run_session(&mut stream, &state) {
        log::log(&format!("[login] connection error: {err}"));
    }
    state.connections.lock().unwrap().remove(&conn_id);
    log::log(&format!(
        "[login] connection from {} closed",
        addr_string(addr)
    ));
}

fn run_session(stream: &mut TcpStream, state: &LoginState) -> io::Result<()> {
    let challenge = random::challenge();
    log::log(&format!(
        "[login] generated challenge = {}",
        hex(&challenge)
    ));
    net::write_packet(stream, OP_CHALLENGE, &challenge_payload(&challenge))?;

    let mut sent_result = false;
    while let Some(packet) = net::read_packet(stream)? {
        log::log(&format!(
            "[login] <-- RECV opcode={} (0x{:X}) len={}",
            packet.opcode,
            packet.opcode,
            packet.payload.len()
        ));
        log::log_payload_if(packet.opcode, &packet.payload);

        if packet.opcode == OP_CREDENTIALS && !sent_result {
            sent_result = true;
            handle_credentials(stream, &packet.payload, &challenge, state)?;
        } else if packet.opcode == OP_KEY_EXCHANGE {
            log::log("[login]     (opcode 2009 seen on LOGIN conn)");
        } else if packet.opcode == OP_ENTER_LOBBY_RES {
            log::log("[login]     (opcode 3009 seen)");
        } else {
            log::log(&format!("[login]     (unhandled opcode {})", packet.opcode));
        }
    }
    log::log("[login] connection closed by client");
    Ok(())
}

fn guest_character_name(username: &str) -> String {
    let mut name: String = username.chars().take(28).collect();
    if name.is_empty() {
        name = "Guest".to_string();
    }
    name
}

fn handle_credentials(
    stream: &mut TcpStream,
    payload: &[u8],
    expected_challenge: &[u8; 4],
    state: &LoginState,
) -> io::Result<()> {
    let Some(decoded) = credentials::decode(payload) else {
        log::log("[login] !! opcode 2000 payload too short, cannot decode");
        return Ok(());
    };
    if decoded.challenge != *expected_challenge {
        log::log("[login] !! credentials challenge mismatch");
        return send_login_failure(stream);
    }
    let username = String::from_utf8_lossy(&decoded.user).to_string();
    let password = String::from_utf8_lossy(&decoded.pass).to_string();
    if username.is_empty() {
        log::log("[login] !! empty username");
        return send_login_failure(stream);
    }
    log::log(&format!(
        "[login] auth attempt user={username:?} (password redacted)"
    ));

    let account_result = authenticate(state, &username, &password);
    match account_result {
        Ok(account) => {
            // New login invalidates older sessions for this account.
            let _ = state.storage.revoke_sessions_for_account(account.id);
            let token = auth::generate_token();
            let token_hash = auth::token_hash_hex(&token);
            let expires_at = auth::session_expiry_login();
            state
                .storage
                .create_session(&token_hash, account.id, &account.username, expires_at)
                .map_err(io::Error::other)?;
            let _ = state.storage.purge_expired_sessions(now_unix());

            log::log(&format!(
                "[login]     >> auth OK user={:?} account_id={} (session issued)",
                account.username, account.id
            ));
            net::write_packet(
                stream,
                OP_LOGIN_RESULT,
                &[0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            )?;
            log::log(&format!(
                "[login]     sending opcode 1003 (world redirect -> {}:10001, token issued)",
                state.ip
            ));
            net::write_packet(
                stream,
                OP_GAME_REDIRECT,
                &payload::game_redirect_with_token(&state.ip, &token),
            )
        }
        Err(reason) => {
            log::log(&format!(
                "[login]     >> auth FAILED user={username:?}: {reason}"
            ));
            send_login_failure(stream)
        }
    }
}

fn send_login_failure(stream: &mut TcpStream) -> io::Result<()> {
    log::log("[login]     sending FAILURE (3000 payload[0]=0)");
    net::write_packet(
        stream,
        OP_LOGIN_RESULT,
        &[0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
    )
}

fn authenticate(
    state: &LoginState,
    username: &str,
    password: &str,
) -> Result<crate::domain::Account, String> {
    if state.persist {
        let Some(account) = state
            .storage
            .get_account_by_username(username)
            .map_err(|e| e.to_string())?
        else {
            return Err("unknown account".to_string());
        };
        if !auth::verify_password(&account.password_hash, password) {
            return Err("wrong password".to_string());
        }
        Ok(account)
    } else {
        if let Some(account) = state
            .storage
            .get_account_by_username(username)
            .map_err(|e| e.to_string())?
        {
            return Ok(account);
        }
        // PERSIST=0: create ephemeral guest account + starter character named
        // after the username (created once, deleting it stays deleted).
        let account = state
            .storage
            .create_account(username, "!guest")
            .map_err(|e| e.to_string())?;
        let char_name = guest_character_name(username);
        if let Err(err) = state.storage.create_character(account.id, &char_name) {
            log::log(&format!(
                "[login] !! could not create starter character {char_name:?}: {err}"
            ));
        } else {
            log::log(&format!(
                "[login]     guest account {:?} created with starter character {:?}",
                username, char_name
            ));
        }
        Ok(account)
    }
}

fn admin_handler(state: Arc<LoginState>) -> AdminHandler {
    Arc::new(move |req: &Value| {
        let cmd = req.get("cmd").and_then(Value::as_str).unwrap_or("");
        match cmd {
            "shutdown" | "kick_all" => {
                let streams: Vec<Arc<Mutex<TcpStream>>> = {
                    let mut connections = state.connections.lock().unwrap();
                    connections.drain().map(|(_, stream)| stream).collect()
                };
                let count = streams.len();
                for stream in &streams {
                    if let Ok(guard) = stream.try_lock() {
                        let _ = guard.shutdown(Shutdown::Both);
                    }
                }
                log::log(&format!(
                    "[login] admin shutdown: closed {count} connection(s)"
                ));
                Ok(json!({"shutdown": true, "connections": count}))
            }
            "status" => Ok(json!({
                "service": "login",
                "persist": state.persist,
                "backend": state.storage.backend_name(),
                "ip": state.ip,
                "verbose": log::debug_protocol_enabled(),
            })),
            "set_verbose" | "verbose" => set_verbose(req, "login"),
            "create_user" => {
                let username = req
                    .get("username")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let password = req.get("password").and_then(Value::as_str).unwrap_or("");
                if username.is_empty() || password.is_empty() {
                    return Err("username and password are required".into());
                }
                let hash = auth::hash_password(password)?;
                let account = state
                    .storage
                    .create_account(username, &hash)
                    .map_err(|e| e.to_string())?;
                log::log(&format!(
                    "[login] admin created account {:?} (id {})",
                    account.username, account.id
                ));
                Ok(json!({"id": account.id, "username": account.username}))
            }
            "delete_user" => {
                let username = req.get("username").and_then(Value::as_str).unwrap_or("");
                let removed = state
                    .storage
                    .delete_account(username)
                    .map_err(|e| e.to_string())?;
                Ok(json!({"deleted": removed, "username": username}))
            }
            "set_password" => {
                let username = req.get("username").and_then(Value::as_str).unwrap_or("");
                let password = req.get("password").and_then(Value::as_str).unwrap_or("");
                if password.is_empty() {
                    return Err("password is required".into());
                }
                let Some(account) = state
                    .storage
                    .get_account_by_username(username)
                    .map_err(|e| e.to_string())?
                else {
                    return Err("account not found".into());
                };
                let hash = auth::hash_password(password)?;
                state
                    .storage
                    .set_password_hash(account.id, &hash)
                    .map_err(|e| e.to_string())?;
                state
                    .storage
                    .revoke_sessions_for_account(account.id)
                    .map_err(|e| e.to_string())?;
                Ok(json!({"updated": true, "username": username}))
            }
            "list_users" => {
                let accounts = state.storage.list_accounts().map_err(|e| e.to_string())?;
                let list: Vec<Value> = accounts
                    .into_iter()
                    .map(
                        |a| json!({"id": a.id, "username": a.username, "created_at": a.created_at}),
                    )
                    .collect();
                Ok(json!({"users": list}))
            }
            other => Err(format!("unknown login admin command: {other}")),
        }
    })
}

/// Run the login server with an already-constructed storage backend.
pub fn run_with_storage(args: &Args, storage: Arc<dyn Storage>) -> io::Result<()> {
    log::set_debug_protocol(args.common.debug_protocol);
    log::log(&format!(
        "[login] starting on port {} (persist={}, backend={})",
        args.port,
        args.storage.persist,
        storage.backend_name()
    ));

    let state = Arc::new(LoginState {
        storage,
        persist: args.storage.persist,
        ip: args.common.ip.clone(),
        connections: Mutex::new(HashMap::new()),
        next_conn_id: AtomicU64::new(1),
    });
    admin::start(
        "login",
        &args.admin.admin_bind,
        args.admin.port_or(DEFAULT_ADMIN_PORT),
        args.admin.admin_token.clone(),
        admin_handler(Arc::clone(&state)),
    )?;

    let listener = net::bind_listener(args.port, "login", &args.common.bind);
    let handler: net::listener::ConnectionHandler =
        Arc::new(move |stream, addr| handle(stream, addr, Arc::clone(&state)));
    net::listener::accept_loop(listener, "login", handler)
}

/// Run the login server until the process is killed.
pub fn run(args: Args) -> io::Result<()> {
    let storage = open_storage(
        args.storage.persist,
        args.storage.db_url.as_deref(),
        DEFAULT_SQLITE_PATH,
    )
    .map_err(io::Error::other)?;
    run_with_storage(&args, storage)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenge_payload_is_sixteen_bytes_with_challenge_first() {
        let payload = challenge_payload(&[1, 2, 3, 4]);
        assert_eq!(payload.len(), 16);
        assert_eq!(&payload[..4], &[1, 2, 3, 4]);
        assert!(payload[4..].iter().all(|&b| b == 0));
    }

    #[test]
    fn guest_name_is_clamped() {
        assert_eq!(guest_character_name("alice"), "alice");
        assert!(guest_character_name(&"x".repeat(40)).len() <= 28);
    }
}
