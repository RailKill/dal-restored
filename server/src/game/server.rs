//! GAME server (port 10003).
//!
//! Channel-screen Accept closes the 10001 socket and dials here. The handshake
//! mirrors the account port (1002 challenge -> 2009 key exchange -> 3025 + 3009),
//! after which the client enters the lobby and sends:
//! * `2005` lobby join      -> answered with `3005` player info + `3039` chat list
//! * `1005` room-list req   -> answered with `1006` waiting-room list
//! * `2006` new-room create -> answered with `3006` room creation response (+ `3028`)
//! * `2007` room join req   -> answered with `3007` room join response (+ `3028`)
//! * `2010` game start req  -> answered with `3010` game-start response (USER-VERIFIED)
//! * `2011` map select req  -> answered with `3011` map-select response (USER-VERIFIED)
//! * `2016` hero select req -> answered with `3016` + `1019` hero-state push
//!   + `1003` redirect + `1020` load-game (hero-state block)
//! * `1021` team chat -> echoed back verbatim so the line renders
//! * `2041` hero-select cancel -> answered with `3041` + `1019` (cleared)
//! * `2039` chat user-list refresh every ~10s -> answered with `3039`

use std::io;
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use clap::Parser;

use crate::config::CommonArgs;
use crate::log;
use crate::net;
use crate::protocol::payload;
use crate::protocol::{
    OP_CHALLENGE, OP_CHAT_USER_LIST_REFRESH_REQ, OP_CHAT_USER_LIST_RES, OP_ENTER_LOBBY_RES,
    OP_GAME_ENTER_ACK, OP_GAME_EXIT_REQ, OP_GAME_EXIT_RES, OP_GAME_REDIRECT, OP_GAME_START_REQ,
    OP_GAME_START_RES, OP_GUILD_UPDATE, OP_HERO_CANCEL_REQ, OP_HERO_CANCEL_RES, OP_HERO_SELECT_REQ,
    OP_HERO_SELECT_RES, OP_HERO_STATE, OP_KEY_EXCHANGE, OP_LOADING_COMPLETE, OP_LOAD_GAME,
    OP_LOBBY_EXIT_REQ, OP_LOBBY_EXIT_RES, OP_LOBBY_JOIN_REQ, OP_LOCAL_SLOT_LATCH,
    OP_MAP_SELECT_REQ, OP_MAP_SELECT_RES, OP_PLAYER_INFO, OP_RESULT_DATA, OP_RESULT_GO,
    OP_RESULT_REQ, OP_ROOM_CONTENT_REQ, OP_ROOM_CREATE_REQ, OP_ROOM_CREATE_RES, OP_ROOM_JOIN_REQ,
    OP_ROOM_JOIN_RES, OP_ROOM_LIST_REQ, OP_ROOM_MEMBER_LIST, OP_ROOM_ROSTER, OP_ROOM_ROW_TABLE,
    OP_SLOT_STATE, OP_STAGE_SYNC, OP_TEAM_CHAT, OP_TUTORIAL_CANCEL, OP_TUTORIAL_REQ,
    OP_WAITING_ROOM_LIST,
};
use crate::random;
use crate::util::{addr_string, hex};

/// Port the channel "Join" button dials (0x2713).
pub const DEFAULT_PORT: u16 = 10003;
/// Gap between the 3005 player-info block and the following reply.
const ROOM_UPDATE_DELAY: Duration = Duration::from_millis(100);
/// Demo friend names served by the 3025 waiting-room list and the 2006
/// room-join roster.
const FRIEND_NAMES: [&str; 4] = ["fren 1", "FRIEND_TWO", "fRENz3", "baabaa4"];

/// Demo rows seeded into the in-memory 1006 waiting-room store (lobby
/// "Waiting Room" panel). One page = 10 rows; status 1 = waiting, 2 = playing,
/// 0 = empty. Exercises the rank-range display (row 1), the lock badge
/// (row 2) and the hidden-status flag (row 3).
fn demo_waiting_rooms() -> Vec<payload::WaitingRoomRow> {
    vec![
        payload::WaitingRoomRow {
            status: 1,
            name: "Siege Arena".to_string(),
            players: 7,
            players_max: 12,
            rank_min: 1,
            rank_max: 100,
            has_password: false,
            mode: 0,
            is_random_team: false,
        },
        payload::WaitingRoomRow {
            status: 1,
            name: "Dark Prophet".to_string(),
            players: 3,
            players_max: 12,
            rank_min: 10,
            rank_max: 50,
            has_password: false,
            mode: 1,
            is_random_team: false,
        },
        payload::WaitingRoomRow {
            status: 1,
            name: "Test Room 03".to_string(),
            players: 12,
            players_max: 12,
            rank_min: 1,
            rank_max: 100,
            has_password: false,
            mode: 0,
            is_random_team: true,
        },
        payload::WaitingRoomRow {
            status: 1,
            name: "Noob Hut".to_string(),
            players: 1,
            players_max: 12,
            rank_min: 1,
            rank_max: 100,
            has_password: true,
            mode: 1,
            is_random_team: false,
        },
        payload::WaitingRoomRow {
            status: 2,
            name: "Full Game".to_string(),
            players: 12,
            players_max: 12,
            rank_min: 1,
            rank_max: 100,
            has_password: false,
            mode: 0,
            is_random_team: false,
        },
        payload::WaitingRoomRow {
            status: 1,
            name: "Long Room Name Here".to_string(),
            players: 5,
            players_max: 12,
            rank_min: 1,
            rank_max: 100,
            has_password: false,
            mode: 1,
            is_random_team: false,
        },
    ]
}

/// Client page selector spans pages 1..=99 (0-based page field 0..=98),
/// 10 rows per page -> 990 room slots.
const WAITING_ROOM_PAGES: u16 = 99;
const WAITING_ROOM_ROWS_PER_PAGE: u16 = 10;
const MAX_WAITING_ROOMS: usize = (WAITING_ROOM_PAGES * WAITING_ROOM_ROWS_PER_PAGE) as usize;

/// In-memory waiting-room table shared by every game connection. Each entry
/// is a globally indexed room slot (0..MAX_WAITING_ROOMS); empty slots still
/// occupy their index in the list numbering, and `insert` reuses the first
/// free slot after a room is removed.
struct WaitingRoomStore {
    rooms: Vec<Option<payload::WaitingRoomRow>>,
}

