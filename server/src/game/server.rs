//! GAME server (port 10003).
//!
//! Players authenticate with the session token issued by LOGIN (carried in
//! the patched 2009 key-exchange). Waiting rooms and members are real shared
//! state across connections; character profiles come from the storage layer.

use std::collections::{HashMap, HashSet};
use std::io;
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use clap::Parser;
use serde_json::{json, Value};

use crate::admin::{self, AdminHandler};
use crate::auth;
use crate::config::{AdminArgs, CommonArgs, StorageArgs, DEFAULT_SQLITE_PATH};
use crate::domain::{now_unix, CharacterRecord, SessionStage};
use crate::log;
use crate::net;
use crate::protocol::credentials;
use crate::protocol::payload::{self, Character};
use crate::protocol::{
    OP_CHALLENGE, OP_CHANGE_TEAM_REQ, OP_CHANGE_TEAM_RES, OP_CHAT_USER_LIST_REFRESH_REQ,
    OP_CHAT_USER_LIST_RES, OP_CLOSE_SLOT_REQ, OP_CLOSE_SLOT_RES, OP_ENTER_LOBBY_RES,
    OP_GAME_ENTER_ACK, OP_GAME_EXIT_REQ, OP_GAME_EXIT_RES, OP_GAME_REDIRECT, OP_GAME_START_REQ,
    OP_GAME_START_RES, OP_GENERAL_CHAT, OP_GUILD_UPDATE, OP_HERO_CANCEL_REQ, OP_HERO_CANCEL_RES,
    OP_HERO_SELECT_REQ, OP_HERO_SELECT_RES, OP_HERO_STATE, OP_KEY_EXCHANGE, OP_LOADING_COMPLETE,
    OP_LOAD_GAME, OP_LOBBY_EXIT_REQ, OP_LOBBY_EXIT_RES, OP_LOBBY_JOIN_REQ, OP_LOCAL_SLOT_LATCH,
    OP_MAP_SELECT_REQ, OP_MAP_SELECT_RES, OP_MODIFY_ROOM_REQ, OP_MODIFY_ROOM_RES, OP_PLAYER_INFO,
    OP_QUICK_JOIN_REQ, OP_QUICK_JOIN_RES, OP_READY_REQ, OP_RESULT_DATA, OP_RESULT_GO,
    OP_RESULT_REQ, OP_RESULT_SUBMIT, OP_ROOM_CONTENT_REQ, OP_ROOM_CREATE_REQ, OP_ROOM_CREATE_RES,
    OP_ROOM_JOIN_REQ, OP_ROOM_JOIN_RES, OP_ROOM_LIST_REQ, OP_ROOM_MEMBER_LIST, OP_ROOM_ROSTER,
    OP_ROOM_ROW_TABLE, OP_SLOT_STATE, OP_STAGE_SYNC, OP_TEAM_CHAT, OP_TIME_LIMIT_REQ,
    OP_TIME_LIMIT_RES, OP_TUTORIAL_CANCEL, OP_TUTORIAL_REQ, OP_WAITING_ROOM_LIST,
};
use crate::random;
use crate::storage::{open_storage, Storage};
use crate::util::{addr_string, hex};

/// Port the channel "Join" button dials (0x2713).
pub const DEFAULT_PORT: u16 = 10003;
/// Default admin port for the game service.
pub const DEFAULT_ADMIN_PORT: u16 = 11003;
/// Gap between the 3005 player-info block and the following reply.
const ROOM_UPDATE_DELAY: Duration = Duration::from_millis(100);
/// Gap between the 3025 init and the 3009 entry signal.
const ENTER_DELAY: Duration = Duration::from_millis(100);

const WAITING_ROOM_PAGES: u16 = 99;
const WAITING_ROOM_ROWS_PER_PAGE: u16 = 10;
const MAX_WAITING_ROOMS: usize = (WAITING_ROOM_PAGES * WAITING_ROOM_ROWS_PER_PAGE) as usize;

/// CLI for `game_server`.
#[derive(Parser, Debug)]
#[command(name = "game_server", about = "DAL game server (rooms/lobby)")]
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

#[derive(Clone)]
struct MemberInfo {
    client_id: u64,
    character: CharacterRecord,
}

#[derive(Clone)]
struct Room {
    info: payload::RoomInfo,
    host_client: Option<u64>,
    slots: [Option<MemberInfo>; payload::ROSTER_SLOTS],
    teams: [u8; payload::ROSTER_SLOTS],
    ready: [u8; payload::ROSTER_SLOTS],
    closed: [bool; payload::ROSTER_SLOTS],
    hero_hashes: [u32; 12],
    /// 1 = waiting, 2 = playing
    status: u16,
}

fn default_slot_team(index: usize, room: &payload::RoomInfo) -> u8 {
    if room.mode == 1 {
        room.camp & 1
    } else {
        let max_players = (room.max_players as usize).clamp(1, payload::ROSTER_SLOTS);
        if index < (max_players / 2).max(1) {
            0
        } else {
            1
        }
    }
}

impl Room {
    fn new(info: payload::RoomInfo) -> Self {
        let mut teams = [0u8; payload::ROSTER_SLOTS];
        for (index, team) in teams.iter_mut().enumerate() {
            *team = default_slot_team(index, &info);
        }
        Self {
            info,
            host_client: None,
            slots: std::array::from_fn(|_| None),
            teams,
            ready: [0u8; payload::ROSTER_SLOTS],
            closed: [false; payload::ROSTER_SLOTS],
            hero_hashes: [0u32; 12],
            status: 1,
        }
    }

    fn max_players(&self) -> usize {
        (self.info.max_players as usize).clamp(1, payload::ROSTER_SLOTS)
    }

    fn member_count(&self) -> usize {
        self.slots.iter().filter(|s| s.is_some()).count()
    }

    fn slot_of(&self, client_id: u64) -> Option<usize> {
        self.slots
            .iter()
            .position(|slot| slot.as_ref().map(|m| m.client_id) == Some(client_id))
    }

    fn occupied_slots(&self) -> Vec<usize> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.as_ref().map(|_| i))
            .collect()
    }

    fn member_client_ids(&self) -> Vec<u64> {
        self.slots
            .iter()
            .filter_map(|s| s.as_ref().map(|m| m.client_id))
            .collect()
    }

    fn refresh_host(&mut self) {
        if let Some(host) = self.host_client {
            if let Some(slot) = self.slot_of(host) {
                self.info.host_slot = slot as u8;
                return;
            }
        }
        let next = self
            .slots
            .iter()
            .find_map(|s| s.as_ref().map(|m| m.client_id));
        self.host_client = next;
        self.info.host_slot = next
            .and_then(|id| self.slot_of(id))
            .map(|s| s as u8)
            .unwrap_or(0);
    }

    fn add_member(&mut self, member: MemberInfo) -> Option<usize> {
        let max = self.max_players();
        // Prefer a free slot on the team with fewer players.
        let mut candidates: Vec<usize> = (0..max)
            .filter(|&i| self.slots[i].is_none() && !self.closed[i])
            .collect();
        candidates.sort_by_key(|&slot| {
            let team = default_slot_team(slot, &self.info);
            let count = (0..max)
                .filter(|&i| self.slots[i].is_some() && self.teams[i] == team)
                .count();
            (count, slot)
        });
        let slot = *candidates.first()?;
        let team = default_slot_team(slot, &self.info);
        self.teams[slot] = team;
        self.ready[slot] = if self.host_client.is_none() { 1 } else { 0 };
        let client_id = member.client_id;
        self.slots[slot] = Some(member);
        if self.host_client.is_none() {
            self.host_client = Some(client_id);
        }
        self.refresh_host();
        Some(slot)
    }

    fn remove_member(&mut self, client_id: u64) -> bool {
        let Some(slot) = self.slot_of(client_id) else {
            return false;
        };
        self.slots[slot] = None;
        self.ready[slot] = 0;
        self.teams[slot] = default_slot_team(slot, &self.info);
        self.refresh_host();
        true
    }

    fn sync_teams(&mut self) {
        for i in 0..payload::ROSTER_SLOTS {
            if self.slots[i].is_none() && !self.closed[i] {
                self.teams[i] = default_slot_team(i, &self.info);
            }
        }
        self.refresh_host();
    }

    fn waiting_row(&self) -> payload::WaitingRoomRow {
        payload::WaitingRoomRow {
            status: self.status,
            name: self.info.name.clone(),
            players: self.member_count() as u16,
            players_max: self.info.max_players as u16,
            rank_min: self.info.rank_lock_from as u32,
            rank_max: self.info.rank_lock_to as u32,
            has_password: !self.info.password.is_empty(),
            mode: self.info.mode,
            is_random_team: self.info.is_random_team,
        }
    }

    fn build_payloads(&self) -> (Vec<u8>, Vec<u8>) {
        let players: Vec<Character> = (0..payload::ROSTER_SLOTS)
            .map(|slot| {
                self.slots[slot]
                    .as_ref()
                    .map(|m| m.character.to_wire())
                    .unwrap_or_else(|| Character::new(""))
            })
            .collect();
        let mut roster = payload::roster_block(&players, true, &self.info);
        let mut state = vec![0u8; payload::ROSTER_SLOTS * 5];
        let max = self.max_players();
        for index in 0..payload::ROSTER_SLOTS {
            let occ = self.slots[index].is_some();
            let entry = if occ {
                [2u8, self.teams[index], self.ready[index], 0, 0]
            } else if index >= max || self.closed[index] {
                [1u8, 0, 0, 0, 0]
            } else {
                [0u8; 5]
            };
            let state_off = index * 5;
            let roster_state_off = 0x3D + state_off;
            let record_off = 0x79 + index * 0x47;
            state[state_off..state_off + 5].copy_from_slice(&entry);
            roster[roster_state_off..roster_state_off + 5].copy_from_slice(&entry);
            if !occ {
                roster[record_off..record_off + 0x47].fill(0);
            }
        }
        (roster, state)
    }
}

