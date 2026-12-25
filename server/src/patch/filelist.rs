//! `FILELIST.DAT` construction for the patch server.
//!
//! Layout consumed by `FUN_0040e2c0` (all little-endian):
//!
//! ```text
//! int32  count
//! int32  mode            (2 = "verify checksums" mode)
//! count x {
//!     uint32 key          djb2 hash of the name, h=0x1505, h=h*33+c
//!     byte   md5[16]      MD5 of the file
//!     int32  size
//!     int32  nameLen
//!     byte   name[nameLen]  e.g. ".\\DUEL.INI" (backslash prefix)
//! }
//! int32  trailer         read by the launcher but never used
//! ```

use std::fs;
use std::io;
use std::path::Path;

use md5::Digest;

use crate::logf;

/// Files the launcher verifies in mode 2; names carry a `.\` prefix.
pub const VERIFY_FILES: [&str; 3] = ["DUEL.INI", "DALPatch.run", "DAL.exe"];

/// djb2 hash as implemented by `FUN_0040101d`, over the name *including* the
/// `.\` prefix.
pub fn djb2(name: &str) -> u32 {
    let mut hash: u32 = 0x1505;
    for byte in name.as_bytes() {
        hash = hash.wrapping_mul(33).wrapping_add(u32::from(*byte));
    }
    hash
}

/// MD5 of a file, or all zeros when the file is missing (the launcher then
/// sees a mismatch and re-downloads it).
pub fn md5_file(path: &Path) -> io::Result<[u8; 16]> {
    let bytes = fs::read(path)?;
    Ok(md5::Md5::digest(bytes).into())
}

/// Build the whole `FILELIST.DAT` body for `game_dir`.
pub fn build(game_dir: &Path) -> io::Result<Vec<u8>> {
    build_with_duel_ini(game_dir, None)
}

/// Build `FILELIST.DAT`, optionally substituting a joiner-facing `DUEL.INI`
/// (the host's local `client/DUEL.INI` points at 127.0.0.1, while joiners need
/// the advertised LAN IP).
pub fn build_with_duel_ini(game_dir: &Path, duel_ini: Option<&Path>) -> io::Result<Vec<u8>> {
    let mut entries = Vec::new();
    for file_name in VERIFY_FILES {
        let path = match (file_name, duel_ini) {
            ("DUEL.INI", Some(override_path)) => override_path.to_path_buf(),
            _ => game_dir.join(file_name),
        };
        let (md5, size) = match md5_file(&path) {
            Ok(digest) => (digest, fs::metadata(&path)?.len() as i32),
            Err(_) => {
                logf!("[warn] missing {}, using zero MD5", path.display());
                ([0u8; 16], 0)
            }
        };

        let name = format!(".\\{file_name}");
        let mut entry = Vec::with_capacity(4 + 16 + 4 + 4 + name.len());
        entry.extend_from_slice(&djb2(&name).to_le_bytes());
        entry.extend_from_slice(&md5);
        entry.extend_from_slice(&size.to_le_bytes());
        entry.extend_from_slice(&(name.len() as i32).to_le_bytes());
        entry.extend_from_slice(name.as_bytes());
        entries.push(entry);
    }

    let mut data = Vec::new();
    data.extend_from_slice(&(entries.len() as i32).to_le_bytes());
    data.extend_from_slice(&2i32.to_le_bytes()); // mode = verify checksums
    for entry in entries {
        data.extend_from_slice(&entry);
    }
    data.extend_from_slice(&0i32.to_le_bytes()); // unused trailer
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn djb2_matches_the_python_reference() {
        // Computed with the Python mock for the same strings.
        assert_eq!(djb2(".\\DUEL.INI"), 0xc34cfb67);
        assert_eq!(djb2(".\\DALPatch.run"), 0x040601b3);
        assert_eq!(djb2(".\\DAL.exe"), 0xd7b30b10);
    }

    #[test]
    fn header_and_trailer_are_present() {
        let dir = std::env::temp_dir();
        let data = build(&dir).unwrap();
        assert_eq!(&data[0..4], &3i32.to_le_bytes());
        assert_eq!(&data[4..8], &2i32.to_le_bytes());
        assert_eq!(&data[data.len() - 4..], &0i32.to_le_bytes());
    }
}
