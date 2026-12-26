//! WORLD server (port 10001, formerly ACCOUNT).
//!
//! Flow: server sends 1002; client answers 2009 carrying its username and the
//! patched session token in the credential password field. We validate the
//! token against the login-issued session, then send 3025 + 3009 to enter the
//! nickname/lobby screen. From there we serve real persistent characters
//! (list/create/delete) and periodically push the channel list.

use std::collections::HashMap;
use std::io;
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use clap::Parser;
use serde_json::{json, Value};

use crate::admin::{self, AdminHandler, set_verbose};
use crate::auth;
use crate::config::{AdminArgs, CommonArgs, StorageArgs, DEFAULT_SQLITE_PATH};
use crate::domain::{now_unix, CharacterRecord, SessionStage};
use crate::log;
use crate::net;
use crate::protocol::credentials;
use crate::protocol::payload::{self, Character};
use crate::protocol::{
    OP_CHALLENGE, OP_CHANNEL_LIST, OP_CHAR_CREATE, OP_CHAR_CREATE_RES, OP_CHAR_DELETE,
    OP_CHAR_DELETE_RES, OP_CHAR_LIST, OP_CHAR_LIST_REQ, OP_ENTER_LOBBY_RES, OP_KEY_EXCHANGE,
    OP_ROOM_ROW_TABLE,
};
use crate::random;
use crate::storage::{open_storage, Storage};
use crate::util::{addr_string, hex};

/// Port the client dials after the login redirect.
pub const DEFAULT_PORT: u16 = 10001;
/// Default admin port for the world service.
pub const DEFAULT_ADMIN_PORT: u16 = 11001;

// Opcode-3003/3004 failure reasons (client FUN_0041cf80 switch):
// 4/8 -> MSG_NICKNAME_NO_NICK, 6 -> MSG_NICKNAME_DUF_NICK, 7 -> MSG_NICKNAME_FULL_NICK.
const CHAR_FAIL_DATABASE: u8 = 1;
const CHAR_FAIL_NO_NICK: u8 = 4;
const CHAR_FAIL_DUP_NICK: u8 = 6;
const CHAR_FAIL_FULL_NICK: u8 = 7;
const CHAR_FAIL_NO_SUCH_NICK: u8 = 8;

fn is_duplicate_character_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("unique")
        || lower.contains("duplicate key")
        || lower.contains("already exists")
}
/// How often the channel list is re-pushed while a client is connected.
const CHANNEL_PUSH_INTERVAL: Duration = Duration::from_millis(1500);
/// Gap between the 3025 init and the 3009 entry signal.
const ENTER_DELAY: Duration = Duration::from_millis(100);

/// CLI for `world_server`.
#[derive(Parser, Debug)]
#[command(
    name = "world_server",
    about = "DAL world server (characters/channels)"
)]
pub struct Args {
    /// TCP port to listen on.
    #[arg(default_value_t = DEFAULT_PORT)]
    pub port: u16,

    #[command(flatten)]
    pub storage: StorageArgs,

    #[command(flatten)]
    pub common: CommonArgs,

    #[command(flatten)]
    pub admin: AdminArgs,
}

struct WorldState {
    storage: Arc<dyn Storage>,
    common: Arc<CommonArgs>,
    /// Active connections keyed by session token hash (prevents duplicate use).
    active_sessions: Mutex<HashMap<String, u64>>,
    /// Every open world TCP connection (raw stream clone) for admin shutdown/kick.
    connections: Mutex<HashMap<u64, Arc<Mutex<TcpStream>>>>,
    next_conn_id: AtomicU64,
}

struct Session {
    stream: TcpStream,
    state: Arc<WorldState>,
    account_id: i64,
    username: String,
    token_hash: String,
    entered: bool,
    push_stop: mpsc::Sender<()>,
    push_done: Option<mpsc::Receiver<()>>,
    pusher: Option<JoinHandle<()>>,
}

