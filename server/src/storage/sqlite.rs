//! SQLite storage backend (default persistent backend).

use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension};

use crate::domain::{
    now_unix, Account, CharacterRecord, Session, SessionStage, DEFAULT_CRA, DEFAULT_RANK,
};
use crate::storage::{LoginBlock, Storage, StoreResult};

const SCHEMA: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;
CREATE TABLE IF NOT EXISTS accounts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    username TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS sessions (
    token_hash TEXT PRIMARY KEY,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    username TEXT NOT NULL,
    expires_at INTEGER NOT NULL,
    stage INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS characters (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    name TEXT NOT NULL UNIQUE,
    rank INTEGER NOT NULL DEFAULT 1,
    rank_point INTEGER NOT NULL DEFAULT 0,
    win INTEGER NOT NULL DEFAULT 0,
    loss INTEGER NOT NULL DEFAULT 0,
    dishonor_time INTEGER NOT NULL DEFAULT 0,
    dishonor_point INTEGER NOT NULL DEFAULT 0,
    cra INTEGER NOT NULL DEFAULT 30000,
    cash INTEGER NOT NULL DEFAULT 0,
    guild_name TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_characters_account ON characters(account_id);
CREATE TABLE IF NOT EXISTS login_blocks (
    username TEXT PRIMARY KEY,
    banned_until INTEGER NOT NULL DEFAULT 0,
    failed_attempts INTEGER NOT NULL DEFAULT 0,
    last_failed_at INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS matches (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id INTEGER NOT NULL,
    character_name TEXT NOT NULL,
    mode INTEGER NOT NULL,
    map_id INTEGER NOT NULL,
    raw_payload BLOB,
    played_at INTEGER NOT NULL
);
"#;

pub struct SqliteStore {
    conn: Mutex<Connection>,
}

impl SqliteStore {
    pub fn open(path: &str) -> StoreResult<Self> {
        let conn = Connection::open(path).map_err(|e| format!("sqlite open {path}: {e}"))?;
        conn.busy_timeout(Duration::from_secs(5))
            .map_err(|e| e.to_string())?;
        conn.execute_batch(SCHEMA)
            .map_err(|e| format!("sqlite migrate: {e}"))?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn account_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Account> {
    Ok(Account {
        id: row.get(0)?,
        username: row.get(1)?,
        password_hash: row.get(2)?,
        created_at: row.get(3)?,
    })
}

fn character_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<CharacterRecord> {
    Ok(CharacterRecord {
        id: row.get(0)?,
        account_id: row.get(1)?,
        name: row.get(2)?,
        rank: row.get(3)?,
        rank_point: row.get(4)?,
        win: row.get(5)?,
        loss: row.get(6)?,
        dishonor_time: row.get(7)?,
        dishonor_point: row.get(8)?,
        cra: row.get(9)?,
        cash: row.get(10)?,
        guild_name: row.get(11)?,
        created_at: row.get(12)?,
    })
}

const CHAR_COLS: &str = "id, account_id, name, rank, rank_point, win, loss, dishonor_time, dishonor_point, cra, cash, guild_name, created_at";

impl Storage for SqliteStore {
    fn backend_name(&self) -> String {
        "sqlite".to_string()
    }

    fn create_account(&self, username: &str, password_hash: &str) -> StoreResult<Account> {
        let conn = self.lock();
        let created_at = now_unix();
        conn.execute(
            "INSERT INTO accounts (username, password_hash, created_at) VALUES (?1, ?2, ?3)",
            params![username, password_hash, created_at],
        )
        .map_err(|e| format!("create_account: {e}"))?;
        let id = conn.last_insert_rowid();
        Ok(Account {
            id,
            username: username.to_string(),
            password_hash: password_hash.to_string(),
            created_at,
        })
    }

    fn get_account_by_username(&self, username: &str) -> StoreResult<Option<Account>> {
        let conn = self.lock();
        conn.query_row(
            "SELECT id, username, password_hash, created_at FROM accounts WHERE username = ?1",
            params![username],
            account_from_row,
        )
        .optional()
        .map_err(|e| e.to_string())
    }

    fn get_account_by_id(&self, id: i64) -> StoreResult<Option<Account>> {
        let conn = self.lock();
        conn.query_row(
            "SELECT id, username, password_hash, created_at FROM accounts WHERE id = ?1",
            params![id],
            account_from_row,
        )
        .optional()
        .map_err(|e| e.to_string())
    }

    fn list_accounts(&self) -> StoreResult<Vec<Account>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT id, username, password_hash, created_at FROM accounts ORDER BY id")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], account_from_row)
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    fn delete_account(&self, username: &str) -> StoreResult<bool> {
        let conn = self.lock();
        let n = conn
            .execute("DELETE FROM accounts WHERE username = ?1", params![username])
            .map_err(|e| e.to_string())?;
        conn.execute(
            "DELETE FROM login_blocks WHERE username = ?1",
            params![username],
        )
        .map_err(|e| e.to_string())?;
        Ok(n > 0)
    }

    fn set_password_hash(&self, account_id: i64, password_hash: &str) -> StoreResult<()> {
        let conn = self.lock();
        conn.execute(
            "UPDATE accounts SET password_hash = ?1 WHERE id = ?2",
            params![password_hash, account_id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn create_session(
        &self,
        token_hash: &str,
        account_id: i64,
        username: &str,
        expires_at: i64,
    ) -> StoreResult<()> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO sessions (token_hash, account_id, username, expires_at, stage, created_at)
             VALUES (?1, ?2, ?3, ?4, 0, ?5)",
            params![token_hash, account_id, username, expires_at, now_unix()],
        )
        .map_err(|e| format!("create_session: {e}"))?;
        Ok(())
    }

    fn get_session(&self, token_hash: &str) -> StoreResult<Option<Session>> {
        let conn = self.lock();
        conn.query_row(
            "SELECT token_hash, account_id, username, expires_at, stage, created_at
             FROM sessions WHERE token_hash = ?1",
            params![token_hash],
            |row| {
                Ok(Session {
                    token_hash: row.get(0)?,
                    account_id: row.get(1)?,
                    username: row.get(2)?,
                    expires_at: row.get(3)?,
                    stage: SessionStage::from_i64(row.get(4)?),
                    created_at: row.get(5)?,
                })
            },
        )
        .optional()
        .map_err(|e| e.to_string())
    }

    fn update_session_stage(
        &self,
        token_hash: &str,
        stage: SessionStage,
        expires_at: i64,
    ) -> StoreResult<()> {
        let conn = self.lock();
        conn.execute(
            "UPDATE sessions SET stage = ?1, expires_at = ?2 WHERE token_hash = ?3",
            params![stage as i64, expires_at, token_hash],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn revoke_session(&self, token_hash: &str) -> StoreResult<()> {
        let conn = self.lock();
        conn.execute(
            "DELETE FROM sessions WHERE token_hash = ?1",
            params![token_hash],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn revoke_sessions_for_account(&self, account_id: i64) -> StoreResult<()> {
        let conn = self.lock();
        conn.execute(
            "DELETE FROM sessions WHERE account_id = ?1",
            params![account_id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn purge_expired_sessions(&self, now: i64) -> StoreResult<()> {
        let conn = self.lock();
        conn.execute("DELETE FROM sessions WHERE expires_at <= ?1", params![now])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn get_login_block(&self, username: &str) -> StoreResult<Option<LoginBlock>> {
        let conn = self.lock();
        conn.query_row(
            "SELECT banned_until, failed_attempts, last_failed_at FROM login_blocks WHERE username = ?1",
            params![username],
            |row| {
                Ok(LoginBlock {
                    banned_until: row.get(0)?,
                    failed_attempts: row.get::<_, i64>(1)?.max(0) as u32,
                    last_failed_at: row.get(2)?,
                })
            },
        )
        .optional()
        .map_err(|e| e.to_string())
    }

    fn set_login_block(&self, username: &str, block: LoginBlock) -> StoreResult<()> {
        let conn = self.lock();
        conn.execute(
            "INSERT OR REPLACE INTO login_blocks (username, banned_until, failed_attempts, last_failed_at) VALUES (?1, ?2, ?3, ?4)",
            params![
                username,
                block.banned_until,
                block.failed_attempts as i64,
                block.last_failed_at
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn clear_login_block(&self, username: &str) -> StoreResult<bool> {
        let conn = self.lock();
        let n = conn
            .execute(
                "DELETE FROM login_blocks WHERE username = ?1",
                params![username],
            )
            .map_err(|e| e.to_string())?;
        Ok(n > 0)
    }

    fn list_characters(&self, account_id: i64) -> StoreResult<Vec<CharacterRecord>> {
        let conn = self.lock();
        let sql = format!(
            "SELECT {CHAR_COLS} FROM characters WHERE account_id = ?1 ORDER BY id"
        );
        let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![account_id], character_from_row)
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    fn get_character(&self, account_id: i64, name: &str) -> StoreResult<Option<CharacterRecord>> {
        let conn = self.lock();
        let sql = format!(
            "SELECT {CHAR_COLS} FROM characters WHERE account_id = ?1 AND name = ?2"
        );
        conn.query_row(&sql, params![account_id, name], character_from_row)
            .optional()
            .map_err(|e| e.to_string())
    }

    fn create_character(&self, account_id: i64, name: &str) -> StoreResult<CharacterRecord> {
        let conn = self.lock();
        let created_at = now_unix();
        conn.execute(
            "INSERT INTO characters (account_id, name, rank, rank_point, win, loss, dishonor_time, dishonor_point, cra, cash, guild_name, created_at)
             VALUES (?1, ?2, ?3, 0, 0, 0, 0, 0, ?4, 0, '', ?5)",
            params![account_id, name, DEFAULT_RANK, DEFAULT_CRA, created_at],
        )
        .map_err(|e| format!("create_character: {e}"))?;
        let id = conn.last_insert_rowid();
        Ok(CharacterRecord {
            id,
            account_id,
            name: name.to_string(),
            rank: DEFAULT_RANK,
            rank_point: 0,
            win: 0,
            loss: 0,
            dishonor_time: 0,
            dishonor_point: 0,
            cra: DEFAULT_CRA,
            cash: 0,
            guild_name: String::new(),
            created_at,
        })
    }

    fn character_name_exists(&self, name: &str) -> StoreResult<bool> {
        let conn = self.lock();
        conn.query_row(
            "SELECT 1 FROM characters WHERE name = ?1 LIMIT 1",
            params![name],
            |_| Ok(()),
        )
        .optional()
        .map(|row| row.is_some())
        .map_err(|e| e.to_string())
    }

    fn delete_character(&self, account_id: i64, name: &str) -> StoreResult<bool> {
        let conn = self.lock();
        let n = conn
            .execute(
                "DELETE FROM characters WHERE account_id = ?1 AND name = ?2",
                params![account_id, name],
            )
            .map_err(|e| e.to_string())?;
        Ok(n > 0)
    }

    fn set_cra(&self, account_id: i64, character: Option<&str>, cra: u64) -> StoreResult<u64> {
        let conn = self.lock();
        let n = match character {
            Some(name) => conn.execute(
                "UPDATE characters SET cra = ?1 WHERE account_id = ?2 AND name = ?3",
                params![cra, account_id, name],
            ),
            None => conn.execute(
                "UPDATE characters SET cra = ?1 WHERE account_id = ?2",
                params![cra, account_id],
            ),
        }
        .map_err(|e| e.to_string())?;
        Ok(n as u64)
    }

    fn set_rank(&self, account_id: i64, character: Option<&str>, rank: u8) -> StoreResult<u64> {
        let conn = self.lock();
        let rank = rank.clamp(1, crate::domain::MAX_RANK);
        let rank_point = crate::domain::rank_start_point(rank);
        let n = match character {
            Some(name) => conn.execute(
                "UPDATE characters SET rank = ?1, rank_point = ?2 WHERE account_id = ?3 AND name = ?4",
                params![rank, rank_point, account_id, name],
            ),
            None => conn.execute(
                "UPDATE characters SET rank = ?1, rank_point = ?2 WHERE account_id = ?3",
                params![rank, rank_point, account_id],
            ),
        }
        .map_err(|e| e.to_string())?;
        Ok(n as u64)
    }

    fn update_character(&self, c: &CharacterRecord) -> StoreResult<()> {
        let (rank, rank_point) = crate::domain::normalize_rank_progress(c.rank, c.rank_point);
        let conn = self.lock();
        conn.execute(
            "UPDATE characters SET rank=?1, rank_point=?2, win=?3, loss=?4, dishonor_time=?5, dishonor_point=?6, cra=?7, cash=?8, guild_name=?9 WHERE id=?10",
            params![
                rank,
                rank_point,
                c.win,
                c.loss,
                c.dishonor_time,
                c.dishonor_point,
                c.cra,
                c.cash,
                c.guild_name,
                c.id
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn record_match(
        &self,
        account_id: i64,
        character: &str,
        won: bool,
        rank_points_delta: i64,
        cra_delta: i64,
    ) -> StoreResult<Option<CharacterRecord>> {
        let conn = self.lock();
        let sql = format!(
            "SELECT {CHAR_COLS} FROM characters WHERE account_id = ?1 AND name = ?2"
        );
        let current: Option<CharacterRecord> = conn
            .query_row(&sql, params![account_id, character], character_from_row)
            .optional()
            .map_err(|e| e.to_string())?;
        let Some(mut c) = current else {
            return Ok(None);
        };
        if won {
            c.win = c.win.saturating_add(1);
        } else {
            c.loss = c.loss.saturating_add(1);
        }
        let (rank, rank_point) =
            crate::domain::apply_rank_points(c.rank, c.rank_point, rank_points_delta);
        c.rank = rank;
        c.rank_point = rank_point;
        c.cra = (c.cra as i64 + cra_delta).max(0) as u64;
        conn.execute(
            "UPDATE characters SET rank=?1, rank_point=?2, win=?3, loss=?4, cra=?5 WHERE id=?6",
            params![c.rank, c.rank_point, c.win, c.loss, c.cra, c.id],
        )
        .map_err(|e| e.to_string())?;
        Ok(Some(c))
    }

    fn apply_match_rewards(
        &self,
        account_id: i64,
        character: &str,
        rank_points_delta: i64,
        cra_delta: i64,
    ) -> StoreResult<Option<CharacterRecord>> {
        let conn = self.lock();
        let sql = format!(
            "SELECT {CHAR_COLS} FROM characters WHERE account_id = ?1 AND name = ?2"
        );
        let current: Option<CharacterRecord> = conn
            .query_row(&sql, params![account_id, character], character_from_row)
            .optional()
            .map_err(|e| e.to_string())?;
        let Some(mut c) = current else {
            return Ok(None);
        };
        let (rank, rank_point) =
            crate::domain::apply_rank_points(c.rank, c.rank_point, rank_points_delta);
        c.rank = rank;
        c.rank_point = rank_point;
        c.cra = (c.cra as i64 + cra_delta).max(0) as u64;
        conn.execute(
            "UPDATE characters SET rank=?1, rank_point=?2, cra=?3 WHERE id=?4",
            params![c.rank, c.rank_point, c.cra, c.id],
        )
        .map_err(|e| e.to_string())?;
        Ok(Some(c))
    }

    fn insert_match(
        &self,
        account_id: i64,
        character: &str,
        mode: u8,
        map_id: u16,
        raw_payload: &[u8],
    ) -> StoreResult<()> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO matches (account_id, character_name, mode, map_id, raw_payload, played_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![account_id, character, mode, map_id, raw_payload, now_unix()],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }
}