struct WaitingRoomStore {
    rooms: Vec<Option<Room>>,
}

impl WaitingRoomStore {
    fn new() -> Self {
        Self {
            rooms: vec![None; MAX_WAITING_ROOMS],
        }
    }

    fn insert(&mut self, mut room: Room) -> Option<u16> {
        let index = self.rooms.iter().position(Option::is_none)?;
        // 1007 header +0x00 is zero-based: the client renders room_number + 1
        // (0x469925). 3006/3007 also return this zero-based room_index.
        room.info.number = index as u32;
        self.rooms[index] = Some(room);
        Some(index as u16)
    }

    fn remove(&mut self, index: u16) {
        if let Some(slot) = self.rooms.get_mut(index as usize) {
            *slot = None;
        }
    }

    fn get(&self, index: u16) -> Option<&Room> {
        self.rooms.get(index as usize).and_then(|r| r.as_ref())
    }

    fn get_mut(&mut self, index: u16) -> Option<&mut Room> {
        self.rooms.get_mut(index as usize).and_then(|r| r.as_mut())
    }

    fn page(&self, page: u16) -> Vec<Option<payload::WaitingRoomRow>> {
        let start = page as usize * WAITING_ROOM_ROWS_PER_PAGE as usize;
        (0..WAITING_ROOM_ROWS_PER_PAGE as usize)
            .map(|slot| {
                self.rooms
                    .get(start + slot)
                    .and_then(|r| r.as_ref())
                    .map(Room::waiting_row)
            })
            .collect()
    }

    fn waiting_rooms(&self) -> Vec<(u16, payload::WaitingRoomRow)> {
        self.rooms
            .iter()
            .enumerate()
            .filter_map(|(index, room)| {
                room.as_ref()
                    .filter(|r| listed_on_wr_tab(&r.waiting_row()))
                    .map(|r| (index as u16, r.waiting_row()))
            })
            .collect()
    }

    fn all_waiting(&self) -> Vec<(u16, payload::WaitingRoomRow)> {
        self.rooms
            .iter()
            .enumerate()
            .filter_map(|(index, room)| room.as_ref().map(|r| (index as u16, r.waiting_row())))
            .collect()
    }

    fn room_rows(&self) -> Vec<payload::FriendRow> {
        self.all_waiting()
            .into_iter()
            .filter(|(_, row)| row.status == 1)
            .map(|(_, row)| payload::FriendRow {
                name: row.name,
                is_online: 1,
                players: u32::from(row.players),
            })
            .collect()
    }
}

fn listed_on_wr_tab(row: &payload::WaitingRoomRow) -> bool {
    row.status == 1 && row.players > 0 && row.players < row.players_max
}

/// Default map id for a room mode (client map groups):
/// 0 (Siege PVP) uses `fallback` if 1..=4, 1 (PVM) uses 5, 2 (Tutorial) 1000.
fn default_map_for_mode(mode: u8, fallback: u16) -> u16 {
    match mode {
        1 => 5,
        2 => 1000,
        _ => {
            if fallback <= 4 {
                fallback // 0 = Random Map by default; --map-id can force 1..4
            } else {
                0
            }
        }
    }
}

/// Concrete map for a Random Map (id 0) selection at game start. PVP maps
/// 1/2 share the same 12-player/camp-2 rules; PVM defaults to map 5 to keep
/// the already-advertised camp/team bytes consistent; tutorial is 1000.
fn resolve_random_map(mode: u8) -> u16 {
    match mode {
        1 => 5,
        2 => 1000,
        _ => {
            if random::bytes(1)[0] & 1 == 0 {
                1
            } else {
                2
            }
        }
    }
}

/// Per-map `(max_players, camp)`.
fn map_rules(map_id: u16) -> (u8, u8) {
    match map_id {
        1 | 2 => (12, 2),
        5 => (12, 0),
        6 => (12, 1),
        7 => (6, 1),
        1000 => (1, 0),
        _ => (12, 2),
    }
}

fn apply_map_rules(room: &mut payload::RoomInfo, map_id: u16) {
    let (max_players, camp) = if map_id == 0 {
        match room.mode {
            1 => (12, 0),
            2 => (1, 0),
            _ => (12, 2),
        }
    } else {
        map_rules(map_id)
    };
    room.max_players = max_players;
    room.camp = camp;
}

struct ClientEntry {
    stream: Arc<Mutex<TcpStream>>,
    username: String,
    character_name: String,
}

struct ServerState {
    storage: Arc<dyn Storage>,
    common: Arc<CommonArgs>,
    rooms: Mutex<WaitingRoomStore>,
    clients: Mutex<HashMap<u64, ClientEntry>>,
    active_sessions: Mutex<HashSet<String>>,
    next_client_id: AtomicU64,
    debug_protocol: bool,
}

fn send_shared(stream: &Arc<Mutex<TcpStream>>, opcode: u16, body: &[u8]) -> io::Result<()> {
    let mut guard = stream.lock().unwrap_or_else(|e| e.into_inner());
    net::write_packet(&mut guard, opcode, body)
}

fn client_stream(state: &ServerState, client_id: u64) -> Option<Arc<Mutex<TcpStream>>> {
    state
        .clients
        .lock()
        .unwrap()
        .get(&client_id)
        .map(|c| Arc::clone(&c.stream))
}

fn connected_character_names(state: &ServerState) -> Vec<String> {
    state
        .clients
        .lock()
        .unwrap()
        .values()
        .filter(|c| !c.character_name.is_empty())
        .map(|c| c.character_name.clone())
        .collect()
}

fn broadcast_room(state: &ServerState, room_index: u16, exclude: Option<u64>) {
    let Some((roster, state_payload, members, map_id)) = ({
        let rooms = state.rooms.lock().unwrap();
        rooms.get(room_index).map(|room| {
            let (roster, state) = room.build_payloads();
            (roster, state, room.member_client_ids(), room.info.map_id)
        })
    }) else {
        return;
    };
    for client_id in members {
        if Some(client_id) == exclude {
            continue;
        }
        let Some(stream) = client_stream(state, client_id) else {
            continue;
        };
        // The client rebuilds its map dropdown on every 1007 (mode-change
        // reload patch) and only re-selects the current map when the 3011
        // pending-refresh flag / map_id was set first. Send 3011 before each
        // refreshed 1007 so Change Team / Ready / time-limit refreshes keep
        // the selected map instead of resetting the dropdown to Random Map.
        let _ = send_shared(&stream, OP_MAP_SELECT_RES, &payload::map_ack(map_id));
        let _ = send_shared(&stream, OP_ROOM_ROSTER, &roster);
        let _ = send_shared(&stream, OP_SLOT_STATE, &state_payload);
    }
}