impl Session {
    fn send(&mut self, opcode: u16, body: &[u8]) -> io::Result<()> {
        net::write_packet(&mut self.stream, opcode, body)
    }

    fn spawn_channel_pusher(&mut self) {
        let stream = self
            .stream
            .try_clone()
            .expect("duplicate socket for channel pusher");
        let done = self.push_channel_pusher_done();
        let common = Arc::clone(&self.state.common);
        self.pusher = Some(std::thread::spawn(move || {
            log::set_thread_service("world");
            let mut stream = stream;
            let mut count = 0u32;
            loop {
                match done.recv_timeout(CHANNEL_PUSH_INTERVAL) {
                    Ok(()) => break,
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
                count += 1;
                let body = payload::channel_list(
                    &common.channels,
                    &common.channel_ips,
                    &common.channel_loads,
                    &common.channel_capacities,
                );
                log::log(&format!("[world] >> pushing channel list (1004) #{count}"));
                if let Err(err) = net::write_packet(&mut stream, OP_CHANNEL_LIST, &body) {
                    log::log(&format!("[world] !! channel push failed: {err}"));
                    break;
                }
            }
        }));
    }

    fn push_channel_pusher_done(&mut self) -> mpsc::Receiver<()> {
        self.push_done.take().expect("channel pusher started once")
    }

    fn shutdown(&mut self) {
        let _ = self.push_stop.send(());
        if let Some(pusher) = self.pusher.take() {
            let _ = pusher.join();
        }
    }
}

fn handle(stream: TcpStream, addr: SocketAddr, state: Arc<WorldState>) {
    log::set_thread_service("world");
    log::log(&format!(
        "[world] connection from {}  (port {DEFAULT_PORT})",
        addr_string(addr)
    ));
    let conn_id = state.next_conn_id.fetch_add(1, Ordering::Relaxed);
    let shared = match stream.try_clone() {
        Ok(clone) => Arc::new(Mutex::new(clone)),
        Err(err) => {
            log::log(&format!("[world] !! socket clone failed: {err}"));
            return;
        }
    };
    state
        .connections
        .lock()
        .unwrap()
        .insert(conn_id, Arc::clone(&shared));
    let (push_stop, push_done) = mpsc::channel();
    if let Err(err) = run_handshake(stream, addr, Arc::clone(&state), push_stop, push_done) {
        log::log(&format!("[world] connection error: {err}"));
    }
    state.connections.lock().unwrap().remove(&conn_id);
    log::log(&format!(
        "[world] connection from {} closed",
        addr_string(addr)
    ));
}

fn run_handshake(
    mut stream: TcpStream,
    _addr: SocketAddr,
    state: Arc<WorldState>,
    push_stop: mpsc::Sender<()>,
    push_done: mpsc::Receiver<()>,
) -> io::Result<()> {
    let challenge = random::challenge();
    log::log(&format!(
        "[world] generated challenge = {}",
        hex(&challenge)
    ));
    let mut payload = Vec::with_capacity(16);
    payload.extend_from_slice(&challenge);
    payload.extend_from_slice(&[0u8; 12]);
    net::write_packet(&mut stream, OP_CHALLENGE, &payload)?;

    let mut session: Option<Session> = None;
    let mut push_done = Some(push_done);
    let mut push_stop = Some(push_stop);

    while let Some(packet) = net::read_packet(&mut stream)? {
        log::log(&format!(
            "[world] <-- RECV opcode={} (0x{:X}) len={}",
            packet.opcode,
            packet.opcode,
            packet.payload.len()
        ));
        log::log_payload_if(packet.opcode, &packet.payload);

        match packet.opcode {
            OP_KEY_EXCHANGE if session.is_none() => {
                let Some(kex) = credentials::decode_key_exchange(&packet.payload) else {
                    log::log("[world] !! malformed 2009 packet");
                    return Ok(());
                };
                if kex.challenge != challenge {
                    log::log("[world] !! 2009 challenge mismatch");
                    return reject(&mut stream);
                }
                let Some(session_row) = validate_session(&state, &kex)? else {
                    log::log("[world] !! 2009 session validation failed");
                    return reject(&mut stream);
                };
                let token_hash = session_row.token_hash.clone();
                {
                    let mut active = state.active_sessions.lock().unwrap();
                    if active.contains_key(&token_hash) {
                        log::log("[world] !! duplicate world connection for session; rejecting");
                        return reject(&mut stream);
                    }
                    active.insert(token_hash.clone(), 1);
                }
                log::log(&format!(
                    "[world]     >> session OK user={:?} account_id={} (world authenticated)",
                    session_row.username, session_row.account_id
                ));
                net::write_packet(
                    &mut stream,
                    OP_ROOM_ROW_TABLE,
                    &payload::empty_room_row_table(),
                )?;
                std::thread::sleep(ENTER_DELAY);
                net::write_packet(&mut stream, OP_ENTER_LOBBY_RES, &[0x01, 0x00, 0x00, 0x00])?;

                let mut s = Session {
                    stream: stream.try_clone()?,
                    state: Arc::clone(&state),
                    account_id: session_row.account_id,
                    username: session_row.username,
                    token_hash,
                    entered: true,
                    push_stop: push_stop.take().unwrap(),
                    push_done: push_done.take(),
                    pusher: None,
                };
                s.spawn_channel_pusher();
                session = Some(s);
            }
            OP_CHAR_LIST_REQ => {
                let Some(s) = session.as_mut() else {
                    log::log("[world] !! character list before auth");
                    continue;
                };
                let characters = s
                    .state
                    .storage
                    .list_characters(s.account_id)
                    .unwrap_or_default();
                let wire: Vec<Character> =
                    characters.iter().map(CharacterRecord::to_wire).collect();
                log::log(&format!(
                    "[world] >> character-list request user={:?}: {} character(s) {:?}",
                    s.username,
                    wire.len(),
                    wire.iter().map(|c| c.name.as_str()).collect::<Vec<_>>()
                ));
                s.send(OP_CHAR_LIST, &payload::char_list(&wire))?;
            }
            OP_CHAR_CREATE => {
                let Some(s) = session.as_mut() else {
                    continue;
                };
                let name = payload::extract_character_name(&packet.payload);
                let char_result: Result<CharacterRecord, u8> =
                    if name.is_empty() || name.chars().count() > 28 {
                        Err(CHAR_FAIL_NO_NICK)
                    } else {
                    let existing = match s.state.storage.list_characters(s.account_id) {
                        Ok(list) => list,
                        Err(err) => {
                            log::log(&format!(
                                "[world] !! create-character list failed user={:?}: {err}",
                                s.username
                            ));
                            return send_char_failure(s, OP_CHAR_CREATE_RES, CHAR_FAIL_DATABASE, &name, "storage error");
                        }
                    };
                    if existing.len() >= 3 {
                        Err(CHAR_FAIL_FULL_NICK)
                    } else {
                        match s.state.storage.character_name_exists(&name) {
                            Ok(true) => Err(CHAR_FAIL_DUP_NICK),
                            Ok(false) => match s.state.storage.create_character(s.account_id, &name) {
                                Ok(character) => Ok(character),
                                Err(err) if is_duplicate_character_error(&err) => Err(CHAR_FAIL_DUP_NICK),
                                Err(err) => {
                                    log::log(&format!(
                                        "[world] !! create-character storage error user={:?} name={:?}: {err}",
                                        s.username, name
                                    ));
                                    Err(CHAR_FAIL_DATABASE)
                                }
                            },
                            Err(err) => {
                                log::log(&format!(
                                    "[world] !! create-character name lookup failed user={:?}: {err}",
                                    s.username
                                ));
                                Err(CHAR_FAIL_DATABASE)
                            }
                        }
                    }
                };
                match char_result {
                    Ok(character) => {
                        log::log(&format!(
                            "[world] >> create-character user={:?} name={:?} (id {})",
                            s.username, character.name, character.id
                        ));
                        s.send(OP_CHAR_CREATE_RES, &[0x01, 0x00, 0x00, 0x00])?;
                    }
                    Err(reason) => {
                        let why = match reason {
                            CHAR_FAIL_FULL_NICK => "character storage full (max 3)",
                            CHAR_FAIL_DUP_NICK => "nickname already taken",
                            CHAR_FAIL_NO_NICK => "invalid nickname",
                            _ => "storage error",
                        };
                        send_char_failure(s, OP_CHAR_CREATE_RES, reason, &name, why)?;
                    }
                }
            }
            OP_CHAR_DELETE => {
                let Some(s) = session.as_mut() else {
                    continue;
                };
                let name = payload::extract_character_name(&packet.payload);
                if name.is_empty() {
                    send_char_failure(s, OP_CHAR_DELETE_RES, CHAR_FAIL_NO_SUCH_NICK, &name, "empty nickname")?;
                } else {
                    match s.state.storage.delete_character(s.account_id, &name) {
                        Ok(true) => {
                            log::log(&format!(
                                "[world] >> delete-character user={:?} name={:?}",
                                s.username, name
                            ));
                            s.send(OP_CHAR_DELETE_RES, &[0x01, 0x00, 0x00, 0x00])?;
                        }
                        Ok(false) => {
                            send_char_failure(s, OP_CHAR_DELETE_RES, CHAR_FAIL_NO_SUCH_NICK, &name, "character not found")?;
                        }
                        Err(err) => {
                            log::log(&format!(
                                "[world] !! delete-character storage error user={:?} name={:?}: {err}",
                                s.username, name
                            ));
                            send_char_failure(s, OP_CHAR_DELETE_RES, CHAR_FAIL_DATABASE, &name, "storage error")?;
                        }
                    }
                }
            }
            OP_ENTER_LOBBY_RES => log::log("[world]     (opcode 3009 echoed back by client?)"),
            OP_CHALLENGE => log::log("[world]     (opcode 1002 echoed back by client?)"),
            other => {
                log::log(&format!("[world]     (unhandled opcode {other})"));
                if let Some(s) = session.as_mut() {
                    if other > 2000 && s.entered {
                        let body = payload::channel_list(
                            &s.state.common.channels,
                            &s.state.common.channel_ips,
                            &s.state.common.channel_loads,
                            &s.state.common.channel_capacities,
                        );
                        s.send(OP_CHANNEL_LIST, &body).ok();
                    }
                }
            }
        }
    }

    if let Some(mut s) = session {
        s.shutdown();
        state.active_sessions.lock().unwrap().remove(&s.token_hash);
    }
    log::log("[world] connection closed by client");
    Ok(())
}

fn reject(stream: &mut TcpStream) -> io::Result<()> {
    net::write_packet(stream, OP_ENTER_LOBBY_RES, &[0x00, 0x00, 0x00, 0x00])
}

fn validate_session(
    state: &WorldState,
    kex: &credentials::KeyExchange,
) -> io::Result<Option<crate::domain::Session>> {
    if !kex.token_present {
        log::log("[world] !! 2009 has no session token (unpatched client?)");
        return Ok(None);
    }
    let token_hash = auth::token_hash_hex(&kex.token);
    let Some(mut session) = state
        .storage
        .get_session(&token_hash)
        .map_err(io::Error::other)?
    else {
        log::log("[world] !! unknown session token");
        return Ok(None);
    };
    if session.expires_at <= now_unix() {
        log::log("[world] !! expired session token");
        return Ok(None);
    }
    if !auth::constant_time_eq(&session.username, &kex.user) {
        log::log(&format!(
            "[world] !! username mismatch: token={:?} 2009={:?}",
            session.username, kex.user
        ));
        return Ok(None);
    }
    if session.stage != SessionStage::Issued {
        log::log("[world] !! session token already used beyond issued stage");
        return Ok(None);
    }
    // Extend expiry now that the world server has authenticated the player.
    let expires = auth::session_expiry_active();
    state
        .storage
        .update_session_stage(&token_hash, SessionStage::WorldOk, expires)
        .map_err(io::Error::other)?;
    session.stage = SessionStage::WorldOk;
    session.expires_at = expires;
    Ok(Some(session))
}

fn send_char_failure(
    session: &mut Session,
    opcode: u16,
    reason: u8,
    name: &str,
    why: &str,
) -> io::Result<()> {
    log::log(&format!(
        "[world] >> character op failed user={:?} name={:?} reason={} ({why})",
        session.username, name, reason
    ));
    session.send(opcode, &[0x00, reason, 0x00, 0x00])
}

fn admin_handler(state: Arc<WorldState>) -> AdminHandler {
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
                    "[world] admin shutdown: closed {count} connection(s)"
                ));
                Ok(json!({"shutdown": true, "connections": count}))
            }
            "status" => Ok(json!({
                "service": "world",
                "backend": state.storage.backend_name(),
                "active_sessions": state.active_sessions.lock().unwrap().len(),
                "verbose": log::debug_protocol_enabled(),
            })),
            "set_verbose" | "verbose" => set_verbose(req, "world"),
            "list_users" => {
                let accounts = state.storage.list_accounts().map_err(|e| e.to_string())?;
                let mut users = Vec::new();
                for account in accounts {
                    let chars = state
                        .storage
                        .list_characters(account.id)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|c| {
                            json!({
                                "name": c.name,
                                "rank": c.rank,
                                "rank_point": c.rank_point,
                                "cra": c.cra,
                                "win": c.win,
                                "loss": c.loss,
                            })
                        })
                        .collect::<Vec<_>>();
                    users.push(json!({
                        "id": account.id,
                        "username": account.username,
                        "characters": chars,
                    }));
                }
                Ok(json!({"users": users}))
            }
            "list_characters" => {
                let username = req.get("username").and_then(Value::as_str).unwrap_or("");
                let Some(account) = state
                    .storage
                    .get_account_by_username(username)
                    .map_err(|e| e.to_string())?
                else {
                    return Err("account not found".into());
                };
                let chars = state
                    .storage
                    .list_characters(account.id)
                    .map_err(|e| e.to_string())?;
                Ok(json!({"username": username, "characters": chars}))
            }
            "set_cra" => {
                let username = req.get("username").and_then(Value::as_str).unwrap_or("");
                let cra = req
                    .get("amount")
                    .or_else(|| req.get("cra"))
                    .and_then(Value::as_u64)
                    .ok_or("amount (u64) is required")?;
                let character = req.get("character").and_then(Value::as_str);
                let Some(account) = state
                    .storage
                    .get_account_by_username(username)
                    .map_err(|e| e.to_string())?
                else {
                    return Err("account not found".into());
                };
                let updated = state
                    .storage
                    .set_cra(account.id, character, cra)
                    .map_err(|e| e.to_string())?;
                log::log(&format!(
                    "[world] admin set CRA user={username:?} character={character:?} -> {cra} ({updated} row(s))"
                ));
                Ok(json!({"updated": updated, "username": username, "cra": cra}))
            }
            "set_rank" => {
                let username = req.get("username").and_then(Value::as_str).unwrap_or("");
                let character = req
                    .get("character")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .ok_or("character is required")?;
                let rank_raw = req
                    .get("rank")
                    .and_then(Value::as_u64)
                    .ok_or("rank is required")?;
                if !(1..=u64::from(crate::domain::MAX_RANK)).contains(&rank_raw) {
                    return Err(format!("rank must be between 1 and {}", crate::domain::MAX_RANK));
                }
                let rank = rank_raw as u8;
                let rank_point = crate::domain::rank_start_point(rank);
                let Some(account) = state
                    .storage
                    .get_account_by_username(username)
                    .map_err(|e| e.to_string())?
                else {
                    return Err("account not found".into());
                };
                let updated = state
                    .storage
                    .set_rank(account.id, Some(character), rank)
                    .map_err(|e| e.to_string())?;
                log::log(&format!(
                    "[world] admin set rank user={username:?} character={character:?} -> rank {rank}, rank_point {rank_point} ({updated} row(s))"
                ));
                Ok(json!({
                    "updated": updated,
                    "username": username,
                    "character": character,
                    "rank": rank,
                    "rank_point": rank_point,
                }))
            }
            "create_character" => {
                let username = req.get("username").and_then(Value::as_str).unwrap_or("");
                let name = req.get("name").and_then(Value::as_str).unwrap_or("").trim();
                if name.is_empty() {
                    return Err("name is required".into());
                }
                let Some(account) = state
                    .storage
                    .get_account_by_username(username)
                    .map_err(|e| e.to_string())?
                else {
                    return Err("account not found".into());
                };
                let existing = state
                    .storage
                    .list_characters(account.id)
                    .map_err(|e| e.to_string())?;
                if existing.len() >= 3 {
                    return Err("character storage full (max 3)".into());
                }
                if state
                    .storage
                    .character_name_exists(name)
                    .map_err(|e| e.to_string())?
                {
                    return Err("character name already taken".into());
                }
                let character = state
                    .storage
                    .create_character(account.id, name)
                    .map_err(|e| e.to_string())?;
                Ok(json!({"character": character}))
            }
            "delete_character" => {
                let username = req.get("username").and_then(Value::as_str).unwrap_or("");
                let name = req.get("name").and_then(Value::as_str).unwrap_or("");
                let Some(account) = state
                    .storage
                    .get_account_by_username(username)
                    .map_err(|e| e.to_string())?
                else {
                    return Err("account not found".into());
                };
                let deleted = state
                    .storage
                    .delete_character(account.id, name)
                    .map_err(|e| e.to_string())?;
                Ok(json!({"deleted": deleted, "username": username, "name": name}))
            }
            other => Err(format!("unknown world admin command: {other}")),
        }
    })
}