impl WaitingRoomStore {
    fn new() -> Self {
        let mut rooms = vec![None; MAX_WAITING_ROOMS];
        for (index, row) in demo_waiting_rooms().into_iter().enumerate() {
            rooms[index] = Some(row);
        }
        Self { rooms }
    }

    fn insert(&mut self, row: payload::WaitingRoomRow) -> Option<u16> {
        let index = self.rooms.iter().position(Option::is_none)?;
        self.rooms[index] = Some(row);
        Some(index as u16)
    }

    fn remove(&mut self, index: u16) {
        if let Some(slot) = self.rooms.get_mut(index as usize) {
            *slot = None;
        }
    }

    fn page(&self, page: u16) -> Vec<Option<payload::WaitingRoomRow>> {
        let start = page as usize * WAITING_ROOM_ROWS_PER_PAGE as usize;
        (0..WAITING_ROOM_ROWS_PER_PAGE as usize)
            .map(|slot| self.rooms.get(start + slot).cloned().flatten())
            .collect()
    }

    /// All W.R-visible rooms in ascending store-index order, packed for the
    /// filtered (filter 1) pagination view.
    fn waiting_rooms(&self) -> Vec<(u16, payload::WaitingRoomRow)> {
        self.rooms
            .iter()
            .enumerate()
            .filter_map(|(index, row)| {
                row.as_ref()
                    .filter(|row| listed_on_wr_tab(row))
                    .map(|row| (index as u16, row.clone()))
            })
            .collect()
    }
}

/// W.R tab visibility: room exists and is waiting (not empty/playing), has at
/// least one player, and still has free player slots (not full).
fn listed_on_wr_tab(row: &payload::WaitingRoomRow) -> bool {
    row.status == 1 && row.players > 0 && row.players < row.players_max
}

/// Demo rows for the 3025 waiting-room list (kind 1 = magenta/waiting,
/// one gray row to exercise both render colors).
fn demo_rooms() -> Vec<payload::FriendRow> {
    FRIEND_NAMES
        .iter()
        .enumerate()
        .map(|(i, name)| payload::FriendRow {
            name: name.to_string(),
            is_online: if i == 3 { 0 } else { 1 },
            players: (i as u32) + 1,
        })
        .collect()
}

/// Demo chat user names served by 3039 (lobby join and 2039 refresh).
fn demo_chat_users() -> [String; 3] {
    [
        "TestUser1".to_string(),
        "TestUser2".to_string(),
        "somebody99".to_string(),
    ]
}
/// Gap between the 3025 row-table init and the 3009 lobby-entry signal.
const ENTER_DELAY: Duration = Duration::from_millis(100);

/// CLI for `game_server`.
#[derive(Parser, Debug)]
#[command(name = "game_server", about = "Mock DAL game server")]
pub struct Args {
    /// TCP port to listen on.
    #[arg(default_value_t = DEFAULT_PORT)]
    pub port: u16,

    #[command(flatten)]
    pub common: CommonArgs,
}

fn handle(
    stream: TcpStream,
    addr: SocketAddr,
    common: Arc<CommonArgs>,
    rooms: Arc<Mutex<WaitingRoomStore>>,
) {
    let mut stream = stream;
    log::log(&format!(
        "[GAME] connection from {}  (port {DEFAULT_PORT})",
        addr_string(addr)
    ));

    if let Err(err) = run_session(&mut stream, &common, &rooms) {
        log::log(&format!("[GAME] connection error: {err}"));
    }
    log::log(&format!(
        "[GAME] connection from {} closed",
        addr_string(addr)
    ));
}

fn send(stream: &mut TcpStream, opcode: u16, body: &[u8]) -> io::Result<()> {
    net::write_packet(stream, opcode, body)
}

/// NUL-terminated ANSI string at `offset` in `buf`, clamped to `max` bytes.
fn ansi_field(buf: &[u8], offset: usize, max: usize) -> String {
    let rest = buf.get(offset..).unwrap_or(&[]);
    let end = rest
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(rest.len())
        .min(max);
    String::from_utf8_lossy(&rest[..end]).into_owned()
}

/// Default map id for a room mode (client map groups in `PACK/STRING.DRP`):
/// mode 0 (Siege PVP) uses `--map-id` if it is a LOAD map key 1..=4, mode 1
/// (PVM) uses key 5 (Battle of Sea Darkness; 6/7 also valid), mode 2
/// (Tutorial) uses key 1000.
fn default_map_for_mode(mode: u8, fallback: u16) -> u16 {
    match mode {
        1 => 5,
        2 => 1000,
        _ => {
            if (1..=4).contains(&fallback) {
                fallback
            } else {
                payload::DEFAULT_MAP_ID
            }
        }
    }
}

/// Per-map waiting-room rules: `(max_players, camp)`.
///
/// The client reads both bytes from the 1007 room header (`+0x38` max
/// players, `+0x39` camp). Max players is enforced by `FUN_0046AC90`; camp
/// selects the team labels in `FUN_00467540` (0 = PVM Darkness, 1 = PVM
/// Light, 2 = PVP Darkness vs Light). Map keys come from
/// `client/PACK/STRING.DRP` (LOAD_MAP_1..2 = 1/2, PVM_MAP_1..3 = 5/6/7,
/// TUTORIAL_MAP_1 = 1000). The Battle of SEA maps reuse the 12-slot PVP
/// layout (6 per team); Road to the Kingdom has six explicit `Player 01..06`
/// spawn markers, so it is capped at 6. Camp for Road to the Kingdom is a
/// best-guess Light assignment (human escort mission); only the two
/// Battle of SEA maps have explicit faction titles.
fn map_rules(map_id: u16) -> (u8, u8) {
    match map_id {
        1 | 2 => (12, 2), // First Blood / Bridgehead: PVP Dark vs Light
        5 => (12, 0),     // Battle of SEA (Darkness): PVM Darkness
        6 => (12, 1),     // Battle of SEA (Light): PVM Light
        7 => (6, 1),      // Road to the Kingdom: 6 player spawn markers
        1000 => (1, 0),   // Tutorial
        _ => (12, 2),
    }
}

/// Apply the selected map's `(max_players, camp)` bytes to a room header.
fn apply_map_rules(room: &mut payload::RoomInfo, map_id: u16) {
    let (max_players, camp) = map_rules(map_id);
    room.max_players = max_players;
    room.camp = camp;
}