fn broadcast_to_room(
    state: &ServerState,
    room_index: u16,
    opcode: u16,
    body: &[u8],
    exclude: Option<u64>,
) {
    let members: Vec<u64> = {
        let rooms = state.rooms.lock().unwrap();
        rooms
            .get(room_index)
            .map(Room::member_client_ids)
            .unwrap_or_default()
    };
    for client_id in members {
        if Some(client_id) == exclude {
            continue;
        }
        if let Some(stream) = client_stream(state, client_id) {
            let _ = send_shared(&stream, opcode, body);
        }
    }
}

fn broadcast_all(state: &ServerState, opcode: u16, body: &[u8]) {
    let streams: Vec<Arc<Mutex<TcpStream>>> = state
        .clients
        .lock()
        .unwrap()
        .values()
        .map(|c| Arc::clone(&c.stream))
        .collect();
    for stream in streams {
        let _ = send_shared(&stream, opcode, body);
    }
}

fn leave_room(state: &ServerState, client_id: u64, room_index: u16) {
    let remove_room = {
        let mut rooms = state.rooms.lock().unwrap();
        if let Some(room) = rooms.get_mut(room_index) {
            room.remove_member(client_id);
            if room.member_count() == 0 {
                rooms.remove(room_index);
                true
            } else {
                room.status = 1;
                false
            }
        } else {
            false
        }
    };
    if !remove_room {
        broadcast_room(state, room_index, None);
    } else {
        log::log(&format!(
            "[game] >> room {room_index} removed: last player left"
        ));
    }
}

fn handle(stream: TcpStream, addr: SocketAddr, state: Arc<ServerState>) {
    log::set_thread_service("game");
    let client_id = state.next_client_id.fetch_add(1, Ordering::Relaxed);
    log::log(&format!(
        "[game] connection from {}  (port {DEFAULT_PORT}, client {client_id})",
        addr_string(addr)
    ));

    let write_stream = match stream.try_clone() {
        Ok(s) => Arc::new(Mutex::new(s)),
        Err(err) => {
            log::log(&format!("[game] !! clone failed: {err}"));
            return;
        }
    };

    if let Err(err) = run_session(stream, &state, client_id, &write_stream) {
        log::log(&format!("[game] connection error: {err}"));
    }

    // Clean up room membership and client registry.
    let room_index = {
        let rooms = state.rooms.lock().unwrap();
        rooms
            .rooms
            .iter()
            .enumerate()
            .find(|(_, room)| room.as_ref().and_then(|r| r.slot_of(client_id)).is_some())
            .map(|(i, _)| i as u16)
    };
    if let Some(index) = room_index {
        leave_room(&state, client_id, index);
    }
    state.clients.lock().unwrap().remove(&client_id);
    log::log(&format!(
        "[game] connection from {} closed",
        addr_string(addr)
    ));
}

struct GameSession {
    state: Arc<ServerState>,
    write_stream: Arc<Mutex<TcpStream>>,
    client_id: u64,
    account_id: i64,
    username: String,
    token: [u8; 16],
    character: Option<CharacterRecord>,
    room_index: Option<u16>,
    hero_hashes: [u32; 12],
    entered: bool,
    entry_pair_sent: bool,
    gameplay_ready_sent: bool,
    gameplay_confirm_sent: bool,
    debug_protocol: bool,
}

impl GameSession {
    fn send(&mut self, opcode: u16, body: &[u8]) -> io::Result<()> {
        send_shared(&self.write_stream, opcode, body)
    }

    fn selected_character(&self) -> CharacterRecord {
        if let Some(c) = &self.character {
            return c.clone();
        }
        guest_character(&self.state.common, &self.username)
    }

    fn local_slot(&self) -> usize {
        let Some(index) = self.room_index else {
            return 0;
        };
        let rooms = self.state.rooms.lock().unwrap();
        rooms
            .get(index)
            .and_then(|r| r.slot_of(self.client_id))
            .unwrap_or(0)
    }

    fn current_room_occupied(&self) -> Vec<usize> {
        let Some(index) = self.room_index else {
            return vec![];
        };
        let rooms = self.state.rooms.lock().unwrap();
        rooms
            .get(index)
            .map(Room::occupied_slots)
            .unwrap_or_default()
    }

    fn leave_current_room(&mut self) {
        if let Some(index) = self.room_index.take() {
            leave_room(&self.state, self.client_id, index);
        }
    }

    fn reset_game_latches(&mut self) {
        self.entered = false;
        self.entry_pair_sent = false;
        self.gameplay_ready_sent = false;
        self.gameplay_confirm_sent = false;
        self.hero_hashes = [0u32; 12];
    }
}

fn guest_character(common: &CommonArgs, username: &str) -> CharacterRecord {
    let name = if username.is_empty() {
        common.character.clone()
    } else {
        username.chars().take(28).collect()
    };
    CharacterRecord {
        id: 0,
        account_id: 0,
        name,
        rank: 1,
        rank_point: 0,
        win: 0,
        loss: 0,
        dishonor_time: 0,
        dishonor_point: 0,
        cra: crate::domain::DEFAULT_CRA,
        cash: 0,
        guild_name: String::new(),
        created_at: now_unix(),
    }
}

fn run_session(
    mut stream: TcpStream,
    state: &Arc<ServerState>,
    client_id: u64,
    write_stream: &Arc<Mutex<TcpStream>>,
) -> io::Result<()> {
    let challenge = random::challenge();
    log::log(&format!("[game] generated challenge = {}", hex(&challenge)));
    let mut challenge_payload = Vec::with_capacity(16);
    challenge_payload.extend_from_slice(&challenge);
    challenge_payload.extend_from_slice(&[0u8; 12]);
    send_shared(write_stream, OP_CHALLENGE, &challenge_payload)?;

    // Authentication must arrive before any lobby opcode.
    let mut token_hash;
    let mut token;
    let mut account_id;
    let mut username;
    {
        let mut authed = false;
        token_hash = String::new();
        token = [0u8; 16];
        account_id = 0i64;
        username = String::new();
        while !authed {
            let Some(packet) = net::read_packet(&mut stream)? else {
                return Ok(());
            };
            log::log(&format!(
                "[game] <-- RECV opcode={} (0x{:X}) len={}",
                packet.opcode,
                packet.opcode,
                packet.payload.len()
            ));
            log::log_hexdump_if(state.debug_protocol, &packet.payload);
            if packet.opcode != OP_KEY_EXCHANGE {
                log::log("[game] !! opcode before authentication; ignoring");
                continue;
            }
            let Some(kex) = credentials::decode_key_exchange(&packet.payload) else {
                log::log("[game] !! malformed 2009");
                send_shared(write_stream, OP_ENTER_LOBBY_RES, &[0, 0, 0, 0])?;
                return Ok(());
            };
            if kex.challenge != challenge {
                log::log("[game] !! 2009 challenge mismatch");
                send_shared(write_stream, OP_ENTER_LOBBY_RES, &[0, 0, 0, 0])?;
                return Ok(());
            }
            if !kex.token_present {
                log::log("[game] !! 2009 has no session token (unpatched client?)");
                send_shared(write_stream, OP_ENTER_LOBBY_RES, &[0, 0, 0, 0])?;
                return Ok(());
            }
            let hash = auth::token_hash_hex(&kex.token);
            let Some(mut session) = state.storage.get_session(&hash).map_err(io::Error::other)?
            else {
                log::log("[game] !! unknown session token");
                send_shared(write_stream, OP_ENTER_LOBBY_RES, &[0, 0, 0, 0])?;
                return Ok(());
            };
            if session.expires_at <= now_unix() || session.stage == SessionStage::Issued {
                log::log("[game] !! expired/not-world-authenticated session");
                send_shared(write_stream, OP_ENTER_LOBBY_RES, &[0, 0, 0, 0])?;
                return Ok(());
            }
            if !auth::constant_time_eq(&session.username, &kex.user) {
                log::log("[game] !! 2009 username does not match session");
                send_shared(write_stream, OP_ENTER_LOBBY_RES, &[0, 0, 0, 0])?;
                return Ok(());
            }
            {
                let mut active = state.active_sessions.lock().unwrap();
                if !active.insert(hash.clone()) {
                    log::log("[game] !! duplicate game connection for session");
                    send_shared(write_stream, OP_ENTER_LOBBY_RES, &[0, 0, 0, 0])?;
                    return Ok(());
                }
            }
            let expires = auth::session_expiry_active();
            state
                .storage
                .update_session_stage(&hash, SessionStage::GameOk, expires)
                .map_err(io::Error::other)?;
            session.stage = SessionStage::GameOk;
            token_hash = hash;
            token = kex.token;
            account_id = session.account_id;
            username = session.username;
            authed = true;
            log::log(&format!(
                "[game]     >> session OK user={username:?} account_id={account_id}"
            ));
        }
    }

    state.clients.lock().unwrap().insert(
        client_id,
        ClientEntry {
            stream: Arc::clone(write_stream),
            username: username.clone(),
            character_name: String::new(),
        },
    );

    let mut session = GameSession {
        state: Arc::clone(state),
        write_stream: Arc::clone(write_stream),
        client_id,
        account_id,
        username,
        token,
        character: None,
        room_index: None,
        hero_hashes: [0u32; 12],
        entered: false,
        entry_pair_sent: false,
        gameplay_ready_sent: false,
        gameplay_confirm_sent: false,
        debug_protocol: state.debug_protocol,
    };

    let result = (|| -> io::Result<()> {
        send_shared(
            write_stream,
            OP_ROOM_ROW_TABLE,
            &payload::empty_room_row_table(),
        )?;
        std::thread::sleep(ENTER_DELAY);
        send_shared(write_stream, OP_ENTER_LOBBY_RES, &[0x01, 0x00, 0x00, 0x00])?;
        run_lobby(&mut stream, &mut session)
    })();

    session.leave_current_room();
    state.clients.lock().unwrap().remove(&client_id);
    state.active_sessions.lock().unwrap().remove(&token_hash);
    result
}

