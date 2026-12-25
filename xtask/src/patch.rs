//! Reproducible client binary patching from the pristine originals in
//! `tools/pristine/`.

use sha2::{Digest, Sha256};
use std::path::Path;

use crate::legacy::{DAL_PATCH_CAVE, DAL_RUN_CAVE, LEGACY_DAL_PATCH, LEGACY_DAL_RUN};

pub const PRISTINE_DAL_RUN_SHA: &str =
    "d8b554b8673d996b4a1b7fd4d408233f1f51846b62df47ee36929754387581b0";
pub const PRISTINE_DAL_PATCH_SHA: &str =
    "5a4513a12f26622977af89094a264969adfc0d36208a0a9e5376a879e6db8937";

pub const PATCHED_DAL_RUN_SHA: &str =
    "c6819c4b36eea6f2661d0c1833644b4a5074f7c7aa83a08622243e62d5a36d5b";
pub const PATCHED_DAL_PATCH_SHA: &str =
    "36eb50a609b654c67b47554581096cf40518321944e7d0775dbf685590dd1dd8";

pub const PRISTINE_DATA_PACK_SHA: &str =
    "ef78c9ef07007623350ea8e8364a1c37373b9c83333147e028afecddf28d7530";
pub const PATCHED_DATA_PACK_SHA: &str =
    "cee6155fe621cbfdb2e6e69cb771a0b37a2d1e76d6ecc9644961e7dfd228de90";

pub fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn apply(
    data: &mut [u8],
    offset: usize,
    before: &[u8],
    after: &[u8],
    name: &str,
) -> Result<(), String> {
    if before.len() != after.len() {
        return Err(format!("patch {name}: before/after length mismatch"));
    }
    let end = offset
        .checked_add(before.len())
        .ok_or_else(|| format!("patch {name}: offset overflow"))?;
    if end > data.len() {
        return Err(format!("patch {name}: range out of bounds"));
    }
    if &data[offset..end] != before {
        return Err(format!(
            "patch {name}: unexpected bytes at 0x{offset:x} (got {}, expected {})",
            hex_prefix(&data[offset..end]),
            hex_prefix(before)
        ));
    }
    data[offset..end].copy_from_slice(after);
    Ok(())
}

fn hex_prefix(data: &[u8]) -> String {
    data.iter()
        .take(16)
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join("")
}

fn apply_legacy(
    data: &mut [u8],
    table: &[(usize, &[u8], &[u8], &str)],
    prefix: &str,
) -> Result<(), String> {
    for (offset, before, after, name) in table {
        apply(data, *offset, before, after, &format!("{prefix}:{name}"))?;
    }
    Ok(())
}

fn patch_dal_patch(data: &mut [u8]) -> Result<(), String> {
    // Legacy patches: 0x40AA22 (75 23 -> EB 23) and 0x40AA4F (74 1A -> EB 1A).
    apply_legacy(data, LEGACY_DAL_PATCH, "DALPatch.run")?;

    // Ignore DUEL.INI MD5 mismatches (skip the download/overwrite branch).
    // The launcher owns DUEL.INI (per-mode server IP and ports); the
    // launch-ready flags are set by the remaining verify flow.
    apply(
        data,
        0xdbec,
        &[0x75, 0x0e],
        &[0x90, 0x90],
        "DALPatch.run:duel_ini_verify_skip",
    )?;

    // HTTP patch port now comes from [INFO] PATCH_PORT (default 10002)
    // instead of the hardcoded immediate 80.
    apply(
        data,
        0xbb5e,
        &[0x8b, 0x86, 0xc0, 0x01, 0x00],
        &[0xe9, 0xeb, 0x52, 0x03, 0x00],
        "DALPatch.run:patch_port_site",
    )?;
    let cave_off = 0x40e4e;
    let cave_end = cave_off + DAL_PATCH_CAVE.len();
    if cave_end > data.len() || data[cave_off..cave_end].iter().any(|b| *b != 0) {
        return Err("DALPatch.run: cave region is not zero-filled".into());
    }
    data[cave_off..cave_end].copy_from_slice(DAL_PATCH_CAVE);
    Ok(())
}

/// Cave stub at VA 0x5ef200 (RVA 0x1ef200, file offset 0x1dd600).
/// Replays the overwritten `mov ebx,edx; push edi; mov [esp+0x52c],eax`
/// prologue of `FUN_004510F0`, substituting `app+0x74D7` when EDX is NULL,
/// then jumps back to 0x451126.
const RESULT_RENDER_NULL_GUARD: &[u8] = &[
    0x8b, 0xda, 0x85, 0xdb, 0x75, 0x0c, 0x8b, 0x1d, 0x40, 0x7b, 0x5d, 0x00, 0x8d, 0x9b, 0xd7,
    0x74, 0x00, 0x00, 0x57, 0x89, 0x84, 0x24, 0x2c, 0x05, 0x00, 0x00, 0xe9, 0x07, 0x1f, 0xe6,
    0xff,
];