/// Run the world server with an already-constructed storage backend.
pub fn run_with_storage(args: &Args, storage: Arc<dyn Storage>) -> io::Result<()> {
    log::set_debug_protocol(args.common.debug_protocol);
    log::log(&format!(
        "[world] starting on port {} (persist={}, backend={})",
        args.port,
        args.storage.persist,
        storage.backend_name()
    ));

    let state = Arc::new(WorldState {
        storage,
        common: Arc::new(args.common.clone()),
        active_sessions: Mutex::new(HashMap::new()),
        connections: Mutex::new(HashMap::new()),
        next_conn_id: AtomicU64::new(1),
    });
    admin::start(
        "world",
        &args.admin.admin_bind,
        args.admin.port_or(DEFAULT_ADMIN_PORT),
        args.admin.admin_token.clone(),
        admin_handler(Arc::clone(&state)),
    )?;

    let listener = net::bind_listener(args.port, "world", &args.common.bind);
    let handler: net::listener::ConnectionHandler =
        Arc::new(move |stream, addr| handle(stream, addr, Arc::clone(&state)));
    net::listener::accept_loop(listener, "world", handler)
}

/// Run the world server until the process is killed.
pub fn run(args: Args) -> io::Result<()> {
    let storage = open_storage(
        args.storage.persist,
        args.storage.db_url.as_deref(),
        DEFAULT_SQLITE_PATH,
    )
    .map_err(io::Error::other)?;
    run_with_storage(&args, storage)
}