fn run_lobby(stream: &mut TcpStream, session: &mut GameSession) -> io::Result<()> {
    while let Some(packet) = net::read_packet(stream)? {
        log::log(&format!(
            "[game] <-- RECV opcode={} (0x{:X}) len={}",
            packet.opcode,
            packet.opcode,
            packet.payload.len()
        ));
        log::log_hexdump_if(session.debug_protocol, &packet.payload);

        match packet.opcode {
            OP_LOBBY_JOIN_REQ => {
                // 2005 carries account name at +0x00 and selected character
                // name at +0x33.
                let requested_name = payload::ansi_field(&packet.payload, 0x33, 28);
                let character = select_character(session, &requested_name);
                let wire = character.to_wire();
                session.character = Some(character.clone());
                if let Some(entry) = session
                    .state
                    .clients
                    .lock()
                    .unwrap()
                    .get_mut(&session.client_id)
                {
                    entry.character_name = character.name.clone();
                }
                log::log(&format!(
                    "[game] >> lobby join user={:?} character={:?}",
                    session.username, character.name
                ));
                send_shared(
                    &session.write_stream,
                    OP_PLAYER_INFO,
                    &payload::player_info(&wire.guild_name, &wire),
                )?;
                std::thread::sleep(ROOM_UPDATE_DELAY);
                let names = connected_character_names(&session.state);
                send_shared(
                    &session.write_stream,
                    OP_CHAT_USER_LIST_RES,
                    &payload::chat_user_list(1, &names),
                )?;
                let rows = session.state.rooms.lock().unwrap().room_rows();
                send_shared(
                    &session.write_stream,
                    OP_ROOM_ROW_TABLE,
                    &payload::room_row_table(&rows),
                )?;
                send_shared(
                    &session.write_stream,
                    OP_ROOM_MEMBER_LIST,
                    &payload::member_list(&names),
                )?;
            }
            OP_ROOM_CREATE_REQ => {
                session.reset_game_latches();
                let info = parse_room_create(&packet.payload, &session.state.common);
                if let Some(character) = session.character.clone() {
                    session.leave_current_room();
                    let room = Room::new(info);
                    let Some(room_index) = session.state.rooms.lock().unwrap().insert(room) else {
                        log::log("[game] !! waiting-room store full; rejecting create");
                        send_shared(&session.write_stream, OP_ROOM_CREATE_RES, &[0, 1, 0, 0])?;
                        continue;
                    };
                    {
                        let mut rooms = session.state.rooms.lock().unwrap();
                        if let Some(room) = rooms.get_mut(room_index) {
                            let member = MemberInfo {
                                client_id: session.client_id,
                                character: character.clone(),
                            };
                            room.add_member(member);
                        }
                    }
                    session.room_index = Some(room_index);
                    let (roster, state_payload, room_name, max_players) = {
                        let rooms = session.state.rooms.lock().unwrap();
                        let room = rooms.get(room_index).unwrap();
                        let (r, s) = room.build_payloads();
                        (r, s, room.info.name.clone(), room.info.max_players)
                    };
                    log::log(&format!(
                        "[game] >> room-create user={:?} name={room_name:?} room_index={room_index} max={max_players}",
                        session.username
                    ));
                    let res = [1u8, 0, (room_index & 0xff) as u8, (room_index >> 8) as u8];
                    session.send(OP_ROOM_CREATE_RES, &res)?;
                    session.send(OP_ROOM_ROSTER, &roster)?;
                    session.send(OP_SLOT_STATE, &state_payload)?;
                } else {
                    session.send(OP_ROOM_CREATE_RES, &[0, 1, 0, 0])?;
                }
            }
            OP_ROOM_JOIN_REQ => {
                session.reset_game_latches();
                let room_index = u16::from_le_bytes([
                    *packet.payload.first().unwrap_or(&0),
                    *packet.payload.get(1).unwrap_or(&0),
                ]);
                let Some(character) = session.character.clone() else {
                    session.send(OP_ROOM_JOIN_RES, &[0, 16, 0, 0])?;
                    continue;
                };
                session.leave_current_room();
                let join_result = {
                    let mut rooms = session.state.rooms.lock().unwrap();
                    match rooms.get_mut(room_index) {
                        Some(room) if room.status == 1 => {
                            let member = MemberInfo {
                                client_id: session.client_id,
                                character: character.clone(),
                            };
                            room.add_member(member)
                        }
                        _ => None,
                    }
                };
                if join_result.is_some() {
                    session.room_index = Some(room_index);
                    session.reset_game_latches();
                    let res = [1u8, 0, (room_index & 0xff) as u8, (room_index >> 8) as u8];
                    session.send(OP_ROOM_JOIN_RES, &res)?;
                    let guild = character.guild_name.clone();
                    let status = if guild.is_empty() {
                        0
                    } else {
                        payload::GUILD_STATUS_IN_GUILD
                    };
                    session.send(OP_GUILD_UPDATE, &payload::guild_update(&guild, status))?;
                    broadcast_room(&session.state, room_index, Some(session.client_id));
                    let (roster, state_payload) = {
                        let rooms = session.state.rooms.lock().unwrap();
                        rooms
                            .get(room_index)
                            .map(Room::build_payloads)
                            .unwrap_or_else(|| (Vec::new(), Vec::new()))
                    };
                    session.send(OP_ROOM_ROSTER, &roster)?;
                    session.send(OP_SLOT_STATE, &state_payload)?;
                    log::log(&format!(
                        "[game] >> room-join user={:?} character={:?} room_index={room_index}",
                        session.username, character.name
                    ));
                } else {
                    log::log(&format!(
                        "[game] >> room-join FAILED user={:?} room_index={room_index}",
                        session.username
                    ));
                    session.send(OP_ROOM_JOIN_RES, &[0, 16, 0, 0])?;
                }
            }
            OP_QUICK_JOIN_REQ => {
                session.reset_game_latches();
                let requested_mode = *packet.payload.get(14).unwrap_or(&0);
                let Some(character) = session.character.clone() else {
                    session.send(OP_QUICK_JOIN_RES, &[0, 17, 0, 0])?;
                    continue;
                };
                let chosen = {
                    let rooms = session.state.rooms.lock().unwrap();
                    let waiting = rooms.waiting_rooms();
                    let candidates: Vec<(u16, payload::WaitingRoomRow)> = waiting
                        .into_iter()
                        .filter(|(_, row)| row.mode == requested_mode && !row.has_password)
                        .collect();
                    if candidates.is_empty() {
                        None
                    } else {
                        let pick = random::bytes(1)[0] as usize % candidates.len();
                        Some(candidates[pick].0)
                    }
                };
                if let Some(room_index) = chosen {
                    session.leave_current_room();
                    let joined = {
                        let mut rooms = session.state.rooms.lock().unwrap();
                        match rooms.get_mut(room_index) {
                            Some(room) => room
                                .add_member(MemberInfo {
                                    client_id: session.client_id,
                                    character: character.clone(),
                                })
                                .is_some(),
                            None => false,
                        }
                    };
                    if joined {
                        session.room_index = Some(room_index);
                        let res = [1u8, 0, (room_index & 0xff) as u8, (room_index >> 8) as u8];
                        session.send(OP_QUICK_JOIN_RES, &res)?;
                        let guild = character.guild_name.clone();
                        let status = if guild.is_empty() {
                            0
                        } else {
                            payload::GUILD_STATUS_IN_GUILD
                        };
                        session.send(OP_GUILD_UPDATE, &payload::guild_update(&guild, status))?;
                        broadcast_room(&session.state, room_index, None);
                        log::log(&format!(
                            "[game] >> quick-join user={:?} -> room_index={room_index}",
                            session.username
                        ));
                    } else {
                        session.send(OP_QUICK_JOIN_RES, &[0, 17, 0, 0])?;
                    }
                } else {
                    session.send(OP_QUICK_JOIN_RES, &[0, 17, 0, 0])?;
                }
            }
            OP_CHANGE_TEAM_REQ => {
                let Some(room_index) = session.room_index else {
                    session.send(OP_CHANGE_TEAM_RES, &[0, 12])?;
                    continue;
                };
                let target = u16::from_le_bytes([
                    *packet.payload.first().unwrap_or(&0),
                    *packet.payload.get(1).unwrap_or(&0),
                ]) as u8;
                let result = {
                    let mut rooms = session.state.rooms.lock().unwrap();
                    match rooms.get_mut(room_index) {
                        Some(room) => match room.slot_of(session.client_id) {
                            None => [0u8, 12],
                            Some(old_slot) => {
                                if target > 1 {
                                    [0u8, 12]
                                } else if room.teams[old_slot] == target {
                                    [1u8, 0]
                                } else {
                                    let max = room.max_players();
                                    let free = (0..max).find(|&i| {
                                        room.slots[i].is_none()
                                            && !room.closed[i]
                                            && default_slot_team(i, &room.info) == target
                                    });
                                    if let Some(new_slot) = free {
                                        let member = room.slots[old_slot].take().unwrap();
                                        let was_ready = room.ready[old_slot];
                                        room.ready[old_slot] = 0;
                                        room.teams[old_slot] =
                                            default_slot_team(old_slot, &room.info);
                                        room.slots[new_slot] = Some(member);
                                        room.teams[new_slot] = target;
                                        room.ready[new_slot] = was_ready;
                                        room.refresh_host();
                                        [1u8, 0]
                                    } else {
                                        [0u8, 14]
                                    }
                                }
                            }
                        },
                        None => [0u8, 12],
                    }
                };
                session.send(OP_CHANGE_TEAM_RES, &result)?;
                if result[0] == 1 {
                    broadcast_room(&session.state, room_index, None);
                }
            }
            OP_CLOSE_SLOT_REQ => {
                let Some(room_index) = session.room_index else {
                    session.send(OP_CLOSE_SLOT_RES, &[0, 12])?;
                    continue;
                };
                let slot = u16::from_le_bytes([
                    *packet.payload.first().unwrap_or(&0),
                    *packet.payload.get(1).unwrap_or(&0),
                ]) as usize;
                let action = u16::from_le_bytes([
                    *packet.payload.get(2).unwrap_or(&0),
                    *packet.payload.get(3).unwrap_or(&0),
                ]);
                let result = {
                    let mut rooms = session.state.rooms.lock().unwrap();
                    if let Some(room) = rooms.get_mut(room_index) {
                        let max = room.max_players();
                        if slot >= max {
                            [0u8, 12]
                        } else if action == 0 {
                            room.closed[slot] = false;
                            room.teams[slot] = default_slot_team(slot, &room.info);
                            [1u8, 0]
                        } else if room.slots[slot].is_none() {
                            room.closed[slot] = true;
                            [1u8, 0]
                        } else {
                            [0u8, 12]
                        }
                    } else {
                        [0u8, 12]
                    }
                };
                session.send(OP_CLOSE_SLOT_RES, &result)?;
                if result[0] == 1 {
                    broadcast_room(&session.state, room_index, None);
                }
            }
            OP_READY_REQ => {
                if let Some(room_index) = session.room_index {
                    let mut rooms = session.state.rooms.lock().unwrap();
                    if let Some(room) = rooms.get_mut(room_index) {
                        if let Some(slot) = room.slot_of(session.client_id) {
                            room.ready[slot] = u8::from(room.ready[slot] == 0);
                        }
                    }
                    drop(rooms);
                    broadcast_room(&session.state, room_index, None);
                }
            }
            OP_MODIFY_ROOM_REQ => {
                let Some(room_index) = session.room_index else {
                    session.send(OP_MODIFY_ROOM_RES, &[0, 12])?;
                    continue;
                };
                let new_name = payload::ansi_field(&packet.payload, 0x00, 30);
                let new_password = payload::ansi_field(&packet.payload, 0x1F, 12);
                let payload_byte = |off: usize| packet.payload.get(off).copied().unwrap_or(0);
                let rank_lock_from = u16::from_le_bytes([payload_byte(0x2C), payload_byte(0x2D)]);
                let rank_lock_to = u16::from_le_bytes([payload_byte(0x2E), payload_byte(0x2F)]);
                let new_mode = packet.payload.get(0x38).copied();
                let new_random = packet.payload.get(0x39).map(|&b| b != 0);
                let (mode_changed, map_id) = {
                    let mut rooms = session.state.rooms.lock().unwrap();
                    if let Some(room) = rooms.get_mut(room_index) {
                        let old_mode = room.info.mode;
                        if !new_name.is_empty() {
                            room.info.name = new_name;
                        }
                        room.info.password = new_password;
                        room.info.rank_lock_from = rank_lock_from;
                        room.info.rank_lock_to = rank_lock_to;
                        if let Some(mode) = new_mode {
                            room.info.mode = mode;
                        }
                        if let Some(random) = new_random {
                            room.info.is_random_team = random;
                        }
                        let changed = room.info.mode != old_mode;
                        if changed {
                            let map_id =
                                default_map_for_mode(room.info.mode, session.state.common.map_id);
                            room.info.map_id = map_id;
                            apply_map_rules(&mut room.info, map_id);
                        }
                        room.sync_teams();
                        (changed, room.info.map_id)
                    } else {
                        (false, 0)
                    }
                };
                session.send(OP_MODIFY_ROOM_RES, &[1, 0])?;
                if mode_changed {
                    session.send(OP_MAP_SELECT_RES, &payload::map_ack(map_id))?;
                }
                broadcast_room(&session.state, room_index, None);
            }
            OP_MAP_SELECT_REQ => {
                let Some(room_index) = session.room_index else {
                    session.send(OP_MAP_SELECT_RES, &[0, 0, 0, 0])?;
                    continue;
                };
                let requested_map_id = u16::from_le_bytes([
                    *packet.payload.first().unwrap_or(&0),
                    *packet.payload.get(1).unwrap_or(&0),
                ]);
                {
                    let mut rooms = session.state.rooms.lock().unwrap();
                    if let Some(room) = rooms.get_mut(room_index) {
                        room.info.map_id = requested_map_id;
                        apply_map_rules(&mut room.info, requested_map_id);
                        room.sync_teams();
                    }
                }
                session.send(OP_MAP_SELECT_RES, &payload::map_ack(requested_map_id))?;
                broadcast_room(&session.state, room_index, None);
            }
            OP_GAME_START_REQ => {
                session.reset_game_latches();
                let Some(room_index) = session.room_index else {
                    session.send(OP_GAME_START_RES, &[0, 16, 0, 0])?;
                    continue;
                };
                let (map_id, random_team_changed) = {
                    let mut rooms = session.state.rooms.lock().unwrap();
                    if let Some(room) = rooms.get_mut(room_index) {
                        room.status = 2;
                        let map_id = if room.info.map_id == 0 {
                            resolve_random_map(room.info.mode)
                        } else {
                            room.info.map_id
                        };
                        let mut changed = false;
                        if room.info.mode == 0 && room.info.is_random_team {
                            // Shuffle real members among occupied slots so the
                            // local team is randomized while balance holds.
                            let occupied = room.occupied_slots();
                            if occupied.len() > 1 {
                                let mut members: Vec<MemberInfo> = occupied
                                    .iter()
                                    .filter_map(|&s| room.slots[s].clone())
                                    .collect();
                                let rnd = random::bytes(members.len() + 2);
                                for i in (1..members.len()).rev() {
                                    let j = rnd[i] as usize % (i + 1);
                                    members.swap(i, j);
                                }
                                for (k, &slot) in occupied.iter().enumerate() {
                                    room.slots[slot] = Some(members[k].clone());
                                }
                                room.refresh_host();
                                changed = true;
                            }
                        }
                        (map_id, changed)
                    } else {
                        (session.state.common.map_id, false)
                    }
                };
                if random_team_changed {
                    broadcast_room(&session.state, room_index, None);
                }
                log::log(&format!(
                    "[game] >> game start room={room_index} map_id={map_id}"
                ));
                session.send(OP_GAME_START_RES, &payload::map_ack(map_id))?;
            }
            OP_LOBBY_EXIT_REQ => {
                session.leave_current_room();
                session.send(OP_LOBBY_EXIT_RES, &payload::lobby_exit_ack())?;
            }
            OP_GAME_EXIT_REQ => {
                let room_index = u16::from_le_bytes([
                    *packet.payload.first().unwrap_or(&0),
                    *packet.payload.get(1).unwrap_or(&0),
                ]);
                session.leave_current_room();
                let character = session.selected_character().to_wire();
                log::log(&format!(
                    "[game] >> game/room exit room_index={room_index} user={:?}",
                    session.username
                ));
                session.send(
                    OP_GAME_EXIT_RES,
                    &payload::game_exit_ack(&character.guild_name, &character),
                )?;
            }
            OP_TIME_LIMIT_REQ => {
                let Some(room_index) = session.room_index else {
                    session.send(OP_TIME_LIMIT_RES, &[0, 0, 0, 0])?;
                    continue;
                };
                let requested = u16::from_le_bytes([
                    *packet.payload.first().unwrap_or(&0),
                    *packet.payload.get(1).unwrap_or(&0),
                ]);
                let updated = {
                    let mut rooms = session.state.rooms.lock().unwrap();
                    if let Some(room) = rooms.get_mut(room_index) {
                        room.info.time_limit_index = requested;
                        true
                    } else {
                        false
                    }
                };
                if updated {
                    log::log(&format!(
                        "[game] >> time-limit select room={room_index} index={requested}"
                    ));
                    session.send(OP_TIME_LIMIT_RES, &payload::time_limit_ack(requested))?;
                    broadcast_room(&session.state, room_index, None);
                } else {
                    session.send(OP_TIME_LIMIT_RES, &[0, 0, 0, 0])?;
                }
            }
            OP_HERO_SELECT_REQ => {
                let Some(room_index) = session.room_index else {
                    session.send(OP_HERO_SELECT_RES, &[0, 1])?;
                    continue;
                };
                let team = u16::from_le_bytes([
                    *packet.payload.first().unwrap_or(&0),
                    *packet.payload.get(1).unwrap_or(&0),
                ]);
                let hero = u32::from_le_bytes([
                    *packet.payload.get(2).unwrap_or(&0),
                    *packet.payload.get(3).unwrap_or(&0),
                    *packet.payload.get(4).unwrap_or(&0),
                    *packet.payload.get(5).unwrap_or(&0),
                ]);
                let Some(local_slot) = ({
                    let rooms = session.state.rooms.lock().unwrap();
                    rooms
                        .get(room_index)
                        .and_then(|r| r.slot_of(session.client_id))
                }) else {
                    session.send(OP_HERO_SELECT_RES, &[0, 1])?;
                    continue;
                };
                let local_team = {
                    let rooms = session.state.rooms.lock().unwrap();
                    rooms
                        .get(room_index)
                        .map(|r| r.teams[local_slot] & 1)
                        .unwrap_or(0)
                };
                let local_pick = if hero >= 2 { Some(hero) } else { None };
                let mut used: [Vec<u32>; 2] = [Vec::new(), Vec::new()];
                let mut resolved = [0u32; 12];
                if let Some(pick) = local_pick {
                    resolved[local_slot] = pick;
                    used[local_team as usize].push(pick);
                }
                let rnd = random::bytes(2);
                let (occupied, existing_hashes) = {
                    let rooms = session.state.rooms.lock().unwrap();
                    rooms
                        .get(room_index)
                        .map(|r| (r.occupied_slots(), r.hero_hashes))
                        .unwrap_or((vec![], [0; 12]))
                };
                let pick_unused = |pool: &[u32], used: &mut Vec<u32>, seed: usize| -> u32 {
                    for step in 0..pool.len() {
                        let hash = pool[(seed + step) % pool.len()];
                        if !used.contains(&hash) {
                            used.push(hash);
                            return hash;
                        }
                    }
                    let hash = pool[seed % pool.len()];
                    used.push(hash);
                    hash
                };
                for &index in &occupied {
                    if index == local_slot {
                        continue;
                    }
                    if existing_hashes[index] >= 2 {
                        resolved[index] = existing_hashes[index];
                        let team = {
                            let rooms = session.state.rooms.lock().unwrap();
                            rooms
                                .get(room_index)
                                .map(|r| r.teams[index] & 1)
                                .unwrap_or(0)
                        };
                        if !used[team as usize].contains(&existing_hashes[index]) {
                            used[team as usize].push(existing_hashes[index]);
                        }
                    }
                }
                for &index in &occupied {
                    if index == local_slot || resolved[index] >= 2 {
                        continue;
                    }
                    let team = {
                        let rooms = session.state.rooms.lock().unwrap();
                        rooms
                            .get(room_index)
                            .map(|r| r.teams[index] & 1)
                            .unwrap_or(0)
                    };
                    let pool = payload::hero_pool_for_team(team);
                    let seed = rnd[team as usize] as usize + index * 7;
                    resolved[index] = pick_unused(pool, &mut used[team as usize], seed);
                }
                if local_pick.is_none() {
                    let pool = payload::hero_pool_for_team(local_team);
                    let seed = rnd[local_team as usize] as usize + local_slot * 7;
                    resolved[local_slot] = pick_unused(pool, &mut used[local_team as usize], seed);
                }
                {
                    let mut rooms = session.state.rooms.lock().unwrap();
                    if let Some(room) = rooms.get_mut(room_index) {
                        room.hero_hashes = resolved;
                    }
                }
                session.hero_hashes = resolved;
                let mut hero_select_hashes = resolved;
                if local_pick.is_none() {
                    hero_select_hashes[local_slot] = 1;
                }
                let hero_states = [0u8; 12];
                session.send(OP_HERO_SELECT_RES, &payload::hero_select_ack())?;
                let hero_state = payload::hero_state(&hero_select_hashes, &hero_states);
                broadcast_to_room(&session.state, room_index, OP_HERO_STATE, &hero_state, None);
                // Redirect packet echoes the session token so a reconnect can
                // re-present it.
                session.send(
                    OP_GAME_REDIRECT,
                    &payload::game_redirect_with_token(&session.state.common.ip, &session.token),
                )?;
                session.send(
                    OP_LOAD_GAME,
                    &payload::hero_state(&session.hero_hashes, &hero_states),
                )?;
                log::log(&format!(
                    "[game] >> hero-select user={:?} slot={local_slot} team={team} pick=0x{hero:X}",
                    session.username
                ));
            }
            OP_GENERAL_CHAT => {
                broadcast_all(&session.state, OP_GENERAL_CHAT, &packet.payload);
            }
            OP_TEAM_CHAT => {
                if let Some(room_index) = session.room_index {
                    broadcast_to_room(
                        &session.state,
                        room_index,
                        OP_TEAM_CHAT,
                        &packet.payload,
                        None,
                    );
                } else {
                    session.send(OP_TEAM_CHAT, &packet.payload)?;
                }
            }
            OP_HERO_CANCEL_REQ => {
                session.hero_hashes = [0u32; 12];
                if let Some(room_index) = session.room_index {
                    {
                        let mut rooms = session.state.rooms.lock().unwrap();
                        if let Some(room) = rooms.get_mut(room_index) {
                            room.hero_hashes = [0u32; 12];
                        }
                    }
                    let cleared = payload::hero_state(&[0u32; 12], &[0u8; 12]);
                    broadcast_to_room(&session.state, room_index, OP_HERO_STATE, &cleared, None);
                }
                session.send(OP_HERO_CANCEL_RES, &payload::hero_select_ack())?;
            }
            OP_ROOM_LIST_REQ => {
                let filter = u16::from_le_bytes([
                    *packet.payload.first().unwrap_or(&0),
                    *packet.payload.get(1).unwrap_or(&0),
                ]);
                let page = u16::from_le_bytes([
                    *packet.payload.get(2).unwrap_or(&0),
                    *packet.payload.get(3).unwrap_or(&0),
                ]);
                let (body, visible) = if filter == 1 {
                    let waiting = session.state.rooms.lock().unwrap().waiting_rooms();
                    let start = page as usize * WAITING_ROOM_ROWS_PER_PAGE as usize;
                    let visible = waiting.len().saturating_sub(start).min(10);
                    (payload::waiting_room_filtered_page(page, &waiting), visible)
                } else {
                    let rows = session.state.rooms.lock().unwrap().page(page);
                    let visible = rows.iter().filter(|row| row.is_some()).count();
                    (payload::waiting_room_page(page, &rows), visible)
                };
                log::log(&format!(
                    "[game] >> room-list filter={filter} page={page} ({visible} room(s))"
                ));
                session.send(OP_WAITING_ROOM_LIST, &body)?;
            }
            OP_ROOM_CONTENT_REQ => {
                let names = connected_character_names(&session.state);
                session.send(OP_ROOM_MEMBER_LIST, &payload::member_list(&names))?;
            }
            OP_CHAT_USER_LIST_REFRESH_REQ => {
                let names = connected_character_names(&session.state);
                session.send(OP_CHAT_USER_LIST_RES, &payload::chat_user_list(1, &names))?;
            }
            OP_TUTORIAL_CANCEL => {
                log::log("[game] >> tutorial-cancel notice (27); client persists it itself")
            }
            OP_TUTORIAL_REQ => log::log("[game] >> tutorial-start request (1067)"),
            OP_RESULT_REQ => {
                let character = session.selected_character().to_wire();
                session.send(
                    OP_RESULT_DATA,
                    &payload::result_data(&character.guild_name, &character, 0, 1),
                )?;
                session.send(OP_RESULT_GO, &[0x19])?;
            }
            OP_RESULT_SUBMIT => {
                let character = session.selected_character();
                let (mode, map_id) = {
                    let rooms = session.state.rooms.lock().unwrap();
                    session
                        .room_index
                        .and_then(|i| rooms.get(i))
                        .map(|r| (r.info.mode, r.info.map_id))
                        .unwrap_or((0, 0))
                };
                let _ = session.state.storage.insert_match(
                    session.account_id,
                    &character.name,
                    mode,
                    map_id,
                    &packet.payload,
                );
                log::log(&format!(
                    "[game] >> result submission stored for character {:?}",
                    character.name
                ));
            }
            OP_STAGE_SYNC => {
                handle_stage_sync(session, &packet.payload)?;
            }
            OP_GAME_ENTER_ACK => {
                let word = u16::from_le_bytes([
                    *packet.payload.first().unwrap_or(&0),
                    *packet.payload.get(1).unwrap_or(&0),
                ]);
                session.entered = true;
                if !session.entry_pair_sent {
                    session.entry_pair_sent = true;
                    let local_slot = session.local_slot() as u16;
                    let (occupied, room_state, hero_hashes) = {
                        let rooms = session.state.rooms.lock().unwrap();
                        match session.room_index.and_then(|i| rooms.get(i)) {
                            Some(room) => {
                                let (_, state) = room.build_payloads();
                                (room.occupied_slots(), state, room.hero_hashes)
                            }
                            None => (vec![], Vec::new(), [0u32; 12]),
                        }
                    };
                    log::log(&format!(
                        "[game] >> 1011 enter ack word={word} -> presence + 1023 slot={local_slot} + 1012"
                    ));
                    let mut hashes = [0u32; 12];
                    for &slot in &occupied {
                        hashes[slot] = if hero_hashes[slot] >= 2 {
                            hero_hashes[slot]
                        } else {
                            0x5FC2_B39A
                        };
                    }
                    let states = [0u8; 12];
                    session.send(OP_HERO_STATE, &payload::hero_state(&hashes, &states))?;
                    if !room_state.is_empty() {
                        session.send(OP_SLOT_STATE, &room_state)?;
                    }
                    session.send(OP_LOCAL_SLOT_LATCH, &local_slot.to_le_bytes())?;
                    session.send(OP_LOADING_COMPLETE, &0u16.to_le_bytes())?;
                }
            }
            other => {
                log::log(&format!("[game]     (unhandled opcode {other})"));
            }
        }
    }
    log::log("[game] connection closed by client");
    Ok(())
}

