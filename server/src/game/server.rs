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
use std::time::{Duration, Instant};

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
    OP_CHALLENGE, OP_CHANGE_TEAM_REQ, OP_CHANGE_TEAM_RES, OP_CHAT_RESTRICT,
    OP_CHAT_LINE, OP_CHAT_UNRESTRICT, OP_CHAT_USER_LIST_REFRESH_REQ,
    OP_CHAT_USER_LIST_RES, OP_CLOSE_SLOT_REQ,
    OP_CLOSE_SLOT_RES, OP_ENTER_LOBBY_RES,
    OP_GAME_ENTER_ACK, OP_GAME_EXIT_REQ, OP_GAME_EXIT_RES, OP_GAME_REDIRECT, OP_GAME_START_REQ,
    OP_GAME_START_RES, OP_LOBBY_CHAT_REQ, OP_GUILD_UPDATE, OP_HERO_CANCEL_REQ, OP_HERO_CANCEL_RES,
    OP_HERO_SELECT_REQ, OP_HERO_SELECT_RES, OP_HERO_STATE, OP_KEY_EXCHANGE, OP_LOADING_COMPLETE,
    OP_LOAD_GAME, OP_LOBBY_EXIT_REQ, OP_LOBBY_EXIT_RES, OP_LOBBY_JOIN_REQ, OP_LOCAL_SLOT_LATCH,
    OP_MAP_SELECT_REQ, OP_MAP_SELECT_RES, OP_MATCH_END, OP_MODIFY_ROOM_REQ, OP_MODIFY_ROOM_RES,
    OP_PLAYER_INFO, OP_PLAYER_LEAVE,
    OP_QUICK_JOIN_REQ, OP_QUICK_JOIN_RES, OP_READY_REQ, OP_RESULT_DATA, OP_RESULT_GO,
    OP_RESULT_REQ, OP_RESULT_SUBMIT, OP_ROOM_CONTENT_REQ, OP_ROOM_CREATE_REQ, OP_ROOM_CREATE_RES,
    OP_ROOM_JOIN_REQ, OP_ROOM_JOIN_RES, OP_ROOM_LIST_REQ, OP_ROOM_MEMBER_LIST,
    OP_ROOM_PLAYER_BAN, OP_ROOM_ROSTER, OP_ROOM_ROW_TABLE, OP_SLOT_STATE, OP_STAGE_SYNC, OP_TEAM_CHAT_REQ,
    OP_TIME_LIMIT_REQ, OP_WHISPER_REQ,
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
/// Hero-selection phase timeout; players who have not picked by then are
/// assigned a random hero.
const HERO_SELECT_TIMEOUT: Duration = Duration::from_secs(65);
/// Loading-screen deadline after 1020; players that do not send 1011 are
/// dropped from the match and remaining loaded players are released.
const LOADING_TIMEOUT: Duration = Duration::from_secs(60);
/// Chat rate limit / anti-spam settings.
const CHAT_MIN_INTERVAL: Duration = Duration::from_millis(1000);
const CHAT_SPAM_WINDOW: Duration = Duration::from_secs(5);
const CHAT_SPAM_STRIKES: u8 = 3;
const CHAT_MUTE_DURATION: Duration = Duration::from_secs(60);
const CHAT_MAX_MESSAGE_BYTES: usize = 200;
/// Match-result War Point award: fixed participation base plus the local
/// match-score dword at 1013 payload `+0x14` (clamped to the client's 6000
/// score cap). PVP/PVM only; tutorial (mode 2) awards none.
const MATCH_BASE_WAR_POINTS: i64 = 100;
const MATCH_MAX_SCORE_BONUS: i64 = 6000;

fn match_war_point_reward(payload: &[u8]) -> i64 {
    let score = if payload.len() >= 0x18 {
        u32::from_le_bytes([
            payload[0x14],
            payload[0x15],
            payload[0x16],
            payload[0x17],
        ])
        .min(MATCH_MAX_SCORE_BONUS as u32) as i64
    } else {
        0
    };
    MATCH_BASE_WAR_POINTS + score
}
/// Fallback timeout for a pending result when a player leaves during a match.
const RESULT_TIMEOUT: Duration = Duration::from_secs(45);
/// Pending draw request lifetime (client countdown is 30 s; leave a small
/// grace period for the client's own decline/timeout command to arrive).
const DRAW_REQUEST_TIMEOUT: Duration = Duration::from_secs(35);
/// Fallback delay for collecting `1035` match-end notices / resetting a room
/// after a draw or auto-cancel.
const DRAW_END_TIMEOUT: Duration = Duration::from_millis(2000);
/// Delay before pushing the refreshed waiting-room roster after the client's
/// ~0.8 s gameplay fade into the waiting-room page.
const DRAW_RESET_REFRESH_DELAY: Duration = Duration::from_millis(1000);
/// Hard PLAYING safety caps (measured from gameplay entry).
const PLAYING_TIMEOUT_PVP: Duration = Duration::from_secs(2 * 60 * 60);
const PLAYING_TIMEOUT_PVM: Duration = Duration::from_secs(12 * 60 * 60);
/// Remaining-time warning thresholds in seconds (descending).
const PVP_WARNING_THRESHOLDS: &[u64] = &[600, 300, 60, 10];
const PVM_WARNING_THRESHOLDS: &[u64] = &[3600, 600, 300, 60, 10];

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
struct DrawPending {
    requester_slot: u8,
    accepted: [bool; payload::ROSTER_SLOTS],
    deadline: Instant,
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
    /// Serialized per-game state for the current match.
    hero_picks: [u32; payload::ROSTER_SLOTS],
    hero_phase_active: bool,
    hero_phase_id: u64,
    loading_progress: [f32; payload::ROSTER_SLOTS],
    loading_done: [bool; payload::ROSTER_SLOTS],
    loading_active: bool,
    entry_sent: bool,
    /// Roster snapshot of the current match, including players that left
    /// mid-game, so result-screen 1007/1014 data stays complete until the
    /// match is finished and the room is reset to WAITING.
    match_slots: [Option<MemberInfo>; payload::ROSTER_SLOTS],
    match_teams: [u8; payload::ROSTER_SLOTS],
    /// Active slots that have submitted their 1013 result payload.
    result_submitted: [bool; payload::ROSTER_SLOTS],
    /// Hard PLAYING deadline (set once all players enter gameplay).
    playing_deadline: Option<Instant>,
    /// Bitmask of playing warning thresholds already sent.
    playing_warnings_sent: u8,
    /// Fallback deadline for completing the result phase after a leave.
    result_deadline: Option<Instant>,
    /// Per-slot draw request entitlement used in the current match. Only
    /// initiating a request consumes it; accepting/declining another
    /// player's draw does not.
    draw_request_used: [bool; payload::ROSTER_SLOTS],
    draw_pending: Option<DrawPending>,
    /// Active slots that reported the client's `1035` match-end notice.
    draw_end_notices: [bool; payload::ROSTER_SLOTS],
    draw_end_deadline: Option<Instant>,
    /// Per-slot pause entitlement used in the current match (one pause per
    /// player, except solo PVM/tutorial which are unlimited).
    pause_used: [bool; payload::ROSTER_SLOTS],
    paused: bool,
    paused_by: Option<u8>,
    /// account_id -> host client_id that issued the kick; cleared when the host changes.
    banned_accounts: HashMap<i64, u64>,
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
            hero_picks: [0u32; payload::ROSTER_SLOTS],
            hero_phase_active: false,
            hero_phase_id: 0,
            loading_progress: [0.0f32; payload::ROSTER_SLOTS],
            loading_done: [false; payload::ROSTER_SLOTS],
            loading_active: false,
            entry_sent: false,
            match_slots: std::array::from_fn(|_| None),
            match_teams: [0u8; payload::ROSTER_SLOTS],
            result_submitted: [false; payload::ROSTER_SLOTS],
            playing_deadline: None,
            playing_warnings_sent: 0,
            result_deadline: None,
            draw_request_used: [false; payload::ROSTER_SLOTS],
            draw_pending: None,
            draw_end_notices: [false; payload::ROSTER_SLOTS],
            draw_end_deadline: None,
            pause_used: [false; payload::ROSTER_SLOTS],
            paused: false,
            paused_by: None,
            banned_accounts: HashMap::new(),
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
        let old_host = self.host_client;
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
        if old_host != self.host_client {
            self.banned_accounts.clear();
        }
    }

    fn is_banned(&self, account_id: i64) -> bool {
        let Some(host) = self.host_client else {
            return false;
        };
        self.banned_accounts.get(&account_id) == Some(&host)
    }

    fn valid_map_for_mode(mode: u8, map_id: u16) -> bool {
        match mode {
            0 => matches!(map_id, 0..=4),
            1 => matches!(map_id, 5..=7),
            2 => map_id == 1000,
            _ => false,
        }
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
        if self.info.mode == 1 {
            // PVM maps have a single map faction (camp); every occupied
            // slot must use that team byte so hero-select shows the right
            // faction and hero-pool validation uses the same side.
            let camp = self.info.camp & 1;
            for team in self.teams.iter_mut() {
                *team = camp;
            }
        } else {
            for i in 0..payload::ROSTER_SLOTS {
                if self.slots[i].is_none() && !self.closed[i] {
                    self.teams[i] = default_slot_team(i, &self.info);
                }
            }
        }
        self.refresh_host();
    }

    /// Reset every slot (including occupied ones) to the default PVP team
    /// halves. Used when switching modes into PVP so slots that carried a
    /// PVM camp byte do not leave the teams unbalanced.
    fn reset_teams_to_defaults(&mut self) {
        for i in 0..payload::ROSTER_SLOTS {
            self.teams[i] = default_slot_team(i, &self.info);
        }
        self.refresh_host();
    }

    /// Reconcile members after a map change shrinks the player cap (for
    /// example 12-player PVM maps -> 6-player Road to the Kingdom). Reopens
    /// all visible first-team slots, moves hidden-slot members into free
    /// visible slots, and kicks overflow while always keeping the host.
    /// Returns the removed `(slot, member)` pairs so the caller can notify
    /// the kicked clients.
    fn fit_members_to_visible_slots(&mut self) -> Vec<(usize, MemberInfo)> {
        let max = self.max_players();
        let mut kicked = Vec::new();
        for slot in 0..max {
            self.closed[slot] = false;
        }

        // A room created in PVP can have its host on the second team (slot
        // >= 6). Keep the host visible even when the first-team range is
        // full by evicting the highest-slot non-host member.
        if let Some(host) = self.host_client {
            if let Some(host_slot) = self.slot_of(host) {
                if host_slot >= max {
                    let target = (0..max).find(|&slot| self.slots[slot].is_none());
                    let target = target.or_else(|| {
                        let evict_slot = (0..max).rev().find(|&slot| {
                            self.slots[slot]
                                .as_ref()
                                .is_some_and(|member| member.client_id != host)
                        })?;
                        let evicted = self.slots[evict_slot].take().unwrap();
                        self.ready[evict_slot] = 0;
                        self.teams[evict_slot] = default_slot_team(evict_slot, &self.info);
                        kicked.push((evict_slot, evicted));
                        Some(evict_slot)
                    });
                    if let Some(target) = target {
                        let member = self.slots[host_slot].take().unwrap();
                        let was_ready = self.ready[host_slot];
                        self.ready[host_slot] = 0;
                        self.teams[host_slot] = default_slot_team(host_slot, &self.info);
                        self.slots[target] = Some(member);
                        self.ready[target] = was_ready;
                        self.teams[target] = default_slot_team(target, &self.info);
                    }
                }
            }
        }

        // Pack remaining hidden-slot members into free first-team slots in
        // ascending slot order; once all visible slots are filled, kick the
        // rest.
        for old_slot in max..payload::ROSTER_SLOTS {
            let Some(member) = self.slots[old_slot].take() else {
                continue;
            };
            let was_ready = self.ready[old_slot];
            self.ready[old_slot] = 0;
            self.teams[old_slot] = default_slot_team(old_slot, &self.info);
            let free = (0..max).find(|&slot| self.slots[slot].is_none());
            if let Some(new_slot) = free {
                self.slots[new_slot] = Some(member);
                self.ready[new_slot] = was_ready;
                self.teams[new_slot] = default_slot_team(new_slot, &self.info);
            } else {
                kicked.push((old_slot, member));
            }
        }
        self.refresh_host();
        kicked
    }

    fn is_solo_pvm(&self) -> bool {
        self.info.mode == 1 && self.occupied_slots().len() <= 1
    }

    fn pause_unlimited(&self) -> bool {
        self.info.mode == 2 || self.is_solo_pvm()
    }

    fn using_match_roster(&self) -> bool {
        self.status == 2 && self.match_slots.iter().any(|slot| slot.is_some())
    }

    fn snapshot_match(&mut self) {
        self.match_slots = self.slots.clone();
        self.match_teams = self.teams;
        self.result_submitted = [false; payload::ROSTER_SLOTS];
        self.playing_deadline = None;
        self.playing_warnings_sent = 0;
        self.result_deadline = None;
        self.draw_request_used = [false; payload::ROSTER_SLOTS];
        self.draw_pending = None;
        self.draw_end_notices = [false; payload::ROSTER_SLOTS];
        self.draw_end_deadline = None;
        self.pause_used = [false; payload::ROSTER_SLOTS];
        self.paused = false;
        self.paused_by = None;
    }

    fn start_playing_clock(&mut self) {
        let timeout = match self.info.mode {
            0 => Some(PLAYING_TIMEOUT_PVP),
            1 => Some(PLAYING_TIMEOUT_PVM),
            _ => None,
        };
        self.playing_deadline = timeout.map(|duration| Instant::now() + duration);
        self.playing_warnings_sent = 0;
        self.result_deadline = None;
    }

    fn arm_result_deadline(&mut self) {
        if self.result_deadline.is_none() {
            self.result_deadline = Some(Instant::now() + RESULT_TIMEOUT);
        }
    }

    fn finish_match(&mut self) {
        self.match_slots = std::array::from_fn(|_| None);
        self.match_teams = [0u8; payload::ROSTER_SLOTS];
        self.result_submitted = [false; payload::ROSTER_SLOTS];
        self.playing_deadline = None;
        self.playing_warnings_sent = 0;
        self.result_deadline = None;
        self.draw_request_used = [false; payload::ROSTER_SLOTS];
        self.draw_pending = None;
        self.draw_end_notices = [false; payload::ROSTER_SLOTS];
        self.draw_end_deadline = None;
        self.pause_used = [false; payload::ROSTER_SLOTS];
        self.paused = false;
        self.paused_by = None;
        self.hero_hashes = [0u32; 12];
        self.hero_picks = [0u32; payload::ROSTER_SLOTS];
        self.hero_phase_active = false;
        self.loading_progress = [0.0f32; payload::ROSTER_SLOTS];
        self.loading_done = [false; payload::ROSTER_SLOTS];
        self.loading_active = false;
        self.entry_sent = false;
        self.ready = [0u8; payload::ROSTER_SLOTS];
        self.status = 1;
        self.sync_teams();
    }

    fn waiting_row(&self) -> payload::WaitingRoomRow {
        let max = self.max_players();
        let closed = (0..max).filter(|&index| self.closed[index]).count();
        let players_max = (self.info.max_players as usize)
            .saturating_sub(closed)
            .clamp(self.member_count(), payload::ROSTER_SLOTS) as u16;
        payload::WaitingRoomRow {
            status: self.status,
            name: self.info.name.clone(),
            players: self.member_count() as u16,
            players_max,
            rank_min: self.info.rank_lock_from as u32,
            rank_max: self.info.rank_lock_to as u32,
            has_password: !self.info.password.is_empty(),
            mode: self.info.mode,
            // PVP-only preference: preserve it internally across mode
            // switches, but do not advertise/apply it in PVM.
            is_random_team: self.info.mode == 0 && self.info.is_random_team,
        }
    }

    fn build_payloads(&self) -> (Vec<u8>, Vec<u8>) {
        let use_match = self.using_match_roster();
        let players: Vec<Character> = (0..payload::ROSTER_SLOTS)
            .map(|slot| {
                let member = if use_match {
                    self.match_slots[slot].as_ref()
                } else {
                    self.slots[slot].as_ref()
                };
                member
                    .map(|m| m.character.to_wire())
                    .unwrap_or_else(|| Character::new(""))
            })
            .collect();
        let mut wire_info = self.info.clone();
        if wire_info.mode != 0 {
            wire_info.is_random_team = false;
        }
        let mut roster = payload::roster_block(&players, true, &wire_info);
        let mut state = vec![0u8; payload::ROSTER_SLOTS * 5];
        let max = self.max_players();
        for index in 0..payload::ROSTER_SLOTS {
            let member = if use_match {
                self.match_slots[index].as_ref()
            } else {
                self.slots[index].as_ref()
            };
            let occ = member.is_some();
            let entry = if occ {
                let team = if use_match {
                    self.match_teams[index]
                } else {
                    self.teams[index]
                };
                let ready = if use_match { 0 } else { self.ready[index] };
                [2u8, team, ready, 0, 0]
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
            if matches!(fallback, 1..=4) {
                fallback // 0 = Random Map by default; --map-id can force a PVP map
            } else {
                0
            }
        }
    }
}