/// Build the waiting-room roster for the 1007/1008 reply: the configured
/// character (local player, record 0 / row 0) plus test players with varied
/// class/rank/win/loss/guild up to the map's player cap. Class is kept
/// 1-based (a 0 class crashes the client's title lookup). Roster records are
/// guild-first (see `payload::roster_record`); each row's guild lines up with
/// its own nickname.
fn build_roster(common: &CommonArgs, max_players: u8) -> Vec<payload::Character> {
    let mut local = payload::Character::new(&common.character);
    local.guild_name = common.room.clone();
    let mut players = vec![local];
    let count = (max_players as usize).clamp(1, payload::ROSTER_SLOTS);
    players.extend((1..count).map(|index| {
        let mut character = payload::Character::new(format!("Player {index:02}"));
        character.class = 1 + (index % 4) as u8;
        character.rank_point = 100 + index as u32 * 7;
        character.win = (index * 3) as u16;
        character.loss = index as u16;
        character.guild_name = format!("Guild {index:02}");
        character
    }));
    players
}

/// Broadcast per-player presence so the game screen sees all 12 slots
/// occupied -- 1019 hero-state (a test hero hash for every slot; hash >= 2 =
/// occupied) plus 1008 slot-state built from the roster. The 1019 handler is
/// gated on `app2+0x810 != 1`, so on the game screen 1008 (`FUN_00450B90`
/// case `0x3F0`, copies to `app+0x7514`) carries the effective slot state.
fn broadcast_player_presence(
    stream: &mut TcpStream,
    common: &CommonArgs,
    room: &payload::RoomInfo,
    selected_hashes: &[u32; 12],
) -> io::Result<()> {
    let mut hashes = [0u32; 12];
    for (index, hash) in hashes.iter_mut().enumerate() {
        if index < room.max_players as usize {
            // Keep the hero hash selected/assigned for this slot; fall back to
            // Balohan (0x5FC2_B39A) when no real selection is available.
            *hash = if selected_hashes[index] >= 2 {
                selected_hashes[index]
            } else {
                0x5FC2_B39A
            };
        }
    }
    let states = [0u8; 12];
    send(
        stream,
        OP_HERO_STATE,
        &payload::hero_state(&hashes, &states),
    )?;
    let roster = build_roster(common, room.max_players);
    send(stream, OP_SLOT_STATE, &payload::slot_state(&roster, room))?;
    log::log(&format!(
        "[GAME]     >> broadcast 1019 hero-state ({} occupied slot(s)) + 1008 slot-state (roster, max {})",
        room.max_players, room.max_players
    ));
    Ok(())
}