/// Cave stub at VA 0x5ef300 (file offset 0x1dd700). `FUN_004667C0` rebuilds
/// the room-page map and time-limit dropdowns on every `1007`; clear both
/// item lists before repopulating. The map branch also resets its parallel
/// index vectors at screen+0x950/+0x960. Replays the overwritten
/// `mov eax,[esi+0x93c]` and jumps back to 0x466a4d.
const ROOM_MAP_AND_TIME_LIST_CLEAR: &[u8] = &[
    0x56, 0x8b, 0x86, 0x00, 0x09, 0x00, 0x00, 0x8b, 0x80, 0x04, 0x03, 0x00, 0x00, 0x8d, 0xb0,
    0x8c, 0x02, 0x00, 0x00, 0xe8, 0xc8, 0x98, 0xeb, 0xff, 0x8b, 0x04, 0x24, 0x8b, 0x80, 0x00,
    0x09, 0x00, 0x00, 0x8b, 0x80, 0x08, 0x03, 0x00, 0x00, 0x8d, 0xb0, 0x8c, 0x02, 0x00, 0x00,
    0xe8, 0xae, 0x98, 0xeb, 0xff, 0x5e, 0x8b, 0x86, 0x54, 0x09, 0x00, 0x00, 0x89, 0x86, 0x58,
    0x09, 0x00, 0x00, 0x8b, 0x86, 0x64, 0x09, 0x00, 0x00, 0x89, 0x86, 0x68, 0x09, 0x00, 0x00,
    0x8b, 0x86, 0x3c, 0x09, 0x00, 0x00, 0xe9, 0xf7, 0x76, 0xe7, 0xff,
];

