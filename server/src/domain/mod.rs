//! Core domain types shared by the storage layer and all server services.

use serde::{Deserialize, Serialize};

/// Persistent account record (owned by the login/auth service).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Account {
    pub id: i64,
    pub username: String,
    /// Argon2id PHC string (or an empty/guest marker for PERSIST=0 accounts).
    pub password_hash: String,
    pub created_at: i64,
}

/// Login session. Only the SHA-256 hash of the client token is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(i64)]
pub enum SessionStage {
    /// Token issued by the login server, not yet presented to world.
    Issued = 0,
    /// Authenticated on the world server; valid for the game handoff.
    WorldOk = 1,
    /// Authenticated on a game server; connection owns the session.
    GameOk = 2,
}

impl SessionStage {
    pub fn from_i64(value: i64) -> Self {
        match value {
            1 => Self::WorldOk,
            2 => Self::GameOk,
            _ => Self::Issued,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub token_hash: String,
    pub account_id: i64,
    pub username: String,
    pub expires_at: i64,
    pub stage: SessionStage,
    pub created_at: i64,
}

/// Character profile shown in the client's nickname/channel/room screens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CharacterRecord {
    pub id: i64,
    pub account_id: i64,
    pub name: String,
    /// 1-based rank/title index that the client uses to index its rank table
    /// (`class` in the old payload naming; must never be 0).
    pub rank: u8,
    pub rank_point: u32,
    pub win: u16,
    pub loss: u16,
    pub dishonor_time: u16,
    pub dishonor_point: u16,
    pub cra: u64,
    pub cash: u32,
    pub guild_name: String,
    pub created_at: i64,
}

impl CharacterRecord {
    /// Convert into the wire-payload character shape used by `protocol::payload`.
    pub fn to_wire(&self) -> crate::protocol::payload::Character {
        crate::protocol::payload::Character {
            name: self.name.clone(),
            guild_name: self.guild_name.clone(),
            class: self.rank.max(1),
            rank_point: self.rank_point,
            win: self.win,
            loss: self.loss,
            dishonor_time: self.dishonor_time,
            dishonor_point: self.dishonor_point,
            cra: self.cra,
            cash: self.cash,
            card_pages: 0,
        }
    }
}

/// Default starter profile for new characters (and PERSIST=0 guests).
pub const DEFAULT_RANK: u8 = 1;
pub const DEFAULT_RANK_POINT: u32 = 0;
pub const DEFAULT_CRA: u64 = 30_000;
pub const DEFAULT_CASH: u32 = 0;

/// Start War Point (`rank_point`) for 1-based ranks 1..=100, recovered from
/// the client table at `0x005C85D8` (see GAME.md §1f).
pub const RANK_START_POINTS: [u32; 100] = [
    0, 1199, 2387, 4739, 8232, 12842, 18547, 25325, 33154, 42012,
    51877, 62729, 74547, 87310, 100999, 115593, 131074, 147421, 164617, 182642,
    201478, 221107, 241512, 262675, 284578, 307205, 330539, 354564, 379263, 404621,
    430622, 457251, 484492, 512331, 540753, 569743, 599287, 629372, 659983, 691107,
    722731, 754841, 787425, 820470, 853963, 887892, 922246, 957012, 992178, 1027733,
    1063666, 1099966, 1136622, 1173623, 1210958, 1248617, 1286590, 1324867, 1363438, 1402293,
    1441422, 1480817, 1520468, 1560366, 1600502, 1640867, 1681453, 1722251, 1763253, 1804451,
    1845837, 1887403, 1929141, 1971044, 2013104, 2055314, 2097666, 2140154, 2182770, 2225508,
    2268361, 2311323, 2354387, 2397546, 2440795, 2484127, 2527537, 2571018, 2614565, 2658172,
    2701833, 2745544, 2789298, 2833091, 2876917, 2920771, 2964649, 3008545, 3052455, 3096374,
];
pub const MAX_RANK: u8 = 100;

/// Start War Point for a 1-based rank (clamped to 1..=100).
pub fn rank_start_point(rank: u8) -> u32 {
    let clamped = rank.clamp(1, MAX_RANK);
    RANK_START_POINTS[(clamped - 1) as usize]
}

/// Enforce the rank/War Point invariants: points never sit below the
/// current rank's start threshold, and crossing a next-rank threshold
/// promotes the rank (possibly multiple ranks at once, capped at 100).
/// Ranks never decrease here.
pub fn normalize_rank_progress(rank: u8, rank_point: u32) -> (u8, u32) {
    let mut rank = rank.clamp(1, MAX_RANK);
    let point = rank_point.max(rank_start_point(rank));
    while rank < MAX_RANK && point >= rank_start_point(rank + 1) {
        rank += 1;
    }
    (rank, point)
}

/// Add a signed War Point delta to a character, clamping the result at the
/// current rank's start threshold (so points cannot drop below the player's
/// current rank) and promoting through any crossed rank thresholds.
pub fn apply_rank_points(rank: u8, rank_point: u32, delta: i64) -> (u8, u32) {
    let rank = rank.clamp(1, MAX_RANK);
    let floor = i64::from(rank_start_point(rank));
    let current = i64::from(rank_point).max(floor);
    let updated = (current + delta).clamp(floor, i64::from(u32::MAX)) as u32;
    normalize_rank_progress(rank, updated)
}


pub fn now_unix() -> i64 {
    chrono::Utc::now().timestamp()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rank_start_points_match_threshold_table() {
        assert_eq!(RANK_START_POINTS.len(), 100);
        assert!(RANK_START_POINTS.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(rank_start_point(1), 0);
        assert_eq!(rank_start_point(2), 1199);
        assert_eq!(rank_start_point(10), 42012);
        assert_eq!(rank_start_point(100), 3_096_374);
        assert_eq!(rank_start_point(0), 0);
        assert_eq!(rank_start_point(101), 3_096_374);
    }

    #[test]
    fn rank_points_promote_and_floor_at_current_rank() {
        assert_eq!(apply_rank_points(1, 0, 1198), (1, 1198));
        assert_eq!(apply_rank_points(1, 0, 1199), (2, 1199));
        assert_eq!(apply_rank_points(1, 0, 2500), (3, 2500));
        // Negative delta cannot drop below the current rank's floor.
        assert_eq!(apply_rank_points(2, 1500, -1000), (2, 1199));
        // A malformed point below the floor is clamped up.
        assert_eq!(normalize_rank_progress(3, 10), (3, 2387));
        assert_eq!(apply_rank_points(100, 3_096_374, 10_000), (100, 3_106_374));
    }
}
