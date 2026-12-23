//! Decoding of the client's obfuscated opcode-2000 credential packet.

/// Scramble table read from `DAL.run` at `DAT_005c87e8` (96 dwords, a
/// permutation of 0..95). `FUN_005242C0` sends `out[TABLE[i]] = scrambled[i]`.
pub const SCRAMBLE_TABLE: [u8; 96] = [
    1, 39, 34, 24, 13, 11, 0, 22, 6, 5, 40, 23, 33, 84, 65, 3, 9, 4, 26, 15, 25, 2, 36, 20, 7, 42,
    37, 35, 12, 17, 29, 57, 27, 28, 56, 51, 58, 16, 38, 44, 85, 67, 86, 94, 89, 83, 80, 82, 66, 61,
    68, 87, 81, 59, 53, 54, 90, 50, 52, 31, 77, 41, 30, 76, 71, 78, 18, 8, 55, 49, 92, 43, 45, 91,
    93, 88, 32, 10, 75, 79, 73, 74, 70, 72, 95, 69, 47, 63, 64, 48, 21, 46, 60, 62, 14, 19,
];

/// Username field length in the obfuscated buffer.
const USER_LEN: usize = 0x33;
/// Password field length in the obfuscated buffer.
const PASS_LEN: usize = 0x15;
/// Total decoded payload length.
pub const CREDENTIAL_LEN: usize = 0x60;

/// Swap the nibbles of a byte.
fn nibble_swap(byte: u8) -> u8 {
    byte.rotate_right(4)
}

/// Inverse of `FUN_005242C0` (mode 1): `pre[i] = sent[TABLE[i]]`.
pub fn unscramble(sent: &[u8]) -> Vec<u8> {
    sent.iter()
        .enumerate()
        .map(|(i, _)| sent[SCRAMBLE_TABLE[i] as usize])
        .collect()
}

/// The fields recovered from a decoded opcode-2000 packet.
#[derive(Debug, Clone)]
pub struct Credentials {
    /// 4-byte challenge echoed back by the client.
    pub challenge: [u8; 4],
    /// Username, NUL-trimmed.
    pub user: Vec<u8>,
    /// Password region -- the typed password, NUL-trimmed. The client only
    /// obfuscates it (XOR challenge + nibble swap); it does not hash it.
    pub pass: Vec<u8>,
    /// Two random words the client inserted.
    pub random: [u8; 4],
    /// 16-byte hash of the input buffer, keyed by the challenge.
    pub hash: [u8; 16],
    /// The fully unscrambled 96-byte buffer.
    pub pre: Vec<u8>,
}

/// De-obfuscate a 96-byte opcode-2000 payload.
///
/// Returns `None` when the payload is too short to contain the fields.
pub fn decode(payload: &[u8]) -> Option<Credentials> {
    if payload.len() < CREDENTIAL_LEN {
        return None;
    }
    let pre = unscramble(&payload[..CREDENTIAL_LEN]);
    let challenge: [u8; 4] = pre[0x48..0x4C].try_into().ok()?;
    let random: [u8; 4] = pre[0x4C..0x50].try_into().ok()?;
    let hash: [u8; 16] = pre[0x50..0x60].try_into().ok()?;

    let mut user = Vec::with_capacity(USER_LEN);
    for i in 0..USER_LEN {
        user.push(nibble_swap(pre[i]) ^ challenge[i % 4]);
    }
    let mut pass = Vec::with_capacity(PASS_LEN);
    // The client restarts the challenge XOR phase at the start of the password
    // field (verified against a real client capture), so index the challenge by
    // the offset within the field, not the absolute buffer offset.
    for j in 0..PASS_LEN {
        pass.push(nibble_swap(pre[USER_LEN + j]) ^ challenge[j % 4]);
    }

    Some(Credentials {
        challenge,
        user: trim_at_nul(&user),
        pass: trim_at_nul(&pass),
        random,
        hash,
        pre,
    })
}