fn parse_room_create(payload: &[u8], common: &CommonArgs) -> payload::RoomInfo {
    let room_name = payload::ansi_field(payload, 0x00, 30);
    let room_name = if room_name.is_empty() {
        common.room.clone()
    } else {
        room_name
    };
    let room_password = payload::ansi_field(payload, 0x1F, 12);
    let rank_lock_from = u16::from_le_bytes([
        *payload.get(0x2C).unwrap_or(&0),
        *payload.get(0x2D).unwrap_or(&0),
    ]);
    let rank_lock_to = u16::from_le_bytes([
        *payload.get(0x2E).unwrap_or(&0),
        *payload.get(0x2F).unwrap_or(&0),
    ]);
    let mode = *payload.get(0x38).unwrap_or(&0);
    let is_random_team = *payload.get(0x39).unwrap_or(&0) != 0;
    let map_id = default_map_for_mode(mode, common.map_id);
    let mut info = payload::RoomInfo::new(room_name);
    info.password = room_password;
    info.rank_lock_from = rank_lock_from;
    info.rank_lock_to = rank_lock_to;
    info.mode = mode;
    info.is_random_team = is_random_team;
    info.map_id = map_id;
    apply_map_rules(&mut info, map_id);
    info
}

fn select_character(session: &GameSession, requested: &str) -> CharacterRecord {
    let storage = &session.state.storage;
    if !requested.is_empty() {
        if let Ok(Some(c)) = storage.get_character(session.account_id, requested) {
            return c;
        }
    }
    if let Ok(chars) = storage.list_characters(session.account_id) {
        if let Some(c) = chars.into_iter().next() {
            return c;
        }
    }
    guest_character(&session.state.common, &session.username)
}

