//! Password hashing (Argon2id) and opaque session tokens.

use argon2::password_hash::{rand_core::OsRng as PwOsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::{Digest, Sha256};

use crate::domain::now_unix;

/// Session token length in bytes (128 bits).
pub const TOKEN_LEN: usize = 16;
/// Handoff token lifetime before the world server sees it (10 minutes).
pub const LOGIN_SESSION_TTL_SECS: i64 = 10 * 60;
/// Extended session lifetime after the world server authenticates (12 hours).
pub const ACTIVE_SESSION_TTL_SECS: i64 = 12 * 60 * 60;

fn argon2() -> Argon2<'static> {
    // Argon2id with sensible interactive-login parameters (m=19 MiB, t=2, p=1).
    let params = Params::new(19 * 1024, 2, 1, None).expect("valid argon2 params");
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
}

pub fn hash_password(password: &str) -> Result<String, String> {
    let salt = SaltString::generate(&mut PwOsRng);
    argon2()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|err| format!("argon2 hash failed: {err}"))
}

pub fn verify_password(hash: &str, password: &str) -> bool {
    if hash.is_empty() || hash == "!guest" {
        return false;
    }
    let Ok(parsed) = PasswordHash::new(hash) else {
        return false;
    };
    argon2()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

pub fn generate_token() -> [u8; TOKEN_LEN] {
    let mut token = [0u8; TOKEN_LEN];
    OsRng.fill_bytes(&mut token);
    token
}

pub fn token_hash_hex(token: &[u8]) -> String {
    let digest = Sha256::digest(token);
    hex::encode(digest)
}

pub fn hash_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// Constant-time comparison for equal-length byte/hash strings.
pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let a = a.as_bytes();
    let b = b.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn session_expiry_login() -> i64 {
    now_unix() + LOGIN_SESSION_TTL_SECS
}

pub fn session_expiry_active() -> i64 {
    now_unix() + ACTIVE_SESSION_TTL_SECS
}
