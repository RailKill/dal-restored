//! In-memory storage for `PERSIST=0` and unit tests.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::domain::{
    now_unix, Account, CharacterRecord, Session, SessionStage, DEFAULT_CRA, DEFAULT_RANK,
};
use crate::storage::{LoginBlock, Storage, StoreResult};

#[derive(Default)]
struct Data {
    accounts: HashMap<i64, Account>,
    accounts_by_name: HashMap<String, i64>,
    characters: HashMap<i64, CharacterRecord>,
    characters_by_name: HashMap<String, i64>,
    sessions: HashMap<String, Session>,
    login_blocks: HashMap<String, LoginBlock>,
    next_account_id: i64,
    next_character_id: i64,
}

pub struct MemoryStore {
    data: Mutex<Data>,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self {
            data: Mutex::new(Data {
                next_account_id: 1,
                next_character_id: 1,
                ..Default::default()
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Data> {
        self.data.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Default for MemoryStore {
    fn default() -> Self {
        Self::new()
    }
}

impl Storage for MemoryStore {
    fn backend_name(&self) -> String {
        "memory".to_string()
    }

    fn create_account(&self, username: &str, password_hash: &str) -> StoreResult<Account> {
        let mut data = self.lock();
        if data.accounts_by_name.contains_key(username) {
            return Err("username already exists".to_string());
        }
        let id = data.next_account_id;
        data.next_account_id += 1;
        let account = Account {
            id,
            username: username.to_string(),
            password_hash: password_hash.to_string(),
            created_at: now_unix(),
        };
        data.accounts.insert(id, account.clone());
        data.accounts_by_name.insert(username.to_string(), id);
        Ok(account)
    }

    fn get_account_by_username(&self, username: &str) -> StoreResult<Option<Account>> {
        let data = self.lock();
        Ok(data
            .accounts_by_name
            .get(username)
            .and_then(|id| data.accounts.get(id))
            .cloned())
    }

    fn get_account_by_id(&self, id: i64) -> StoreResult<Option<Account>> {
        Ok(self.lock().accounts.get(&id).cloned())
    }

    fn list_accounts(&self) -> StoreResult<Vec<Account>> {
        Ok(self.lock().accounts.values().cloned().collect())
    }

    fn delete_account(&self, username: &str) -> StoreResult<bool> {
        let mut data = self.lock();
        let Some(id) = data.accounts_by_name.remove(username) else {
            return Ok(false);
        };
        data.accounts.remove(&id);
        data.sessions.retain(|_, s| s.account_id != id);
        let names: Vec<String> = data
            .characters
            .values()
            .filter(|c| c.account_id == id)
            .map(|c| c.name.clone())
            .collect();
        for name in names {
            data.characters_by_name.remove(&name);
        }
        data.characters.retain(|_, c| c.account_id != id);
        data.login_blocks.remove(username);
        Ok(true)
    }

    fn set_password_hash(&self, account_id: i64, password_hash: &str) -> StoreResult<()> {
        let mut data = self.lock();
        if let Some(account) = data.accounts.get_mut(&account_id) {
            account.password_hash = password_hash.to_string();
        }
        Ok(())
    }

    fn create_session(
        &self,
        token_hash: &str,
        account_id: i64,
        username: &str,
        expires_at: i64,
    ) -> StoreResult<()> {
        let mut data = self.lock();
        data.sessions.insert(
            token_hash.to_string(),
            Session {
                token_hash: token_hash.to_string(),
                account_id,
                username: username.to_string(),
                expires_at,
                stage: SessionStage::Issued,
                created_at: now_unix(),
            },
        );
        Ok(())
    }

    fn get_session(&self, token_hash: &str) -> StoreResult<Option<Session>> {
        Ok(self.lock().sessions.get(token_hash).cloned())
    }

    fn update_session_stage(
        &self,
        token_hash: &str,
        stage: SessionStage,
        expires_at: i64,
    ) -> StoreResult<()> {
        let mut data = self.lock();
        if let Some(session) = data.sessions.get_mut(token_hash) {
            session.stage = stage;
            session.expires_at = expires_at;
        }
        Ok(())
    }

    fn revoke_session(&self, token_hash: &str) -> StoreResult<()> {
        self.lock().sessions.remove(token_hash);
        Ok(())
    }

    fn revoke_sessions_for_account(&self, account_id: i64) -> StoreResult<()> {
        self.lock().sessions.retain(|_, s| s.account_id != account_id);
        Ok(())
    }

    fn purge_expired_sessions(&self, now: i64) -> StoreResult<()> {
        self.lock().sessions.retain(|_, s| s.expires_at > now);
        Ok(())
    }

    fn get_login_block(&self, username: &str) -> StoreResult<Option<LoginBlock>> {
        Ok(self.lock().login_blocks.get(username).copied())
    }

    fn set_login_block(&self, username: &str, block: LoginBlock) -> StoreResult<()> {
        self.lock().login_blocks.insert(username.to_string(), block);
        Ok(())
    }

    fn clear_login_block(&self, username: &str) -> StoreResult<bool> {
        Ok(self.lock().login_blocks.remove(username).is_some())
    }

    fn list_characters(&self, account_id: i64) -> StoreResult<Vec<CharacterRecord>> {
        let data = self.lock();
        let mut list: Vec<CharacterRecord> = data
            .characters
            .values()
            .filter(|c| c.account_id == account_id)
            .cloned()
            .collect();
        list.sort_by_key(|c| c.id);
        Ok(list)
    }

    fn get_character(&self, account_id: i64, name: &str) -> StoreResult<Option<CharacterRecord>> {
        let data = self.lock();
        Ok(data
            .characters_by_name
            .get(name)
            .and_then(|id| data.characters.get(id))
            .filter(|c| c.account_id == account_id)
            .cloned())
    }

    fn create_character(&self, account_id: i64, name: &str) -> StoreResult<CharacterRecord> {
        let mut data = self.lock();
        if data.characters_by_name.contains_key(name) {
            return Err("character name already exists".to_string());
        }
        let id = data.next_character_id;
        data.next_character_id += 1;
        let character = CharacterRecord {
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
            created_at: now_unix(),
        };
        data.characters.insert(id, character.clone());
        data.characters_by_name.insert(name.to_string(), id);
        Ok(character)
    }

    fn character_name_exists(&self, name: &str) -> StoreResult<bool> {
        Ok(self.lock().characters_by_name.contains_key(name))
    }

    fn delete_character(&self, account_id: i64, name: &str) -> StoreResult<bool> {
        let mut data = self.lock();
        let Some(id) = data.characters_by_name.get(name).copied() else {
            return Ok(false);
        };
        let owned = data
            .characters
            .get(&id)
            .map(|c| c.account_id == account_id)
            .unwrap_or(false);
        if !owned {
            return Ok(false);
        }
        data.characters_by_name.remove(name);
        data.characters.remove(&id);
        Ok(true)
    }

    fn set_cra(&self, account_id: i64, character: Option<&str>, cra: u64) -> StoreResult<u64> {
        let mut data = self.lock();
        let mut updated = 0;
        for c in data.characters.values_mut() {
            if c.account_id == account_id && character.map(|n| n == c.name).unwrap_or(true) {
                c.cra = cra;
                updated += 1;
            }
        }
        Ok(updated)
    }

    fn set_rank(&self, account_id: i64, character: Option<&str>, rank: u8) -> StoreResult<u64> {
        let mut data = self.lock();
        let rank = rank.clamp(1, crate::domain::MAX_RANK);
        let rank_point = crate::domain::rank_start_point(rank);
        let mut updated = 0;
        for c in data.characters.values_mut() {
            if c.account_id == account_id && character.map(|n| n == c.name).unwrap_or(true) {
                c.rank = rank;
                c.rank_point = rank_point;
                updated += 1;
            }
        }
        Ok(updated)
    }

    fn update_character(&self, character: &CharacterRecord) -> StoreResult<()> {
        let (rank, rank_point) =
            crate::domain::normalize_rank_progress(character.rank, character.rank_point);
        let mut data = self.lock();
        if let Some(existing) = data.characters.get_mut(&character.id) {
            let mut updated = character.clone();
            updated.rank = rank;
            updated.rank_point = rank_point;
            *existing = updated;
        }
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
        let mut data = self.lock();
        let Some(id) = data.characters_by_name.get(character).copied() else {
            return Ok(None);
        };
        let Some(c) = data.characters.get_mut(&id) else {
            return Ok(None);
        };
        if c.account_id != account_id {
            return Ok(None);
        }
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
        Ok(Some(c.clone()))
    }

    fn apply_match_rewards(
        &self,
        account_id: i64,
        character: &str,
        rank_points_delta: i64,
        cra_delta: i64,
    ) -> StoreResult<Option<CharacterRecord>> {
        let mut data = self.lock();
        let Some(id) = data.characters_by_name.get(character).copied() else {
            return Ok(None);
        };
        let Some(c) = data.characters.get_mut(&id) else {
            return Ok(None);
        };
        if c.account_id != account_id {
            return Ok(None);
        }
        let (rank, rank_point) =
            crate::domain::apply_rank_points(c.rank, c.rank_point, rank_points_delta);
        c.rank = rank;
        c.rank_point = rank_point;
        c.cra = (c.cra as i64 + cra_delta).max(0) as u64;
        Ok(Some(c.clone()))
    }

    fn insert_match(
        &self,
        _account_id: i64,
        _character: &str,
        _mode: u8,
        _map_id: u16,
        _raw_payload: &[u8],
    ) -> StoreResult<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_rank_updates_rank_point_to_rank_start() {
        let store = MemoryStore::new();
        let account = store.create_account("alice", "hash").unwrap();
        let ch = store.create_character(account.id, "AliceMain").unwrap();
        assert_eq!((ch.rank, ch.rank_point), (1, 0));

        let n = store.set_rank(account.id, Some("AliceMain"), 2).unwrap();
        assert_eq!(n, 1);
        let ch = store.get_character(account.id, "AliceMain").unwrap().unwrap();
        assert_eq!((ch.rank, ch.rank_point), (2, 1199));

        let n = store.set_rank(account.id, Some("AliceMain"), 100).unwrap();
        assert_eq!(n, 1);
        let ch = store.get_character(account.id, "AliceMain").unwrap().unwrap();
        assert_eq!((ch.rank, ch.rank_point), (100, 3_096_374));
    }

    #[test]
    fn record_match_accumulates_rank_points_promotes_and_floors() {
        let store = MemoryStore::new();
        let account = store.create_account("alice", "hash").unwrap();
        store.create_character(account.id, "AliceMain").unwrap();

        let ch = store
            .record_match(account.id, "AliceMain", true, 1199, 0)
            .unwrap()
            .unwrap();
        assert_eq!((ch.rank, ch.rank_point, ch.win, ch.loss), (2, 1199, 1, 0));

        // Negative delta cannot reduce points below the current rank's start.
        let ch = store
            .record_match(account.id, "AliceMain", false, -5000, 0)
            .unwrap()
            .unwrap();
        assert_eq!((ch.rank, ch.rank_point, ch.win, ch.loss), (2, 1199, 1, 1));

        // Crossing the next threshold promotes again.
        let ch = store
            .apply_match_rewards(account.id, "AliceMain", 1188, 0)
            .unwrap()
            .unwrap();
        assert_eq!((ch.rank, ch.rank_point), (3, 2387));
    }
}