fn handle_stage_sync(session: &mut GameSession, payload: &[u8]) -> io::Result<()> {
    let g = |off: usize| -> u32 {
        u32::from_le_bytes([
            *payload.get(off).unwrap_or(&0),
            *payload.get(off + 1).unwrap_or(&0),
            *payload.get(off + 2).unwrap_or(&0),
            *payload.get(off + 3).unwrap_or(&0),
        ])
    };
    let sub = g(0x00);
    let looks_like_loading = sub <= 2 && payload.get(2) == Some(&0) && payload.get(3) == Some(&0);
    if session.entered && !looks_like_loading {
        let count = *payload.first().unwrap_or(&0) as usize;
        let sender_slot = *payload.get(1).unwrap_or(&0);
        let mut off = 0x08usize;
        let mut echo_cmds: Vec<Vec<u8>> = Vec::new();
        let mut confirm = false;
        for _ in 0..count {
            let Some(&typ) = payload.get(off) else { break };
            let clen = *payload.get(off + 1).unwrap_or(&1) as usize;
            let end = (off + clen).min(payload.len());
            if typ == 0x14 && payload.get(off + 2) == Some(&0x0a) {
                let word4 = u16::from_le_bytes([
                    *payload.get(off + 4).unwrap_or(&0),
                    *payload.get(off + 5).unwrap_or(&0),
                ]);
                let word6 = u16::from_le_bytes([
                    *payload.get(off + 6).unwrap_or(&0),
                    *payload.get(off + 7).unwrap_or(&0),
                ]);
                if word4 == 1 && word6 == 0xffff {
                    confirm = true;
                }
            } else if end > off + 2 {
                echo_cmds.push(payload[off..end].to_vec());
            }
            off += clen.max(1);
        }
        let batch_time = f32::from_le_bytes([
            *payload.get(4).unwrap_or(&0),
            *payload.get(5).unwrap_or(&0),
            *payload.get(6).unwrap_or(&0),
            *payload.get(7).unwrap_or(&0),
        ]);
        let local_slot = session.local_slot() as u8;
        let occupied = session.current_room_occupied();
        if !session.gameplay_ready_sent {
            session.gameplay_ready_sent = true;
            let mut cmds: Vec<Vec<u8>> = Vec::new();
            for slot in &occupied {
                cmds.push(payload::gameplay_slot_ready(*slot as u16));
            }
            if cmds.is_empty() {
                cmds = (0..12u16).map(payload::gameplay_slot_ready).collect();
            }
            let batch = payload::gameplay_command_batch(local_slot, &cmds);
            if let Some(room_index) = session.room_index {
                broadcast_to_room(&session.state, room_index, OP_STAGE_SYNC, &batch, None);
            } else {
                session.send(OP_STAGE_SYNC, &batch)?;
            }
        }
        if confirm && !session.gameplay_confirm_sent {
            session.gameplay_confirm_sent = true;
            let batch = payload::gameplay_command_batch(local_slot, &[payload::gameplay_confirm()]);
            if let Some(room_index) = session.room_index {
                broadcast_to_room(&session.state, room_index, OP_STAGE_SYNC, &batch, None);
            } else {
                session.send(OP_STAGE_SYNC, &batch)?;
            }
        }
        if !echo_cmds.is_empty() {
            let batch =
                payload::gameplay_command_batch_with_time(local_slot, batch_time, &echo_cmds);
            if let Some(room_index) = session.room_index {
                broadcast_to_room(
                    &session.state,
                    room_index,
                    OP_STAGE_SYNC,
                    &batch,
                    Some(session.client_id),
                );
            }
            session.send(OP_STAGE_SYNC, &batch)?;
        }
        let _ = sender_slot;
        return Ok(());
    }
    let slot = g(0x04);
    match sub {
        0 => {
            let occupied = session.current_room_occupied();
            for done in occupied {
                session.send(OP_STAGE_SYNC, &payload::load_slot_done(done as u32, 1, 1))?;
            }
        }
        1 => {
            session.send(OP_STAGE_SYNC, payload)?;
        }
        2 => {
            let value = f32::from_le_bytes([
                *payload.get(0x08).unwrap_or(&0),
                *payload.get(0x09).unwrap_or(&0),
                *payload.get(0x0A).unwrap_or(&0),
                *payload.get(0x0B).unwrap_or(&0),
            ]);
            let occupied = session.current_room_occupied();
            for echo in occupied {
                session.send(OP_STAGE_SYNC, &payload::load_progress(echo as u32, value))?;
            }
            if !session.entered && value >= 100.0 {
                session.entered = true;
            }
        }
        other => log::log(&format!("[game] 1015 unknown sub={other} slot={slot}")),
    }
    Ok(())
}