/// Raw 2009 key-exchange fields: username (NUL-trimmed) and the raw 21-byte
/// password region. The patched client writes its 16-byte session token into
/// the first 16 bytes of that region; unpatched clients leave it zeroed.
pub struct KeyExchange {
    pub user: String,
    pub challenge: [u8; 4],
    pub token: [u8; 16],
    pub token_present: bool,
}

pub fn decode_key_exchange(payload: &[u8]) -> Option<KeyExchange> {
    // Real 2009 payload layout: [u16 flag=1][0x60 encoded credential block]
    // followed by 36 extra bytes (total 0x86 = 134 B). Accept a bare
    // 0x60-byte block too for tests/tools.
    let block = if payload.len() >= 2 + CREDENTIAL_LEN {
        &payload[2..2 + CREDENTIAL_LEN]
    } else if payload.len() >= CREDENTIAL_LEN {
        &payload[..CREDENTIAL_LEN]
    } else {
        return None;
    };
    let pre = unscramble(block);
    let challenge: [u8; 4] = pre[0x48..0x4C].try_into().ok()?;
    let mut user = Vec::with_capacity(USER_LEN);
    for i in 0..USER_LEN {
        user.push(nibble_swap(pre[i]) ^ challenge[i % 4]);
    }
    let user = String::from_utf8_lossy(&trim_at_nul(&user)).into_owned();
    let mut pass_raw = [0u8; PASS_LEN];
    for (j, byte) in pass_raw.iter_mut().enumerate() {
        *byte = nibble_swap(pre[USER_LEN + j]) ^ challenge[j % 4];
    }
    let mut token = [0u8; 16];
    token.copy_from_slice(&pass_raw[..16]);
    let token_present = pass_raw.iter().any(|&b| b != 0);
    Some(KeyExchange {
        user,
        challenge,
        token,
        token_present,
    })
}

/// Encode a 2000-style credential payload (used by tests and local smoke tools).
pub fn encode_credentials(
    user: &[u8],
    pass: &[u8],
    challenge: &[u8; 4],
    random: &[u8; 4],
) -> Vec<u8> {
    let mut out = [0u8; CREDENTIAL_LEN];
    for i in 0..USER_LEN {
        out[i] = nibble_swap(user.get(i).copied().unwrap_or(0) ^ challenge[i % 4]);
    }
    for i in 0..PASS_LEN {
        out[USER_LEN + i] =
            nibble_swap(pass.get(i).copied().unwrap_or(0) ^ challenge[i % 4]);
    }
    out[0x48..0x4C].copy_from_slice(challenge);
    out[0x4C..0x50].copy_from_slice(random);
    let mut sent = vec![0u8; CREDENTIAL_LEN];
    for i in 0..CREDENTIAL_LEN {
        sent[SCRAMBLE_TABLE[i] as usize] = out[i];
    }
    sent
}

/// Encode a 2009 key-exchange payload carrying `token` in the previously
/// zeroed password region (the patched client does exactly this).
pub fn encode_key_exchange(
    user: &[u8],
    token: &[u8; 16],
    challenge: &[u8; 4],
    random: &[u8; 4],
) -> Vec<u8> {
    let mut pass = [0u8; PASS_LEN];
    pass[..16].copy_from_slice(token);
    let block = encode_credentials(user, &pass, challenge, random);
    let mut payload = Vec::with_capacity(0x86);
    payload.extend_from_slice(&1u16.to_le_bytes());
    payload.extend_from_slice(&block);
    payload.resize(0x86, 0);
    payload
}