fn run_session(
    stream: &mut TcpStream,
    common: &CommonArgs,
    rooms: &Mutex<WaitingRoomStore>,
) -> io::Result<()> {
    let challenge = random::challenge();
    log::log(&format!("[GAME] generated challenge = {}", hex(&challenge)));
    let mut payload = Vec::with_capacity(16);
    payload.extend_from_slice(&challenge);
    payload.extend_from_slice(&[0u8; 12]);
    send(stream, OP_CHALLENGE, &payload)?;

    let mut sent_load = false;
    // Room state advertised by 1007/1008 and used by 2010/2011. The map id
    // starts at --map-id and is updated by 2011; the 2006/2007 requests
    // replace the other header fields (name/password/rank lock/random team).
    let mut map_id = common.map_id;
    let mut room_info = payload::RoomInfo::new(common.room.clone());
    room_info.map_id = map_id;
    apply_map_rules(&mut room_info, map_id);
    // Hero-selection state for the 1019 hero-state broadcast: 12 slot hero
    // hashes (u32 LE) + 12 per-slot state bytes. The local player is roster
    // record 0 (slot 0 / team A); the state bytes have no known reader in
    // the client, so they stay zero.
    let mut hero_hashes = [0u32; 12];
    let hero_states = [0u8; 12];
    // One-shot game-entry latch: fired when the client's own reported loading
    // progress (1015 sub-2 value) reaches the end. The client does NOT
    // transition on its own, so we must send 1023 + 1012 (word 0 ->
    // loading-screen state 3) to switch to the game screen. 1023's word is
    // compared against the local slot (`app2+0xCC`, = 0) to set the
    // `app2+0x804` gameplay latch; sending 12 leaves it 0 and blocks the
    // ready handshake.
    let mut entered = false;
    // One-shot gameplay-ready broadcast latch: fired on the client's first
    // gameplay-screen 1015 command batch (the `0x14` slot-ready packet),
    // after the loading pump is gone.
    let mut gameplay_ready_sent = false;
    // One-shot confirm echo latch: the client's all-ready path sends the
    // `0x14` subtype 10 `word+4=1, word+6=0xFFFF` confirm command to the
    // server without queuing it locally in network mode; the server must
    // send it back so the client's wire decoder queues the local event that
    // hides the waiting dialog and sets `screen+8=1`.
    let mut gameplay_confirm_sent = false;
    // Index assigned to a room this session created, so leaving the room
    // frees that waiting-room slot again.
    let mut current_room_index: Option<u16> = None;
    while let Some(packet) = net::read_packet(stream)? {
        log::log(&format!(
            "[GAME] <-- RECV opcode={} (0x{:X}) len={}",
            packet.opcode,
            packet.opcode,
            packet.payload.len()
        ));
        log::log_hexdump(&packet.payload);

        match packet.opcode {
            OP_KEY_EXCHANGE if !sent_load => {
                // Same handshake shape as the game port: answer 2009 with 3025
                // (init the 36x22 string buffer at app+0x7F28) then 3009
                // payload[0]=1 (entry signal).
                log::log(
                    "[GAME] >> key-exchange received; sending 3025 then \
                          3009 (payload[0]=1) -- watching for the game protocol",
                );
                send(stream, OP_ROOM_ROW_TABLE, &payload::empty_room_row_table())?;
                std::thread::sleep(ENTER_DELAY);
                send(stream, OP_ENTER_LOBBY_RES, &[0x01, 0x00, 0x00, 0x00])?;
                sent_load = true;
            }
            OP_LOBBY_JOIN_REQ => {
                // 2005 = LOBBY join. Reply: 3005 player info (451 B block seeds
                // app+0x7040) + 3039 chat user list. No 3036/3037 here -- those
                // are in-room lists, not part of the lobby join.
                log::log(
                    "[GAME] >> lobby-join request; sending 3005 (player \
                          info) + 3039 (chat user list)",
                );

                send(
                    stream,
                    OP_PLAYER_INFO,
                    &payload::player_info(
                        &common.room,
                        &payload::Character::new(&common.character),
                    ),
                )?;

                std::thread::sleep(ROOM_UPDATE_DELAY);

                send(
                    stream,
                    OP_CHAT_USER_LIST_RES,
                    &payload::chat_user_list(1, &demo_chat_users()),
                )?;

                // 3025 (36 x 22 room rows) fills the lobby "Waiting Room"
                // left list (store app+0x7F28, renderer FUN_00404EE0 on view
                // page 2). The key-exchange 3025 was empty and arrived before
                // the lobby view existed, so resend it with demo rooms now.
                log::log("[GAME] >> sending 3025 (room-row table, 4 demo rooms)");
                send(
                    stream,
                    OP_ROOM_ROW_TABLE,
                    &payload::room_row_table(&demo_rooms()),
                )?;

                // Discriminator probe: 3036 (10 x 17-byte name rows) fills the
                // left list WITHOUT a players count. If room names appear with
                // players numbers the left list is 3025-driven (page-2
                // renderer); names without counts mean 3036 drives it.
                let room_names: Vec<String> = FRIEND_NAMES.iter().map(|n| n.to_string()).collect();
                send(
                    stream,
                    OP_ROOM_MEMBER_LIST,
                    &payload::member_list(&room_names),
                )?;
            }
            OP_ROOM_CREATE_REQ => {
                // "New Room" dialog Accept, built at 0x44680F (validation at
                // 0x446600). Payload layout (58 B):
                //   [0x00] room name     (NUL-terminated ANSI, <= 30 chars)
                //   [0x1F] room password (NUL-terminated ANSI, <= 12 chars)
                //   [0x2C]/[0x2E] rank-range words (lobby +0x174 / +0x178)
                //   [0x30] constant 0x3F809082
                //   [0x34] client nonce (FUN_0040CD00)
                //   [0x38] mode byte (lobby +0x180; 0 = Siege PVP MODE)
                //   [0x39] random-team flag (bit 25 of [[lobby+0x170]+0xC])
                // 2006 = create-new-waiting-room. The client expects 3006
                // (room creation response) -- user-confirmed. Never send
                // 3036/3037/3039 as part of this reply.
                let room_name = ansi_field(&packet.payload, 0x00, 30);
                let room_name = if room_name.is_empty() {
                    common.room.clone()
                } else {
                    room_name
                };

                // Remaining 1007 room-header fields echoed from the dialog
                // request: [0x1F] password (NUL ANSI <= 12), [0x2C]/[0x2E]
                // rank-lock words (min/max rank to join), [0x39] random-team
                // flag byte (0 = off, nonzero = on).
                let room_password = ansi_field(&packet.payload, 0x1F, 12);
                let rank_lock_from = u16::from_le_bytes([
                    *packet.payload.get(0x2C).unwrap_or(&0),
                    *packet.payload.get(0x2D).unwrap_or(&0),
                ]);
                let rank_lock_to = u16::from_le_bytes([
                    *packet.payload.get(0x2E).unwrap_or(&0),
                    *packet.payload.get(0x2F).unwrap_or(&0),
                ]);
                let room_mode = *packet.payload.get(0x38).unwrap_or(&0);
                let is_random_team = *packet.payload.get(0x39).unwrap_or(&0) != 0;
                // Echo the selected room mode in 1007 header +0x34; the client
                // cross-checks that byte against app+0x750b and uses it to pick
                // the map-list group (0=Siege PVP, 1=PVM). Also choose a map id
                // that exists in that mode's group.
                map_id = default_map_for_mode(room_mode, common.map_id);
                room_info = payload::RoomInfo::new(room_name.clone());
                room_info.password = room_password;
                room_info.rank_lock_from = rank_lock_from;
                room_info.rank_lock_to = rank_lock_to;
                room_info.mode = room_mode;
                room_info.is_random_team = is_random_team;
                room_info.map_id = map_id;
                apply_map_rules(&mut room_info, map_id);

                let waiting_row = payload::WaitingRoomRow {
                    status: 1,
                    name: room_name.clone(),
                    players: 1,
                    players_max: room_info.max_players as u16,
                    rank_min: room_info.rank_lock_from as u32,
                    rank_max: room_info.rank_lock_to as u32,
                    has_password: !room_info.password.is_empty(),
                    mode: room_info.mode,
                    is_random_team: room_info.is_random_team,
                };
                let Some(room_index) = rooms.lock().unwrap().insert(waiting_row) else {
                    log::log("[GAME] !! waiting-room store is full; rejecting room create");
                    send(stream, OP_ROOM_CREATE_RES, &[0u8, 1, 0, 0])?;
                    continue;
                };
                current_room_index = Some(room_index);
                room_info.number = u32::from(room_index) + 1;

                log::log(&format!(
                    "[GAME] >> room-create request (name={room_name:?}, mode={room_mode}); \
                          assigned room_index={room_index}; sending 3006 (room creation \
                          response) + 1007 + 1008"
                ));

                // 3006 reply payload (client handler in lobby pump, opcode
                // 0xBBE; reads packet+0x100..):
                //   [0]    result: u8      -- 1 = success
                //   [1]    reason: u8      -- error code when result != 1,
                //           routed to FUN_0041cf80 -> MSG_LOBBY_* message
                //   [2..3] room_index: u16 LE -- on success stored to app+0x7038
                // Success path also calls FUN_00444b40 (proceed to room join).
                let res_3006 = [
                    1u8,  // result = success
                    0x00, // reason = none
                    (room_index & 0xff) as u8,
                    (room_index >> 8) as u8,
                ];
                send(stream, OP_ROOM_CREATE_RES, &res_3006)?;

                // send(
                //     stream,
                //     OP_GUILD_UPDATE,
                //     &payload::guild_update(&room_name, payload::GUILD_STATUS_IN_GUILD),
                // )?;

                // 1007 + 1008: confirmed answer to 2006 -- waiting-room roster
                // block + slot state. The game dispatcher (FUN_00450B90, case
                // 0x3EF/0x3F0) copies the raw payload with no flag byte: 973 B
                // to app+0x74D7 and 60 B to app+0x7514. The 1007 header
                // mirrors the 2006 request (name / password / rank lock /
                // random team); full layouts in GAME.md §3 and
                // payload::roster_block. Sent right after the 3006 ack so the
                // room page has a populated roster to render. The local player
                // is record 0 and the host (is_host = true -> row-0 Host badge).
                let roster = build_roster(common, room_info.max_players);
                let roster_payload = payload::roster_block(&roster, true, &room_info);
                let state_payload = payload::slot_state(&roster, &room_info);
                log::log(&format!(
                    "[GAME] >> sending 1007 (roster block {} B, {} player(s), \
                          room {:?}) + 1008 (slot state {} B)",
                    roster_payload.len(),
                    roster.len(),
                    room_info.name,
                    state_payload.len()
                ));
                send(stream, OP_ROOM_ROSTER, &roster_payload)?;
                send(stream, OP_SLOT_STATE, &state_payload)?;
            }
            OP_ROOM_JOIN_REQ => {
                // 2007 = room join request (joining an existing room from the
                // waiting-room list). UNVERIFIED PROBE: the payload layout is
                // not reversed yet -- the recv hexdump above is the ground
                // truth. Answer with 3007 (room join response), same ack shape
                // as 3006 ([result=1][reason=0][room_index u16 LE]); the client
                // pump treats 3006/3007 identically (success stores room_index
                // at app+0x7038, calls FUN_00444B40). Then push the room page
                // (3028 guild update + 1007 + 1008) like the confirmed 2006
                // flow. The local player joined, so they are not the host
                // (1007 is_host = 1).
                log::log(
                    "[GAME] >> room-join request (2007, UNVERIFIED PROBE payload); \
                          sending 3007 (room join response) + 3028 (guild update) + 1007 + 1008",
                );
                current_room_index = None;
                let room_index: u16 = 0;
                let res_3007 = [
                    1u8,  // result = success
                    0x00, // reason = none
                    (room_index & 0xff) as u8,
                    (room_index >> 8) as u8,
                ];
                send(stream, OP_ROOM_JOIN_RES, &res_3007)?;

                send(
                    stream,
                    OP_GUILD_UPDATE,
                    &payload::guild_update(&common.room, payload::GUILD_STATUS_IN_GUILD),
                )?;

                room_info = payload::RoomInfo::new(common.room.clone());
                room_info.is_modifiable = true;
                room_info.mode = 0;
                map_id = default_map_for_mode(0, common.map_id);
                room_info.map_id = map_id;
                apply_map_rules(&mut room_info, map_id);
                let roster = build_roster(common, room_info.max_players);
                let roster_payload = payload::roster_block(&roster, false, &room_info);
                let state_payload = payload::slot_state(&roster, &room_info);
                send(stream, OP_ROOM_ROSTER, &roster_payload)?;
                send(stream, OP_SLOT_STATE, &state_payload)?;
            }
            OP_GAME_START_REQ => {
                // 2010 = game start request (4 B payload), sent by the room-page
                // sender FUN_00467910 when the room-created flag (app2+0x804)
                // is set and mode != -1. USER-VERIFIED: the answer is 3010 and
                // on success the client proceeds to the hero-selection screen
                // (handler FUN_0046ADE0: payload[0]=1, payload[2..3] u16 map_id
                // -> app+0x750C/app+0x78A4; map_id must be nonzero and resolve
                // in the client map list; FUN_0046B1B0(0) shows hero selection).
                // No 1003 redirect happens here -- the game connection stays
                // open for hero selection (2016).
                log::log(&format!(
                    "[GAME] >> game start request (2010); sending 3010 \
                          (result=1, map_id={map_id})"
                ));
                send(stream, OP_GAME_START_RES, &payload::map_ack(map_id))?;
            }
            OP_MAP_SELECT_REQ => {
                // 2011 = map selection from the room-page map dropdown (send
                // site 0x46865D in FUN_00467910; payload [u16 map_id LE]).
                // USER-VERIFIED: the answer is 3011 (handler FUN_0040CE70 case
                // 0xBC3: payload[0]=1 -> app+0x750C = payload[2..3]). Echo the
                // requested map_id back in the ack.
                let requested_map_id = u16::from_le_bytes([
                    *packet.payload.first().unwrap_or(&0),
                    *packet.payload.get(1).unwrap_or(&0),
                ]);
                map_id = requested_map_id;
                room_info.map_id = requested_map_id;
                apply_map_rules(&mut room_info, requested_map_id);
                log::log(&format!(
                    "[GAME] >> map-select request (2011, map_id={requested_map_id}); \
                          sending 3011 (result=1, map_id={requested_map_id}) + 1007/1008 \
                          (waiting-room refresh with new map)"
                ));
                send(
                    stream,
                    OP_MAP_SELECT_RES,
                    &payload::map_ack(requested_map_id),
                )?;
                // 3011 handler (FUN_0040CE70 case 0xBC3) sets app+0x750C and,
                // when app+0x872C == 0, the refresh flag ctx+0x92C = 1. The
                // following 1007 handler consumes that flag and calls
                // FUN_0046A720 to redraw the room's map widget from the new
                // header map_id (+0x35); re-send the full room state so the
                // waiting room uses the selected map (and 2010 later echoes it).
                let roster = build_roster(common, room_info.max_players);
                send(
                    stream,
                    OP_ROOM_ROSTER,
                    &payload::roster_block(&roster, true, &room_info),
                )?;
                send(
                    stream,
                    OP_SLOT_STATE,
                    &payload::slot_state(&roster, &room_info),
                )?;
            }
            OP_LOBBY_EXIT_REQ => {
                // 2001 = exit-game request from the lobby (51 B payload,
                // send site 0x44482c). Answer 3001 (registered size 2);
                // FUN_00444c00 case 0xBB9 ignores the body and runs
                // FUN_00444b40 to leave the lobby/room screen.
                log::log(
                    "[GAME] >> lobby exit-game request (2001); sending 3001 \
                          (result=1)",
                );
                send(stream, OP_LOBBY_EXIT_RES, &payload::lobby_exit_ack())?;
            }
            OP_GAME_EXIT_REQ => {
                // 2008 = leave-room / in-game exit request (2 B payload = u16
                // room index; send sites 0x456cd3 in the gameplay screen tick
                // and 0x468c1a in the room-page tick). Answer 3008 (73 B):
                // [result=1][reserved=0] + 71 B room block -> app+0x7040;
                // gameplay pump FUN_00461030 copies the block and calls
                // FUN_00456510(0, 0), while lobby dispatcher FUN_004693E0
                // calls FUN_0046B1B0(1) to return to the waiting room.
                let room_index = u16::from_le_bytes([
                    *packet.payload.first().unwrap_or(&0),
                    *packet.payload.get(1).unwrap_or(&0),
                ]);
                if let Some(index) = current_room_index.take() {
                    rooms.lock().unwrap().remove(index);
                    log::log(&format!(
                        "[GAME] >> freed waiting-room index {index} (leave room)"
                    ));
                }
                log::log(&format!(
                    "[GAME] >> game/room exit request (2008, room_index={room_index}); \
                          sending 3008 (result=1 + 71 B room block)"
                ));
                let character = payload::Character::new(&common.character);
                send(
                    stream,
                    OP_GAME_EXIT_RES,
                    &payload::game_exit_ack(&common.room, &character),
                )?;
            }
            OP_HERO_SELECT_REQ => {
                // 2016 = hero-selection request (registered size 6), sent by
                // the Select button (send site FUN_0043EEB0, call at 0x43EFBD):
                // `[u16 team LE][u32 hero hash LE]`. The team word is the
                // sender's own team byte (MOVSX byte[app + slot*4 + 0x7515]);
                // the hash is 1 for Random or the hero-list entry value (+0x40).
                // USER-VERIFIED hashes: Random=1, Balohan=0x5FC2B39A,
                // Bloondy=0x6314B5B9, Asiz=0x69AB34F8, Isabelle=0x6EC19874,
                // Veron=0x7C3517C9, Stinger=0x6681D35A, Zenna=0x7C38FA89,
                // Belerop=0x6F3DAFC3, Lien=0x7C342EC4.
                // Answer (handler FUN_0043C770 case 0xBC8): 3016 [result=1]
                // sets the confirm flag (screen+0x9A0=1); then push 1019
                // (60 B) hero-state broadcast so the grid re-renders with the
                // picked hero (handler case 0x3FB copies the hashes into
                // screen+0x964 and re-renders). The local player is roster
                // record 0 -> slot 0.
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
                // Populate every occupied slot with a valid hero hash. The
                // client loading screen (FUN_0044b780) creates player hero
                // entities for all slots whose app+0x6638+slot*0xB8 hash is
                // nonzero, resolving the PVM-specific hero record and loading
                // its model before gameplay. Leaving slots 1..11 at zero
                // leaves their resources unloaded; a later 0x09 spawn with
                // the canonical hero hash then dereferences a null
                // resource+0x50 and crashes (FUN_0049CEF0).
                let occupied = (room_info.max_players as usize).min(12);
                for value in hero_hashes.iter_mut().take(occupied) {
                    *value = hero;
                }
                log::log(&format!(
                    "[GAME] >> hero-select request (2016, team={team}, hero=0x{hero:X}); \
                          assigning hero hash to {occupied} occupied slot(s); \
                          sending 3016 (result=1) + 1019 (hero state)"
                ));
                send(stream, OP_HERO_SELECT_RES, &payload::hero_select_ack())?;
                send(
                    stream,
                    OP_HERO_STATE,
                    &payload::hero_state(&hero_hashes, &hero_states),
                )?;

                send(
                    stream,
                    OP_GAME_REDIRECT,
                    &payload::game_redirect(&common.ip),
                )?;

                // 1020 = LOAD_GAME (hero-selection complete). The pump
                // (FUN_0043C770 case 0x3FC) copies the same 60 B hero-state
                // block, starts the fade-out and sets screen state 3; the
                // tick (FUN_0043B450 case 3) then closes the room connection
                // and spawns the loading/game screen.
                log::log("[GAME]     >> sending 1020 LOAD_GAME (hero-state block)");
                send(
                    stream,
                    OP_LOAD_GAME,
                    &payload::hero_state(&hero_hashes, &hero_states),
                )?;
            }
            OP_TEAM_CHAT => {
                // 1021 = team chat, 50 B: [u16 channel][char name;17][char
                // message;31]. Receive handler (case 0x3FD) mute-checks the
                // name (app+0x73A0, 15 x 0x11) then renders "name : message"
                // in the Team Chatting box. Echo the payload back verbatim so
                // the sender's own line appears.
                log::log(&format!(
                    "[GAME] >> team chat (1021); echoing {} B payload back as 1021",
                    packet.payload.len()
                ));
                send(stream, OP_TEAM_CHAT, &packet.payload)?;
            }
            OP_HERO_CANCEL_REQ => {
                // 2041 = hero-selection cancel (Cancel button, send site
                // ~0x43C050). Answer 3041 [result=1] (handler case 0xBE1):
                // clears the confirm flag (screen+0x9A0=0) and refreshes the
                // room/hero-select UI.
                // Also push a cleared 1019 hero-state block (all-zero hashes)
                // so the client wipes the picked hero off the selection grid
                // (handler case 0x3FB copies the hashes unconditionally).
                hero_hashes = [0u32; 12];
                log::log(
                    "[GAME] >> hero-select cancel (2041); sending 3041 (result=1) \
                          + 1019 (cleared hero state)",
                );
                send(stream, OP_HERO_CANCEL_RES, &payload::hero_select_ack())?;
                send(
                    stream,
                    OP_HERO_STATE,
                    &payload::hero_state(&hero_hashes, &hero_states),
                )?;
            }
            OP_ROOM_LIST_REQ => {
                // 1005 = room-list request: [u16 filter][u16 page] (0 = All,
                // 1 = W.R.; page 0-based). Answer with 1006 -- the raw 510 B
                // block (10 x 51 B rows) the pump copies to ctx+0x980 and
                // FUN_00445E00 renders into the lobby "Waiting Room" list.
                // USER-CONFIRMED as the message that populates that list.
                let filter = u16::from_le_bytes([
                    *packet.payload.first().unwrap_or(&0),
                    *packet.payload.get(1).unwrap_or(&0),
                ]);
                let page = u16::from_le_bytes([
                    *packet.payload.get(2).unwrap_or(&0),
                    *packet.payload.get(3).unwrap_or(&0),
                ]);
                // All tab (filter 0): 10 global slots per page with indices
                // page*10..page*10+9, including empty slots. W.R tab (filter 1):
                // only waiting non-full rooms, packed from row 0 with no gaps
                // (each row keeps its real store index); unused/out-of-range
                // rows are all-zero empty slots.
                let (body, visible) = if filter == 1 {
                    let waiting = rooms.lock().unwrap().waiting_rooms();
                    let start = page as usize * WAITING_ROOM_ROWS_PER_PAGE as usize;
                    let visible = waiting.len().saturating_sub(start).min(10);
                    (payload::waiting_room_filtered_page(page, &waiting), visible)
                } else {
                    let rows = rooms.lock().unwrap().page(page);
                    let visible = rows.iter().filter(|row| row.is_some()).count();
                    (payload::waiting_room_page(page, &rows), visible)
                };
                log::log(&format!(
                    "[GAME] >> room-list request (filter={filter}, page={page}); \
                          sending 1006 (waiting-room list, {visible} room(s))"
                ));
                send(stream, OP_WAITING_ROOM_LIST, &body)?;
            }
            OP_ROOM_CONTENT_REQ => {
                // Client entered the room page and asks for room content;
                // answer with the member list (sets ctx+0xB94 when in room).
                log::log("[GAME]     >> 3036 member list (2036 request)");
                send(
                    stream,
                    OP_ROOM_MEMBER_LIST,
                    &payload::member_list(std::slice::from_ref(&common.character)),
                )?;
            }
            opcode @ (2025 | 2035 | 2042 | 2046) => {
                // Room-page requests observed after 3005/3028; reply shapes
                // not reversed yet, log only so repeated sends stay visible.
                log::log(&format!(
                    "[GAME]     (room-page request {opcode}; reply shape unknown, no reply sent)"
                ));
            }
            OP_CHAT_USER_LIST_REFRESH_REQ => {
                // 2039 = chat user-list refresh; answer with 3039.
                log::log("[GAME] >> chat user-list refresh (2039); sending 3039");
                send(
                    stream,
                    OP_CHAT_USER_LIST_RES,
                    &payload::chat_user_list(1, &demo_chat_users()),
                )?;
            }
            OP_TUTORIAL_CANCEL => log::log(
                "[GAME] >> tutorial-cancel notice (27); client persists \
                 TUTORIAL_CANCEL=TRUE itself, no reply needed",
            ),
            OP_TUTORIAL_REQ => log::log(
                "[GAME] >> tutorial-start request (1067); mission runs solo, \
                 no reply needed",
            ),
            OP_RESULT_REQ => {
                // Until a 1070 arrives the result screen's phase stays 0 and
                // its buttons do nothing. 1014 lands the room/score/card data
                // and re-renders; 1070 [0x19] flips to phase 4 (exit-ready).
                log::log(
                    "[GAME] >> tutorial result request (1069); answering \
                          1014 (result data) then 1070 [0x19] (exit-ready)",
                );
                send(
                    stream,
                    OP_RESULT_DATA,
                    &payload::result_data(
                        &common.room,
                        &payload::Character::new(&common.character),
                        0,
                        1,
                    ),
                )?;
                send(stream, OP_RESULT_GO, &[0x19])?;
            }
            OP_STAGE_SYNC => {
                // 1015 multiplexed stage sync. On the loading screen the client
                // sends a 20 B sub-0 handshake, then 12 B sub-2 packets (~every
                // 500 ms) carrying its own progress value; sub-1 packets are
                // chat. After loading, the same opcode carries gameplay
                // command batches. REACTIVE replies (no fixed ticks):
                // sub-0 -> sub-0 load-complete for ALL 12 slots (this unlocks
                // the client's bottom bar), sub-2 -> sub-2 echo of the
                // received value for ALL 12 slots (simulates the fake players
                // loading in sync with the local player).
                let g = |off: usize| -> u32 {
                    u32::from_le_bytes([
                        *packet.payload.get(off).unwrap_or(&0),
                        *packet.payload.get(off + 1).unwrap_or(&0),
                        *packet.payload.get(off + 2).unwrap_or(&0),
                        *packet.payload.get(off + 3).unwrap_or(&0),
                    ])
                };
                let sub = g(0x00);
                // After 1012 the client leaves the loading screen and 1015
                // switches to the gameplay command-batch framing
                // (`FUN_00461030` -> `FUN_0048d4b0`). A loading sub 0/1/2 has
                // bytes +2..+3 zero; the gameplay batch header carries the
                // command count/slot and a nonzero +2..+3 field.
                let looks_like_loading = sub <= 2
                    && packet.payload.get(2) == Some(&0)
                    && packet.payload.get(3) == Some(&0);
                if entered && !looks_like_loading {
                    let count = *packet.payload.first().unwrap_or(&0) as usize;
                    let sender_slot = *packet.payload.get(1).unwrap_or(&0);
                    let mut off = 0x08usize;
                    let mut types = Vec::new();
                    let mut echo_cmds: Vec<Vec<u8>> = Vec::new();
                    let mut confirm = false;
                    for _ in 0..count {
                        let Some(&typ) = packet.payload.get(off) else {
                            break;
                        };
                        let clen = *packet.payload.get(off + 1).unwrap_or(&1) as usize;
                        let end = (off + clen).min(packet.payload.len());
                        types.push(format!("0x{typ:02X}@{clen}"));
                        if typ == 0x14 && packet.payload.get(off + 2) == Some(&0x0a) {
                            let word4 = u16::from_le_bytes([
                                *packet.payload.get(off + 4).unwrap_or(&0),
                                *packet.payload.get(off + 5).unwrap_or(&0),
                            ]);
                            let word6 = u16::from_le_bytes([
                                *packet.payload.get(off + 6).unwrap_or(&0),
                                *packet.payload.get(off + 7).unwrap_or(&0),
                            ]);
                            if word4 == 1 && word6 == 0xffff {
                                confirm = true;
                            }
                            // Ready/confirm commands are control commands
                            // handled by the server broadcasts below; do not
                            // echo them back (they are not player actions).
                        } else if end > off + 2 {
                            echo_cmds.push(packet.payload[off..end].to_vec());
                        }
                        off += clen.max(1);
                    }
                    let batch_time = f32::from_le_bytes([
                        *packet.payload.get(4).unwrap_or(&0),
                        *packet.payload.get(5).unwrap_or(&0),
                        *packet.payload.get(6).unwrap_or(&0),
                        *packet.payload.get(7).unwrap_or(&0),
                    ]);
                    log::log(&format!(
                        "[GAME]     1015 gameplay command batch: slot={sender_slot}, count={count}, commands={types:?}"
                    ));
                    if !gameplay_ready_sent {
                        gameplay_ready_sent = true;
                        let cmds: Vec<Vec<u8>> =
                            (0..12u16).map(payload::gameplay_slot_ready).collect();
                        log::log(
                            "[GAME]     >> broadcasting 1015 gameplay ready command 0x14 subtype 10 for slots 0..11 (starts match on all clients)",
                        );
                        send(
                            stream,
                            OP_STAGE_SYNC,
                            &payload::gameplay_command_batch(0, &cmds),
                        )?;
                    }
                    if confirm && !gameplay_confirm_sent {
                        gameplay_confirm_sent = true;
                        log::log(
                            "[GAME]     >> client all-ready confirm received; sending 1015 confirm command 0x14 subtype 10 word4=1 slot=0xFFFF (hides waiting dialog, enters gameplay state 1)",
                        );
                        send(
                            stream,
                            OP_STAGE_SYNC,
                            &payload::gameplay_command_batch(0, &[payload::gameplay_confirm()]),
                        )?;
                    }
                    // In network mode the client sends its gameplay action
                    // commands (0x00 move, 0x0A/0x0C skill/state, 0x09 effect,
                    // 0x1E heartbeat, ...) to the server instead of queuing
                    // them locally. Relay them back (same header clock) so
                    // the local wire decoder executes them.
                    if !echo_cmds.is_empty() {
                        log::log(&format!(
                            "[GAME]     >> echoing {} gameplay command(s) back to client (time={batch_time})",
                            echo_cmds.len()
                        ));
                        send(
                            stream,
                            OP_STAGE_SYNC,
                            &payload::gameplay_command_batch_with_time(0, batch_time, &echo_cmds),
                        )?;
                    }
                    // Player heroes are created client-side during the
                    // loading screen from the 1019/1020 hero-state hashes
                    // (FUN_0044b780 creates entities for every slot whose
                    // hash is nonzero). Do NOT spawn player entities again
                    // with 1015 command 0x09: on PVM maps the canonical
                    // hero hash resolves to a record whose model pointer
                    // (+0x50) was never loaded (the loader resolved the PVM
                    // variant instead), so FUN_0049CEF0 would fault.
                    continue;
                }
                let slot = g(0x04);
                match sub {
                    0 => {
                        log::log(&format!(
                            "[GAME]     1015 sub0 handshake (slot={slot}, a={}, b={}); >> replying sub0 load-complete for all 12 slots",
                            g(0x0C),
                            g(0x10)
                        ));
                        for done in 0..12u32 {
                            send(stream, OP_STAGE_SYNC, &payload::load_slot_done(done, 1, 1))?;
                        }
                    }
                    1 => {
                        let text = ansi_field(&packet.payload, 0x0C, 64);
                        log::log(&format!(
                            "[GAME]     1015 sub1 chat from slot {slot}: {text:?}; echoing back"
                        ));
                        send(stream, OP_STAGE_SYNC, &packet.payload)?;
                    }
                    2 => {
                        let value = f32::from_le_bytes([
                            *packet.payload.get(0x08).unwrap_or(&0),
                            *packet.payload.get(0x09).unwrap_or(&0),
                            *packet.payload.get(0x0A).unwrap_or(&0),
                            *packet.payload.get(0x0B).unwrap_or(&0),
                        ]);
                        log::log(&format!(
                            "[GAME]     1015 sub2 progress slot={slot} value={value}; >> echoing sub2 for all 12 slots"
                        ));
                        for echo in 0..12u32 {
                            send(stream, OP_STAGE_SYNC, &payload::load_progress(echo, value))?;
                        }
                        // End-of-loading: the client never transitions by
                        // itself, so once its reported progress is complete,
                        // fire the entry pair once. 1023's u16 must equal the
                        // local slot (0) so the client sets `app2+0x804=1`;
                        // 1012 word=0 sets loading-screen state 3.
                        if !entered && value >= 100.0 {
                            entered = true;
                            log::log(
                                "[GAME]     >> loading complete: >> 1023 word=0 (local-slot latch) + 1012 word=0 (game entry)",
                            );
                            send(stream, OP_LOCAL_SLOT_LATCH, &0u16.to_le_bytes())?;
                            send(stream, OP_LOADING_COMPLETE, &0u16.to_le_bytes())?;
                            broadcast_player_presence(stream, common, &room_info, &hero_hashes)?;
                        }
                    }
                    other => log::log(&format!("[GAME]     1015 unknown sub={other}")),
                }
            }
            OP_GAME_ENTER_ACK => {
                // 1011: client gameplay-enter ack (2 B word), sent right after
                // it processes 1012. The loading pump ignores replies once
                // screen state >= 3; push presence again so any still-live
                // state machine sees all slots occupied.
                let word = u16::from_le_bytes([
                    *packet.payload.first().unwrap_or(&0),
                    *packet.payload.get(1).unwrap_or(&0),
                ]);
                log::log(&format!(
                    "[GAME]     1011 gameplay-enter ack (word={word}); >> broadcasting player presence (1019+1008)"
                ));
                broadcast_player_presence(stream, common, &room_info, &hero_hashes)?;
            }
            other => log::log(&format!("[GAME]     (unhandled opcode {other})")),
        }
    }
    log::log("[GAME] connection closed by client");
    Ok(())
}

/// Run the game server until the process is killed.
pub fn run(args: Args) -> io::Result<()> {
    log::log(&"=".repeat(70));
    log::log("DAL mock GAME server");
    log::log(&format!("  game port  : {}", args.port));
    log::log(&"=".repeat(70));

    let listener = net::bind_listener(args.port, "GAME");
    let common = Arc::new(args.common);
    let rooms = Arc::new(Mutex::new(WaitingRoomStore::new()));
    let handler: net::listener::ConnectionHandler =
        Arc::new(move |stream, addr| handle(stream, addr, Arc::clone(&common), Arc::clone(&rooms)));
    net::listener::accept_loop(listener, "GAME", handler)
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
        assert!(!listed_on_wr_tab(&row(0, 0, 12))); // empty
        assert!(!listed_on_wr_tab(&row(1, 0, 12))); // empty player count
        assert!(!listed_on_wr_tab(&row(1, 12, 12))); // full
        assert!(!listed_on_wr_tab(&row(2, 3, 12))); // playing
    }
}