fn admin_handler(state: Arc<ServerState>) -> AdminHandler {
    Arc::new(move |req: &Value| {
        let cmd = req.get("cmd").and_then(Value::as_str).unwrap_or("");
        match cmd {
            "shutdown" | "kick_all" => {
                let streams: Vec<Arc<Mutex<TcpStream>>> = {
                    let clients = state.clients.lock().unwrap();
                    clients.values().map(|c| Arc::clone(&c.stream)).collect()
                };
                let count = streams.len();
                for stream in &streams {
                    if let Ok(guard) = stream.try_lock() {
                        let _ = guard.shutdown(Shutdown::Both);
                    }
                }
                log::log(&format!("[game] admin shutdown: kicked {count} client(s)"));
                Ok(json!({"shutdown": true, "kicked": count}))
            }
            "status" => Ok(json!({
                "service": "game",
                "backend": state.storage.backend_name(),
                "clients": state.clients.lock().unwrap().len(),
                "rooms": state.rooms.lock().unwrap().all_waiting().len(),
            })),
            "list_rooms" => {
                let rooms = state.rooms.lock().unwrap().all_waiting();
                let list: Vec<Value> = rooms
                    .into_iter()
                    .map(|(index, row)| {
                        json!({
                            "index": index,
                            "name": row.name,
                            "status": row.status,
                            "players": row.players,
                            "players_max": row.players_max,
                            "mode": row.mode,
                            "has_password": row.has_password,
                        })
                    })
                    .collect();
                Ok(json!({"rooms": list}))
            }
            "kick" => {
                let target = req
                    .get("username")
                    .or_else(|| req.get("character"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if target.is_empty() {
                    return Err("username or character is required".into());
                }
                let found: Option<(u64, Arc<Mutex<TcpStream>>)> = {
                    let clients = state.clients.lock().unwrap();
                    clients.iter().find_map(|(id, c)| {
                        if c.username == target || c.character_name == target {
                            Some((*id, Arc::clone(&c.stream)))
                        } else {
                            None
                        }
                    })
                };
                let Some((client_id, stream)) = found else {
                    return Err("player not connected".into());
                };
                let _ = stream.lock().unwrap().shutdown(Shutdown::Both);
                log::log(&format!(
                    "[game] admin kicked client {client_id} ({target})"
                ));
                Ok(json!({"kicked": true, "client_id": client_id, "target": target}))
            }
            "broadcast" => {
                let message = req.get("message").and_then(Value::as_str).unwrap_or("");
                if message.is_empty() {
                    return Err("message is required".into());
                }
                log::log(&format!("[game] admin broadcast: {message}"));
                Ok(json!({"sent": true}))
            }
            other => Err(format!("unknown game admin command: {other}")),
        }
    })
}

/// Run the game server with an already-constructed storage backend.
pub fn run_with_storage(args: &Args, storage: Arc<dyn Storage>) -> io::Result<()> {
    log::set_debug_protocol(args.common.debug_protocol);
    log::log(&format!(
        "[game] starting on port {} (persist={}, backend={})",
        args.port,
        args.storage.persist,
        storage.backend_name()
    ));

    let state = Arc::new(ServerState {
        storage,
        common: Arc::new(args.common.clone()),
        rooms: Mutex::new(WaitingRoomStore::new()),
        clients: Mutex::new(HashMap::new()),
        active_sessions: Mutex::new(HashSet::new()),
        next_client_id: AtomicU64::new(1),
        debug_protocol: args.common.debug_protocol,
    });
    admin::start(
        "game",
        &args.admin.admin_bind,
        args.admin.port_or(DEFAULT_ADMIN_PORT),
        args.admin.admin_token.clone(),
        admin_handler(Arc::clone(&state)),
    )?;

    let listener = net::bind_listener(args.port, "game");
    let handler: net::listener::ConnectionHandler =
        Arc::new(move |stream, addr| handle(stream, addr, Arc::clone(&state)));
    net::listener::accept_loop(listener, "game", handler)
}

/// Run the game server until the process is killed.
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

    fn row(status: u16, players: u16, players_max: u16) -> payload::WaitingRoomRow {
        payload::WaitingRoomRow {
            status,
            name: "Room".to_string(),
            players,
            players_max,
            rank_min: 0,
            rank_max: 0,
            has_password: false,
            mode: 0,
            is_random_team: false,
        }
    }

    #[test]
    fn wr_tab_lists_only_waiting_non_full_rooms() {
        assert!(listed_on_wr_tab(&row(1, 3, 12)));
        assert!(!listed_on_wr_tab(&row(0, 0, 12)));
        assert!(!listed_on_wr_tab(&row(1, 0, 12)));
        assert!(!listed_on_wr_tab(&row(1, 12, 12)));
        assert!(!listed_on_wr_tab(&row(2, 3, 12)));
    }

    #[test]
    fn room_add_and_remove_member_keeps_host_slot() {
        let mut info = payload::RoomInfo::new("R");
        info.max_players = 12;
        info.map_id = 2;
        apply_map_rules(&mut info, 2);
        let mut room = Room::new(info);
        let c = CharacterRecord {
            id: 1,
            account_id: 1,
            name: "Alice".into(),
            rank: 1,
            rank_point: 0,
            win: 0,
            loss: 0,
            dishonor_time: 0,
            dishonor_point: 0,
            cra: 30000,
            cash: 0,
            guild_name: String::new(),
            created_at: 0,
        };
        let slot = room
            .add_member(MemberInfo {
                client_id: 7,
                character: c,
            })
            .unwrap();
        assert_eq!(room.slot_of(7), Some(slot));
        assert_eq!(room.host_client, Some(7));
        room.remove_member(7);
        assert_eq!(room.member_count(), 0);
        assert!(room.host_client.is_none());
    }
}
