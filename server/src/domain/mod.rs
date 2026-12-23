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
#[derive(Debug, Clone, Serialize, Deserialize)]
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

pub fn now_unix() -> i64 {
    chrono::Utc::now().timestamp()
}