fn patch_dal_run(data: &mut Vec<u8>) -> Result<(), String> {
    // Legacy patches preserve all pre-existing DAL.run changes.
    apply_legacy(data, LEGACY_DAL_RUN, "DAL.run")?;

    // Login/world/game ports come from DUEL.INI via stubs in the new .cave
    // section. Each site is a 5-byte `mov ecx, imm32` replaced by `call rel32`.
    let port_sites: &[(usize, &[u8; 5], &str)] = &[
        (
            0x47bba,
            &[0xe8, 0x02, 0x69, 0x1a, 0x00],
            "DAL.run:login_port_site",
        ),
        (
            0x6aabe,
            &[0xe8, 0x0c, 0x3a, 0x18, 0x00],
            "DAL.run:world_port_site_1",
        ),
        (
            0x36a75,
            &[0xe8, 0x55, 0x7a, 0x1b, 0x00],
            "DAL.run:world_port_site_2",
        ),
        (
            0x36d7b,
            &[0xe8, 0x5d, 0x77, 0x1b, 0x00],
            "DAL.run:game_port_site",
        ),
    ];
    let orig_ports: [&[u8; 5]; 4] = [
        &[0xb9, 0x10, 0x27, 0x00, 0x00],
        &[0xb9, 0x11, 0x27, 0x00, 0x00],
        &[0xb9, 0x11, 0x27, 0x00, 0x00],
        &[0xb9, 0x13, 0x27, 0x00, 0x00],
    ];
    for ((offset, after, name), before) in port_sites.iter().zip(orig_ports.iter()) {
        apply(data, *offset, *before, *after, name)?;
    }

    // Result-screen renderer NULL block guard: FUN_004510F0(obj, NULL, phase)
    // is called by the 1070 result-go handler (and the tutorial result-init
    // path), but the renderer dereferences the 1007 roster block in non-tutorial
    // modes. Redirect the prologue to a cave stub that substitutes
    // app+0x74D7 (`[DAT_005D7B40] + 0x74D7`) when EDX (block ptr) is NULL.
    apply(
        data,
        0x5051c,
        &[0x8b, 0xda, 0x57, 0x89, 0x84],
        &[0xe9, 0xdf, 0xe0, 0x19, 0x00],
        "DAL.run:result_render_null_block_guard_site",
    )?;

    // Result screen: render rows for players that left the match from the
    // server-provided roster/CRA data instead of greying/hiding them. These
    // branches tested `app+0x8f8[slot]` (left flag) and skipped class color
    // and the CRA/CRA_SUB widgets for departed players.
    apply(
        data,
        0x65e47,
        &[0xe9, 0xb4, 0xa2, 0x08, 0x00],
        &[0xe9, 0xb4, 0x88, 0x18, 0x00],
        "DAL.run:room_map_and_time_list_clear_redirect",
    )?;
    apply(
        data,
        0x5095a,
        &[0x75, 0x2a],
        &[0x90, 0x90],
        "DAL.run:result_left_class_color",
    )?;
    apply(
        data,
        0x50b53,
        &[0x0f, 0x85, 0x5d, 0x02, 0x00, 0x00],
        &[0x90, 0x90, 0x90, 0x90, 0x90, 0x90],
        "DAL.run:result_left_cra_pvp",
    )?;
    apply(
        data,
        0x50dc7,
        &[0x0f, 0x85, 0xde, 0x00, 0x00, 0x00],
        &[0x90, 0x90, 0x90, 0x90, 0x90, 0x90],
        "DAL.run:result_left_cra_pvm",
    )?;

    // Add a read/write/execute `.cave` section at VA 0x5ef000 (RVA 0x1ef000)
    // containing the port parser, the three stubs and their strings/globals.
    if u16::from_le_bytes([data[0x14e], data[0x14f]]) != 4 {
        return Err("DAL.run: unexpected NumberOfSections".into());
    }
    data[0x14e..0x150].copy_from_slice(&5u16.to_le_bytes());
    if u32::from_le_bytes([data[0x198], data[0x199], data[0x19a], data[0x19b]]) != 0x1ef000 {
        return Err("DAL.run: unexpected SizeOfImage".into());
    }
    data[0x198..0x19c].copy_from_slice(&0x1f0000u32.to_le_bytes());
    if u32::from_le_bytes([data[0x168], data[0x169], data[0x16a], data[0x16b]]) != 0x84600 {
        return Err("DAL.run: unexpected SizeOfInitializedData".into());
    }
    data[0x168..0x16c].copy_from_slice(&0x85600u32.to_le_bytes());

    let hdr_off = 0x2e0;
    if data[hdr_off..hdr_off + 40].iter().any(|b| *b != 0) {
        return Err("DAL.run: section header slot is not empty".into());
    }
    let mut hdr = [0u8; 40];
    hdr[0..8].copy_from_slice(b".cave\0\0\0");
    hdr[8..12].copy_from_slice(&0x1000u32.to_le_bytes()); // VirtualSize
    hdr[12..16].copy_from_slice(&0x1ef000u32.to_le_bytes()); // VirtualAddress (RVA)
    hdr[16..20].copy_from_slice(&0x1000u32.to_le_bytes()); // SizeOfRawData
    hdr[20..24].copy_from_slice(&0x1dd400u32.to_le_bytes()); // PointerToRawData
    hdr[36..40].copy_from_slice(&0xe0000020u32.to_le_bytes()); // RWX + code
    data[hdr_off..hdr_off + 40].copy_from_slice(&hdr);

    if data.len() != 0x1dd400 {
        return Err(format!(
            "DAL.run: unexpected pristine size 0x{:x}",
            data.len()
        ));
    }
    let mut raw = vec![0u8; 0x1000];
    if DAL_RUN_CAVE.len() > 0x200 {
        return Err("DAL.run: cave stub overlaps existing cave code".into());
    }
    raw[..DAL_RUN_CAVE.len()].copy_from_slice(DAL_RUN_CAVE);
    let stub_end = 0x200 + RESULT_RENDER_NULL_GUARD.len();
    if stub_end > raw.len() {
        return Err("DAL.run: cave stub exceeds .cave raw size".into());
    }
    raw[0x200..stub_end].copy_from_slice(RESULT_RENDER_NULL_GUARD);
    let clear_stub_off = 0x300;
    let clear_stub_end = clear_stub_off + ROOM_MAP_AND_TIME_LIST_CLEAR.len();
    if clear_stub_end > raw.len() {
        return Err("DAL.run: room dropdown clear stub exceeds .cave raw size".into());
    }
    raw[clear_stub_off..clear_stub_end].copy_from_slice(ROOM_MAP_AND_TIME_LIST_CLEAR);
    data.extend_from_slice(&raw);
    Ok(())
}

fn md5_16(data: &[u8]) -> [u8; 16] {
    use md5::Digest as _;
    md5::Md5::digest(data).into()
}

