//! Pluggable storage layer.
//!
//! The rest of the servers depend only on the [`Storage`] trait. Three
//! implementations are provided:
//! * SQLite (default for single-machine / LAN persistence),
//! * PostgreSQL (split-host deployment),
//! * in-memory (`PERSIST=0` / tests).

pub mod memory;
pub mod postgres;
pub mod sqlite;

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::domain::{Account, CharacterRecord, Session, SessionStage};

pub type StoreResult<T> = Result<T, String>;

/// Login rate-limit/ban state for a username.
#[derive(Debug, Clone, Copy, Default)]
pub struct LoginBlock {
    /// Unix timestamp when the block expires (0 = not banned).
    pub banned_until: i64,
    pub failed_attempts: u32,
    pub last_failed_at: i64,
}

/// Repository interface for accounts, sessions, characters and matches.
pub trait Storage: Send + Sync {
    fn backend_name(&self) -> String;

    // --- accounts ---------------------------------------------------------
    fn create_account(&self, username: &str, password_hash: &str) -> StoreResult<Account>;
    fn get_account_by_username(&self, username: &str) -> StoreResult<Option<Account>>;
    fn get_account_by_id(&self, id: i64) -> StoreResult<Option<Account>>;
    fn list_accounts(&self) -> StoreResult<Vec<Account>>;
    fn delete_account(&self, username: &str) -> StoreResult<bool>;
    fn set_password_hash(&self, account_id: i64, password_hash: &str) -> StoreResult<()>;

    // --- sessions ---------------------------------------------------------
    fn create_session(
        &self,
        token_hash: &str,
        account_id: i64,
        username: &str,
        expires_at: i64,
    ) -> StoreResult<()>;
    fn get_session(&self, token_hash: &str) -> StoreResult<Option<Session>>;
    fn update_session_stage(
        &self,
        token_hash: &str,
        stage: SessionStage,
        expires_at: i64,
    ) -> StoreResult<()>;
    fn revoke_session(&self, token_hash: &str) -> StoreResult<()>;
    fn revoke_sessions_for_account(&self, account_id: i64) -> StoreResult<()>;
    fn purge_expired_sessions(&self, now: i64) -> StoreResult<()>;

    // --- login blocks / failed attempts ----------------------------------
    fn get_login_block(&self, username: &str) -> StoreResult<Option<LoginBlock>>;
    fn set_login_block(&self, username: &str, block: LoginBlock) -> StoreResult<()>;
    fn clear_login_block(&self, username: &str) -> StoreResult<bool>;

    // --- characters -------------------------------------------------------
    fn list_characters(&self, account_id: i64) -> StoreResult<Vec<CharacterRecord>>;
    fn get_character(&self, account_id: i64, name: &str) -> StoreResult<Option<CharacterRecord>>;
    fn create_character(&self, account_id: i64, name: &str) -> StoreResult<CharacterRecord>;
    fn character_name_exists(&self, name: &str) -> StoreResult<bool>;
    fn delete_character(&self, account_id: i64, name: &str) -> StoreResult<bool>;
    fn set_cra(&self, account_id: i64, character: Option<&str>, cra: u64) -> StoreResult<u64>;
    fn set_rank(&self, account_id: i64, character: Option<&str>, rank: u8) -> StoreResult<u64>;
    fn update_character(&self, character: &CharacterRecord) -> StoreResult<()>;
    fn record_match(
        &self,
        account_id: i64,
        character: &str,
        won: bool,
        rank_points_delta: i64,
        cra_delta: i64,
    ) -> StoreResult<Option<CharacterRecord>>;
    fn apply_match_rewards(
        &self,
        account_id: i64,
        character: &str,
        rank_points_delta: i64,
        cra_delta: i64,
    ) -> StoreResult<Option<CharacterRecord>>;

    // --- match history ----------------------------------------------------
    fn insert_match(
        &self,
        account_id: i64,
        character: &str,
        mode: u8,
        map_id: u16,
        raw_payload: &[u8],
    ) -> StoreResult<()>;
}

/// Open the configured storage backend.
///
/// * `persist == false` -> in-memory store (ephemeral).
/// * `db_url` starting with `postgres://`/`postgresql://` -> PostgreSQL.
/// * otherwise -> SQLite file (default `dal.sqlite`).
pub fn open_storage(
    persist: bool,
    db_url: Option<&str>,
    default_sqlite_path: &str,
) -> StoreResult<Arc<dyn Storage>> {
    if !persist {
        return Ok(Arc::new(memory::MemoryStore::new()));
    }
    let url = db_url.unwrap_or(default_sqlite_path);
    if url.starts_with("postgres://") || url.starts_with("postgresql://") {
        let store = postgres::PostgresStore::connect(url)?;
        return Ok(Arc::new(store));
    }
    let path = url
        .strip_prefix("sqlite://")
        .or_else(|| url.strip_prefix("sqlite:"))
        .unwrap_or(url);
    let store = sqlite::SqliteStore::open(path)?;
    Ok(Arc::new(store))
}

/// Common JSON-serializable status for admin endpoints.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StorageStats {
    pub backend: String,
    pub accounts: u64,
    pub characters: u64,
    pub sessions: u64,
}