/// Drop everything from the first NUL byte onwards.
fn trim_at_nul(bytes: &[u8]) -> Vec<u8> {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    bytes[..end].to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_a_permutation() {
        let mut sorted = SCRAMBLE_TABLE.to_vec();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..96).collect::<Vec<u8>>());
    }

    #[test]
    fn unscramble_inverts_the_table() {
        let sent: Vec<u8> = (0..96u8).map(|i| i.wrapping_mul(7)).collect();
        let pre = unscramble(&sent);
        for i in 0..96 {
            assert_eq!(pre[i], sent[SCRAMBLE_TABLE[i] as usize]);
        }
    }

    #[test]
    fn short_payload_is_rejected() {
        assert!(decode(&[0u8; 95]).is_none());
    }

    /// Rebuild the packet the way `FUN_00449130` + `FUN_005244C0` +
    /// `FUN_005242C0` do, so the decoder can be checked end to end.
    fn encode(user: &[u8], pass: &[u8], challenge: &[u8; 4], random: &[u8; 4]) -> Vec<u8> {
        let mut out = [0u8; CREDENTIAL_LEN];
        for i in 0..USER_LEN {
            out[i] = nibble_swap(user[i] ^ challenge[i % 4]);
        }
        for i in 0..PASS_LEN {
            // Real client restarts the phase at the password field.
            out[USER_LEN + i] = nibble_swap(pass[i] ^ challenge[i % 4]);
        }
        out[0x48..0x4C].copy_from_slice(challenge);
        out[0x4C..0x50].copy_from_slice(random);

        let mut sent = vec![0u8; CREDENTIAL_LEN];
        for i in 0..CREDENTIAL_LEN {
            sent[SCRAMBLE_TABLE[i] as usize] = out[i];
        }
        sent
    }

    #[test]
    fn decodes_a_client_built_packet() {
        let challenge = [1, 2, 3, 4];
        let random = [9, 8, 7, 6];
        let mut user = [0u8; USER_LEN];
        user[..5].copy_from_slice(b"hello");
        let mut pass = [0u8; PASS_LEN];
        pass[..4].copy_from_slice(b"1234");

        let decoded = decode(&encode(&user, &pass, &challenge, &random)).unwrap();
        assert_eq!(decoded.challenge, challenge);
        assert_eq!(decoded.random, random);
        assert_eq!(decoded.user, b"hello");
        assert_eq!(decoded.pass, b"1234");
    }

    /// A real opcode-2000 packet captured from the shipping client logging in
    /// as "localhost" / "1234" (challenge 425f056d). Locks the field-relative
    /// password phase against regression.
    #[test]
    fn decodes_real_client_capture() {
        let payload: [u8; 96] = [
            0xa6, 0xe2, 0xf5, 0xd6, 0xf5, 0xf5, 0x63, 0x24, 0x24, 0x24, 0x00, 0x73, 0x24, 0xe2,
            0xcf, 0xd6, 0xf5, 0xf5, 0xd6, 0x3b, 0xd6, 0x5f, 0xe1, 0xd6, 0xc0, 0x24, 0x50, 0x24,
            0xf5, 0x50, 0xd6, 0x24, 0x01, 0x24, 0x66, 0xd6, 0x50, 0x50, 0x50, 0x03, 0x50, 0x50,
            0xf5, 0x24, 0xd6, 0x42, 0x5e, 0xcc, 0xe9, 0x50, 0x50, 0xd6, 0xd6, 0x95, 0x24, 0xf5,
            0x50, 0xd6, 0x24, 0x63, 0x59, 0xf5, 0x59, 0xe2, 0x9d, 0x50, 0x24, 0xf5, 0x50, 0xd4,
            0x6b, 0xf5, 0xad, 0x0b, 0xd1, 0x03, 0x24, 0xf5, 0x50, 0x00, 0x50, 0xd6, 0xd6, 0xf5,
            0xf5, 0x24, 0x50, 0x37, 0x6d, 0x24, 0xf5, 0x5f, 0xd6, 0x05, 0xd6, 0x55,
        ];
        let decoded = decode(&payload).unwrap();
        assert_eq!(decoded.challenge, [0x42, 0x5f, 0x05, 0x6d]);
        assert_eq!(decoded.user, b"localhost");
        assert_eq!(decoded.pass, b"1234");
    }
}