/// In-place hero flag patches for `PACK/DATA_PACK.DRP` (see GAME.md §1c).
/// Each entry is `(file offset, original flags dword, patched flags dword, hero)`.
const DATA_PACK_FLAG_PATCHES: &[(usize, u32, u32, &str)] = &[
    (0x0003ee, 0x51004811, 0x91004811, "Illaroam"),
    (0x0045c2, 0x50808411, 0x90808411, "Golsagh"),
    (0x00497a, 0xc1004811, 0x81004811, "Grain"),
    (0x0061d5, 0x40808211, 0x80808211, "Bhaint"),
    (0x0064c3, 0x41002811, 0x81002811, "Bacchus"),
    (0x00920e, 0xc0808211, 0x80808211, "Arina"),
    (0x009dee, 0xc0804111, 0x80804111, "Janus"),
    (0x00cb7c, 0xd1004411, 0x91004411, "Blade"),
    (0x00d292, 0x41002111, 0x81002111, "Glam"),
    (0x00e88a, 0xd0808211, 0x90808211, "Jiyan"),
    (0x010774, 0x51002411, 0x91002411, "Aiant"),
    (0x019949, 0xd1004811, 0x91004811, "Red Furies"),
];

fn patch_data_pack(data: &mut [u8]) -> Result<(), String> {
    if data.len() < 16 {
        return Err("DATA_PACK.DRP: file too small".into());
    }
    let body = data.len() - 16;
    let old_tail = md5_16(&data[..body]);
    if data[body..] != old_tail {
        return Err("DATA_PACK.DRP: pristine trailing MD5 does not match body".into());
    }
    for (offset, before, after, hero) in DATA_PACK_FLAG_PATCHES {
        let end = offset + 4;
        if end > body {
            return Err(format!(
                "DATA_PACK.DRP: {hero} flags offset 0x{offset:x} out of range"
            ));
        }
        let current = u32::from_le_bytes(data[*offset..end].try_into().unwrap());
        if current != *before {
            return Err(format!(
                "DATA_PACK.DRP: {hero} flags at 0x{offset:x} are 0x{current:08x}, expected 0x{before:08x}"
            ));
        }
        data[*offset..end].copy_from_slice(&after.to_le_bytes());
    }
    let new_tail = md5_16(&data[..body]);
    data[body..].copy_from_slice(&new_tail);
    Ok(())
}

/// Produce the patched `PACK/DATA_PACK.DRP` bytes from the tracked pristine copy.
pub fn build_patched_data_pack(root: &Path) -> Result<Vec<u8>, String> {
    let path = root.join("tools").join("pristine").join("DATA_PACK.DRP");
    let orig = std::fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let sha = sha256_hex(&orig);
    if sha != PRISTINE_DATA_PACK_SHA {
        return Err(format!(
            "{}: unexpected pristine SHA-256 {sha}",
            path.display()
        ));
    }
    let mut data = orig;
    patch_data_pack(&mut data)?;
    let sha = sha256_hex(&data);
    if sha != PATCHED_DATA_PACK_SHA {
        return Err(format!(
            "patched DATA_PACK.DRP SHA-256 mismatch: {sha} (expected {PATCHED_DATA_PACK_SHA})"
        ));
    }
    Ok(data)
}

/// Produce the patched `(DAL.run, DALPatch.run)` bytes from tracked pristine copies.
pub fn build_patched_client(root: &Path) -> Result<(Vec<u8>, Vec<u8>), String> {
    let pristine_dir = root.join("tools").join("pristine");
    let run_path = pristine_dir.join("DAL.run");
    let patch_path = pristine_dir.join("DALPatch.run");

    let run_orig =
        std::fs::read(&run_path).map_err(|e| format!("cannot read {}: {e}", run_path.display()))?;
    let patch_orig = std::fs::read(&patch_path)
        .map_err(|e| format!("cannot read {}: {e}", patch_path.display()))?;

    let run_sha = sha256_hex(&run_orig);
    if run_sha != PRISTINE_DAL_RUN_SHA {
        return Err(format!(
            "{}: unexpected pristine SHA-256 {run_sha}",
            run_path.display()
        ));
    }
    let patch_sha = sha256_hex(&patch_orig);
    if patch_sha != PRISTINE_DAL_PATCH_SHA {
        return Err(format!(
            "{}: unexpected pristine SHA-256 {patch_sha}",
            patch_path.display()
        ));
    }

    let mut run = run_orig;
    patch_dal_run(&mut run)?;
    let mut patch = patch_orig;
    patch_dal_patch(&mut patch)?;

    let run_sha = sha256_hex(&run);
    if run_sha != PATCHED_DAL_RUN_SHA {
        return Err(format!(
            "patched DAL.run SHA-256 mismatch: {run_sha} (expected {PATCHED_DAL_RUN_SHA})"
        ));
    }
    let patch_sha = sha256_hex(&patch);
    if patch_sha != PATCHED_DAL_PATCH_SHA {
        return Err(format!(
            "patched DALPatch.run SHA-256 mismatch: {patch_sha} (expected {PATCHED_DAL_PATCH_SHA})"
        ));
    }

    Ok((run, patch))
}
