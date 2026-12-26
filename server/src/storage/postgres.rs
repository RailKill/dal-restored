//! PostgreSQL storage backend for split-host deployments.

use std::sync::{Mutex, MutexGuard};

use postgres::{Client, NoTls, Row};

use crate::domain::{
    now_unix, Account, CharacterRecord, Session, SessionStage, DEFAULT_CRA, DEFAULT_RANK,
};
use crate::storage::{LoginBlock, Storage, StoreResult};

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS accounts (
    id BIGSERIAL PRIMARY KEY,
    username TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL,
    created_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS sessions (
    token_hash TEXT PRIMARY KEY,
    account_id BIGINT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    username TEXT NOT NULL,
    expires_at BIGINT NOT NULL,
    stage BIGINT NOT NULL DEFAULT 0,
    created_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS characters (
    id BIGSERIAL PRIMARY KEY,
    account_id BIGINT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    name TEXT NOT NULL UNIQUE,
    rank INTEGER NOT NULL DEFAULT 1,
    rank_point BIGINT NOT NULL DEFAULT 0,
    win INTEGER NOT NULL DEFAULT 0,
    loss INTEGER NOT NULL DEFAULT 0,
    dishonor_time INTEGER NOT NULL DEFAULT 0,
    dishonor_point INTEGER NOT NULL DEFAULT 0,
    cra BIGINT NOT NULL DEFAULT 30000,
    cash BIGINT NOT NULL DEFAULT 0,
    guild_name TEXT NOT NULL DEFAULT '',
    created_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_characters_account ON characters(account_id);
CREATE TABLE IF NOT EXISTS login_blocks (
    username TEXT PRIMARY KEY,
    banned_until BIGINT NOT NULL DEFAULT 0,
    failed_attempts BIGINT NOT NULL DEFAULT 0,
    last_failed_at BIGINT NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS matches (
    id BIGSERIAL PRIMARY KEY,
    account_id BIGINT NOT NULL,
    character_name TEXT NOT NULL,
    mode INTEGER NOT NULL,
    map_id INTEGER NOT NULL,
    raw_payload BYTEA,
    played_at BIGINT NOT NULL
);
"#;

pub struct PostgresStore {
    client: Mutex<Client>,
}

impl PostgresStore {
    pub fn connect(url: &str) -> StoreResult<Self> {
        let mut client = Client::connect(url, NoTls)
            .map_err(|e| format!("postgres connect: {e}"))?;
        client
            .batch_execute(SCHEMA)
            .map_err(|e| format!("postgres migrate: {e}"))?;
        Ok(Self {
            client: Mutex::new(client),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Client> {
        self.client.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn account_from_row(row: &Row) -> Account {
    Account {
        id: row.get(0),
        username: row.get(1),
        password_hash: row.get(2),
        created_at: row.get(3),
    }
}

fn character_from_row(row: &Row) -> CharacterRecord {
    CharacterRecord {
        id: row.get(0),
        account_id: row.get(1),
        name: row.get(2),
        rank: row.get::<_, i32>(3).max(1) as u8,
        rank_point: row.get::<_, i64>(4).max(0) as u32,
        win: row.get::<_, i32>(5).max(0) as u16,
        loss: row.get::<_, i32>(6).max(0) as u16,
        dishonor_time: row.get::<_, i32>(7).max(0) as u16,
        dishonor_point: row.get::<_, i32>(8).max(0) as u16,
        cra: row.get::<_, i64>(9).max(0) as u64,
        cash: row.get::<_, i64>(10).max(0) as u32,
        guild_name: row.get(11),
        created_at: row.get(12),
    }
}

const CHAR_COLS: &str = "id, account_id, name, rank, rank_point, win, loss, dishonor_time, dishonor_point, cra, cash, guild_name, created_at";

impl Storage for PostgresStore {
    fn backend_name(&self) -> String {
        "postgres".to_string()
    }

    fn create_account(&self, username: &str, password_hash: &str) -> StoreResult<Account> {
        let mut client = self.lock();
        let created_at = now_unix();
        let row = client
            .query_one(
                "INSERT INTO accounts (username, password_hash, created_at) VALUES ($1, $2, $3)
                 RETURNING id, username, password_hash, created_at",
                &[&username, &password_hash, &created_at],
            )
            .map_err(|e| format!("create_account: {e}"))?;
        Ok(account_from_row(&row))
    }

    fn get_account_by_username(&self, username: &str) -> StoreResult<Option<Account>> {
        let mut client = self.lock();
        let row = client
            .query_opt(
                "SELECT id, username, password_hash, created_at FROM accounts WHERE username = $1",
                &[&username],
            )
            .map_err(|e| e.to_string())?;
        Ok(row.as_ref().map(account_from_row))
    }

    fn get_account_by_id(&self, id: i64) -> StoreResult<Option<Account>> {
        let mut client = self.lock();
        let row = client
            .query_opt(
                "SELECT id, username, password_hash, created_at FROM accounts WHERE id = $1",
                &[&id],
            )
            .map_err(|e| e.to_string())?;
        Ok(row.as_ref().map(account_from_row))
    }

    fn list_accounts(&self) -> StoreResult<Vec<Account>> {
        let mut client = self.lock();
        let rows = client
            .query("SELECT id, username, password_hash, created_at FROM accounts ORDER BY id", &[])
            .map_err(|e| e.to_string())?;
        Ok(rows.iter().map(account_from_row).collect())
    }

    fn delete_account(&self, username: &str) -> StoreResult<bool> {
        let mut client = self.lock();
        let n = client
            .execute("DELETE FROM accounts WHERE username = $1", &[&username])
            .map_err(|e| e.to_string())?;
        client
            .execute("DELETE FROM login_blocks WHERE username = $1", &[&username])
            .map_err(|e| e.to_string())?;
        Ok(n > 0)
    }

    fn set_password_hash(&self, account_id: i64, password_hash: &str) -> StoreResult<()> {
        let mut client = self.lock();
        client
            .execute(
                "UPDATE accounts SET password_hash = $1 WHERE id = $2",
                &[&password_hash, &account_id],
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
        let mut client = self.lock();
        client
            .execute(
                "INSERT INTO sessions (token_hash, account_id, username, expires_at, stage, created_at)
                 VALUES ($1, $2, $3, $4, 0, $5)",
                &[&token_hash, &account_id, &username, &expires_at, &now_unix()],
            )
            .map_err(|e| format!("create_session: {e}"))?;
        Ok(())
    }

    fn get_session(&self, token_hash: &str) -> StoreResult<Option<Session>> {
        let mut client = self.lock();
        let row = client
            .query_opt(
                "SELECT token_hash, account_id, username, expires_at, stage, created_at
                 FROM sessions WHERE token_hash = $1",
                &[&token_hash],
            )
            .map_err(|e| e.to_string())?;
        Ok(row.map(|row| Session {
            token_hash: row.get(0),
            account_id: row.get(1),
            username: row.get(2),
            expires_at: row.get(3),
            stage: SessionStage::from_i64(row.get(4)),
            created_at: row.get(5),
        }))
    }

    fn update_session_stage(
        &self,
        token_hash: &str,
        stage: SessionStage,
        expires_at: i64,
    ) -> StoreResult<()> {
        let mut client = self.lock();
        client
            .execute(
                "UPDATE sessions SET stage = $1, expires_at = $2 WHERE token_hash = $3",
                &[&(stage as i64), &expires_at, &token_hash],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn revoke_session(&self, token_hash: &str) -> StoreResult<()> {
        let mut client = self.lock();
        client
            .execute("DELETE FROM sessions WHERE token_hash = $1", &[&token_hash])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn revoke_sessions_for_account(&self, account_id: i64) -> StoreResult<()> {
        let mut client = self.lock();
        client
            .execute("DELETE FROM sessions WHERE account_id = $1", &[&account_id])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn purge_expired_sessions(&self, now: i64) -> StoreResult<()> {
        let mut client = self.lock();
        client
            .execute("DELETE FROM sessions WHERE expires_at <= $1", &[&now])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn get_login_block(&self, username: &str) -> StoreResult<Option<LoginBlock>> {
        let mut client = self.lock();
        let row = client
            .query_opt(
                "SELECT banned_until, failed_attempts, last_failed_at FROM login_blocks WHERE username = $1",
                &[&username],
            )
            .map_err(|e| e.to_string())?;
        Ok(row.map(|row| LoginBlock {
            banned_until: row.get(0),
            failed_attempts: row.get::<_, i64>(1).max(0) as u32,
            last_failed_at: row.get(2),
        }))
    }

    fn set_login_block(&self, username: &str, block: LoginBlock) -> StoreResult<()> {
        let mut client = self.lock();
        client
            .execute(
                "INSERT INTO login_blocks (username, banned_until, failed_attempts, last_failed_at)
                 VALUES ($1, $2, $3, $4)
                 ON CONFLICT (username) DO UPDATE SET
                   banned_until = EXCLUDED.banned_until,
                   failed_attempts = EXCLUDED.failed_attempts,
                   last_failed_at = EXCLUDED.last_failed_at",
                &[
                    &username,
                    &block.banned_until,
                    &(block.failed_attempts as i64),
                    &block.last_failed_at,
                ],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn clear_login_block(&self, username: &str) -> StoreResult<bool> {
        let mut client = self.lock();
        let n = client
            .execute(
                "DELETE FROM login_blocks WHERE username = $1",
                &[&username],
            )
            .map_err(|e| e.to_string())?;
        Ok(n > 0)
    }

    fn list_characters(&self, account_id: i64) -> StoreResult<Vec<CharacterRecord>> {
        let mut client = self.lock();
        let sql = format!(
            "SELECT {CHAR_COLS} FROM characters WHERE account_id = $1 ORDER BY id"
        );
        let rows = client
            .query(&sql, &[&account_id])
            .map_err(|e| e.to_string())?;
        Ok(rows.iter().map(character_from_row).collect())
    }

    fn get_character(&self, account_id: i64, name: &str) -> StoreResult<Option<CharacterRecord>> {
        let mut client = self.lock();
        let sql = format!(
            "SELECT {CHAR_COLS} FROM characters WHERE account_id = $1 AND name = $2"
        );
        let row = client
            .query_opt(&sql, &[&account_id, &name])
            .map_err(|e| e.to_string())?;
        Ok(row.as_ref().map(character_from_row))
    }

    fn create_character(&self, account_id: i64, name: &str) -> StoreResult<CharacterRecord> {
        let mut client = self.lock();
        let created_at = now_unix();
        let row = client
            .query_one(
                "INSERT INTO characters (account_id, name, rank, rank_point, win, loss, dishonor_time, dishonor_point, cra, cash, guild_name, created_at)
                 VALUES ($1, $2, $3, 0, 0, 0, 0, 0, $4, 0, '', $5)
                 RETURNING id, account_id, name, rank, rank_point, win, loss, dishonor_time, dishonor_point, cra, cash, guild_name, created_at",
                &[&account_id, &name, &(DEFAULT_RANK as i32), &(DEFAULT_CRA as i64), &created_at],
            )
            .map_err(|e| format!("create_character: {e}"))?;
        Ok(character_from_row(&row))
    }

    fn character_name_exists(&self, name: &str) -> StoreResult<bool> {
        let mut client = self.lock();
        let row = client
            .query_opt(
                "SELECT 1 FROM characters WHERE name = $1 LIMIT 1",
                &[&name],
            )
            .map_err(|e| e.to_string())?;
        Ok(row.is_some())
    }

    fn delete_character(&self, account_id: i64, name: &str) -> StoreResult<bool> {
        let mut client = self.lock();
        let n = client
            .execute(
                "DELETE FROM characters WHERE account_id = $1 AND name = $2",
                &[&account_id, &name],
            )
            .map_err(|e| e.to_string())?;
        Ok(n > 0)
    }

    fn set_cra(&self, account_id: i64, character: Option<&str>, cra: u64) -> StoreResult<u64> {
        let mut client = self.lock();
        let cra_i = cra as i64;
        let n = match character {
            Some(name) => client.execute(
                "UPDATE characters SET cra = $1 WHERE account_id = $2 AND name = $3",
                &[&cra_i, &account_id, &name],
            ),
            None => client.execute(
                "UPDATE characters SET cra = $1 WHERE account_id = $2",
                &[&cra_i, &account_id],
            ),
        }
        .map_err(|e| e.to_string())?;
        Ok(n)
    }

    fn set_rank(&self, account_id: i64, character: Option<&str>, rank: u8) -> StoreResult<u64> {
        let mut client = self.lock();
        let rank = rank.clamp(1, crate::domain::MAX_RANK);
        let rank_i = rank as i32;
        let rank_point_i = i64::from(crate::domain::rank_start_point(rank));
        let n = match character {
            Some(name) => client.execute(
                "UPDATE characters SET rank = $1, rank_point = $2 WHERE account_id = $3 AND name = $4",
                &[&rank_i, &rank_point_i, &account_id, &name],
            ),
            None => client.execute(
                "UPDATE characters SET rank = $1, rank_point = $2 WHERE account_id = $3",
                &[&rank_i, &rank_point_i, &account_id],
            ),
        }
        .map_err(|e| e.to_string())?;
        Ok(n)
    }

    fn update_character(&self, c: &CharacterRecord) -> StoreResult<()> {
        let (rank, rank_point) = crate::domain::normalize_rank_progress(c.rank, c.rank_point);
        let mut client = self.lock();
        client
            .execute(
                "UPDATE characters SET rank=$1, rank_point=$2, win=$3, loss=$4, dishonor_time=$5, dishonor_point=$6, cra=$7, cash=$8, guild_name=$9 WHERE id=$10",
                &[
                    &(rank as i32),
                    &(rank_point as i64),
                    &(c.win as i32),
                    &(c.loss as i32),
                    &(c.dishonor_time as i32),
                    &(c.dishonor_point as i32),
                    &(c.cra as i64),
                    &(c.cash as i64),
                    &c.guild_name,
                    &c.id,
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
        let Some(mut c) = self.get_character(account_id, character)? else {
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
        self.update_character(&c)?;
        Ok(Some(c))
    }

    fn apply_match_rewards(
        &self,
        account_id: i64,
        character: &str,
        rank_points_delta: i64,
        cra_delta: i64,
    ) -> StoreResult<Option<CharacterRecord>> {
        let Some(mut c) = self.get_character(account_id, character)? else {
            return Ok(None);
        };
        let (rank, rank_point) =
            crate::domain::apply_rank_points(c.rank, c.rank_point, rank_points_delta);
        c.rank = rank;
        c.rank_point = rank_point;
        c.cra = (c.cra as i64 + cra_delta).max(0) as u64;
        self.update_character(&c)?;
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
        let mut client = self.lock();
        client
            .execute(
                "INSERT INTO matches (account_id, character_name, mode, map_id, raw_payload, played_at)
                 VALUES ($1, $2, $3, $4, $5, $6)",
                &[
                    &account_id,
                    &character,
                    &(mode as i32),
                    &(map_id as i32),
                    &raw_payload,
                    &now_unix(),
                ],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}
