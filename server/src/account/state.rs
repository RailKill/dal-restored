//! Per-process character registry shared by every account-server connection.
//!
//! The Python mock kept a module-level `CHARACTERS` list; here it is an
//! explicit shared state object so the create-character handler and the
//! character-list handler can both reach it safely.

use std::sync::{Mutex, MutexGuard};

use crate::protocol::payload::Character;

/// The seeded sample character, so "Select A Nickname" is never empty.
fn seed() -> Vec<Character> {
    vec![Character::new("test")]
}

#[derive(Default)]
pub struct CharacterStore {
    characters: Mutex<Vec<Character>>,
}

impl CharacterStore {
    pub fn new() -> Self {
        Self {
            characters: Mutex::new(seed()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Character>> {
        // A poisoned store still holds usable data; the mock has no recovery.
        self.characters
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Snapshot of the current characters.
    pub fn list(&self) -> Vec<Character> {
        self.lock().clone()
    }

    /// Append a created character and return the new list.
    pub fn add(&self, name: impl Into<String>) -> Vec<Character> {
        let mut characters = self.lock();
        characters.push(Character::new(name));
        characters.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_with_one_character() {
        let store = CharacterStore::new();
        let list = store.list();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "test");
    }

    #[test]
    fn add_appends() {
        let store = CharacterStore::new();
        let list = store.add("hero");
        assert_eq!(list.len(), 2);
        assert_eq!(list[1].name, "hero");
    }
}