/// Concrete map for a Random Map (id 0) selection at game start. All PVP
/// maps (1 First Blood, 2 Bridgehead, 3 InnerShrine, 4 Neo Frontier) share
/// the 12-player/camp-2 rules; PVM defaults to map 5 to keep the
/// already-advertised camp/team bytes consistent; tutorial is 1000.
fn resolve_random_map(mode: u8) -> u16 {
    match mode {
        1 => 5,
        2 => 1000,
        _ => {
            const PVP_MAPS: [u16; 4] = [1, 2, 3, 4];
            let idx = random::bytes(1)[0] as usize % PVP_MAPS.len();
            PVP_MAPS[idx]
        }
    }
}

/// Per-map `(max_players, camp)`.
fn map_rules(map_id: u16) -> (u8, u8) {
    match map_id {
        1..=4 => (12, 2),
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

#[derive(Clone, Copy)]
struct RoomListView {
    filter: u16,
    page: u16,
}

struct ClientEntry {
    stream: Arc<Mutex<TcpStream>>,
    account_id: i64,
    username: String,
    character_name: String,
    /// Current persisted character profile selected on 2005. Kept in sync
    /// with storage by `sync_live_characters` so admin changes (rank, CRA,
    /// etc.) reach already-connected game sessions and rooms without relogin.
    character: Option<CharacterRecord>,
    token: [u8; 16],
    /// Set when a new match starts so the session thread clears its per-game
    /// latches before processing its next packet (needed for non-host and
    /// timed-out players that may not send 2016).
    reset_game_state: bool,
    /// Last room-list tab/page this client requested (1005), used to push
    /// unsolicited 1006 refreshes only when the visible page changed.
    room_list_view: Option<RoomListView>,
    /// Last 1006 body sent for `room_list_view`, to avoid redundant pushes.
    room_list_last: Vec<u8>,
    chat_last_at: Option<Instant>,
    chat_spam_window_start: Option<Instant>,
    chat_spam_strikes: u8,
    chat_muted_until: Option<Instant>,
}

struct ServerState {
    storage: Arc<dyn Storage>,
    common: Arc<CommonArgs>,
    rooms: Mutex<WaitingRoomStore>,
    clients: Mutex<HashMap<u64, ClientEntry>>,
    active_sessions: Mutex<HashSet<String>>,
    next_client_id: AtomicU64,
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

fn client_connection(
    state: &ServerState,
    client_id: u64,
) -> Option<(Arc<Mutex<TcpStream>>, [u8; 16])> {
    state
        .clients
        .lock()
        .unwrap()
        .get(&client_id)
        .map(|c| (Arc::clone(&c.stream), c.token))
}

fn valid_room_mode(mode: u8) -> bool {
    mode <= 1
}

/// Active rank restriction when both bounds are valid `1..=100` and ordered.
/// Zero/zero or any invalid range means no restriction.
fn rank_lock_range(from: u16, to: u16) -> Option<(u16, u16)> {
    if from == 0 || to == 0 || from > to || from > 100 || to > 100 {
        None
    } else {
        Some((from, to))
    }
}

fn rank_allowed(from: u16, to: u16, rank: u16) -> bool {
    match rank_lock_range(from, to) {
        Some((lo, hi)) => rank >= lo && rank <= hi,
        None => true,
    }
}

/// A room has an actual rank restriction unless its range is absent
/// (`0/0` / invalid) or the client's "no restriction" default `1..=100`.
fn has_rank_restriction(from: u16, to: u16) -> bool {
    matches!(rank_lock_range(from, to), Some(range) if range != (1, 100))
}

fn chat_name_field(name: &str) -> [u8; 17] {
    let mut field = [0u8; 17];
    let bytes = name.as_bytes();
    let len = bytes.len().min(16);
    field[..len].copy_from_slice(&bytes[..len]);
    field
}

/// Extract a validated NUL-terminated chat message at `msg_offset`. Rejects
/// oversized, unterminated, empty, or control-character payloads.
fn extract_chat_message(payload: &[u8], msg_offset: usize) -> Option<Vec<u8>> {
    if payload.len() < msg_offset + 1 {
        return None;
    }
    let rest = &payload[msg_offset..];
    if rest.len() > CHAT_MAX_MESSAGE_BYTES + 1 {
        return None;
    }
    let nul = rest.iter().position(|&b| b == 0)?;
    if nul == 0 || nul > CHAT_MAX_MESSAGE_BYTES {
        return None;
    }
    if rest[nul + 1..].iter().any(|&b| b != 0) {
        return None;
    }
    let message = &rest[..nul];
    if message.iter().any(|&b| b < 0x20) {
        return None;
    }
    if message.iter().all(|&b| b == b' ') {
        return None;
    }
    Some(message.to_vec())
}

fn parse_lobby_chat(payload: &[u8]) -> Option<Vec<u8>> {
    // [name;17 bytes][message; NUL-terminated]; name is ignored/rewritten by
    // the server so long client names cannot bypass validation.
    if payload.len() < 18 {
        return None;
    }
    extract_chat_message(payload, 17)
}

fn parse_team_chat_req(payload: &[u8]) -> Option<Vec<u8>> {
    // [u16 channel][name;17 bytes][message; NUL-terminated]; channel/name are
    // rewritten from authenticated session/room state.
    if payload.len() < 20 {
        return None;
    }
    extract_chat_message(payload, 19)
}

/// Parse a 2026 whisper: `[sender;17][target;17][NUL-terminated message]`.
/// The sender field is ignored/rewritten from the authenticated character;
/// only the target name and validated message are returned.
fn parse_whisper_req(payload: &[u8]) -> Option<(String, Vec<u8>)> {
    if payload.len() < 35 {
        return None;
    }
    let target_field = &payload[17..34];
    let end = target_field.iter().position(|&b| b == 0).unwrap_or(17);
    let target_bytes = &target_field[..end];
    if target_bytes.is_empty()
        || target_bytes
            .iter()
            .any(|&b| b < 0x20 || b == 0x7f || b == b' ')
    {
        return None;
    }
    let target = String::from_utf8_lossy(target_bytes).into_owned();
    let message = extract_chat_message(payload, 34)?;
    Some((target, message))
}

/// Locate a connected game client by character name (exact match first, then
/// case-insensitive), excluding the sender. Returns `(client_id, name, stream)`.
fn whisper_target(
    state: &ServerState,
    sender_id: u64,
    target: &str,
) -> Option<(u64, String, Arc<Mutex<TcpStream>>)> {
    let clients = state.clients.lock().unwrap();
    let mut case_insensitive = None;
    for (&id, entry) in clients.iter() {
        if id == sender_id || entry.character_name.is_empty() {
            continue;
        }
        if entry.character_name == target {
            return Some((
                id,
                entry.character_name.clone(),
                Arc::clone(&entry.stream),
            ));
        }
        if case_insensitive.is_none() && entry.character_name.eq_ignore_ascii_case(target) {
            case_insensitive = Some((
                id,
                entry.character_name.clone(),
                Arc::clone(&entry.stream),
            ));
        }
    }
    case_insensitive
}

fn build_lobby_chat(name: &str, message: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(17 + message.len() + 1);
    out.extend_from_slice(&chat_name_field(name));
    out.extend_from_slice(message);
    out.push(0);
    out
}

/// Shared wire layout for `OP_TEAM_CHAT_REQ` (1021) and `OP_CHAT_LINE`
/// (3026): `[u16 channel][name;17][NUL-terminated message]`.
fn build_channel_chat(channel: u16, name: &str, message: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + 17 + message.len() + 1);
    out.extend_from_slice(&channel.to_le_bytes());
    out.extend_from_slice(&chat_name_field(name));
    out.extend_from_slice(message);
    out.push(0);
    out
}

/// Team-chat reply/relay payload for `OP_TEAM_CHAT_REQ` (1021).
fn build_team_chat(channel: u16, name: &str, message: &[u8]) -> Vec<u8> {
    build_channel_chat(channel, name, message)
}

/// Server chat line payload for `OP_CHAT_LINE` (3026).
fn build_chat_line(channel: u16, name: &str, message: &[u8]) -> Vec<u8> {
    build_channel_chat(channel, name, message)
}

/// Whisper line tags in the `OP_CHAT_LINE` channel word. `0x0001` = incoming
/// whisper (`[1][0]`, renders `sender : msg` and stores the `/r` reply
/// target); `0x6501` = outgoing echo (`[1]['e']`, renders `>>target : msg`);
/// `0x2600` = offline/missing target error (`[0]['&']` + target name).
const CHAT_LINE_WHISPER_IN: u16 = 0x0001;
const CHAT_LINE_WHISPER_ECHO: u16 = 0x6501;
const CHAT_LINE_WHISPER_OFFLINE: u16 = 0x2600;

/// Returns `(allowed, optional_notice_opcode)`; mutates rate-limit/mute state.
fn chat_gate(state: &ServerState, client_id: u64) -> (bool, Option<u16>) {
    let now = Instant::now();
    let mut allowed = false;
    let mut notice = None;
    let mut clients = state.clients.lock().unwrap();
    if let Some(entry) = clients.get_mut(&client_id) {
        let mut muted = false;
        if let Some(until) = entry.chat_muted_until {
            if now < until {
                muted = true;
            } else {
                entry.chat_muted_until = None;
                notice = Some(OP_CHAT_UNRESTRICT);
            }
        }
        if !muted {
            let too_fast = entry
                .chat_last_at
                .is_some_and(|last| now.duration_since(last) < CHAT_MIN_INTERVAL);
            if too_fast {
                let expired_window = entry
                    .chat_spam_window_start
                    .is_some_and(|start| now.duration_since(start) > CHAT_SPAM_WINDOW);
                if entry.chat_spam_window_start.is_none() || expired_window {
                    entry.chat_spam_window_start = Some(now);
                    entry.chat_spam_strikes = 1;
                } else {
                    entry.chat_spam_strikes = entry.chat_spam_strikes.saturating_add(1);
                }
                if entry.chat_spam_strikes >= CHAT_SPAM_STRIKES {
                    entry.chat_muted_until = Some(now + CHAT_MUTE_DURATION);
                    entry.chat_spam_strikes = 0;
                    entry.chat_spam_window_start = None;
                    notice = Some(OP_CHAT_RESTRICT);
                }
            } else {
                entry.chat_last_at = Some(now);
                allowed = true;
            }
        }
    }
    (allowed, notice)
}

fn mark_room_game_reset(state: &ServerState, room_index: u16) {
    let ids: Vec<u64> = {
        let rooms = state.rooms.lock().unwrap();
        rooms
            .get(room_index)
            .map(Room::member_client_ids)
            .unwrap_or_default()
    };
    let mut clients = state.clients.lock().unwrap();
    for id in ids {
        if let Some(entry) = clients.get_mut(&id) {
            entry.reset_game_state = true;
        }
    }
}

fn hero_display_hashes(room: &Room) -> [u32; 12] {
    let mut display = [0u32; 12];
    for &slot in &room.occupied_slots() {
        let pick = room.hero_picks[slot];
        if pick >= 2 {
            display[slot] = pick;
        } else if pick == 1 {
            display[slot] = 1;
        }
    }
    display
}

/// Resolve concrete heroes for every occupied slot. Explicit picks (>=2) are
/// kept; explicit Random (1) and timed-out/unpicked (0) get a random distinct
/// hero from their team pool. `display` keeps 1 for random/auto-random slots
/// so the 1019 packet preserves the client's Random marker before 1020.
fn resolve_hero_picks(room: &Room) -> ([u32; 12], [u32; 12]) {
    let occupied = room.occupied_slots();
    let mut resolved = [0u32; 12];
    let mut display = [0u32; 12];
    let mut used: [Vec<u32>; 2] = [Vec::new(), Vec::new()];
    for &slot in &occupied {
        let pick = room.hero_picks[slot];
        if pick >= 2 {
            resolved[slot] = pick;
            display[slot] = pick;
            let team = (room.teams[slot] & 1) as usize;
            if !used[team].contains(&pick) {
                used[team].push(pick);
            }
        } else {
            display[slot] = 1;
        }
    }
    let rnd = random::bytes(2);
    for &slot in &occupied {
        if resolved[slot] >= 2 {
            continue;
        }
        let team = (room.teams[slot] & 1) as usize;
        let pool = payload::hero_pool_for_team(team as u8);
        let seed = rnd[team] as usize + slot * 7;
        let mut chosen = pool[seed % pool.len()];
        for step in 0..pool.len() {
            let hash = pool[(seed + step) % pool.len()];
            if !used[team].contains(&hash) {
                chosen = hash;
                break;
            }
        }
        used[team].push(chosen);
        resolved[slot] = chosen;
    }
    (resolved, display)
}

/// Finish the hero-selection phase: resolve all picks, broadcast the final
/// 1019 marker state, then send 1003 redirect + 1020 load-game to every room
/// member. Returns false if the phase is no longer active / wrong generation.
fn finalize_hero_selection(
    state: &Arc<ServerState>,
    room_index: u16,
    expected_phase_id: Option<u64>,
    force_timeout: bool,
) -> bool {
    let Some((resolved, display, members, timed_out, phase_id)) = ({
        let mut rooms = state.rooms.lock().unwrap();
        let Some(room) = rooms.get_mut(room_index) else {
            return false;
        };
        if !room.hero_phase_active {
            return false;
        }
        if let Some(id) = expected_phase_id {
            if room.hero_phase_id != id {
                return false;
            }
        }
        let occupied = room.occupied_slots();
        let all_picked =
            !occupied.is_empty() && occupied.iter().all(|&slot| room.hero_picks[slot] != 0);
        if !force_timeout && !all_picked {
            return false;
        }
        let (resolved, display) = resolve_hero_picks(room);
        room.hero_hashes = resolved;
        room.hero_phase_active = false;
        room.loading_active = true;
        room.loading_progress = [0.0f32; payload::ROSTER_SLOTS];
        room.loading_done = [false; payload::ROSTER_SLOTS];
        room.entry_sent = false;
        let phase_id = room.hero_phase_id;
        let members = room.member_client_ids();
        Some((resolved, display, members, !all_picked, phase_id))
    }) else {
        return false;
    };
    let states = [0u8; 12];
    let display_payload = payload::hero_state(&display, &states);
    broadcast_to_room(state, room_index, OP_HERO_STATE, &display_payload, None);
    let load_payload = payload::hero_state(&resolved, &states);
    for client_id in members {
        if let Some((stream, token)) = client_connection(state, client_id) {
            let _ = send_shared(
                &stream,
                OP_GAME_REDIRECT,
                &payload::game_redirect_with_token(&state.common.ip, &token),
            );
            let _ = send_shared(&stream, OP_LOAD_GAME, &load_payload);
        }
    }
    log::log(&format!(
        "[game] >> hero-select complete room={room_index} timeout={timed_out} resolved={resolved:?}"
    ));
    spawn_loading_timeout(Arc::clone(state), room_index, phase_id);
    true
}

fn spawn_hero_timeout(state: Arc<ServerState>, room_index: u16, phase_id: u64) {
    std::thread::spawn(move || {
        std::thread::sleep(HERO_SELECT_TIMEOUT);
        if finalize_hero_selection(&state, room_index, Some(phase_id), true) {
            log::log(&format!(
                "[game] >> hero-select timeout for room={room_index} phase={phase_id}"
            ));
        }
    });
}

fn spawn_loading_timeout(state: Arc<ServerState>, room_index: u16, phase_id: u64) {
    std::thread::spawn(move || {
        std::thread::sleep(LOADING_TIMEOUT);
        handle_loading_timeout(&state, room_index, phase_id);
    });
}

/// Loading timeout policy: remove slots that never sent 1011, notify remaining
/// players via 1022, then release the remaining loaded players.
fn handle_loading_timeout(state: &ServerState, room_index: u16, phase_id: u64) {
    let (removed, room_removed) = {
        let mut rooms = state.rooms.lock().unwrap();
        let Some(room) = rooms.get_mut(room_index) else {
            return;
        };
        if room.status != 2
            || room.hero_phase_id != phase_id
            || !room.loading_active
            || room.entry_sent
        {
            return;
        }
        let pending: Vec<usize> = room
            .occupied_slots()
            .into_iter()
            .filter(|&slot| !room.loading_done[slot])
            .collect();
        if pending.is_empty() {
            return;
        }
        let mut removed = Vec::new();
        for slot in pending {
            if let Some(member) = room.slots[slot].take() {
                room.ready[slot] = 0;
                room.teams[slot] = default_slot_team(slot, &room.info);
                room.closed[slot] = true;
                removed.push((member.client_id, slot, member.character));
            }
        }
        room.refresh_host();
        let room_removed = if room.member_count() == 0 {
            rooms.remove(room_index);
            true
        } else {
            false
        };
        (removed, room_removed)
    };
    if removed.is_empty() {
        return;
    }
    log::log(&format!(
        "[game] >> loading timeout room={room_index} phase={phase_id} dropped_slots={:?}",
        removed.iter().map(|(_, slot, _)| *slot).collect::<Vec<_>>()
    ));
    for (client_id, slot, character) in &removed {
        if let Some(stream) = client_stream(state, *client_id) {
            let wire = character.to_wire();
            let ack = payload::game_exit_ack(&wire.guild_name, &wire);
            let _ = send_shared(&stream, OP_GAME_EXIT_RES, &ack);
        }
        if !room_removed {
            let body = (*slot as u16).to_le_bytes();
            broadcast_to_room(state, room_index, OP_PLAYER_LEAVE, &body, None);
        }
    }
    if !room_removed {
        broadcast_room(state, room_index, None);
        maybe_release_game_entry(state, room_index);
    }
    refresh_room_lists(state);
}

/// Release all players from the loading screen only after every occupied
/// slot has sent 1011. Each client gets presence + its own local-slot latch +
/// 1012 loading-complete together.
fn maybe_release_game_entry(state: &ServerState, room_index: u16) {
    let Some((members, hashes, room_state)) = ({
        let mut rooms = state.rooms.lock().unwrap();
        let Some(room) = rooms.get_mut(room_index) else {
            return;
        };
        if room.status != 2
            || !room.loading_active
            || room.entry_sent
            || room.hero_phase_active
        {
            return;
        }
        let occupied = room.occupied_slots();
        if occupied.is_empty() || !occupied.iter().all(|&slot| room.loading_done[slot]) {
            return;
        }
        room.entry_sent = true;
        room.loading_active = false;
        room.start_playing_clock();
        let (_, state_payload) = room.build_payloads();
        let mut hashes = [0u32; 12];
        for &slot in &occupied {
            hashes[slot] = if room.hero_hashes[slot] >= 2 {
                room.hero_hashes[slot]
            } else {
                0x5FC2_B39A
            };
        }
        let members: Vec<(u64, usize)> = occupied
            .iter()
            .filter_map(|&slot| room.slots[slot].as_ref().map(|m| (m.client_id, slot)))
            .collect();
        Some((members, hashes, state_payload))
    }) else {
        return;
    };
    let states = [0u8; 12];
    let presence = payload::hero_state(&hashes, &states);
    for (client_id, slot) in members {
        if let Some(stream) = client_stream(state, client_id) {
            let _ = send_shared(&stream, OP_HERO_STATE, &presence);
            if !room_state.is_empty() {
                let _ = send_shared(&stream, OP_SLOT_STATE, &room_state);
            }
            let _ = send_shared(&stream, OP_LOCAL_SLOT_LATCH, &(slot as u16).to_le_bytes());
            let _ = send_shared(&stream, OP_LOADING_COMPLETE, &0u16.to_le_bytes());
        }
    }
    log::log(&format!(
        "[game] >> all players loaded; entering game room={room_index}"
    ));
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

fn broadcast_to_room_team(
    state: &ServerState,
    room_index: u16,
    team: u8,
    opcode: u16,
    body: &[u8],
    exclude: Option<u64>,
) {
    let members: Vec<u64> = {
        let rooms = state.rooms.lock().unwrap();
        rooms
            .get(room_index)
            .map(|room| {
                room.slots
                    .iter()
                    .enumerate()
                    .filter_map(|(slot, member)| {
                        let member = member.as_ref()?;
                        ((room.teams[slot] & 1) == (team & 1)).then_some(member.client_id)
                    })
                    .collect()
            })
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

fn broadcast_chat_user_list(state: &ServerState) {
    let names = connected_character_names(state);
    broadcast_all(
        state,
        OP_CHAT_USER_LIST_RES,
        &payload::chat_user_list(1, &names),
    );
}

fn build_room_list(rooms: &WaitingRoomStore, filter: u16, page: u16) -> (Vec<u8>, usize) {
    if filter == 1 {
        let waiting = rooms.waiting_rooms();
        let start = page as usize * WAITING_ROOM_ROWS_PER_PAGE as usize;
        let visible = waiting.len().saturating_sub(start).min(10);
        (payload::waiting_room_filtered_page(page, &waiting), visible)
    } else {
        let rows = rooms.page(page);
        let visible = rows.iter().filter(|row| row.is_some()).count();
        (payload::waiting_room_page(page, &rows), visible)
    }
}

/// Push a fresh 1006 only to clients whose stored tab/page body actually
/// changed. A new room on page 0 therefore refreshes page-0 viewers, while a
/// viewer on page 1 (whose 10 rows are unchanged) receives nothing.
fn refresh_room_lists(state: &ServerState) {
    let sends: Vec<(Arc<Mutex<TcpStream>>, Vec<u8>)> = {
        let rooms = state.rooms.lock().unwrap();
        let mut clients = state.clients.lock().unwrap();
        let mut sends = Vec::new();
        for client in clients.values_mut() {
            let Some(view) = client.room_list_view else {
                continue;
            };
            let (body, _) = build_room_list(&rooms, view.filter, view.page);
            if body != client.room_list_last {
                client.room_list_last = body.clone();
                sends.push((Arc::clone(&client.stream), body));
            }
        }
        sends
    };
    for (stream, body) in sends {
        let _ = send_shared(&stream, OP_WAITING_ROOM_LIST, &body);
    }
}

fn leave_room(state: &ServerState, client_id: u64, room_index: u16) {
    let (outcome, left_slot): (Option<bool>, Option<u16>) = {
        let mut rooms = state.rooms.lock().unwrap();
        if let Some(room) = rooms.get_mut(room_index) {
            let slot = room.slot_of(client_id).map(|s| s as u16);
            if room.remove_member(client_id) {
                if room.member_count() == 0 {
                    rooms.remove(room_index);
                    (Some(true), None) // room removed
                } else {
                    // Keep status PLAYING until the result phase finishes; if
                    // a player leaves after gameplay entry, start the fallback
                    // result-completion deadline so a missing 1013 cannot hold
                    // the room forever.
                    if room.status == 2 && room.entry_sent {
                        room.arm_result_deadline();
                    }
                    (Some(false), slot) // room kept, members remain
                }
            } else {
                (None, None) // not a member (e.g. stale room_index after kick)
            }
        } else {
            (None, None)
        }
    };
    match outcome {
        Some(true) => log::log(&format!(
            "[game] >> room {room_index} removed: last player left"
        )),
        Some(false) => {
            if let Some(slot) = left_slot {
                // Room page uses 1022 (0x3FE) to print MSG_WAITROOM_LEAVE_PLAYER;
                // gameplay/loading/hero-select use it to mark the slot left.
                let body = slot.to_le_bytes();
                broadcast_to_room(state, room_index, OP_PLAYER_LEAVE, &body, None);
            }
            broadcast_room(state, room_index, None);
            maybe_release_game_entry(state, room_index);
        }
        None => {}
    }
    if outcome.is_some() {
        refresh_room_lists(state);
    }
}

/// Reset a finished PLAYING room back to the WAITING state: drop the match
/// snapshot, clear every ready flag, hand host to an active member if needed,
/// push the refreshed roster/slot state to the remaining members, and refresh
/// the waiting-room list rows.
fn finish_match_and_refresh(state: &ServerState, room_index: u16) {
    let members = {
        let mut rooms = state.rooms.lock().unwrap();
        let Some(room) = rooms.get_mut(room_index) else {
            return;
        };
        if room.status != 2 {
            return;
        }
        room.finish_match();
        room.member_client_ids()
    };
    log::log(&format!(
        "[game] >> match finished; room={room_index} reset to WAITING ({} player(s))",
        members.len()
    ));
    broadcast_room(state, room_index, None);
    refresh_room_lists(state);
}

fn warning_thresholds(mode: u8) -> &'static [u64] {
    match mode {
        0 => PVP_WARNING_THRESHOLDS,
        1 => PVM_WARNING_THRESHOLDS,
        _ => &[],
    }
}

fn warning_message(threshold_secs: u64) -> String {
    if threshold_secs >= 3600 && threshold_secs % 3600 == 0 {
        let hours = threshold_secs / 3600;
        format!(
            "Match ends in {hours} hour{}.",
            if hours == 1 { "" } else { "s" }
        )
    } else if threshold_secs >= 60 && threshold_secs % 60 == 0 {
        let minutes = threshold_secs / 60;
        format!(
            "Match ends in {minutes} minute{}.",
            if minutes == 1 { "" } else { "s" }
        )
    } else {
        format!("Match ends in {threshold_secs} seconds.")
    }
}

fn send_system_chat_to_room(state: &ServerState, room_index: u16, message: &str) {
    let body = build_team_chat(2, "[System]", message.as_bytes());
    broadcast_to_room(state, room_index, OP_TEAM_CHAT_REQ, &body, None);
}

fn send_gameplay_warning_to_room(state: &ServerState, room_index: u16, message: &str) {
    let body = build_chat_line(1, "[System]", message.as_bytes());
    broadcast_to_room(state, room_index, OP_CHAT_LINE, &body, None);
}

/// Force-reset a timed-out PLAYING room: kick the active players out via
/// `3008` (game exit ack / leave-match transition), reset the room to WAITING,
/// then after the client fade send fresh 1007/1008 and a waiting-room system
/// chat message to the affected players only.
fn force_finish_room(state: &Arc<ServerState>, room_index: u16, waiting_message: &str) {
    let members: Vec<(u64, CharacterRecord)> = {
        let mut rooms = state.rooms.lock().unwrap();
        let Some(room) = rooms.get_mut(room_index) else {
            return;
        };
        if room.status != 2 {
            return;
        }
        let members: Vec<(u64, CharacterRecord)> = room
            .occupied_slots()
            .into_iter()
            .filter_map(|slot| {
                room.slots[slot]
                    .as_ref()
                    .map(|member| (member.client_id, member.character.clone()))
            })
            .collect();
        if members.is_empty() {
            rooms.remove(room_index);
            return;
        }
        room.finish_match();
        members
    };
    log::log(&format!(
        "[game] >> match timeout; room={room_index} force-exiting {} player(s)",
        members.len()
    ));
    for (client_id, character) in &members {
        if let Some(stream) = client_stream(state, *client_id) {
            let wire = character.to_wire();
            let ack = payload::game_exit_ack(&wire.guild_name, &wire);
            let _ = send_shared(&stream, OP_GAME_EXIT_RES, &ack);
        }
    }
    refresh_room_lists(state);
    let state = Arc::clone(state);
    let waiting_message = waiting_message.to_string();
    std::thread::spawn(move || {
        log::set_thread_service("game");
        // Let the client finish the ~0.8 s leave-match fade before pushing
        // the waiting-room roster and chat line.
        std::thread::sleep(Duration::from_millis(1000));
        {
            let rooms = state.rooms.lock().unwrap();
            let Some(room) = rooms.get(room_index) else {
                return;
            };
            if room.status != 1 {
                return;
            }
        }
        broadcast_room(&state, room_index, None);
        refresh_room_lists(&state);
        send_system_chat_to_room(&state, room_index, &waiting_message);
    });
}

/// Reload connected game characters from storage and propagate external admin
/// edits (dalctl `world set_rank` / `set_cra`) into live sessions, room
/// rosters, and the client's player-info block. Returns how many characters
/// changed.
fn sync_live_characters(state: &ServerState) -> usize {
    let cached: Vec<(u64, i64, String, CharacterRecord)> = {
        let clients = state.clients.lock().unwrap();
        clients
            .iter()
            .filter_map(|(&client_id, entry)| {
                let character = entry.character.clone()?;
                Some((
                    client_id,
                    entry.account_id,
                    character.name.clone(),
                    character,
                ))
            })
            .collect()
    };
    let mut changed = 0usize;
    for (client_id, account_id, name, old) in cached {
        let Ok(Some(fresh)) = state.storage.get_character(account_id, &name) else {
            continue;
        };
        if fresh == old {
            continue;
        }
        let stream = {
            let mut clients = state.clients.lock().unwrap();
            let Some(entry) = clients.get_mut(&client_id) else {
                continue;
            };
            entry.character = Some(fresh.clone());
            entry.character_name = fresh.name.clone();
            Arc::clone(&entry.stream)
        };
        let mut waiting_rooms = Vec::new();
        {
            let mut rooms = state.rooms.lock().unwrap();
            for (index, room) in rooms.rooms.iter_mut().enumerate() {
                let Some(room) = room.as_mut() else {
                    continue;
                };
                let mut touched = false;
                for slot in room.slots.iter_mut().flatten() {
                    if slot.client_id == client_id {
                        slot.character = fresh.clone();
                        touched = true;
                    }
                }
                for slot in room.match_slots.iter_mut().flatten() {
                    if slot.client_id == client_id {
                        slot.character = fresh.clone();
                        touched = true;
                    }
                }
                if touched && room.status == 1 {
                    waiting_rooms.push(index as u16);
                }
            }
        }
        let wire = fresh.to_wire();
        let _ = send_shared(
            &stream,
            OP_PLAYER_INFO,
            &payload::player_info(&wire.guild_name, &wire),
        );
        for room_index in waiting_rooms {
            broadcast_room(state, room_index, None);
        }
        log::log(&format!(
            "[game] >> synced character profile user={:?} character={:?} rank={} rank_point={} cra={}",
            state
                .clients
                .lock()
                .unwrap()
                .get(&client_id)
                .map(|entry| entry.username.as_str())
                .unwrap_or(""),
            fresh.name,
            fresh.rank,
            fresh.rank_point,
            fresh.cra
        ));
        changed += 1;
    }
    changed
}

fn tick_room_deadlines(state: &Arc<ServerState>) {
    sync_live_characters(state);
    let now = Instant::now();
    let mut warnings: Vec<(u16, String)> = Vec::new();
    let mut expired: Vec<(u16, &'static str)> = Vec::new();
    let mut draw_cancels: Vec<(u16, u8)> = Vec::new();
    let mut draw_resets: Vec<u16> = Vec::new();
    {
        let mut rooms = state.rooms.lock().unwrap();
        for index in 0..rooms.rooms.len() {
            let Some(room) = rooms.rooms[index].as_mut() else {
                continue;
            };
            if room.status != 2 {
                continue;
            }
            if room.draw_end_notices.iter().any(|&notice| notice)
                || room.draw_end_deadline.is_some()
            {
                let active = room.occupied_slots();
                if !active.is_empty() && active.iter().all(|&s| room.draw_end_notices[s]) {
                    draw_resets.push(index as u16);
                    continue;
                }
                if room.draw_end_deadline.is_some_and(|deadline| deadline <= now) {
                    draw_resets.push(index as u16);
                    continue;
                }
            }
            if let Some(pending) = room.draw_pending.as_ref() {
                if pending.deadline <= now {
                    let requester_slot = pending.requester_slot;
                    room.draw_pending = None;
                    draw_cancels.push((index as u16, requester_slot));
                }
            }
            if let Some(deadline) = room.result_deadline {
                if deadline <= now {
                    expired.push((index as u16, "Match result timed out."));
                    continue;
                }
            }
            if let Some(deadline) = room.playing_deadline {
                if deadline <= now {
                    expired.push((index as u16, "Match time limit reached."));
                    continue;
                }
                let remaining = deadline.saturating_duration_since(now).as_secs();
                let thresholds = warning_thresholds(room.info.mode);
                for (threshold_index, &threshold) in thresholds.iter().enumerate() {
                    let bit = 1u8 << threshold_index;
                    if room.playing_warnings_sent & bit == 0 && remaining <= threshold {
                        room.playing_warnings_sent |= bit;
                        warnings.push((index as u16, warning_message(threshold)));
                    }
                }
            }
        }
    }
    for (room_index, message) in warnings {
        send_gameplay_warning_to_room(state, room_index, &message);
    }
    for (room_index, requester_slot) in draw_cancels {
        let cmd = payload::gameplay_control_command(0x09, 3, u16::from(requester_slot));
        let batch = payload::gameplay_command_batch(requester_slot, &[cmd]);
        broadcast_to_room(state, room_index, OP_STAGE_SYNC, &batch, None);
        log::log(&format!(
            "[game] >> pending draw timed out room={room_index} requester_slot={requester_slot}"
        ));
    }
    for room_index in draw_resets {
        finish_match_after_draw(state, room_index);
    }
    for (room_index, message) in expired {
        force_finish_room(state, room_index, message);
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
    room_index: Option<u16>,
    entered: bool,
    gameplay_ready_sent: bool,
    gameplay_confirm_sent: bool,
    result_reply_sent: bool,
}

impl GameSession {
    fn send(&mut self, opcode: u16, body: &[u8]) -> io::Result<()> {
        send_shared(&self.write_stream, opcode, body)
    }

    fn character(&self) -> Option<CharacterRecord> {
        self.state
            .clients
            .lock()
            .unwrap()
            .get(&self.client_id)
            .and_then(|entry| entry.character.clone())
    }

    fn selected_character(&self) -> CharacterRecord {
        if let Some(c) = self.character() {
            return c;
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
        self.gameplay_ready_sent = false;
        self.gameplay_confirm_sent = false;
        self.result_reply_sent = false;
    }
}

fn result_cra_table(room: &Room) -> [u32; payload::ROSTER_SLOTS] {
    let source_match = room.using_match_roster();
    let mut table = [0u32; payload::ROSTER_SLOTS];
    for (index, entry) in table.iter_mut().enumerate() {
        let member = if source_match {
            room.match_slots[index].as_ref()
        } else {
            room.slots[index].as_ref()
        };
        if let Some(member) = member {
            *entry = member.character.cra.min(u32::MAX as u64) as u32;
        }
    }
    table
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
            log::log_payload_if(packet.opcode, &packet.payload);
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
            account_id,
            username: username.clone(),
            character_name: String::new(),
            character: None,
            token,
            reset_game_state: false,
            room_list_view: None,
            room_list_last: Vec::new(),
            chat_last_at: None,
            chat_spam_window_start: None,
            chat_spam_strikes: 0,
            chat_muted_until: None,
        },
    );

    let mut session = GameSession {
        state: Arc::clone(state),
        write_stream: Arc::clone(write_stream),
        client_id,
        account_id,
        username,
        room_index: None,
        entered: false,
        gameplay_ready_sent: false,
        gameplay_confirm_sent: false,
        result_reply_sent: false,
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

    let had_character = session.character().is_some();
    session.leave_current_room();
    state.clients.lock().unwrap().remove(&client_id);
    state.active_sessions.lock().unwrap().remove(&token_hash);
    if had_character {
        broadcast_chat_user_list(state);
    }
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
        log::log_payload_if(packet.opcode, &packet.payload);

        // Drop stale room membership (e.g. after the host kicked this player).
        if let Some(index) = session.room_index {
            let still_member = {
                let rooms = session.state.rooms.lock().unwrap();
                rooms
                    .get(index)
                    .and_then(|r| r.slot_of(session.client_id))
                    .is_some()
            };
            if !still_member {
                session.room_index = None;
            }
        }
        let pending_reset = session
            .state
            .clients
            .lock()
            .unwrap()
            .get_mut(&session.client_id)
            .map(|entry| std::mem::take(&mut entry.reset_game_state))
            .unwrap_or(false);
        if pending_reset {
            session.reset_game_latches();
        }

        match packet.opcode {
            OP_LOBBY_JOIN_REQ => {
                // 2005 carries account name at +0x00 and selected character
                // name at +0x33.
                let requested_name = payload::ansi_field(&packet.payload, 0x33, 28);
                let character = select_character(session, &requested_name);
                let wire = character.to_wire();
                if let Some(entry) = session
                    .state
                    .clients
                    .lock()
                    .unwrap()
                    .get_mut(&session.client_id)
                {
                    entry.character_name = character.name.clone();
                    entry.character = Some(character.clone());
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
                broadcast_chat_user_list(&session.state);
                let names = connected_character_names(&session.state);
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
                let mode = packet.payload.get(0x38).copied().unwrap_or(0);
                let requested_random = packet.payload.get(0x39).copied().unwrap_or(0) != 0;
                if !valid_room_mode(mode) {
                    log::log(&format!(
                        "[game] !! room-create rejected invalid mode={mode} user={:?}",
                        session.username
                    ));
                    send_shared(&session.write_stream, OP_ROOM_CREATE_RES, &[0, 9, 0, 0])?;
                    continue;
                }
                if mode != 0 && requested_random {
                    log::log(&format!(
                        "[game] !! room-create rejected random-team in mode={mode} user={:?}",
                        session.username
                    ));
                    send_shared(&session.write_stream, OP_ROOM_CREATE_RES, &[0, 2, 0, 0])?;
                    continue;
                }
                let info = parse_room_create(&packet.payload, &session.state.common);
                if !Room::valid_map_for_mode(mode, info.map_id) {
                    log::log(&format!(
                        "[game] !! room-create rejected invalid map={} mode={mode} user={:?}",
                        info.map_id, session.username
                    ));
                    send_shared(&session.write_stream, OP_ROOM_CREATE_RES, &[0, 2, 0, 0])?;
                    continue;
                }
                if let Some(character) = session.character() {
                    session.leave_current_room();
                    let room = Room::new(info);
                    let Some(room_index) = session.state.rooms.lock().unwrap().insert(room) else {
                        log::log("[game] !! waiting-room store full; rejecting create");
                        send_shared(&session.write_stream, OP_ROOM_CREATE_RES, &[0, 9, 0, 0])?;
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
                    refresh_room_lists(&session.state);
                } else {
                    session.send(OP_ROOM_CREATE_RES, &[0, 9, 0, 0])?;
                }
            }
            OP_ROOM_JOIN_REQ => {
                session.reset_game_latches();
                let room_index = u16::from_le_bytes([
                    *packet.payload.first().unwrap_or(&0),
                    *packet.payload.get(1).unwrap_or(&0),
                ]);
                let supplied_password = payload::ansi_field(&packet.payload, 0x02, 12);
                let Some(character) = session.character() else {
                    session.send(OP_ROOM_JOIN_RES, &[0, 17, 0, 0])?;
                    continue;
                };
                session.leave_current_room();
                let join_result: Result<usize, u8> = {
                    let mut rooms = session.state.rooms.lock().unwrap();
                    match rooms.get_mut(room_index) {
                        None => Err(33), // MSG_LOBBY_GAMEROOM_NOT_EXIST
                        Some(room) if room.status != 1 => Err(32), // MSG_LOBBY_ALREADY_STARTED
                        Some(room) if room.is_banned(session.account_id) => Err(17),
                        Some(room)
                            if !room.info.password.is_empty()
                                && supplied_password != room.info.password =>
                        {
                            Err(5) // MSG_LOGIN_WRONG_PASSWORD ("The password is wrong.")
                        }
                        Some(room)
                            if !rank_allowed(
                                room.info.rank_lock_from,
                                room.info.rank_lock_to,
                                character.rank as u16,
                            ) =>
                        {
                            Err(13) // MSG_LOBBY_NOT_LEVEL_ROOM
                        }
                        Some(room) => {
                            let member = MemberInfo {
                                client_id: session.client_id,
                                character: character.clone(),
                            };
                            room.add_member(member).ok_or(10) // MSG_LOBBY_ROOM_FULL
                        }
                    }
                };
                if join_result.is_ok() {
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
                    refresh_room_lists(&session.state);
                } else {
                    let reason = join_result.err().unwrap_or(17);
                    log::log(&format!(
                        "[game] >> room-join FAILED user={:?} room_index={room_index} reason={reason}",
                        session.username
                    ));
                    session.send(OP_ROOM_JOIN_RES, &[0, reason, 0, 0])?;
                }
            }
            OP_QUICK_JOIN_REQ => {
                session.reset_game_latches();
                let payload_byte = |off: usize| packet.payload.get(off).copied().unwrap_or(0);
                let requested_rank_word =
                    u16::from_le_bytes([payload_byte(0), payload_byte(1)]);
                // Quick Join's Class Limit selector sends word+0 = 1 for
                // "Rank restriction" and 0 for "No rank restriction".
                let requested_rank_restricted = requested_rank_word != 0;
                let requested_mode = payload_byte(14);
                let requested_random_team = payload_byte(15) != 0;
                let Some(character) = session.character() else {
                    session.send(OP_QUICK_JOIN_RES, &[0, 17, 0, 0])?;
                    continue;
                };
                let chosen = {
                    let rooms = session.state.rooms.lock().unwrap();
                    let waiting = rooms.waiting_rooms();
                    let rank = character.rank as u16;
                    let candidates: Vec<(u16, payload::WaitingRoomRow)> = waiting
                        .into_iter()
                        .filter(|(index, row)| {
                            let row_rank_min = row.rank_min as u16;
                            let row_rank_max = row.rank_max as u16;
                            row.mode == requested_mode
                                && !row.has_password
                                && rank_allowed(row_rank_min, row_rank_max, rank)
                                && has_rank_restriction(row_rank_min, row_rank_max)
                                    == requested_rank_restricted
                                && (requested_mode != 0
                                    || row.is_random_team == requested_random_team)
                                && rooms
                                    .get(*index)
                                    .is_some_and(|room| !room.is_banned(session.account_id))
                        })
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
                        refresh_room_lists(&session.state);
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
                        Some(room) if room.status != 1 => [0u8, 32],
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
                let mut kicked: Option<(usize, MemberInfo)> = None;
                let result = {
                    let mut rooms = session.state.rooms.lock().unwrap();
                    if let Some(room) = rooms.get_mut(room_index) {
                        let is_host = room.host_client == Some(session.client_id);
                        let max = room.max_players();
                        if !is_host {
                            // Reason 12 maps to MSG_WAITROOM_NOT_HOST.
                            [0u8, 12]
                        } else if room.status != 1 {
                            [0u8, 32] // MSG_LOBBY_ALREADY_STARTED
                        } else if slot >= payload::ROSTER_SLOTS || slot >= max {
                            // Out-of-range / no-slot-selected request: ack OK
                            // without changing anything. The client treats any
                            // 3015 failure as fatal and drops the room page.
                            [1u8, 0]
                        } else if action == 0 {
                            if room.slots[slot].is_none() {
                                room.closed[slot] = false;
                                room.teams[slot] = default_slot_team(slot, &room.info);
                            }
                            [1u8, 0]
                        } else if let Some(member) = room.slots[slot].as_ref() {
                            if member.client_id == session.client_id {
                                // Host closing their own occupied slot: no-op
                                // success so the host stays in the room.
                                [1u8, 0]
                            } else {
                                kicked = room.slots[slot].take().map(|m| (slot, m));
                                if let Some((_, member)) = &kicked {
                                    let host = room.host_client.unwrap_or(session.client_id);
                                    room.banned_accounts.insert(member.character.account_id, host);
                                }
                                room.ready[slot] = 0;
                                room.teams[slot] = default_slot_team(slot, &room.info);
                                room.closed[slot] = true;
                                room.refresh_host();
                                [1u8, 0]
                            }
                        } else {
                            room.closed[slot] = true;
                            [1u8, 0]
                        }
                    } else {
                        [0u8, 12]
                    }
                };
                session.send(OP_CLOSE_SLOT_RES, &result)?;
                if result[0] == 1 {
                    if let Some((kick_slot, member)) = &kicked {
                        let body = (*kick_slot as u16).to_le_bytes();
                        // 1018 with the kicked slot: remaining room members see
                        // MSG_WAITROOM_EXIT_PLAYER ("%s is banned by host."),
                        // and the kicked player's own slot match sets
                        // app+0x871c so the lobby shows MSG_LOBBY_BAN after
                        // leaving the room.
                        broadcast_to_room(
                            &session.state,
                            room_index,
                            OP_ROOM_PLAYER_BAN,
                            &body,
                            None,
                        );
                        if let Some(stream) = client_stream(&session.state, member.client_id) {
                            let _ = send_shared(&stream, OP_ROOM_PLAYER_BAN, &body);
                        }
                    }
                    broadcast_room(&session.state, room_index, None);
                    refresh_room_lists(&session.state);
                }
            }
            OP_READY_REQ => {
                if let Some(room_index) = session.room_index {
                    let mut old_rooms = session.state.rooms.lock().unwrap();
                    let mut changed = false;
                    if let Some(room) = old_rooms.get_mut(room_index) {
                        if room.status == 1 {
                            if let Some(slot) = room.slot_of(session.client_id) {
                                room.ready[slot] = u8::from(room.ready[slot] == 0);
                                changed = true;
                            }
                        }
                    }
                    drop(old_rooms);
                    if changed {
                        broadcast_room(&session.state, room_index, None);
                    }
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
                // Preserve is_random_team: the client Modify dialog does not
                // initialize its Random Team checkbox from the room header and
                // can report a bogus checked bit at +0x39.
                let result: Result<(bool, u16), u8> = {
                    let mut rooms = session.state.rooms.lock().unwrap();
                    match rooms.get_mut(room_index) {
                        None => Err(12),
                        Some(room) if room.host_client != Some(session.client_id) => Err(12),
                        Some(room) if room.status != 1 => Err(32),
                        Some(room) => {
                            if new_mode.is_some_and(|mode| !valid_room_mode(mode)) {
                                Err(2)
                            } else {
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
                                let changed = room.info.mode != old_mode;
                                // Keep the PVP random-team preference across
                                // PVP<->PVM switches (hidden/unused in PVM).
                                if changed {
                                    let map_id = default_map_for_mode(
                                        room.info.mode,
                                        session.state.common.map_id,
                                    );
                                    room.info.map_id = map_id;
                                    apply_map_rules(&mut room.info, map_id);
                                    if room.info.mode == 1 {
                                        room.sync_teams();
                                    } else {
                                        room.reset_teams_to_defaults();
                                    }
                                } else {
                                    room.sync_teams();
                                }
                                Ok((changed, room.info.map_id))
                            }
                        }
                    }
                };
                let (mode_changed, map_id) = match result {
                    Ok(value) => value,
                    Err(reason) => {
                        session.send(OP_MODIFY_ROOM_RES, &[0, reason])?;
                        continue;
                    }
                };
                session.send(OP_MODIFY_ROOM_RES, &[1, 0])?;
                if mode_changed {
                    session.send(OP_MAP_SELECT_RES, &payload::map_ack(map_id))?;
                }
                broadcast_room(&session.state, room_index, None);
                refresh_room_lists(&session.state);
            }
            OP_MAP_SELECT_REQ => {
                let Some(room_index) = session.room_index else {
                    session.send(OP_MAP_SELECT_RES, &[0, 12, 0, 0])?;
                    continue;
                };
                let requested_map_id = u16::from_le_bytes([
                    *packet.payload.first().unwrap_or(&0),
                    *packet.payload.get(1).unwrap_or(&0),
                ]);
                let check = {
                    let mut rooms = session.state.rooms.lock().unwrap();
                    match rooms.get_mut(room_index) {
                        None => Err(12u8),
                        Some(room) if room.host_client != Some(session.client_id) => Err(12),
                        Some(room) if room.status != 1 => Err(32),
                        Some(room)
                            if !Room::valid_map_for_mode(room.info.mode, requested_map_id) =>
                        {
                            Err(2)
                        }
                        Some(room) => {
                            let old_max = room.max_players();
                            room.info.map_id = requested_map_id;
                            apply_map_rules(&mut room.info, requested_map_id);
                            let kicked = if room.max_players() < old_max {
                                room.fit_members_to_visible_slots()
                            } else {
                                Vec::new()
                            };
                            room.sync_teams();
                            Ok(kicked)
                        }
                    }
                };
                let kicked = match check {
                    Ok(kicked) => kicked,
                    Err(reason) => {
                        session.send(OP_MAP_SELECT_RES, &[0, reason, 0, 0])?;
                        continue;
                    }
                };
                session.send(OP_MAP_SELECT_RES, &payload::map_ack(requested_map_id))?;
                if !kicked.is_empty() {
                    log::log(&format!(
                        "[game] >> map-select room={room_index} map={requested_map_id} kicked_slots={:?}",
                        kicked.iter().map(|(slot, _)| *slot).collect::<Vec<_>>()
                    ));
                    for (kick_slot, member) in &kicked {
                        let body = (*kick_slot as u16).to_le_bytes();
                        // Notify remaining members (using the pre-change
                        // roster nickname) and the kicked player so their
                        // clients leave the room cleanly.
                        broadcast_to_room(
                            &session.state,
                            room_index,
                            OP_ROOM_PLAYER_BAN,
                            &body,
                            None,
                        );
                        if let Some(stream) = client_stream(&session.state, member.client_id) {
                            let _ = send_shared(&stream, OP_ROOM_PLAYER_BAN, &body);
                        }
                    }
                }
                broadcast_room(&session.state, room_index, None);
                if !kicked.is_empty() {
                    refresh_room_lists(&session.state);
                }
            }
            OP_GAME_START_REQ => {
                session.reset_game_latches();
                let Some(room_index) = session.room_index else {
                    session.send(OP_GAME_START_RES, &[0, 12, 0, 0])?;
                    continue;
                };
                let (map_id, random_team_changed, phase_id) = {
                    let mut rooms = session.state.rooms.lock().unwrap();
                    let check = match rooms.get_mut(room_index) {
                        None => Err(12u8),
                        Some(room) if room.host_client != Some(session.client_id) => Err(12),
                        Some(room) if room.status != 1 => Err(32),
                        Some(_) => Ok(()),
                    };
                    if let Err(reason) = check {
                        drop(rooms);
                        session.send(OP_GAME_START_RES, &[0, reason, 0, 0])?;
                        continue;
                    }
                    if let Some(room) = rooms.get_mut(room_index) {
                        let occupied = room.occupied_slots();
                        if occupied.is_empty() || occupied.len() > room.max_players() {
                            drop(rooms);
                            session.send(OP_GAME_START_RES, &[0, 40, 0, 0])?;
                            continue;
                        }
                        if room.info.mode == 0 {
                            let team0 = occupied
                                .iter()
                                .filter(|&&slot| (room.teams[slot] & 1) == 0)
                                .count();
                            let team1 = occupied.len() - team0;
                            if occupied.len() > 1 && team0 != team1 {
                                drop(rooms);
                                session.send(OP_GAME_START_RES, &[0, 2, 0, 0])?;
                                continue;
                            }
                        }
                        room.status = 2;
                        room.hero_hashes = [0u32; 12];
                        room.hero_picks = [0u32; payload::ROSTER_SLOTS];
                        room.hero_phase_active = true;
                        room.hero_phase_id = room.hero_phase_id.wrapping_add(1);
                        room.loading_progress = [0.0f32; payload::ROSTER_SLOTS];
                        room.loading_done = [false; payload::ROSTER_SLOTS];
                        room.loading_active = false;
                        room.entry_sent = false;
                        let phase_id = room.hero_phase_id;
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
                        room.snapshot_match();
                        (map_id, changed, Some(phase_id))
                    } else {
                        (session.state.common.map_id, false, None)
                    }
                };
                mark_room_game_reset(&session.state, room_index);
                if random_team_changed {
                    broadcast_room(&session.state, room_index, None);
                }
                log::log(&format!(
                    "[game] >> game start room={room_index} map_id={map_id} (broadcast 3010)"
                ));
                broadcast_to_room(
                    &session.state,
                    room_index,
                    OP_GAME_START_RES,
                    &payload::map_ack(map_id),
                    None,
                );
                refresh_room_lists(&session.state);
                if let Some(phase_id) = phase_id {
                    spawn_hero_timeout(Arc::clone(&session.state), room_index, phase_id);
                }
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
                    session.send(OP_TIME_LIMIT_RES, &[0, 12, 0, 0])?;
                    continue;
                };
                let requested = u16::from_le_bytes([
                    *packet.payload.first().unwrap_or(&0),
                    *packet.payload.get(1).unwrap_or(&0),
                ]);
                let result = {
                    let mut rooms = session.state.rooms.lock().unwrap();
                    match rooms.get_mut(room_index) {
                        None => Err(12u8),
                        Some(room) if room.host_client != Some(session.client_id) => Err(12),
                        Some(room) if room.status != 1 => Err(32),
                        Some(room) => {
                            room.info.time_limit_index = requested;
                            Ok(())
                        }
                    }
                };
                match result {
                    Ok(()) => {
                        log::log(&format!(
                            "[game] >> time-limit select room={room_index} index={requested}"
                        ));
                        session.send(OP_TIME_LIMIT_RES, &payload::time_limit_ack(requested))?;
                        broadcast_room(&session.state, room_index, None);
                    }
                    Err(reason) => {
                        session.send(OP_TIME_LIMIT_RES, &[0, reason, 0, 0])?;
                    }
                }
            }
            OP_HERO_SELECT_REQ => {
                // Every room member enters hero select after the host's 2010
                // (3010 is broadcast); reset per-game latches here too so
                // non-host sessions are clean for repeated matches.
                session.reset_game_latches();
                let Some(room_index) = session.room_index else {
                    // Solo practice/tutorial hero select has no room.
                    session.send(OP_HERO_SELECT_RES, &[0, 2])?;
                    continue;
                };
                if packet.payload.len() < 6 {
                    session.send(OP_HERO_SELECT_RES, &[0, 2])?;
                    continue;
                }
                let team = u16::from_le_bytes([
                    packet.payload[0],
                    packet.payload[1],
                ]);
                let hero = u32::from_le_bytes([
                    packet.payload[2],
                    packet.payload[3],
                    packet.payload[4],
                    packet.payload[5],
                ]);
                let Some(local_slot) = ({
                    let rooms = session.state.rooms.lock().unwrap();
                    rooms
                        .get(room_index)
                        .and_then(|r| r.slot_of(session.client_id))
                }) else {
                    session.send(OP_HERO_SELECT_RES, &[0, 2])?;
                    continue;
                };
                let outcome: Result<([u32; 12], bool), u8> = {
                    let mut rooms = session.state.rooms.lock().unwrap();
                    match rooms.get_mut(room_index) {
                        Some(room)
                            if room.status == 2
                                && room.hero_phase_active
                                && room.slots[local_slot].is_some() =>
                        {
                            let room_team = room.teams[local_slot] & 1;
                            let validation = if team != room_team as u16 {
                                Err(2)
                            } else if hero == 1 {
                                Ok(())
                            } else if hero >= 2 {
                                let pool = payload::hero_pool_for_team(room_team);
                                if !pool.contains(&hero) {
                                    Err(2)
                                } else if room.occupied_slots().iter().any(|&slot| {
                                    slot != local_slot && room.hero_picks[slot] == hero
                                }) {
                                    Err(15) // MSG_HEROSEL_SLELECTED_HERO
                                } else {
                                    Ok(())
                                }
                            } else {
                                Err(2)
                            };
                            match validation {
                                Ok(()) => {
                                    room.hero_picks[local_slot] = hero;
                                    let display = hero_display_hashes(room);
                                    let occupied = room.occupied_slots();
                                    let all_picked = !occupied.is_empty()
                                        && occupied
                                            .iter()
                                            .all(|&slot| room.hero_picks[slot] != 0);
                                    Ok((display, all_picked))
                                }
                                Err(reason) => Err(reason),
                            }
                        }
                        _ => Err(2),
                    }
                };
                let (display, all_picked) = match outcome {
                    Ok(value) => value,
                    Err(reason) => {
                        log::log(&format!(
                            "[game] !! hero-select rejected user={:?} slot={local_slot} team={team} pick=0x{hero:X} reason={reason}",
                            session.username
                        ));
                        session.send(OP_HERO_SELECT_RES, &[0, reason])?;
                        continue;
                    }
                };
                session.send(OP_HERO_SELECT_RES, &payload::hero_select_ack())?;
                log::log(&format!(
                    "[game] >> hero-select user={:?} slot={local_slot} team={team} pick=0x{hero:X} all_picked={all_picked}",
                    session.username
                ));
                if all_picked {
                    finalize_hero_selection(&session.state, room_index, None, false);
                } else {
                    let states = [0u8; 12];
                    let state_payload = payload::hero_state(&display, &states);
                    broadcast_to_room(
                        &session.state,
                        room_index,
                        OP_HERO_STATE,
                        &state_payload,
                        None,
                    );
                }
            }
            OP_LOBBY_CHAT_REQ => {
                let Some(message) = parse_lobby_chat(&packet.payload) else {
                    log::log(&format!(
                        "[game] !! malformed general chat dropped user={:?} len={}",
                        session.username,
                        packet.payload.len()
                    ));
                    continue;
                };
                let (allowed, notice) = chat_gate(&session.state, session.client_id);
                if let Some(opcode) = notice {
                    session.send(opcode, &[0u8; 4])?;
                }
                if !allowed {
                    continue;
                }
                let character = session.selected_character().to_wire();
                let body = build_lobby_chat(&character.name, &message);
                broadcast_all(&session.state, OP_LOBBY_CHAT_REQ, &body);
            }
            OP_TEAM_CHAT_REQ => {
                let Some(message) = parse_team_chat_req(&packet.payload) else {
                    log::log(&format!(
                        "[game] !! malformed team chat dropped user={:?} len={}",
                        session.username,
                        packet.payload.len()
                    ));
                    continue;
                };
                let (allowed, notice) = chat_gate(&session.state, session.client_id);
                if let Some(opcode) = notice {
                    session.send(opcode, &[0u8; 4])?;
                }
                if !allowed {
                    continue;
                }
                let character = session.selected_character().to_wire();
                let requested_channel = if packet.payload.len() >= 2 {
                    u16::from_le_bytes([packet.payload[0], packet.payload[1]])
                } else {
                    0
                };
                let room_info = if let Some(room_index) = session.room_index {
                    let rooms = session.state.rooms.lock().unwrap();
                    rooms.get(room_index).map(|room| {
                        (
                            room.status,
                            room.slot_of(session.client_id)
                                .map(|slot| (room.teams[slot] & 1) as u16)
                                .unwrap_or(0),
                        )
                    })
                } else {
                    None
                };
                if let Some((status, team)) = room_info {
                    if status == 1 || requested_channel == 2 {
                        // Waiting-room and all-chat (`channel == 2`) reach
                        // every member of the room, including across teams.
                        let body = build_team_chat(2, &character.name, &message);
                        broadcast_to_room(
                            &session.state,
                            session.room_index.unwrap_or(0),
                            OP_TEAM_CHAT_REQ,
                            &body,
                            None,
                        );
                    } else {
                        let channel = team;
                        let body = build_team_chat(channel, &character.name, &message);
                        broadcast_to_room_team(
                            &session.state,
                            session.room_index.unwrap_or(0),
                            channel as u8,
                            OP_TEAM_CHAT_REQ,
                            &body,
                            None,
                        );
                    }
                } else {
                    let body = build_team_chat(2, &character.name, &message);
                    session.send(OP_TEAM_CHAT_REQ, &body)?;
                }
            }
            OP_WHISPER_REQ => {
                let Some((target, message)) = parse_whisper_req(&packet.payload) else {
                    log::log(&format!(
                        "[game] !! malformed whisper dropped user={:?} len={}",
                        session.username,
                        packet.payload.len()
                    ));
                    continue;
                };
                let (allowed, notice) = chat_gate(&session.state, session.client_id);
                if let Some(opcode) = notice {
                    session.send(opcode, &[0u8; 4])?;
                }
                if !allowed {
                    continue;
                }
                let character = session.selected_character().to_wire();
                if character.name.eq_ignore_ascii_case(&target) {
                    continue;
                }
                if let Some((_target_id, target_name, target_stream)) =
                    whisper_target(&session.state, session.client_id, &target)
                {
                    let incoming = build_chat_line(CHAT_LINE_WHISPER_IN, &character.name, &message);
                    let _ = send_shared(&target_stream, OP_CHAT_LINE, &incoming);
                    let echo = build_chat_line(CHAT_LINE_WHISPER_ECHO, &target_name, &message);
                    session.send(OP_CHAT_LINE, &echo)?;
                    log::log(&format!(
                        "[game] >> whisper from={:?} to={:?} len={}",
                        character.name,
                        target_name,
                        message.len()
                    ));
                } else {
                    let offline = build_chat_line(CHAT_LINE_WHISPER_OFFLINE, &target, b"");
                    session.send(OP_CHAT_LINE, &offline)?;
                    log::log(&format!(
                        "[game] >> whisper target offline from={:?} target={:?}",
                        character.name, target
                    ));
                }
            }
            OP_HERO_CANCEL_REQ => {
                if let Some(room_index) = session.room_index {
                    let display = {
                        let mut rooms = session.state.rooms.lock().unwrap();
                        rooms.get_mut(room_index).and_then(|room| {
                            if room.status != 2 || !room.hero_phase_active {
                                return None;
                            }
                            if let Some(slot) = room.slot_of(session.client_id) {
                                room.hero_picks[slot] = 0;
                            }
                            Some(hero_display_hashes(room))
                        })
                    };
                    if let Some(display) = display {
                        let states = [0u8; 12];
                        let cleared = payload::hero_state(&display, &states);
                        broadcast_to_room(
                            &session.state,
                            room_index,
                            OP_HERO_STATE,
                            &cleared,
                            None,
                        );
                    }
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
                let (body, visible) = {
                    let rooms = session.state.rooms.lock().unwrap();
                    build_room_list(&rooms, filter, page)
                };
                if let Some(entry) = session
                    .state
                    .clients
                    .lock()
                    .unwrap()
                    .get_mut(&session.client_id)
                {
                    entry.room_list_view = Some(RoomListView { filter, page });
                    entry.room_list_last = body.clone();
                }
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
            OP_MATCH_END => {
                if packet.payload.len() < 4 {
                    log::log(&format!(
                        "[game] !! malformed match-end (1035) len={} user={:?}",
                        packet.payload.len(),
                        session.username
                    ));
                    continue;
                }
                let code = u32::from_le_bytes([
                    packet.payload[0],
                    packet.payload[1],
                    packet.payload[2],
                    packet.payload[3],
                ]);
                if code != 4 && code != 5 {
                    log::log(&format!(
                        "[game] !! unknown match-end code={code} user={:?}",
                        session.username
                    ));
                    continue;
                }
                let Some(room_index) = session.room_index else {
                    continue;
                };
                let mut reset = false;
                {
                    let mut rooms = session.state.rooms.lock().unwrap();
                    if let Some(room) = rooms.get_mut(room_index) {
                        if room.status == 2 && room.entry_sent {
                            if let Some(slot) = room.slot_of(session.client_id) {
                                if !room.draw_end_notices[slot] {
                                    room.draw_end_notices[slot] = true;
                                    if room.draw_end_deadline.is_none() {
                                        room.draw_end_deadline =
                                            Some(Instant::now() + DRAW_END_TIMEOUT);
                                    }
                                    let active = room.occupied_slots();
                                    if !active.is_empty()
                                        && active.iter().all(|&s| room.draw_end_notices[s])
                                    {
                                        reset = true;
                                    }
                                }
                            }
                        }
                    }
                }
                log::log(&format!(
                    "[game] >> match-end notice (1035) code={code} user={:?} reset={reset}",
                    session.username
                ));
                if reset {
                    finish_match_after_draw(&session.state, room_index);
                }
            }
            OP_RESULT_REQ => {
                let character = session.selected_character().to_wire();
                let mut slot_cra = [0u32; payload::ROSTER_SLOTS];
                slot_cra[0] = character.cra.min(u32::MAX as u64) as u32;
                session.send(
                    OP_RESULT_DATA,
                    &payload::result_data(
                        &character.guild_name,
                        &character,
                        0,
                        1,
                        &slot_cra,
                    ),
                )?;
                session.send(OP_RESULT_GO, &[0x19])?;
            }
            OP_RESULT_SUBMIT => {
                let character = session.selected_character();
                let (mode, map_id, slot_cra, all_submitted, first_submission) = {
                    let mut rooms = session.state.rooms.lock().unwrap();
                    if let Some(index) = session.room_index {
                        if let Some(room) = rooms.get_mut(index) {
                            if room.status == 2
                                && room.slot_of(session.client_id).is_some()
                            {
                                let slot = room.slot_of(session.client_id).unwrap();
                                let first_submission = !room.result_submitted[slot];
                                room.result_submitted[slot] = true;
                                let occupied = room.occupied_slots();
                                let all_submitted = !occupied.is_empty()
                                    && occupied
                                        .iter()
                                        .all(|&slot| room.result_submitted[slot]);
                                (
                                    room.info.mode,
                                    room.info.map_id,
                                    result_cra_table(room),
                                    all_submitted,
                                    first_submission,
                                )
                            } else {
                                (0, 0, [0u32; payload::ROSTER_SLOTS], false, false)
                            }
                        } else {
                            (0, 0, [0u32; payload::ROSTER_SLOTS], false, false)
                        }
                    } else {
                        (0, 0, [0u32; payload::ROSTER_SLOTS], false, false)
                    }
                };
                let mut updated_character = character.clone();
                if first_submission {
                    let _ = session.state.storage.insert_match(
                        session.account_id,
                        &character.name,
                        mode,
                        map_id,
                        &packet.payload,
                    );
                    if matches!(mode, 0 | 1) {
                        let rank_points_delta = match_war_point_reward(&packet.payload);
                        match session.state.storage.apply_match_rewards(
                            session.account_id,
                            &character.name,
                            rank_points_delta,
                            0,
                        ) {
                            Ok(Some(updated)) => {
                                log::log(&format!(
                                    "[game] >> match reward character={:?} mode={} delta=+{} rank {}->{} rank_point {}->{}",
                                    updated.name,
                                    mode,
                                    rank_points_delta,
                                    character.rank,
                                    updated.rank,
                                    character.rank_point,
                                    updated.rank_point
                                ));
                                updated_character = updated.clone();
                                if let Some(entry) = session
                                    .state
                                    .clients
                                    .lock()
                                    .unwrap()
                                    .get_mut(&session.client_id)
                                {
                                    entry.character_name = updated.name.clone();
                                    entry.character = Some(updated.clone());
                                }
                                if let Some(room_index) = session.room_index {
                                    let mut rooms = session.state.rooms.lock().unwrap();
                                    if let Some(room) = rooms.get_mut(room_index) {
                                        for slot in room.slots.iter_mut().flatten() {
                                            if slot.client_id == session.client_id {
                                                slot.character = updated.clone();
                                            }
                                        }
                                        for slot in room.match_slots.iter_mut().flatten() {
                                            if slot.client_id == session.client_id {
                                                slot.character = updated.clone();
                                            }
                                        }
                                    }
                                }
                            }
                            Ok(None) => {}
                            Err(err) => log::log(&format!(
                                "[game] !! match reward failed character={:?}: {err}",
                                character.name
                            )),
                        }
                    }
                    log::log(&format!(
                        "[game] >> result submission stored for character {:?}",
                        character.name
                    ));
                }
                if !session.result_reply_sent {
                    session.result_reply_sent = true;
                    let wire = updated_character.to_wire();
                    let result_payload =
                        payload::result_data(&wire.guild_name, &wire, 0, 1, &slot_cra);
                    let stream = Arc::clone(&session.write_stream);
                    let state = Arc::clone(&session.state);
                    let room_index = session.room_index;
                    // The client still runs its gameplay pump during the
                    // ~0.8 s fade to the result screen, which would drop an
                    // immediate 1014/1070. Delay until the result screen's
                    // own pump is active.
                    std::thread::spawn(move || {
                        log::set_thread_service("game");
                        std::thread::sleep(Duration::from_millis(2000));
                        let _ = send_shared(&stream, OP_RESULT_DATA, &result_payload);
                        // PVP/PVM 1014 with card_count=1 already sets the
                        // result phase to 4 and renders; only tutorial mode
                        // needs the separate 1070 result-go packet.
                        if mode == 2 {
                            let _ = send_shared(&stream, OP_RESULT_GO, &[0x19]);
                        }
                        if all_submitted {
                            if let Some(index) = room_index {
                                std::thread::sleep(Duration::from_millis(150));
                                finish_match_and_refresh(&state, index);
                            }
                        }
                    });
                }
            }
            OP_STAGE_SYNC => {
                handle_stage_sync(session, &packet.payload)?;
            }
            OP_GAME_ENTER_ACK => {
                if packet.payload.len() != 2 {
                    log::log(&format!(
                        "[game] !! malformed 1011 len={} user={:?}",
                        packet.payload.len(),
                        session.username
                    ));
                    continue;
                }
                let word = u16::from_le_bytes([packet.payload[0], packet.payload[1]]);
                let Some(room_index) = session.room_index else {
                    continue;
                };
                let Some(local_slot) = ({
                    let rooms = session.state.rooms.lock().unwrap();
                    rooms
                        .get(room_index)
                        .and_then(|r| r.slot_of(session.client_id))
                }) else {
                    continue;
                };
                let accepted = {
                    let mut rooms = session.state.rooms.lock().unwrap();
                    match rooms.get_mut(room_index) {
                        Some(room)
                            if room.status == 2
                                && room.loading_active
                                && !room.hero_phase_active
                                && !room.entry_sent
                                && room.slots[local_slot].is_some() =>
                        {
                            let first = !room.loading_done[local_slot];
                            room.loading_done[local_slot] = true;
                            room.loading_progress[local_slot] = 100.0;
                            first
                        }
                        _ => false,
                    }
                };
                if !accepted {
                    log::log(&format!(
                        "[game] !! ignored 1011 outside loading phase user={:?} slot={local_slot}",
                        session.username
                    ));
                    continue;
                }
                session.entered = true;
                let progress = payload::load_progress(local_slot as u32, 100.0);
                broadcast_to_room(&session.state, room_index, OP_STAGE_SYNC, &progress, None);
                log::log(&format!(
                    "[game] >> 1011 loading complete word={word} user={:?} slot={local_slot}",
                    session.username
                ));
                maybe_release_game_entry(&session.state, room_index);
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
    let is_random_team = mode == 0 && *payload.get(0x39).unwrap_or(&0) != 0;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GameplayRelayDecision {
    Allow,
    DropNonHostWorldResult,
    DropOwnerMismatch,
}

/// Decide whether a gameplay `1015` command may be relayed by the server.
///
/// The client simulates the whole 3D world locally; in network mode it sends
/// resulting events to the server instead of applying them locally, so the
/// server must echo accepted commands back to the sender as well as broadcast
/// them to the rest of the room. Commands that every client re-generates from
/// the same simulated event must be collapsed to one source:
/// * `0x07` ground-item spawn, `0x0a` single-target XP/gold, `0x0b`
///   multi-target XP/gold: world results, accepted from the current room host
///   only (the host client is the single authority for neutral/world events).
/// * `0x0d` item acquisition (payload byte `+2` = recipient slot): accepted
///   only from the player occupying that slot.
/// * `0x14` subtype `4` pickup interaction (word `+6` = picker slot): accepted
///   only from the picking player's client.
/// * `0x0c` skill-slot activation, `0x16` skill event, `0x11` skill apply:
///   player-hero entities occupy array indices `0..=11` equal to their room
///   slot. Every client executes these events from the same simulation and
///   re-emits the resulting skill event, so a caster's duplicated skill-event
///   commands arrive once from the caster and once from the other client.
///   Accept them only from the slot that owns the caster entity (word `+4`
///   when it is a player slot); otherwise Phantom-style temporary caster
///   flags are applied twice and the one-shot expiry tick leaves the extra
///   invulnerable/immobile count behind.
///
/// All other commands (movement, player-vs-player damage `0x06`, ...)
/// are relayed from their sender unchanged.
fn gameplay_relay_decision(
    cmd: &[u8],
    sender_client_id: u64,
    sender_slot: u8,
    host_client: Option<u64>,
) -> GameplayRelayDecision {
    let Some(&typ) = cmd.first() else {
        return GameplayRelayDecision::Allow;
    };
    let caster_entity = || -> Option<u16> {
        cmd.get(4..6)
            .map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]))
    };
    match typ {
        0x07 | 0x0a | 0x0b => {
            if host_client == Some(sender_client_id) {
                GameplayRelayDecision::Allow
            } else {
                GameplayRelayDecision::DropNonHostWorldResult
            }
        }
        0x0d => match cmd.get(2) {
            Some(&slot) if slot == sender_slot => GameplayRelayDecision::Allow,
            _ => GameplayRelayDecision::DropOwnerMismatch,
        },
        0x14 if cmd.get(2) == Some(&0x04) => {
            let picker_slot = cmd
                .get(6..8)
                .map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]));
            if picker_slot == Some(sender_slot as u16) {
                GameplayRelayDecision::Allow
            } else {
                GameplayRelayDecision::DropOwnerMismatch
            }
        }
        0x0c | 0x11 | 0x16 => match caster_entity() {
            Some(entity) if entity < 12 && entity != sender_slot as u16 => {
                GameplayRelayDecision::DropOwnerMismatch
            }
            _ => GameplayRelayDecision::Allow,
        },
        _ => GameplayRelayDecision::Allow,
    }
}

fn send_gameplay_system_chat(
    state: &ServerState,
    client_id: u64,
    message: &str,
) -> io::Result<()> {
    let Some(stream) = client_stream(state, client_id) else {
        return Ok(());
    };
    let body = build_chat_line(1, "[System]", message.as_bytes());
    send_shared(&stream, OP_CHAT_LINE, &body)
}

/// Validate and canonicalize a gameplay `0x14` subtype `7` pause/resume
/// command. Returns the command to relay, or `None` if it must be dropped.
/// The server is authoritative: one pause per player per match (except solo
/// PVM/tutorial), any active player may resume, and the server never
/// auto-resumes.
fn process_pause_command(
    session: &mut GameSession,
    cmd: &[u8],
    local_slot: u8,
) -> io::Result<Option<Vec<u8>>> {
    if cmd.len() < 8 || cmd.get(2) != Some(&0x07) {
        return Ok(None);
    }
    let word4 = u16::from_le_bytes([cmd[4], cmd[5]]);
    let word6 = u16::from_le_bytes([cmd[6], cmd[7]]);
    if word4 != u16::from(local_slot) || word6 > 1 {
        return Ok(None);
    }
    let Some(room_index) = session.room_index else {
        return Ok(None);
    };
    let mut relay = None;
    let mut notice: Option<&'static str> = None;
    {
        let mut rooms = session.state.rooms.lock().unwrap();
        let Some(room) = rooms.get_mut(room_index) else {
            return Ok(None);
        };
        if room.status != 2 || !room.entry_sent || room.slots[local_slot as usize].is_none() {
            return Ok(None);
        }
        if word6 == 0 {
            let unlimited = room.pause_unlimited();
            if !unlimited && room.pause_used[local_slot as usize] {
                notice = Some("Pause already used this match.");
            } else if room.paused {
                notice = Some("The game is already paused.");
            } else {
                room.paused = true;
                room.paused_by = Some(local_slot);
                if !unlimited {
                    room.pause_used[local_slot as usize] = true;
                }
                relay = Some(payload::gameplay_control_command(
                    0x07,
                    u16::from(local_slot),
                    0,
                ));
            }
        } else if room.paused {
            room.paused = false;
            room.paused_by = None;
            relay = Some(payload::gameplay_control_command(
                0x07,
                u16::from(local_slot),
                1,
            ));
        }
    }
    if let Some(message) = notice {
        send_gameplay_system_chat(&session.state, session.client_id, message)?;
    }
    Ok(relay)
}

/// Validate and canonicalize a gameplay `0x14` subtype `9` draw command.
/// Only initiating a request (action 1) consumes that player's once-per-match
/// request allowance; accepting (2) or declining/timeout (3) another
/// request does not. A draw completes only when every active occupied slot
/// has accepted (requester counts as accepted).
fn process_draw_command(
    session: &mut GameSession,
    cmd: &[u8],
    local_slot: u8,
) -> io::Result<Option<Vec<u8>>> {
    if cmd.len() < 8 || cmd.get(2) != Some(&0x09) {
        return Ok(None);
    }
    let action = u16::from_le_bytes([cmd[4], cmd[5]]);
    let slot_word = u16::from_le_bytes([cmd[6], cmd[7]]);
    if slot_word != u16::from(local_slot) || !(1..=3).contains(&action) {
        return Ok(None);
    }
    let Some(room_index) = session.room_index else {
        return Ok(None);
    };
    let slot = local_slot as usize;
    let mut relay = None;
    let mut notice: Option<&'static str> = None;
    {
        let mut rooms = session.state.rooms.lock().unwrap();
        let Some(room) = rooms.get_mut(room_index) else {
            return Ok(None);
        };
        if room.status != 2 || !room.entry_sent || room.slots[slot].is_none() {
            return Ok(None);
        }
        if room.draw_end_deadline.is_some() {
            return Ok(None);
        }
        match action {
            1 => {
                if room.draw_pending.is_some() {
                    notice = Some("A draw request is pending.");
                } else if room.draw_request_used[slot] {
                    notice = Some("Draw request already used.");
                } else {
                    room.draw_request_used[slot] = true;
                    let mut accepted = [false; payload::ROSTER_SLOTS];
                    accepted[slot] = true;
                    room.draw_pending = Some(DrawPending {
                        requester_slot: local_slot,
                        accepted,
                        deadline: Instant::now() + DRAW_REQUEST_TIMEOUT,
                    });
                    relay = Some(payload::gameplay_control_command(
                        0x09,
                        1,
                        u16::from(local_slot),
                    ));
                }
            }
            2 => {
                if let Some(mut pending) = room.draw_pending.take() {
                    let requester_slot = pending.requester_slot as usize;
                    if requester_slot != slot && !pending.accepted[slot] {
                        pending.accepted[slot] = true;
                        let active = room.occupied_slots();
                        let all_accepted = !active.is_empty()
                            && active.iter().all(|&s| pending.accepted[s]);
                        relay = Some(payload::gameplay_control_command(
                            0x09,
                            2,
                            u16::from(local_slot),
                        ));
                        if all_accepted {
                            room.draw_end_notices = [false; payload::ROSTER_SLOTS];
                            room.draw_end_deadline = Some(Instant::now() + DRAW_END_TIMEOUT);
                        } else {
                            room.draw_pending = Some(pending);
                        }
                    } else {
                        room.draw_pending = Some(pending);
                    }
                }
            }
            3 => {
                if room.draw_pending.take().is_some() {
                    relay = Some(payload::gameplay_control_command(
                        0x09,
                        3,
                        u16::from(local_slot),
                    ));
                }
            }
            _ => {}
        }
    }
    if let Some(message) = notice {
        send_gameplay_system_chat(&session.state, session.client_id, message)?;
    }
    Ok(relay)
}

/// Reset a room to WAITING after a client-reported draw/auto-cancel end, then
/// push the refreshed waiting-room roster once the client has finished its
/// ~0.8 s fade into the waiting-room page. The client keeps the same room
/// membership and does not send 2008/1013 on this path.
fn finish_match_after_draw(state: &Arc<ServerState>, room_index: u16) {
    let member_count = {
        let mut rooms = state.rooms.lock().unwrap();
        let Some(room) = rooms.get_mut(room_index) else {
            return;
        };
        if room.status != 2 {
            return;
        }
        room.finish_match();
        room.member_count()
    };
    log::log(&format!(
        "[game] >> draw/auto-cancel finished; room={room_index} reset to WAITING ({member_count} player(s))"
    ));
    let state = Arc::clone(state);
    std::thread::spawn(move || {
        log::set_thread_service("game");
        std::thread::sleep(DRAW_RESET_REFRESH_DELAY);
        {
            let rooms = state.rooms.lock().unwrap();
            let Some(room) = rooms.get(room_index) else {
                return;
            };
            if room.status != 1 {
                return;
            }
        }
        broadcast_room(&state, room_index, None);
        refresh_room_lists(&state);
    });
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
    if payload.len() < 4 {
        log::log(&format!(
            "[game] !! malformed 1015 len={} user={:?}",
            payload.len(),
            session.username
        ));
        return Ok(());
    }
    let sub = g(0x00);

    // Determine the current match phase from authoritative room state.
    let room_phase = session.room_index.and_then(|room_index| {
        let rooms = session.state.rooms.lock().unwrap();
        rooms.get(room_index).map(|room| {
            (
                room.status,
                room.hero_phase_active,
                room.loading_active,
                room.entry_sent,
            )
        })
    });
    let loading_phase = match room_phase {
        Some((2, false, true, false)) => true,
        None => sub <= 2 && payload.get(2) == Some(&0) && payload.get(3) == Some(&0),
        _ => false,
    };
    let gameplay_phase = matches!(room_phase, Some((2, false, false, true)));

    if loading_phase {
        match sub {
            0 => {
                if payload.len() < 20 {
                    log::log(&format!(
                        "[game] !! malformed loading sub0 len={} user={:?}",
                        payload.len(),
                        session.username
                    ));
                    return Ok(());
                }
                let occupied = session.current_room_occupied();
                for done in occupied {
                    session.send(OP_STAGE_SYNC, &payload::load_slot_done(done as u32, 1, 1))?;
                }
            }
            1 => {
                let Some(message) = extract_chat_message(payload, 12) else {
                    log::log(&format!(
                        "[game] !! malformed loading chat dropped user={:?} len={}",
                        session.username,
                        payload.len()
                    ));
                    return Ok(());
                };
                let (allowed, notice) = chat_gate(&session.state, session.client_id);
                if let Some(opcode) = notice {
                    session.send(opcode, &[0u8; 4])?;
                }
                if !allowed {
                    return Ok(());
                }
                let Some(room_index) = session.room_index else {
                    return Ok(());
                };
                let (slot, team, mode) = {
                    let rooms = session.state.rooms.lock().unwrap();
                    let Some(room) = rooms.get(room_index) else {
                        return Ok(());
                    };
                    let Some(slot) = room.slot_of(session.client_id) else {
                        return Ok(());
                    };
                    (slot, room.teams[slot] & 1, room.info.mode)
                };
                let requested_channel =
                    u32::from_le_bytes([payload[8], payload[9], payload[10], payload[11]]);
                let all_chat = requested_channel != 0 || mode == 1;
                let mut body = Vec::with_capacity(12 + message.len() + 1);
                body.extend_from_slice(&1u32.to_le_bytes());
                body.extend_from_slice(&(slot as u32).to_le_bytes());
                body.extend_from_slice(&u32::from(all_chat).to_le_bytes());
                body.extend_from_slice(&message);
                body.push(0);
                if all_chat {
                    broadcast_to_room(&session.state, room_index, OP_STAGE_SYNC, &body, None);
                } else {
                    broadcast_to_room_team(
                        &session.state,
                        room_index,
                        team,
                        OP_STAGE_SYNC,
                        &body,
                        None,
                    );
                }
            }
            2 => {
                if payload.len() < 12 {
                    log::log(&format!(
                        "[game] !! malformed loading sub2 len={} user={:?}",
                        payload.len(),
                        session.username
                    ));
                    return Ok(());
                }
                let raw_value = f32::from_le_bytes([
                    payload[8], payload[9], payload[10], payload[11],
                ]);
                let value = if raw_value.is_finite() {
                    raw_value.clamp(0.0, 100.0)
                } else {
                    0.0
                };
                let local_slot = session.local_slot();
                if let Some(room_index) = session.room_index {
                    let updated = {
                        let mut rooms = session.state.rooms.lock().unwrap();
                        if let Some(room) = rooms.get_mut(room_index) {
                            if room.status == 2
                                && room.loading_active
                                && !room.hero_phase_active
                                && !room.entry_sent
                                && room.slots[local_slot].is_some()
                            {
                                room.loading_progress[local_slot] = value;
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    };
                    if updated {
                        let progress = payload::load_progress(local_slot as u32, value);
                        broadcast_to_room(
                            &session.state,
                            room_index,
                            OP_STAGE_SYNC,
                            &progress,
                            None,
                        );
                    }
                } else {
                    session.send(
                        OP_STAGE_SYNC,
                        &payload::load_progress(local_slot as u32, value),
                    )?;
                }
            }
            other => log::log(&format!(
                "[game] 1015 unknown loading sub={other} user={:?}",
                session.username
            )),
        }
        return Ok(());
    }

    if !gameplay_phase || !session.entered {
        log::log(&format!(
            "[game] !! ignored 1015 outside valid phase user={:?} sub={sub} len={}",
            session.username,
            payload.len()
        ));
        return Ok(());
    }
    if payload.len() < 8 {
        log::log(&format!(
            "[game] !! malformed gameplay 1015 len={} user={:?}",
            payload.len(),
            session.username
        ));
        return Ok(());
    }
    let count = payload[0] as usize;
    let sender_slot = payload[1];
    let local_slot = session.local_slot() as u8;
    let host_client = session.room_index.and_then(|room_index| {
        let rooms = session.state.rooms.lock().unwrap();
        rooms.get(room_index).and_then(|room| room.host_client)
    });
    let mut off = 0x08usize;
    let mut echo_cmds: Vec<Vec<u8>> = Vec::new();
    let mut confirm = false;
    for _ in 0..count {
        let Some(&typ) = payload.get(off) else {
            log::log(&format!(
                "[game] !! truncated gameplay 1015 user={:?}",
                session.username
            ));
            return Ok(());
        };
        let Some(&clen_u8) = payload.get(off + 1) else {
            return Ok(());
        };
        let clen = clen_u8 as usize;
        if clen < 2 || off + clen > payload.len() {
            log::log(&format!(
                "[game] !! invalid gameplay command len={clen} user={:?}",
                session.username
            ));
            return Ok(());
        }
        let end = off + clen;
        let subtype = payload.get(off + 2).copied();
        if typ == 0x14 && subtype == Some(0x0a) && clen >= 8 {
            let word4 = u16::from_le_bytes([
                payload.get(off + 4).copied().unwrap_or(0),
                payload.get(off + 5).copied().unwrap_or(0),
            ]);
            let word6 = u16::from_le_bytes([
                payload.get(off + 6).copied().unwrap_or(0),
                payload.get(off + 7).copied().unwrap_or(0),
            ]);
            if word4 == 1 && word6 == 0xffff {
                confirm = true;
            }
        } else if typ == 0x14 && matches!(subtype, Some(0x07) | Some(0x09)) && clen >= 8 {
            let cmd = &payload[off..end];
            let canonical = if subtype == Some(0x07) {
                process_pause_command(session, cmd, local_slot)?
            } else {
                process_draw_command(session, cmd, local_slot)?
            };
            if let Some(command) = canonical {
                echo_cmds.push(command);
            }
        } else if end > off + 2 {
            let cmd = &payload[off..end];
            match gameplay_relay_decision(cmd, session.client_id, local_slot, host_client) {
                GameplayRelayDecision::Allow => echo_cmds.push(cmd.to_vec()),
                GameplayRelayDecision::DropNonHostWorldResult => log::log(&format!(
                    "[game] dropped gameplay 1015 cmd=0x{typ:02X} from non-host user={:?}",
                    session.username
                )),
                GameplayRelayDecision::DropOwnerMismatch => log::log(&format!(
                    "[game] dropped gameplay 1015 cmd=0x{typ:02X} owner mismatch slot={local_slot} user={:?}",
                    session.username
                )),
            }
        }
        off = end;
    }
    let batch_time = f32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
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
        let batch = payload::gameplay_command_batch_with_time(local_slot, batch_time, &echo_cmds);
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
    Ok(())
}

fn normalize_admin_broadcast(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("message is required".into());
    }
    if trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err("message cannot contain control characters".into());
    }
    let mut out = String::new();
    for ch in trimmed.chars() {
        if out.len() + ch.len_utf8() > 180 {
            break;
        }
        out.push(ch);
    }
    if out.is_empty() {
        return Err("message is required".into());
    }
    Ok(out)
}

/// Send an admin broadcast as OP_CHAT_LINE (3026). Every client screen pump
/// (lobby, waiting room, hero select, loading, gameplay, and solo practice)
/// falls back to FUN_00436250 for this opcode and renders `[System] : msg` in
/// that screen's active chat widget. Returns the number of clients reached.
fn broadcast_system_message(state: &ServerState, message: &str) -> usize {
    let streams: Vec<Arc<Mutex<TcpStream>>> = state
        .clients
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .map(|entry| Arc::clone(&entry.stream))
        .collect();
    let body = build_chat_line(1, "[System]", message.as_bytes());
    let mut sent = 0usize;
    for stream in streams {
        if send_shared(&stream, OP_CHAT_LINE, &body).is_ok() {
            sent += 1;
        }
    }
    sent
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
                "verbose": log::debug_protocol_enabled(),
            })),
            "set_verbose" | "verbose" => set_verbose(req, "game"),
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
                let raw = req.get("message").and_then(Value::as_str).unwrap_or("");
                let message = normalize_admin_broadcast(raw)?;
                let sent = broadcast_system_message(&state, &message);
                log::log(&format!(
                    "[game] admin broadcast ({sent} client(s)): {message}"
                ));
                Ok(json!({"sent": sent}))
            }
            "sync_characters" => {
                let updated = sync_live_characters(&state);
                Ok(json!({"updated": updated}))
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
    });
    admin::start(
        "game",
        &args.admin.admin_bind,
        args.admin.port_or(DEFAULT_ADMIN_PORT),
        args.admin.admin_token.clone(),
        admin_handler(Arc::clone(&state)),
    )?;

    let watchdog_state = Arc::clone(&state);
    std::thread::spawn(move || {
        log::set_thread_service("game");
        loop {
            std::thread::sleep(Duration::from_millis(250));
            tick_room_deadlines(&watchdog_state);
        }
    });

    let listener = net::bind_listener(args.port, "game", &args.common.bind);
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

    fn member(client_id: u64, name: &str) -> MemberInfo {
        MemberInfo {
            client_id,
            character: CharacterRecord {
                id: client_id as i64,
                account_id: client_id as i64,
                name: name.into(),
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
            },
        }
    }

    #[test]
    fn rank_locks_treat_zero_and_invalid_ranges_as_unrestricted() {
        assert!(rank_allowed(0, 0, 1));
        assert!(rank_allowed(10, 0, 1));
        assert!(rank_allowed(10, 5, 1));
        assert!(rank_allowed(1, 101, 1));
        assert!(rank_allowed(5, 10, 5));
        assert!(rank_allowed(5, 10, 10));
        assert!(!rank_allowed(5, 10, 4));
        assert!(!rank_allowed(5, 10, 11));
    }

    #[test]
    fn room_modes_are_limited_to_pvp_and_pvm() {
        assert!(valid_room_mode(0));
        assert!(valid_room_mode(1));
        assert!(!valid_room_mode(2));
        assert!(!valid_room_mode(255));
        assert!(Room::valid_map_for_mode(0, 0));
        assert!(Room::valid_map_for_mode(0, 2));
        assert!(!Room::valid_map_for_mode(0, 5));
        assert!(Room::valid_map_for_mode(1, 5));
        assert!(Room::valid_map_for_mode(1, 7));
        assert!(!Room::valid_map_for_mode(1, 2));
        assert!(!Room::valid_map_for_mode(1, 0));
    }

    #[test]
    fn kick_ban_clears_when_host_changes() {
        let mut info = payload::RoomInfo::new("R");
        info.max_players = 12;
        info.map_id = 2;
        apply_map_rules(&mut info, 2);
        let mut room = Room::new(info);
        let c = CharacterRecord {
            id: 1,
            account_id: 11,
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
        room.add_member(MemberInfo {
            client_id: 1,
            character: c.clone(),
        })
        .unwrap();
        let other = CharacterRecord {
            id: 2,
            account_id: 22,
            name: "Bob".into(),
            ..c
        };
        room.add_member(MemberInfo {
            client_id: 2,
            character: other,
        })
        .unwrap();
        room.banned_accounts.insert(22, 1);
        assert!(room.is_banned(22));
        // Host leaves -> host_client changes -> bans clear.
        assert!(room.remove_member(1));
        assert!(!room.is_banned(22));
        assert_eq!(room.host_client, Some(2));
    }

    #[test]
    fn chat_payload_validation_and_rewriting() {
        let lobby = build_lobby_chat("Alice", b"hello");
        assert_eq!(lobby.len(), 17 + 5 + 1);
        assert_eq!(parse_lobby_chat(&lobby).unwrap(), b"hello");
        assert!(parse_lobby_chat(&lobby[..lobby.len() - 1]).is_none());
        assert!(parse_lobby_chat(&build_lobby_chat("Alice", b"")).is_none());
        assert!(parse_lobby_chat(&build_lobby_chat("Alice", b"a\nb")).is_none());

        let team = build_team_chat(1, "Alice", b"gl hf");
        assert_eq!(team.len(), 2 + 17 + 5 + 1);
        assert_eq!(parse_team_chat_req(&team).unwrap(), b"gl hf");
        assert!(parse_team_chat_req(&team[..team.len() - 1]).is_none());
        assert!(parse_team_chat_req(&build_team_chat(1, "Alice", b"")).is_none());

        let mut whisper = Vec::new();
        whisper.extend_from_slice(&chat_name_field("Alice"));
        whisper.extend_from_slice(&chat_name_field("Bob"));
        whisper.extend_from_slice(b"hi");
        whisper.push(0);
        assert_eq!(parse_whisper_req(&whisper), Some(("Bob".to_string(), b"hi".to_vec())));
        assert!(parse_whisper_req(&whisper[..whisper.len() - 1]).is_none());
        let mut empty_target = Vec::new();
        empty_target.extend_from_slice(&chat_name_field("Alice"));
        empty_target.extend_from_slice(&chat_name_field(""));
        empty_target.extend_from_slice(b"hi\0");
        assert!(parse_whisper_req(&empty_target).is_none());
        assert_eq!(&build_chat_line(CHAT_LINE_WHISPER_IN, "Alice", b"hi")[..2], &[1, 0]);
        assert_eq!(&build_chat_line(CHAT_LINE_WHISPER_ECHO, "Bob", b"hi")[..2], &[1, b'e']);
        assert_eq!(&build_chat_line(CHAT_LINE_WHISPER_OFFLINE, "Bob", b"")[..2], &[0, b'&']);
    }

    #[test]
    fn match_war_point_reward_has_base_and_score_bonus() {
        assert_eq!(match_war_point_reward(&[]), MATCH_BASE_WAR_POINTS);
        let mut payload = vec![0u8; 30];
        payload[0x14..0x18].copy_from_slice(&250u32.to_le_bytes());
        assert_eq!(match_war_point_reward(&payload), MATCH_BASE_WAR_POINTS + 250);
        payload[0x14..0x18].copy_from_slice(&99_999u32.to_le_bytes());
        assert_eq!(
            match_war_point_reward(&payload),
            MATCH_BASE_WAR_POINTS + MATCH_MAX_SCORE_BONUS
        );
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
                character: c.clone(),
            })
            .unwrap();
        assert_eq!(room.slot_of(7), Some(slot));
        assert_eq!(room.host_client, Some(7));
        room.remove_member(7);
        assert_eq!(room.member_count(), 0);
        assert!(room.host_client.is_none());

        // Two players: slot 0 (team 0) explicit Darkness pick, slot 6
        // (team 1) timed-out/unpicked -> gets a random Light hero.
        let mut info = payload::RoomInfo::new("R");
        info.max_players = 12;
        info.map_id = 2;
        apply_map_rules(&mut info, 2);
        let mut room = Room::new(info);
        let s0 = room
            .add_member(MemberInfo {
                client_id: 1,
                character: c.clone(),
            })
            .unwrap();
        let s1 = room
            .add_member(MemberInfo {
                client_id: 2,
                character: c,
            })
            .unwrap();
        let isabelle = 0x6EC1_9874u32;
        room.hero_picks[s0] = isabelle;
        room.hero_picks[s1] = 0;
        let (resolved, display) = resolve_hero_picks(&room);
        assert_eq!(resolved[s0], isabelle);
        assert_eq!(display[s0], isabelle);
        assert!(resolved[s1] >= 2);
        assert!(payload::hero_pool_for_team(1).contains(&resolved[s1]));
        assert_eq!(display[s1], 1); // Random marker preserved for 1019.
    }

    #[test]
    fn waiting_row_capacity_excludes_closed_slots() {
        let mut info = payload::RoomInfo::new("R");
        info.max_players = 12;
        apply_map_rules(&mut info, 12);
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
        room.add_member(MemberInfo {
            client_id: 1,
            character: c,
        })
        .unwrap();
        assert_eq!((room.waiting_row().players, room.waiting_row().players_max), (1, 12));
        room.closed[1] = true;
        assert_eq!((room.waiting_row().players, room.waiting_row().players_max), (1, 11));
        room.closed[2] = true;
        assert_eq!((room.waiting_row().players, room.waiting_row().players_max), (1, 10));
        room.closed[1] = false;
        room.closed[2] = false;
        assert_eq!((room.waiting_row().players, room.waiting_row().players_max), (1, 12));
    }

    #[test]
    fn match_leave_preserves_result_roster_and_finish_resets_waiting_room() {
        let mut info = payload::RoomInfo::new("R");
        info.max_players = 12;
        info.map_id = 2;
        apply_map_rules(&mut info, 2);
        let mut room = Room::new(info);
        let host = CharacterRecord {
            id: 1,
            account_id: 1,
            name: "Alice".into(),
            rank: 3,
            rank_point: 100,
            win: 1,
            loss: 2,
            dishonor_time: 0,
            dishonor_point: 0,
            cra: 12345,
            cash: 0,
            guild_name: "G".into(),
            created_at: 0,
        };
        let guest = CharacterRecord {
            id: 2,
            account_id: 2,
            name: "Bob".into(),
            rank: 4,
            cra: 67890,
            ..host.clone()
        };
        let host_slot = room
            .add_member(MemberInfo {
                client_id: 10,
                character: host,
            })
            .unwrap();
        let guest_slot = room
            .add_member(MemberInfo {
                client_id: 20,
                character: guest,
            })
            .unwrap();
        room.ready[host_slot] = 1;
        room.status = 2;
        room.snapshot_match();
        assert_eq!(result_cra_table(&room)[host_slot], 12345);
        assert_eq!(result_cra_table(&room)[guest_slot], 67890);

        // Host leaves mid-match: active roster drops to one, host transfers,
        // but the 1007 roster still carries the departed player for results.
        assert!(room.remove_member(10));
        assert_eq!(room.member_count(), 1);
        assert_eq!(room.host_client, Some(20));
        assert_eq!(room.info.host_slot as usize, guest_slot);
        let (roster, state) = room.build_payloads();
        assert_eq!(state[host_slot * 5], 2);
        assert_eq!(state[guest_slot * 5], 2);
        let record = 0x79 + host_slot * 0x47;
        assert_eq!(&roster[record + 0x13..record + 0x13 + 5], b"Alice");
        assert_eq!(result_cra_table(&room)[host_slot], 12345);

        // Finishing the match resets to WAITING with only active members,
        // zeroed ready flags, and the transferred host preserved.
        room.finish_match();
        assert_eq!(room.status, 1);
        assert_eq!(room.host_client, Some(20));
        assert_eq!(room.member_count(), 1);
        assert!(room.ready.iter().all(|&ready| ready == 0));
        let (roster, state) = room.build_payloads();
        assert_eq!(state[host_slot * 5], 0);
        assert_eq!(state[guest_slot * 5], 2);
        let record = 0x79 + host_slot * 0x47;
        assert!(roster[record..record + 0x47].iter().all(|&b| b == 0));
        let row = room.waiting_row();
        assert_eq!((row.status, row.players, row.players_max), (1, 1, 12));
    }

    #[test]
    fn playing_deadlines_and_warning_messages_are_mode_specific() {
        let mut info = payload::RoomInfo::new("R");
        info.max_players = 12;
        apply_map_rules(&mut info, 12);
        let mut pvp = Room::new(info.clone());
        pvp.info.mode = 0;
        pvp.start_playing_clock();
        assert!(pvp.playing_deadline.is_some());
        pvp.arm_result_deadline();
        assert!(pvp.result_deadline.is_some());
        pvp.finish_match();
        assert!(pvp.playing_deadline.is_none());
        assert!(pvp.result_deadline.is_none());
        assert_eq!(warning_thresholds(0), &[600, 300, 60, 10]);
        assert_eq!(warning_thresholds(1), &[3600, 600, 300, 60, 10]);
        assert_eq!(warning_thresholds(2), &[] as &[u64]);
        assert_eq!(warning_message(3600), "Match ends in 1 hour.");
        assert_eq!(warning_message(600), "Match ends in 10 minutes.");
        assert_eq!(warning_message(300), "Match ends in 5 minutes.");
        assert_eq!(warning_message(60), "Match ends in 1 minute.");
        assert_eq!(warning_message(10), "Match ends in 10 seconds.");
        for threshold in [3600u64, 600, 300, 60, 10] {
            let body = build_chat_line(1, "[System]", warning_message(threshold).as_bytes());
            assert!(body.len() <= 50, "3026 warning payload exceeds 50 B: {}", body.len());
            assert_eq!(body[0], 1);
            assert_eq!(body[1], 0);
        }
        let mut pvm = Room::new(info);
        pvm.info.mode = 1;
        pvm.start_playing_clock();
        assert!(pvm.playing_deadline.is_some());
    }
    #[test]
    fn gameplay_relay_filters_duplicate_world_results_and_pickups() {
        // World-result events are accepted only from the current host.
        let drop = vec![0x07, 0x10, 0, 0, 0x34, 0x12, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0];
        let xp = vec![0x0a, 0x08, 0, 0, 6, 0, 0x10, 0x27];
        let multi_xp = vec![0x0b, 0x14, 0, 2, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        for cmd in [&drop, &xp, &multi_xp] {
            assert_eq!(
                gameplay_relay_decision(cmd, 100, 0, Some(100)),
                GameplayRelayDecision::Allow
            );
            assert_eq!(
                gameplay_relay_decision(cmd, 200, 6, Some(100)),
                GameplayRelayDecision::DropNonHostWorldResult
            );
            assert_eq!(
                gameplay_relay_decision(cmd, 200, 6, None),
                GameplayRelayDecision::DropNonHostWorldResult
            );
        }

        // Item acquisition is accepted only from the slot it credits.
        let acquire_slot0 = vec![0x0d, 0x0c, 0, 0xff, 0xff, 0xff, 3, 0, 1, 0, 0, 0];
        assert_eq!(
            gameplay_relay_decision(&acquire_slot0, 200, 0, Some(100)),
            GameplayRelayDecision::Allow
        );
        assert_eq!(
            gameplay_relay_decision(&acquire_slot0, 100, 6, Some(100)),
            GameplayRelayDecision::DropOwnerMismatch
        );
        assert_eq!(
            gameplay_relay_decision(&[0x0d, 0x0c], 200, 0, Some(100)),
            GameplayRelayDecision::DropOwnerMismatch
        );

        // Pickup interaction carries the picker slot at word +6.
        let pickup_slot6 = vec![0x14, 0x08, 4, 1, 7, 0, 6, 0];
        assert_eq!(
            gameplay_relay_decision(&pickup_slot6, 200, 6, Some(100)),
            GameplayRelayDecision::Allow
        );
        assert_eq!(
            gameplay_relay_decision(&pickup_slot6, 100, 0, Some(100)),
            GameplayRelayDecision::DropOwnerMismatch
        );
        assert_eq!(
            gameplay_relay_decision(&[0x14, 0x08, 4, 1, 7, 0], 200, 6, Some(100)),
            GameplayRelayDecision::DropOwnerMismatch
        );

        // Skill activation / effect events for a player hero (entity index =
        // slot) are accepted only from that player's client. This prevents
        // Phantom-style double application from the other client's re-emit.
        let skill_events: [&[u8]; 3] = [
            // 0x0c cast slot 2 on entity 0 (Grain) from slot 0.
            &[0x0c, 0x08, 0, 0, 0, 0, 2, 0],
            // 0x16 skill event on entity 0.
            &[0x16, 0x0c, 0xff, 0xff, 0, 0, 0x54, 0, 0x3d, 0x02, 0xf6, 0x0a],
            // 0x11 skill apply on entity 0.
            &[0x11, 0x10, 0x54, 0, 0, 0, 0xff, 0xff, 0x5e, 0x02, 0xf6, 0x0a, 0xff, 0xff, 1, 0],
        ];
        for cmd in skill_events {
            assert_eq!(
                gameplay_relay_decision(cmd, 100, 0, Some(100)),
                GameplayRelayDecision::Allow
            );
            assert_eq!(
                gameplay_relay_decision(cmd, 200, 7, Some(100)),
                GameplayRelayDecision::DropOwnerMismatch
            );
        }
        // Non-player entities (index >= 12) and short packets stay allowed.
        let summon_event = vec![0x16, 0x0c, 0x34, 0x12, 0xd0, 0x04, 0x54, 0, 0, 0, 0, 0];
        assert_eq!(
            gameplay_relay_decision(&summon_event, 200, 7, Some(100)),
            GameplayRelayDecision::Allow
        );

        // Control/non-result commands stay relayed from every sender,
        // including a non-host player's damage command (0x06).
        let damage = vec![0x06, 0x0c, 3, 0, 0, 0, 6, 0, 0xf4, 0x01, 0, 0];
        assert_eq!(
            gameplay_relay_decision(&damage, 200, 6, Some(100)),
            GameplayRelayDecision::Allow
        );
        let ready = vec![0x14, 0x08, 0x0a, 0, 0, 0, 6, 0];
        assert_eq!(
            gameplay_relay_decision(&ready, 200, 6, Some(100)),
            GameplayRelayDecision::Allow
        );
    }

    #[test]
    fn new_pvp_maps_are_valid_and_in_random_pool() {
        for map_id in [3, 4] {
            assert!(Room::valid_map_for_mode(0, map_id));
            assert_eq!(map_rules(map_id), (12, 2));
        }
        assert!(!Room::valid_map_for_mode(0, 8));
        assert!(!Room::valid_map_for_mode(1, 3));
        for _ in 0..64 {
            assert!(matches!(resolve_random_map(0), 1..=4));
        }
        assert_eq!(default_map_for_mode(0, 4), 4);
        assert_eq!(default_map_for_mode(0, 5), 0);
    }

    #[test]
    fn pvm_map_change_updates_occupied_slot_team_bytes() {
        let mut info = payload::RoomInfo::new("PVM");
        info.mode = 1;
        info.map_id = 5;
        apply_map_rules(&mut info, 5);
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
        let s0 = room
            .add_member(MemberInfo {
                client_id: 1,
                character: c.clone(),
            })
            .unwrap();
        let s1 = room
            .add_member(MemberInfo {
                client_id: 2,
                character: c,
            })
            .unwrap();
        assert_eq!(room.teams[s0], 0); // default map 5 camp Darkness
        assert_eq!(room.teams[s1], 0);

        // Host selects Battle of SEA (Light) (key 6, camp 1).
        room.info.map_id = 6;
        apply_map_rules(&mut room.info, 6);
        room.sync_teams();
        assert_eq!(room.teams[s0], 1);
        assert_eq!(room.teams[s1], 1);

        // Road to the Kingdom (key 7) is also Light.
        room.info.map_id = 7;
        apply_map_rules(&mut room.info, 7);
        room.sync_teams();
        assert_eq!(room.teams[s0], 1);
        assert_eq!(room.teams[s1], 1);

        // Converting back to PVP resets the occupied slots to default halves.
        room.info.mode = 0;
        room.info.map_id = 2;
        apply_map_rules(&mut room.info, 2);
        room.reset_teams_to_defaults();
        assert_eq!(room.teams[s0], 0);
        assert_eq!(room.teams[s1], 0);
    }

    #[test]
    fn shrinking_to_six_player_map_packs_first_team_and_keeps_host() {
        let mut info = payload::RoomInfo::new("PVP");
        info.mode = 0;
        info.map_id = 2;
        apply_map_rules(&mut info, 2);
        let mut room = Room::new(info);
        room.slots[0] = Some(member(10, "Slot0"));
        room.slots[1] = Some(member(11, "Slot1"));
        room.closed[2] = true;
        room.slots[6] = Some(member(1, "Host"));
        room.slots[7] = Some(member(12, "Slot7"));
        room.slots[8] = Some(member(13, "Slot8"));
        room.slots[9] = Some(member(14, "Slot9"));
        room.slots[10] = Some(member(15, "Slot10"));
        room.host_client = Some(1);
        room.refresh_host();

        room.info.mode = 1;
        room.info.map_id = 7;
        apply_map_rules(&mut room.info, 7);
        let kicked = room.fit_members_to_visible_slots();
        room.sync_teams();

        // Six visible slots hold Slot0, Slot1, the moved host, and three
        // moved second-team players; the remaining player is kicked.
        assert_eq!(kicked.len(), 1);
        assert_eq!(kicked[0].0, 10);
        assert_eq!(kicked[0].1.character.name, "Slot10");
        assert_eq!(room.member_count(), 6);
        assert_eq!(room.host_client, Some(1));
        assert_eq!(room.slot_of(1), Some(2));
        assert_eq!(room.info.host_slot, 2);
        assert!(room.closed[..6].iter().all(|&closed| !closed));
        assert!(room.slots[..6].iter().all(|slot| slot.is_some()));
        assert!(room.slots[6..].iter().all(|slot| slot.is_none()));
        assert!(room.teams[..6].iter().all(|&team| team == 1));

        let (roster, state) = room.build_payloads();
        assert_eq!(roster[0x38], 6);
        for index in 0..payload::ROSTER_SLOTS {
            assert_eq!(state[index * 5], if index < 6 { 2 } else { 1 });
        }
        let host_record = 0x79 + 2 * 0x47;
        assert_eq!(&roster[host_record + 0x13..host_record + 0x13 + 4], b"Host");
    }

    #[test]
    fn shrinking_keeps_host_when_first_team_is_full() {
        let mut info = payload::RoomInfo::new("PVP");
        info.mode = 0;
        info.map_id = 2;
        apply_map_rules(&mut info, 2);
        let mut room = Room::new(info);
        for slot in 0..6 {
            room.slots[slot] = Some(member(10 + slot as u64, &format!("Guest{slot}")));
        }
        room.slots[6] = Some(member(1, "Host"));
        room.slots[7] = Some(member(20, "Extra"));
        room.host_client = Some(1);
        room.refresh_host();

        room.info.mode = 1;
        room.info.map_id = 7;
        apply_map_rules(&mut room.info, 7);
        let kicked = room.fit_members_to_visible_slots();
        room.sync_teams();

        assert_eq!(room.member_count(), 6);
        assert_eq!(room.host_client, Some(1));
        assert_eq!(room.slot_of(1), Some(5));
        assert!(room.slots[..6].iter().all(|slot| slot.is_some()));
        assert!(room.slots[6..].iter().all(|slot| slot.is_none()));
        assert_eq!(kicked.len(), 2);
        assert_eq!(kicked[0].0, 5);
        assert_eq!(kicked[0].1.character.name, "Guest5");
        assert_eq!(kicked[1].0, 7);
        assert_eq!(kicked[1].1.character.name, "Extra");
    }

    #[test]
    fn snapshot_match_resets_draw_and_pause_state() {
        let mut info = payload::RoomInfo::new("R");
        info.max_players = 12;
        info.map_id = 2;
        apply_map_rules(&mut info, 2);
        let mut room = Room::new(info);
        room.draw_request_used[0] = true;
        room.draw_pending = Some(DrawPending {
            requester_slot: 0,
            accepted: [false; payload::ROSTER_SLOTS],
            deadline: Instant::now(),
        });
        room.draw_end_notices[0] = true;
        room.draw_end_deadline = Some(Instant::now());
        room.pause_used[0] = true;
        room.paused = true;
        room.paused_by = Some(0);
        room.snapshot_match();
        assert!(room.draw_request_used.iter().all(|&used| !used));
        assert!(room.draw_pending.is_none());
        assert!(room.draw_end_notices.iter().all(|&notice| !notice));
        assert!(room.draw_end_deadline.is_none());
        assert!(room.pause_used.iter().all(|&used| !used));
        assert!(!room.paused);
        assert!(room.paused_by.is_none());
    }

    #[test]
    fn gameplay_control_system_messages_fit_the_3026_payload() {
        for message in [
            "Pause already used this match.",
            "The game is already paused.",
            "A draw request is pending.",
            "Draw request already used.",
        ] {
            let body = build_chat_line(1, "[System]", message.as_bytes());
            assert!(body.len() <= 50, "3026 payload too long: {}", body.len());
        }
    }

    #[test]
    fn quick_join_rank_restriction_detection_matches_room_headers() {
        assert!(!has_rank_restriction(0, 0));
        assert!(!has_rank_restriction(1, 100));
        assert!(!has_rank_restriction(100, 1));
        assert!(has_rank_restriction(1, 10));
        assert!(has_rank_restriction(20, 100));
        // Rank-allowed behavior stays unchanged for actual restrictions.
        assert!(rank_allowed(10, 20, 10));
        assert!(!rank_allowed(10, 20, 9));
    }

}
