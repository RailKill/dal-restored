//! Payload builders for every server -> client packet the mocks send.
//!
//! Offsets and sizes come from the `DAL.run` handlers documented in `GAME.md`;
//! each builder names the handler that consumes it.

/// Maximum channels the client renders (names are capped at 32 chars each).
pub const MAX_CHANNELS: usize = 10;

/// Default guild name for characters without a guild.
pub const DEFAULT_GUILD_NAME: &str = "";

/// Default CRA balance written to the 3005 room block (u64 LE at `+0x47`).
pub const DEFAULT_CRA: u64 = 30_000;
/// Default Cash balance written to the 3005 room block (u32 LE at `+0x4f`).
pub const DEFAULT_CASH: u32 = 0;

/// `app+0x709a` guild membership status: 0 = no guild (MyInfo shows "-"),
/// 2 = in guild (MyInfo shows the guild name from `app+0x7042`; guild chat
/// also requires 2). Written from 3005 block `+0x5a` / 3028 payload `+6`.
pub const GUILD_STATUS_IN_GUILD: u8 = 2;

/// Card-inventory geometry in the 3005 room block: `app+0x709B` holds
/// 5 pages x 9 slots x 8-byte entries (360 B). `app+0x7093` is the number
/// of pages in use.
pub const CARD_PAGES: usize = 5;
pub const CARDS_PER_PAGE: usize = 9;
pub const CARD_ENTRY_SIZE: usize = 8;

/// Hero IDs for the original 20 visible heroes (`DATA_PACK.DRP` category-0
/// unit records that survived the client's flag + display-name dedupe
/// filters before the DATA_PACK patch). A card's `id / 100` selects the hero.
/// The other 12 hero-info entries (Blade, Janus, Aiant, Bhaint, Illaroam,
/// Bacchus, Arina, Jiyan, Grain, Red Furies, Glam, Golsagh) are exposed now
/// too because `DATA_PACK.DRP` clears bit 30 and sets bit 31 on their primary
/// unit records (see GAME.md §1c). All 32 heroes are default-owned, and the
/// current mock still sends an empty card inventory.
pub const HERO_IDS: [u32; 20] = [
    10000330, // Stinger
    10000430, // Dorothy
    10000530, // Ajax
    10000630, // Balohan
    10000730, // Arca & Urmi
    10001030, // Seira
    10001330, // Lien
    10001430, // Belerop
    10001730, // Peiah
    10001830, // Veron
    10001930, // Bloondy
    10002030, // Asiz
    10002130, // Isabelle
    10002430, // Zenna
    10002530, // Terabellum
    10002630, // Lorraine
    10002730, // Lobelia
    10002830, // Rostin
    10002930, // Junas
    10003030, // Ireine
];

/// All 32 hero hashes (the value sent in 2016 / copied into the 1019/1020
/// hero-state block) split by faction. Computed from the primary category-0
/// unit records in `PACK\DATA_PACK.DRP`: `djb2(0x1505, signed bytes) of the
/// CP949 base name (record string s7 without NUL)`. The faction is bit 28 of
/// the record flags (`flags & 0x10000000` = Light).
///
/// Team byte 0 (Empire of Darkness) uses [`HERO_HASHES_DARKNESS`]; team byte 1
/// (Alliance of Light) uses [`HERO_HASHES_LIGHT`]. PVM rooms use the map's camp
/// byte as the slot team byte, so the same lookup keeps the client's hero-select
/// faction filter (`(resource.flags >> 28) & 1 == slot team byte`) satisfied.
pub const HERO_HASHES_DARKNESS: [u32; 16] = [
    0x6681_D35A, // Stinger
    0x5FC2_B39A, // Balohan
    0x69A7_EF13, // Arca & Urmi
    0x7C34_2EC4, // Lien
    0x6F3D_AFC3, // Belerop
    0x7C35_17C9, // Veron
    0x6314_B5B9, // Bloondy
    0x69AB_34F8, // Asiz
    0x6EC1_9874, // Isabelle
    0x7C38_FA89, // Zenna
    0x6B6A_3AD6, // Janus
    0x5DDF_0D24, // Bhaint
    0x5F5D_C3FF, // Bacchus
    0x69A8_1BAC, // Arina
    0x4C88_504B, // Grain
    0x7C31_169E, // Glam
];

pub const HERO_HASHES_LIGHT: [u32; 16] = [
    0x5376_0A94, // Dorothy
    0x88EC_5130, // Ajax
    0x644D_B8B2, // Seira
    0x7E75_23FF, // Peiah
    0x06C2_9B8D, // Terabellum
    0x7C34_297C, // Lorraine
    0x6A51_3675, // Lobelia
    0x59E7_B6C5, // Rostin
    0x6CAF_6BC8, // Junas
    0x6EBE_A42F, // Ireine
    0x7BAF_3142, // Blade
    0x88ED_04F7, // Aiant
    0x01A6_F908, // Illaroam
    0x7C3A_507B, // Jiyan
    0xE079_D866, // Red Furies
    0x4C0C_9810, // Golsagh
];

/// Hero hash pool for a waiting-room/team byte (0 = Darkness, 1 = Light).
pub fn hero_pool_for_team(team: u8) -> &'static [u32] {
    if team & 1 == 0 {
        &HERO_HASHES_DARKNESS
    } else {
        &HERO_HASHES_LIGHT
    }
}

/// Build one 8-byte hero-card inventory entry (3005 block `+0x5b + slot*8`):
/// `+0` card id (`hero_id * 100 + level`), `+4` active/using byte (`1` is
/// required for MyInfo/hero-select to treat the hero as owned), `+5` duration
/// type (`3` = indestructible), `+6` u16 remaining value (must be nonzero;
/// ignored by the UI for type 3). `level` is returned by `card_id % 100`.
pub fn hero_card_entry(hero_id: u32, level: u8) -> [u8; CARD_ENTRY_SIZE] {
    let card_id = hero_id * 100 + u32::from(level.min(99));
    let mut entry = [0u8; CARD_ENTRY_SIZE];
    entry[0..4].copy_from_slice(&card_id.to_le_bytes());
    entry[4] = 0x01; // active/using
    entry[5] = 0x03; // indestructible
    entry[6..8].copy_from_slice(&1u16.to_le_bytes());
    entry
}

/// One character-list entry (3002 record), per `FUN_0043A2E0` / GAME.md §3.
#[derive(Debug, Clone)]
pub struct Character {
    pub name: String,
    /// `+0x36`: guild name (NUL-terminated ANSI, <= 16 chars) written into
    /// every 0x47-byte char_record; `+0x46` keeps its 0 terminator.
    pub guild_name: String,
    /// `+0x1D`: 1-based class/title index (table `app+0x7BE0`; 0 crashes).
    pub class: u8,
    /// `+0x21`: rank points (3rd sprintf arg in the row title).
    pub rank_point: u32,
    /// `+0x25`: wins (`sprintf "%d"`).
    pub win: u16,
    /// `+0x27`: losses.
    pub loss: u16,
    /// `+0x29`: dishonor time (`sprintf "%d"`).
    pub dishonor_time: u16,
    /// `+0x2B`: dishonor points (`sprintf "%d"`; `value / 0x1E` clamped to
    /// 6 indexes the tier-name table `app+0x7C0C`, colors `app+0x7BEC`).
    pub dishonor_point: u16,
    /// 64-bit CRA balance written at 3005 block `+0x47`.
    pub cra: u64,
    /// Cash balance written at 3005 block `+0x4f`.
    pub cash: u32,
    /// Card-inventory page count written at 3005 block `+0x53`.
    pub card_pages: u16,
}

impl Character {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            guild_name: DEFAULT_GUILD_NAME.to_string(),
            class: 1,
            rank_point: 0,
            win: 0,
            loss: 0,
            dishonor_time: 0,
            dishonor_point: 0,
            cra: DEFAULT_CRA,
            cash: DEFAULT_CASH,
            card_pages: 0,
        }
    }
}

/// Opcode-3025 (0xBD1) payload, per `FUN_00436250` case 0xBD1.
///
/// `payload[0]` is the success flag the handler tests; the remaining 792 bytes
/// are 36 x 22-byte strings copied verbatim to `app+0x7F28` and matched
/// against the static table at `app+0x8240` by `FUN_0040BF90`. We send 36
/// empty strings: no matches, but the client still advances past the hourglass.
pub fn empty_room_row_table() -> Vec<u8> {
    let mut payload = vec![0x01, 0x00];
    payload.extend(std::iter::repeat_n(0u8, 36 * 22));
    payload
}

/// Opcode-3025 (0xBD1) variant carrying `rows` as 36 x 22-byte room rows.
///
/// Same framing as `empty_room_row_table` (`[0x01][0x00]` flag + 792 B) so the
/// handshake probe keeps working, but the store at `app+0x7F28` is filled with
/// real room rows (name `+0x00`, kind `+0x11`, players u32 `+0x12`) that the
/// page-2 renderer `FUN_00404EE0` draws (name + players count, magenta/gray by
/// kind). Rows beyond `rows.len()` are zeroed (empty slots render as blank).
pub fn room_row_table(rows: &[FriendRow]) -> Vec<u8> {
    let mut payload = vec![0x01, 0x00];
    for index in 0..36 {
        let mut row = vec![0u8; 0x16];
        if let Some(room) = rows.get(index) {
            write_ansi(&mut row, 0x00, &room.name, 0x10);
            row[0x11] = room.is_online;
            row[0x12..0x16].copy_from_slice(&room.players.to_le_bytes());
        }
        payload.extend(row);
    }
    debug_assert_eq!(payload.len(), 2 + 36 * 0x16);
    payload
}

/// Opcode-3005 (0xBBD) payload -- PLAYER INFORMATION reply to the client's
/// 2005 lobby-join request. Handler at `0x444F2C`:
///
/// * `payload[0]`  success flag; anything but 1 makes the client drop us.
/// * `payload[1]`  result code (0 ok).
/// * `payload[2:]` 451 bytes copied verbatim to `app+0x7040` (the room block):
///   `+0x02` guild name, `+0x13` character name, both NUL-terminated ANSI,
///   `+0x30..+0x40` character block mirroring the 3002 `char_record`
///   field order: `+0x30` class (title lookup `app+0x7BE0`; 0 crashes, so
///   clamp >= 1), `+0x34` rank_point, `+0x38` win, `+0x3A` loss, `+0x3C`
///   dishonor_time, `+0x3E` dishonor_point. The practice-room player list
///   reads these (verified in-client: Class / Rank Point / Dishonor Point
///   columns), so the room block must mirror the 3002 record.
fn fill_room_block(block: &mut [u8], guild_name: &str, character: &Character) {
    write_ansi(block, 0x02, guild_name, 0x10);
    // Character name occupies 28 chars + NUL (`+0x13..+0x2f`), mirroring
    // the 3002 record stride before class at `+0x30`.
    write_ansi(block, 0x13, &character.name, 0x1C);
    block[0x30..0x34].copy_from_slice(&u32::from(character.class).max(1).to_le_bytes());
    block[0x34..0x38].copy_from_slice(&character.rank_point.to_le_bytes());
    block[0x38..0x3A].copy_from_slice(&character.win.to_le_bytes());
    block[0x3A..0x3C].copy_from_slice(&character.loss.to_le_bytes());
    block[0x3C..0x3E].copy_from_slice(&character.dishonor_time.to_le_bytes());
    block[0x3E..0x40].copy_from_slice(&character.dishonor_point.to_le_bytes());
}

/// Fill the 3005-only tail of the 451-byte room block: CRA (u64 at `+0x47`),
/// Cash (u32 at `+0x4f`), empty card inventory (`+0x53` pages = 0, 360 zero
/// bytes at `+0x5b`) and guild status (`+0x5a` = 2 so MyInfo shows the guild).
/// Seira and Arca & Urmi no longer need cards because DAL.run is patched to
/// treat every hero as default-owned; the hero-card payload layout remains
/// documented in `hero_card_entry` / `HERO_IDS` and `GAME.md`.
fn fill_player_info_tail(block: &mut [u8], guild_name: &str, character: &Character) {
    block[0x47..0x4F].copy_from_slice(&character.cra.to_le_bytes());
    block[0x4F..0x53].copy_from_slice(&character.cash.to_le_bytes());
    block[0x53..0x55].copy_from_slice(&character.card_pages.to_le_bytes());
    block[0x5A] = if guild_name.is_empty() {
        0
    } else {
        GUILD_STATUS_IN_GUILD
    };
}

/// First 71 bytes of the 451-byte room/session block (`app+0x7040` region
/// used by the 1014/3008 handlers). Guild at `+0x02`, char name at `+0x13`,
/// character stats at `+0x30..+0x40`.
pub fn room_block_71(guild_name: &str, character: &Character) -> [u8; 71] {
    let mut block = [0u8; 71];
    fill_room_block(&mut block, guild_name, character);
    block
}

/// Opcode-3001 (0xBB9) ack payload -- 2 bytes, the registered size.
/// `FUN_00444c00` case `0xBB9` ignores the body and leaves the room/lobby;
/// send the standard `[result u8 = 1][reason u8 = 0]` ack.
pub fn lobby_exit_ack() -> [u8; 2] {
    [0x01, 0x00]
}

/// Opcode-3038 (0xBDE) room kick / leave notice payload (`[1][0]` + name).
pub fn room_kick(name: &str) -> Vec<u8> {
    let mut payload = vec![0x01, 0x00];
    payload.extend_from_slice(name.as_bytes());
    payload.push(0);
    payload
}

/// Opcode-3008 (0xBC0) ack payload -- 73 bytes (registered size 0x49):
/// `[result u8 = 1][reserved u8 = 0]` + 71-byte room block. Gameplay pump
/// `FUN_00461030` requires `payload[0] == 1`, copies 71 B from `payload+2`
/// to `app+0x7040`, then calls `FUN_00456510(0, 0)` to leave the match.
pub fn game_exit_ack(guild_name: &str, character: &Character) -> Vec<u8> {
    let mut payload = vec![0u8; 2 + 71];
    payload[0] = 0x01;
    payload[2..].copy_from_slice(&room_block_71(guild_name, character));
    payload
}

pub fn player_info(guild_name: &str, character: &Character) -> Vec<u8> {
    let mut block = vec![0u8; 451];
    fill_room_block(&mut block, guild_name, character);
    fill_player_info_tail(&mut block, guild_name, character);
    let mut payload = vec![0x01, 0x00];
    payload.extend(block);
    payload
}

/// Opcode-1014 (0x3F6) payload -- result-screen data, handler `FUN_00450B90`.
///
/// * `+0x00` word result_code: 0 success, 0x22 "no card"; anything else trips
///   the INVEN_FULL branch ("Invertory is full."), so keep it in {0, 0x22}.
/// * `+0x02` 71-byte room block -> `app+0x7040` (only the first 71 bytes of
///   the 451-byte block; keep the ANSI names or this clobbers them with NULs).
///   `+0x30..+0x40` character block, same mirrored layout as 3005's room
///   block (class / rank_point / win / loss / dishonor_time /
///   dishonor_point).
/// * `+0x49`/`+0x4D` dwords -> `app+0x7087`/`app+0x708B` (CRA low/high).
/// * `+0x51` 192-byte per-slot score block -> `obj+0x964` (12 x 16 B;
///   dword `+0x00` is the base CRA shown by the result screen for slot k,
///   `+0x04` bonus, `+0x08` penalty, `+0x0C` PVM bonus).
/// * `+0x111` dword card_count -> `obj+0x211` (1 -> phase 4, >1 -> card data).
/// * `+0x115` 360-byte card data -> `app+0x709B`, read only when card_count>1.
pub fn result_data(
    guild_name: &str,
    character: &Character,
    result_code: u16,
    card_count: u32,
    slot_cra: &[u32; ROSTER_SLOTS],
) -> Vec<u8> {
    const PLAYER_INFO_BLOCK: usize = 71;
    const SCORE_BLOCK: usize = 192;
    const CARD_BLOCK: usize = 360;

    let mut payload = vec![0u8; 2 + PLAYER_INFO_BLOCK + 4 + 4 + SCORE_BLOCK + 4 + CARD_BLOCK];
    payload[0..2].copy_from_slice(&result_code.to_le_bytes());
    // Same mirrored character block as app+0x7040.
    fill_room_block(
        &mut payload[2..2 + PLAYER_INFO_BLOCK],
        guild_name,
        character,
    );
    // CRA balance (low/high dwords at payload +0x49/+0x4D -> app+0x7087/8B).
    payload[0x49..0x51].copy_from_slice(&character.cra.to_le_bytes());
    // Per-slot result CRA table (12 x 16 B at payload +0x51 -> obj+0x964).
    let score_offset = 2 + PLAYER_INFO_BLOCK + 4 + 4;
    for (slot, cra) in slot_cra.iter().enumerate() {
        let entry = score_offset + slot * 16;
        payload[entry..entry + 4].copy_from_slice(&cra.to_le_bytes());
    }
    let card_offset = 2 + PLAYER_INFO_BLOCK + 4 + 4 + SCORE_BLOCK;
    payload[card_offset..card_offset + 4].copy_from_slice(&card_count.to_le_bytes());
    payload
}

/// Opcode-3028 (0xBD4) payload -- guild info update, handler `0x445305`.
///
/// `payload[0]` success flag, `+2` dword -> `app+0x7095`, `+6` byte guild
/// status -> `app+0x709A` (0 = no guild, 2 = in guild; MyInfo shows the guild
/// name only when 2), `+7` ANSI guild_name -> `app+0x7042`, `+0x18` dword ->
/// `app+0x7087`.
pub fn guild_update(guild_name: &str, guild_status: u8) -> Vec<u8> {
    let mut payload = vec![0u8; 0x1C];
    payload[0] = 0x01;
    payload[6] = guild_status;
    write_ansi(&mut payload, 7, guild_name, 0x10);
    // 3028 handler copies payload+0x18 into app+0x7087 and sign-extends it
    // into app+0x708b (the 64-bit CRA pair). Keep the dummy CRA intact.
    payload[0x18..0x1C].copy_from_slice(&(DEFAULT_CRA as u32).to_le_bytes());
    payload
}

/// `count` NUL-terminated 0x11-byte name slots (the row format used by the
/// 3036/3037/3039 handlers: strlen-17 per row).
fn name_slots(names: &[String], count: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(count * 0x11);
    for index in 0..count {
        let mut slot = [0u8; 0x11];
        if let Some(name) = names.get(index) {
            let bytes = name.as_bytes();
            let len = bytes.len().min(0x10);
            slot[..len].copy_from_slice(&bytes[..len]);
        }
        out.extend(slot);
    }
    out
}

/// Opcode-3036 (0xBDC) payload -- in-room member list.
///
/// `payload[0]` success flag, then 10 x 0x11-byte NUL-terminated names. The
/// pump handler (case `0xBDC`) adds non-empty rows to the member-list widget
/// and, when `app+0x7099 == 1` (in room), also sets `ctx+0xB94 = 1` -- the
/// member-list-ready flag the room page waits on.
pub fn member_list(names: &[String]) -> Vec<u8> {
    let mut payload = vec![0x01, 0x00];
    payload.extend(name_slots(names, 10));
    payload
}

/// Opcode-3037 (0xBDD) payload -- in-room user-list update; same 10 x 0x11
/// shape as 3036, consumed by `FUN_00403900`. The handler pops an error
/// message when every row is empty, so always seed at least one name.
pub fn room_user_list(names: &[String]) -> Vec<u8> {
    member_list(names)
}

/// Opcode-3039 (0xBDF) payload -- chat user list: `payload[0]` flag, `+2` word
/// (channel number printed via sprintf), `+4` 30 x 0x11-byte names into the
/// chat window. Sent on 2005 (lobby join) and as the reply to 2039 (chat
/// user-list refresh).
pub fn chat_user_list(channel: u16, names: &[String]) -> Vec<u8> {
    let mut payload = vec![0x01, 0x00];
    payload.extend_from_slice(&channel.to_le_bytes());
    payload.extend(name_slots(names, 30));
    payload
}

/// One 22-byte friend-list row for the 3042 (0xBE2) update, per
/// `FUN_0040BE30` (copies 16 rows x 0x16 to `app+0x7250`, counts non-empty
/// into `app+0x739c`; `FUN_004050D0` renders name + colors by the online byte).
///
/// `+0x00` name (NUL-terminated ANSI, <= 16 chars), `+0x11` `is_online` byte
/// (render selector: 1 magenta / 0 gray in `FUN_004050D0`), `+0x12` players
/// u32 (best guess, mirrors the 36x22 row layout of 3025 where `+0x12` is
/// the rendered number).
#[derive(Debug, Clone)]
pub struct FriendRow {
    pub name: String,
    pub is_online: u8,
    pub players: u32,
}

/// Opcode-3042 (0xBE2) payload -- friend-list update.
/// `payload[0]` flag, then 16 x 22-byte rows (empty row = slot unused).
/// UNVERIFIED PROBE shape: row field offsets beyond the name/kind bytes are
/// best guesses from the renderer.
pub fn friend_list_update(rows: &[FriendRow]) -> Vec<u8> {
    let mut payload = vec![0x01, 0x00];
    for index in 0..16 {
        let mut row = vec![0u8; 0x16];
        if let Some(room) = rows.get(index) {
            write_ansi(&mut row, 0x00, &room.name, 0x10);
            row[0x11] = room.is_online;
            row[0x12..0x16].copy_from_slice(&room.players.to_le_bytes());
        }
        payload.extend(row);
    }
    debug_assert_eq!(payload.len(), 2 + 16 * 0x16);
    payload
}

/// One 51-byte row of the 1006 (0x3EE) waiting-room list, per the
/// `FUN_00445E00` renderer (row stride 0x33, 10 rows per page). Offsets
/// verified in the assembly at `0x445FEA..0x4464CA`:
///
/// * `+0x00` room number/index u16 (global zero-based list slot; rendered
///   `%03d` of value + 1; present even on empty slots)
/// * `+0x02` status u16: 0 = empty slot, 1 = waiting, 2 = playing, with the
///   0x02000000 style bit set; only status >= 1 renders name/players
/// * `+0x04` room name, NUL-terminated ANSI (region ends at +0x23)
/// * `+0x23` players current u16, `+0x25` players max u16 (rendered `(%d/%d)`)
/// * `+0x27` rank lock min u32, `+0x2B` rank lock max u32 (rendered
///   `Rk.%d ~ Rk.%d` unless exactly 1..=100, which hides the field)
/// * `+0x2F` byte == 1 shows the lock badge widget (password-protected)
/// * `+0x30` mode index u8 -> dword table at `ctx+0x960` (Mode column)
/// * `+0x32` byte == 1 shows the random team widget
#[derive(Debug, Clone)]
pub struct WaitingRoomRow {
    pub status: u16,
    pub name: String,
    pub players: u16,
    pub players_max: u16,
    pub rank_min: u32,
    pub rank_max: u32,
    pub has_password: bool,
    pub mode: u8,
    pub is_random_team: bool,
}

/// Opcode-1006 (0x3EE) payload -- the lobby "Waiting Room" list answering
/// Write one 51-byte 1006 row: explicit room index at `+0x00` plus fields.
fn write_waiting_room_row(r: &mut [u8], number: u16, row: &WaitingRoomRow) {
    r[0x00..0x02].copy_from_slice(&number.to_le_bytes());
    r[0x02..0x04].copy_from_slice(&row.status.to_le_bytes());
    // Name region is +0x04..+0x23 (31 B); cap at 30 so the NUL at +0x22
    // keeps sprintf("%s") inside the row.
    write_ansi(r, 0x04, &row.name, 0x1E);
    r[0x23..0x25].copy_from_slice(&row.players.to_le_bytes());
    r[0x25..0x27].copy_from_slice(&row.players_max.to_le_bytes());
    r[0x27..0x2B].copy_from_slice(&row.rank_min.to_le_bytes());
    r[0x2B..0x2F].copy_from_slice(&row.rank_max.to_le_bytes());
    r[0x2F] = u8::from(row.has_password);
    r[0x30] = row.mode;
    r[0x32] = u8::from(row.is_random_team);
}

/// Opcode-1005 page payload. The pump (handler case `0x3EE` in `FUN_00444C00`) copies the raw
/// 510-byte block (127 dwords + 1 word, no flag byte) to `ctx+0x980` and
/// `FUN_00445E00` renders 10 rows x 51 bytes (No. / Mode / Room Name /
/// Players / Status). `page` is the 0-based page field from request 1005.
/// Every one of the 10 rows gets its global zero-based room index at `+0x00`
/// (`page * 10 + slot`), including empty slots, so numbering continues across
/// pages. Occupied slots fill the remaining row fields; empty slots keep the
/// rest zeroed (status 0). Used for the All tab (filter 0).
pub fn waiting_room_page(page: u16, rows: &[Option<WaitingRoomRow>]) -> Vec<u8> {
    const ROWS_PER_PAGE: u16 = 10;
    let mut payload = vec![0u8; ROWS_PER_PAGE as usize * 0x33];
    let base_index = page.saturating_mul(ROWS_PER_PAGE);
    for slot in 0..ROWS_PER_PAGE as usize {
        let r = &mut payload[slot * 0x33..(slot + 1) * 0x33];
        let number = base_index.saturating_add(slot as u16);
        r[0x00..0x02].copy_from_slice(&number.to_le_bytes());
        let Some(row) = rows.get(slot).and_then(Option::as_ref) else {
            continue;
        };
        write_waiting_room_row(r, number, row);
    }
    debug_assert_eq!(payload.len(), 510);
    payload
}

/// Filtered W.R tab (filter 1) 1006 page: qualifying rooms are packed from
/// row 0 with no gaps, each keeping its real store index at `+0x00` so join
/// selection still references the correct room. Unused rows are all-zero
/// empty slots (status 0, index 0), so an out-of-range page is a clean list of
/// 10 empty slots rather than a zero-length payload.
pub fn waiting_room_filtered_page(page: u16, rooms: &[(u16, WaitingRoomRow)]) -> Vec<u8> {
    const ROWS_PER_PAGE: u16 = 10;
    let mut payload = vec![0u8; ROWS_PER_PAGE as usize * 0x33];
    let base = page as usize * ROWS_PER_PAGE as usize;
    for slot in 0..ROWS_PER_PAGE as usize {
        let Some((number, row)) = rooms.get(base + slot) else {
            break;
        };
        let r = &mut payload[slot * 0x33..(slot + 1) * 0x33];
        write_waiting_room_row(r, *number, row);
    }
    debug_assert_eq!(payload.len(), 510);
    payload
}

/// One 0x47-byte character record, per `FUN_0043A2E0`.
///
/// `+0x00` NUL-terminated nickname (<= 28 chars), `+0x1D` 1-based class dword
/// (0 would read `classTable[-1]` and crash the client), `+0x21` rank_point
/// dword, `+0x25` win word, `+0x27` loss word, `+0x29` dishonor_time word,
/// `+0x2B` dishonor_point word, `+0x2D..+0x35` reserved zeros, `+0x36`
/// NUL-terminated guild name (<= 16 chars; `+0x46` terminator). Offsets
/// verified in-client; the client also prints +0x29/+0x2B with "%d" and uses
/// dishonor_point/0x1E clamped to 6 as a table index.
fn char_record(character: &Character) -> Vec<u8> {
    let mut record = vec![0u8; 0x47];
    write_ansi(&mut record, 0x00, &character.name, 0x1C);
    // Class is 1-based; clamp so a 0 never reaches classTable[-1].
    record[0x1D..0x21].copy_from_slice(&u32::from(character.class.max(1)).to_le_bytes());
    record[0x21..0x25].copy_from_slice(&character.rank_point.to_le_bytes());
    record[0x25..0x27].copy_from_slice(&character.win.to_le_bytes());
    record[0x27..0x29].copy_from_slice(&character.loss.to_le_bytes());
    record[0x29..0x2B].copy_from_slice(&character.dishonor_time.to_le_bytes());
    record[0x2B..0x2D].copy_from_slice(&character.dishonor_point.to_le_bytes());
    // +0x2D..+0x36 reserved padding stays 0; guild name at +0x36 with its
    // NUL terminator at +0x46 already zero from the vec![0] init.
    write_ansi(&mut record, 0x36, &character.guild_name, 0x10);
    record
}

/// One 0x47-byte waiting-room roster record (opcode 1007): host-flag-first.
///
/// The roster record array starts at block `+0x79`, 0x13 bytes BEFORE the
/// nickname-column base (`+0x8C`), because each record LEADS with a 2-byte
/// host flag and the guild name. Field map (record-relative): `+0x00` host
/// flag u16 (0 = host -> "Host" badge, non-zero = normal "Ready" row),
/// `+0x02` guild char[16] + NUL, `+0x13` nickname, `+0x30` class dword,
/// `+0x34` rank_point dword, `+0x38` win word, `+0x3A` loss word,
/// `+0x3C` dishonor_time word, `+0x3E` dishonor_point word,
/// `+0x40..+0x47` reserved zeros. The waiting room reads row k's guild from
/// `record k + 0x02` and its nickname from `record k + 0x13`, so each row's
/// guild lines up with its own nickname. 12 records fill the 973-byte block
/// exactly (0x79 + 12*0x47 = 973).
fn roster_record(character: &Character, is_host: bool) -> Vec<u8> {
    let mut record = vec![0u8; 0x47];
    record[0x00..0x02].copy_from_slice(&u16::from(!is_host).to_le_bytes());
    write_ansi(&mut record, 0x02, &character.guild_name, 0x10);
    write_ansi(&mut record, 0x13, &character.name, 0x1C);
    // Class is 1-based; clamp so a 0 never reaches classTable[-1].
    record[0x30..0x34].copy_from_slice(&u32::from(character.class.max(1)).to_le_bytes());
    record[0x34..0x38].copy_from_slice(&character.rank_point.to_le_bytes());
    record[0x38..0x3A].copy_from_slice(&character.win.to_le_bytes());
    record[0x3A..0x3C].copy_from_slice(&character.loss.to_le_bytes());
    record[0x3C..0x3E].copy_from_slice(&character.dishonor_time.to_le_bytes());
    record[0x3E..0x40].copy_from_slice(&character.dishonor_point.to_le_bytes());
    record
}

/// Opcode-3002 (0xBBA) character-list reply, per `FUN_00439FE0`/`FUN_0043A2E0`.
///
/// `payload[0]` success flag, `+1..0x15` reserved, then character records of
/// 0x47 bytes. The client's populate loop runs a FIXED 3 iterations, so we
/// always emit 3 slots (real ones first, then empty records the client skips).
pub fn char_list(characters: &[Character]) -> Vec<u8> {
    let mut payload = vec![0x01];
    payload.extend(std::iter::repeat_n(0u8, 0x14));
    for index in 0..3 {
        match characters.get(index) {
            Some(character) => payload.extend(char_record(character)),
            None => payload.extend(std::iter::repeat_n(0u8, 0x47)),
        }
    }
    payload
}

/// Number of waiting-room roster slots the client stores. 12 slots x 5-byte
/// state = 60 B, matching the opcode-1008 copy size.
pub const ROSTER_SLOTS: usize = 12;
/// Default room map ID. Stored at 1007 roster-header `+0x35..+0x37`
/// and echoed as the u16 map_id in the 3010/3011 acks. Bridgehead = 2
/// (the ID the client's map dropdown sends for it); the 3010 handler only
/// transitions when map_id is nonzero and resolves in the client map list.
pub const DEFAULT_MAP_ID: u16 = 2;
/// Occupancy byte value the client treats as "slot has a character" (slot
/// byte `+0`; the result-screen renderer and the join notifier both test for
/// 2). Any other value renders the slot empty.
pub const SLOT_OCCUPIED: u8 = 2;
/// Occupancy byte value for a closed slot (`+0 = 1`; rendered as a closed
/// slot rather than an open one). Used for roster slots beyond a map's
/// maximum player count.
pub const SLOT_CLOSED: u8 = 1;
/// Byte length of one opcode-1007 roster block. `FUN_00450B90` case `0x3EF`
/// copies `0xF3` dwords + 1 byte = 973 B to `app+0x74D7`.
pub const ROSTER_BLOCK_LEN: usize = 973;

/// Offset of the 12 x 5-byte slot-state array inside the 1007 block (also the
/// destination of the opcode-1008 payload: `app+0x7514` = block `+0x3D`).
const ROSTER_SLOT_OFFSET: usize = 0x3D;
/// Offset of the 12 x 0x47-byte player-record array inside the 1007 block.
/// The array starts at `+0x79` (`app+0x7550`): each record LEADS with a
/// 2-byte host flag, then the guild name, so the guild column
/// (`app+0x7552` = block `+0x7B` = record `+0x02`) and the nickname column
/// (`app+0x7563` = block `+0x8C` = record `+0x13`) both read out of this
/// array. 12 records fit the 973-byte block EXACTLY (0x79 + 12*0x47).
const ROSTER_RECORD_OFFSET: usize = 0x79;
/// Bytes per slot-state entry (12 entries = 60 B).
const SLOT_ENTRY_LEN: usize = 5;
/// Test value for the occupied-slot `is_ready` byte (entry `+2`).
const SLOT_READY: u8 = 1;

/// Write one occupied slot-state entry at `base`: `+0` occupancy = 2,
/// `+1` team, `+2` is_ready = [`SLOT_READY`]. `+3` is_changing_team and
/// `+4` unknown/reserved stay 0.
fn write_occupied_slot(out: &mut [u8], base: usize, team: u8) {
    out[base] = SLOT_OCCUPIED;
    out[base + 1] = team;
    out[base + 2] = SLOT_READY;
}

/// Write one closed slot-state entry at `base`: occupancy = 1, remaining
/// bytes zero.
fn write_closed_slot(out: &mut [u8], base: usize) {
    out[base] = SLOT_CLOSED;
}

/// Team/faction byte for an occupied slot. The client's hero-select filter
/// (`FUN_0043CF00` at `0x43CF7F..0x43CF90`) compares hero flag bit 28
/// (`0x10000000`, Light) against the local slot's team byte at
/// `app + slot*5 + 0x7515`, so PVM rooms must give every occupied slot the
/// map faction byte (`camp` 0 = Darkness / 1 = Light). PVP rooms keep the
/// slot-parity split (A/B).
fn slot_team(index: usize, room: &RoomInfo) -> u8 {
    if room.mode == 1 {
        room.camp & 1
    } else {
        (index % 2) as u8
    }
}

/// Waiting-room header carried by the opcode-1007 block (`+0x00..+0x3C`,
/// 61 bytes), copied verbatim by `FUN_00450B90` case `0x3EF` to `app+0x74D7`.
/// Ends cleanly at `app+0x7513`, right before the slot-state array.
#[derive(Debug, Clone)]
pub struct RoomInfo {
    /// `+0x00..+0x03` u32 LE: room ID / number.
    pub number: u32,
    /// `+0x04..+0x21` char[30]: room name; `+0x22` is its NUL terminator.
    pub name: String,
    /// `+0x23..+0x2E` char[12]: room password; `+0x2F` is its NUL terminator.
    pub password: String,
    /// `+0x30..+0x31` u16 LE: minimum rank allowed to join.
    pub rank_lock_from: u16,
    /// `+0x32..+0x33` u16 LE: maximum rank allowed to join.
    pub rank_lock_to: u16,
    /// `+0x34`: room game mode byte (`0` = Siege PVP, `1` = PVM, `2` = Tutorial).
    /// Copied to `app+0x750b`; the client maps it to the map-list selector
    /// `DAT_005D7B90+0xD34` (`0`/`1`; selects the `LOAD_MAP` / `PVM_MAP`
    /// vector at `app+0x78a8 + mode*0x10`).
    pub mode: u8,
    /// `+0x35..+0x37` u16 LE: map ID. Echoed as the
    /// u16 map_id in the 3010/3011 acks; must be nonzero for the 3010
    /// handler to proceed to hero selection.
    pub map_id: u16,
    /// `+0x37`: random-team flag (0 = off, 1 = on).
    pub is_random_team: bool,
    /// `+0x38`: maximum number of occupied player slots for the selected map.
    /// Read by `FUN_0046AC90` (signed byte at `app+0x750F`); the Start
    /// validation rejects occupied totals above this with
    /// `MSG_WAITROOM_MAP_LIMIT_ERROR`. Slots at indices >= this are sent as
    /// closed (`occupancy = 1`).
    pub max_players: u8,
    /// `+0x39`: faction/camp selector read at `app+0x7510` and passed to
    /// `FUN_00467540` (team-name label rendering): `0` = PVM Darkness (both
    /// teams `Empire of the Darkness 1/2`), `1` = PVM Light (both teams
    /// `Alliance of the Light 1/2`), `2` = PVP Darkness vs Light (no numeric
    /// team suffix).
    pub camp: u8,
    /// `+0x3A..+0x3B` u16 LE: time-limit option index.
    pub time_limit_index: u16,
    /// `+0x3C`: host slot index (0-based; waiting-room row renderer compares
    /// each slot index against this byte to show the Host badge).
    pub host_slot: u8,
}

impl RoomInfo {
    /// Test defaults: room 1, no password, open rank range (0..0), default
    /// map ([`DEFAULT_MAP_ID`]), random team off, time-limit index 0,
    /// editable.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            number: 1,
            name: name.into(),
            password: String::new(),
            rank_lock_from: 0,
            rank_lock_to: 0,
            mode: 0,
            map_id: DEFAULT_MAP_ID,
            is_random_team: false,
            max_players: ROSTER_SLOTS as u8,
            camp: 2,
            time_limit_index: 0,
            host_slot: 0,
        }
    }
}

/// Opcode-1007 (0x3EF) payload -- waiting-room roster block, 973 bytes.
///
/// Handler `FUN_00450B90` case `0x3EF` copies the raw payload verbatim to
/// `app+0x74D7` (no flag byte). Confirmed answer to the client's 2006
/// new-room create. Layout:
///
/// * `+0x00..+0x3C` 61-byte room header ([`RoomInfo`]): room_number u32,
///   room_name char[30] + NUL, room_password char[12] + NUL, rank-lock
///   words, mode byte (`0`=Siege PVP, `1`=PVM), map_id, is_random_team,
///   max_players byte (`+0x38`), camp byte (`+0x39`), time_limit_index u16,
///   host_slot.
/// * `+0x3D..+0x78` 12 x 5-byte slot state (same block opcode 1008 carries).
/// * `+0x79` 12 x 0x47-byte player records ([`roster_record`]), each leading
///   with a host-flag u16 (record 0's at `+0x79` drives the row-0 Host badge)
///   then the guild name: record k's guild at `+0x7B + k*0x47`, nickname at
///   `+0x8C + k*0x47`. The 12 records fill the block exactly (0x79 + 12*0x47
///   = 973).
pub fn roster_block(players: &[Character], is_host: bool, room: &RoomInfo) -> Vec<u8> {
    let mut block = vec![0u8; ROSTER_BLOCK_LEN];

    // Room header +0x00..+0x3C.
    block[0x00..0x04].copy_from_slice(&room.number.to_le_bytes());
    write_ansi(&mut block, 0x04, &room.name, 30); // NUL at +0x22 stays 0
    write_ansi(&mut block, 0x23, &room.password, 12); // NUL at +0x2F stays 0
    block[0x30..0x32].copy_from_slice(&room.rank_lock_from.to_le_bytes());
    block[0x32..0x34].copy_from_slice(&room.rank_lock_to.to_le_bytes());
    block[0x34] = room.mode;
    block[0x35..0x37].copy_from_slice(&room.map_id.to_le_bytes());
    block[0x37] = u8::from(room.is_random_team);
    block[0x38] = room.max_players.min(ROSTER_SLOTS as u8);
    block[0x39] = room.camp;
    block[0x3A..0x3C].copy_from_slice(&room.time_limit_index.to_le_bytes());
    block[0x3C] = room.host_slot;

    let max_players = (room.max_players as usize).min(ROSTER_SLOTS);
    for index in 0..ROSTER_SLOTS {
        let slot = ROSTER_SLOT_OFFSET + index * SLOT_ENTRY_LEN;
        if index >= max_players {
            // Slots beyond the map's player cap are closed, not open.
            write_closed_slot(&mut block, slot);
            continue;
        }
        let Some(character) = players.get(index) else {
            continue;
        };
        // Slot state: PVM uses the map faction byte for every occupied slot
        // (hero-select faction filter); PVP keeps alternating A/B parity.
        write_occupied_slot(&mut block, slot, slot_team(index, room));
        // Player record; the 12 records fill the block exactly. The host
        // badge record is the host slot (room.host_slot), not always index 0
        // (the local player's slot can be nonzero after a team switch or a
        // random-team shuffle).
        let record = roster_record(character, is_host && index == room.host_slot as usize);
        let offset = ROSTER_RECORD_OFFSET + index * 0x47;
        block[offset..offset + record.len()].copy_from_slice(&record);
    }

    debug_assert_eq!(block.len(), ROSTER_BLOCK_LEN);
    block
}

/// Opcode-1008 (0x3F0) payload -- slot-state update, 60 bytes.
///
/// Handler `FUN_00450B90` case `0x3F0` copies the raw payload to `app+0x7514`
/// (= roster block `+0x3D`), overwriting the slot state. Same 12 x 5-byte
/// layout as [`roster_block`]'s slot block: `+0` occupancy (0 open / 1 closed
/// / 2 occupied), `+1` team (0 = A, 1 = B), `+2` is_ready, `+3`
/// is_changing_team, `+4` unknown/reserved. Keep the two consistent so a 1008
/// refresh does not contradict the 1007 block it lands on top of.
///
/// `players` are ALL room members (local player first), matching the 1007
/// roster one-for-one: one slot entry per player record. Slots whose index
/// is `>= room.max_players` are reported as closed (`occupancy = 1`).
pub fn slot_state(players: &[Character], room: &RoomInfo) -> Vec<u8> {
    let mut state = vec![0u8; ROSTER_SLOTS * SLOT_ENTRY_LEN];
    let max_players = (room.max_players as usize).min(ROSTER_SLOTS);
    for index in 0..ROSTER_SLOTS {
        let slot = index * SLOT_ENTRY_LEN;
        if index >= max_players {
            write_closed_slot(&mut state, slot);
        } else if players.get(index).is_some() {
            write_occupied_slot(&mut state, slot, slot_team(index, room));
        }
    }
    debug_assert_eq!(state.len(), ROSTER_SLOTS * SLOT_ENTRY_LEN);
    state
}

/// Opcode-3010 (0xBC2) / 3011 (0xBC3) ack payload -- 4 bytes, the registered
/// size of both opcodes: `[result u8 = 1][reason u8 = 0][map_id u16 LE]`.
///
/// 3010 handler `FUN_0046ADE0` (dispatch `FUN_004693E0` case `0xBC2`):
/// `payload[0] == 1` required (else `FUN_0041cf80(payload[1])`); `payload[2..3]`
/// u16 -> `app+0x750C` and `app+0x78A4`; map_id must be NONZERO and resolve
/// via `FUN_004060d0` (map table at `conn+0x954`) or the transition stalls;
/// success stores the map name at `app+0x6FD8` and calls `FUN_0046B1B0(0)`
/// -> hero-selection screen. 3011 handler `FUN_0040CE70` case `0xBC3`:
/// `payload[0] == 1` -> `app+0x750C` = `payload[2..3]`; when `app+0x872C == 0`
/// also sets `*(ctx2+0x92C) = 1`. Both USER-VERIFIED; same ack shape.
pub fn map_ack(map_id: u16) -> [u8; 4] {
    [1, 0, (map_id & 0xff) as u8, (map_id >> 8) as u8]
}

/// Opcode-3017 (0xBC9) time-limit selection ack (same shape as [`map_ack`]).
pub fn time_limit_ack(index: u16) -> [u8; 4] {
    [1, 0, (index & 0xff) as u8, (index >> 8) as u8]
}

/// Opcode-3016 (0xBC8) ack payload -- 2 bytes (registered size of 3016):
/// `[result u8 = 1][reason u8 = 0]`.
///
/// UNVERIFIED PROBE: no dispatch handler for `0xBC8` was found in the cached
/// dispatchers, so the shape is inferred from the ack family (3006/3007/
/// 3010/3011 all lead with result/reason bytes). USER-VERIFIED only in that
/// the client (after hero selection, `2016`) waits for a 3016 reply.
pub fn hero_select_ack() -> [u8; 2] {
    [1, 0]
}

/// 1019 hero-state broadcast: 12 x u32 LE hero hashes followed by 12
/// per-slot state bytes (60 B total). Hash semantics (client handler
/// FUN_0043C770 case 0x3FB): 0 = empty slot, 1 = Random, >= 2 = hero-list
/// id. The hashes are copied into the hero-selection screen slot array
/// (screen+0x964) which the grid renders from; the state bytes land in
/// app+0x6669 + slot*0x2E (no reader found, mock sends zeros).
pub fn hero_state(hashes: &[u32; 12], states: &[u8; 12]) -> Vec<u8> {
    let mut out = Vec::with_capacity(60);
    for hash in hashes {
        out.extend_from_slice(&hash.to_le_bytes());
    }
    out.extend_from_slice(states);
    debug_assert_eq!(out.len(), 60);
    out
}

/// 1015 sub 2 -- per-slot loading progress (bar value). Shape mirrors the
/// client's own 12-byte sub-2 packet: `[u32 sub=2][u32 slot][f32 value LE]`.
/// Handler (`FUN_0044af40` case `0x3F7` sub 2) stores `value` at
/// `app2+0x920 + slot*4`, the loading-bar display slot.
pub fn load_progress(slot: u32, value: f32) -> Vec<u8> {
    let mut out = Vec::with_capacity(12);
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&slot.to_le_bytes());
    out.extend_from_slice(&value.to_le_bytes());
    out
}

/// 1015 sub 0 -- slot load-complete push. 20 B: `[u32 sub=0][u32 slot]
/// [u32 count][u32 a][u32 b]`; handler sets `app2+0xD00[slot]=1` and copies
/// a/b to `app+0x6678`/`app+0x6680` + slot*0xB8 (meaning of a/b not yet
/// reversed -- probe values). Mirrors the client's 20-byte sub-0 shape.
pub fn load_slot_done(slot: u32, a: u32, b: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(20);
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&slot.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&a.to_le_bytes());
    out.extend_from_slice(&b.to_le_bytes());
    out
}

/// 1015 sub 1 -- chat line for the loading-screen chat window:
/// `[u32 sub=1][u32 slot][text NUL-terminated ANSI]`. Handler reads the slot
/// for the name/color lookup and the text at `+0x0C`.
pub fn load_chat(slot: u32, text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + text.len());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&slot.to_le_bytes());
    out.extend_from_slice(text.as_bytes());
    out.push(0);
    out
}

/// 1015 gameplay command batch (server -> client), parsed by
/// `FUN_0048d4b0` from the gameplay recv pump `FUN_00461030` case `0x3F7`.
///
/// Once the client is on the gameplay screen, 1015 is no longer the loading
/// sync layout: the payload is an 8-byte header `[u8 count][u8 slot]
/// [u16 len_or_tag][f32 x]` followed by `count` variable-length commands
/// `[u8 type][u8 total_len][body ...]` (`total_len` includes type+len).
///
/// The observed client -> server ready packet is count=1, slot=0, +2=0x10
/// (equal to its 16-byte payload length), float 0.0, then command
/// `14 08 0a 00 00 00 00 00`: type 0x14, length 8, subtype `0x0a` (10),
/// word at +4 = `0` (slot-ready notification), word at +6 = slot. The
/// matching server -> client broadcast marks each occupied slot ready; once
/// every occupied slot is ready, the client's event handler auto-generates
/// the `word+4 == 1` confirm event that clears the waiting overlay and
/// starts gameplay.
pub fn gameplay_command_batch(slot: u8, commands: &[Vec<u8>]) -> Vec<u8> {
    gameplay_command_batch_with_time(slot, 0.0, commands)
}

/// Same 1015 gameplay command-batch framing as [`gameplay_command_batch`],
/// but with an explicit header f32 at `+4` (the client's outgoing batches
/// carry a game-time/clock value there; echoing it back preserves timing
/// semantics for movement and skill commands).
pub fn gameplay_command_batch_with_time(slot: u8, time: f32, commands: &[Vec<u8>]) -> Vec<u8> {
    let total_len = 8 + commands.iter().map(Vec::len).sum::<usize>();
    let mut out = Vec::with_capacity(total_len);
    out.push(commands.len() as u8);
    out.push(slot);
    out.extend_from_slice(&(total_len as u16).to_le_bytes());
    out.extend_from_slice(&time.to_le_bytes());
    for command in commands {
        out.extend_from_slice(command);
    }
    debug_assert_eq!(out.len(), total_len);
    out
}

/// 1015 gameplay control command `0x14` with subtype `7` (pause/resume) or
/// `9` (draw request/accept/decline). Wire layout: `[0x14][0x08][subtype]
/// [0x00][word4 LE][word6 LE]`.
/// * subtype 7: `word4` = actor slot, `word6` = 0 pause / 1 resume.
/// * subtype 9: `word4` = action (1 request, 2 accept, 3 decline/timeout),
///   `word6` = actor slot.
pub fn gameplay_control_command(subtype: u8, word4: u16, word6: u16) -> Vec<u8> {
    let mut out = Vec::with_capacity(8);
    out.push(0x14);
    out.push(0x08);
    out.push(subtype);
    out.push(0x00);
    out.extend_from_slice(&word4.to_le_bytes());
    out.extend_from_slice(&word6.to_le_bytes());
    out
}

/// 1015 gameplay command 0x14 subtype 10 -- mark `slot` ready. Payload
/// `[0x14][0x08][0x0a][0x00][word notify=0 LE][word slot LE]`. Handler
/// `FUN_0048e9f0` copies `word+4`/`word+6` into the local event; event
/// `FUN_0045e580` subtype 10 with `notify == 0` sets `app2+0x928[slot]=1`
/// and, when all occupied slots are ready, queues the `notify == 1`
/// confirm event that begins gameplay.
pub fn gameplay_slot_ready(slot: u16) -> Vec<u8> {
    let mut out = Vec::with_capacity(8);
    out.push(0x14);
    out.push(0x08);
    out.push(0x0a);
    out.push(0x00);
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&slot.to_le_bytes());
    out
}

/// 1015 gameplay command 0x14 subtype 10 with `notify = 1`, `slot = 0xFFFF`
/// -- the match-start confirm event. In network mode (`manager+0x10 != 0`)
/// the client's all-ready path appends this command to its outgoing batch
/// and sends it to the server instead of queuing it locally
/// (`FUN_0045E580` all-ready branch skips local insertion when the network
/// flag is set). The server must send the confirm command back to the
/// client(s); only on receipt does the wire decoder queue a local event
/// whose `FUN_0045E580` `word+4 == 1` branch hides the waiting message box
/// (`or [msgbox+0xC], 2`) and sets `screen+8 = 1`.
pub fn gameplay_confirm() -> Vec<u8> {
    let mut out = Vec::with_capacity(8);
    out.push(0x14);
    out.push(0x08);
    out.push(0x0a);
    out.push(0x00);
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&0xffffu16.to_le_bytes());
    out
}

/// 1015 gameplay command 0x09 -- spawn a template entity (20 B).
///
/// Do not use this to spawn player heroes: player hero entities are created
/// client-side during loading (`FUN_0044b780`) from the per-slot hero hashes
/// in `1019`/`1020`. On PVM maps the loading screen resolves the PVM-variant
/// resource and loads only its model (`resource+0x50`); spawning again with
/// the canonical hero hash dereferences a null `resource+0x50` in
/// `FUN_0049CEF0` (`0x49CF03`). Use this builder only for NPC/effect
/// templates whose resource is loaded.
///
/// Wire decoder `FUN_0048D4B0` case 0x09 -> `FUN_0048E150` queues event
/// type 9; local handler `FUN_0045C800` takes the spawn branch when the
/// dword at event `+8` is 0:
/// * wire `+2` byte: unused in the spawn branch (0)
/// * wire `+3` byte: owner slot (`0` = local player, `1..11` = other
///   roster slots; team comes from `app+0x34[slot]`)
/// * wire `+4` word: world X coordinate (signed short)
/// * wire `+6` word: world Z coordinate (signed short)
/// * wire `+8` dword: must be 0 to select the spawn branch (nonzero is the
///   visual-effect branch of the same handler)
/// * wire `+0xc` dword: template map key at `DAT_005D7B7C+0xb0` (hero hash;
///   the hero chosen in 2016, e.g. `0x6EC19874` for Isabelle)
/// * wire `+0x10` dword: entity array index passed to `FUN_0047FD60` (the
///   local hero created at game start occupies index 0; use 1..11 for allies)
///
/// `FUN_0045C800` also assigns the template model/name, sets the team from
/// `app+0x34[owner_slot]`, positions the entity at `(x, 0, z)`, registers it
/// with `FUN_0049D5E0`/`FUN_0049FBA0`, and inserts it into `app+0x14` via
/// `FUN_0047FD60`, which is what makes it render and add an allied portrait.
pub fn gameplay_spawn_hero(
    owner_slot: u8,
    x: i16,
    z: i16,
    hero_hash: u32,
    entity_index: u32,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(20);
    out.push(0x09);
    out.push(0x14);
    out.push(0x00);
    out.push(owner_slot);
    out.extend_from_slice(&x.to_le_bytes());
    out.extend_from_slice(&z.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&hero_hash.to_le_bytes());
    out.extend_from_slice(&entity_index.to_le_bytes());
    debug_assert_eq!(out.len(), 20);
    out
}

/// Opcode-1004 (0x3EC) channel-list reply, per `FUN_00437B80`/`FUN_00438000`.
///
/// The client copies 0x23C (570) bytes to `this+0x908` and walks 10 rows of
/// 57 bytes: `+0x00` NUL-terminated channel name (empty row = disabled),
/// `+0x21` NUL-terminated game-server IP dialed on port 10003 (17 chars +
/// NUL, through `+0x32`), `+0x33` u16 current load, `+0x35` u16 capacity.
/// `FUN_00438000` reads both u16s and computes load/capacity to drive the
/// per-row status/gauge widget. Each row gets its own IP (parallel `ips`
/// slice) so Join can be tested against different endpoints.
pub fn channel_list(
    channels: &[String],
    ips: &[String],
    loads: &[u16],
    capacities: &[u16],
) -> Vec<u8> {
    let mut payload = Vec::with_capacity(10 * 57);
    for index in 0..10 {
        let mut entry = vec![0u8; 57];
        if let Some(channel) = channels.get(index) {
            write_ansi(&mut entry, 0x00, channel, 32);
            if let Some(ip) = ips.get(index) {
                write_ansi(&mut entry, 0x21, ip, 17);
            }
            let load = loads.get(index).copied().unwrap_or(0);
            let capacity = capacities.get(index).copied().unwrap_or(0);
            entry[0x33..0x35].copy_from_slice(&load.to_le_bytes());
            entry[0x35..0x37].copy_from_slice(&capacity.to_le_bytes());
        }
        payload.extend(entry);
    }
    debug_assert_eq!(payload.len(), 570);
    payload
}

/// Opcode-1003 payload -- game-server redirect.
///
/// `FUN_0046B7C0` copies 51 bytes to `app+0x74A4`; `app+0x74C7` lies inside
/// that window at offset 0x23, so the game-server IP string lives there and
/// the connection manager dials it on port 10001.
pub fn game_redirect(ip: &str) -> Vec<u8> {
    game_redirect_with_token(ip, &[0u8; 16])
}

/// Opcode-1003 payload carrying the login session token in the previously
/// unused prefix (`+0x00..+0x0F`); the client stores all 51 bytes at
/// `app+0x74A4` and the patched 2009 sender echoes the token back.
pub fn game_redirect_with_token(ip: &str, token: &[u8; 16]) -> Vec<u8> {
    let mut payload = vec![0u8; 51];
    payload[0..16].copy_from_slice(token);
    write_ansi(&mut payload, 0x23, ip, 15);
    payload
}

/// Cursor refresh (opcode 1009). Handler `FUN_004693E0` case `0x3F1` ignores
/// the payload content and re-evaluates the global cursor stack, so any 4
/// bytes are accepted. This is the canonical shape (4 zero bytes) so the
/// frame length matches the opcode's registered buffer size.
pub fn cursor_refresh() -> Vec<u8> {
    vec![0u8; 4]
}

/// NUL-terminated ANSI field at `offset` (max `max` bytes).
pub fn ansi_field(payload: &[u8], offset: usize, max: usize) -> String {
    let rest = payload.get(offset..).unwrap_or(&[]);
    let end = rest
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(rest.len())
        .min(max);
    String::from_utf8_lossy(&rest[..end]).into_owned()
}

/// Character name from the 70-byte 2003/2004/2005 layout: account name at
/// `+0x00`, character name at `+0x33`.
pub fn extract_character_name(payload: &[u8]) -> String {
    let name = ansi_field(payload, 0x33, 28).trim().to_string();
    if name.is_empty() {
        extract_name(payload)
    } else {
        name
    }
}

/// Original mock heuristic: longest printable-ASCII run in `payload`.
pub fn extract_name(payload: &[u8]) -> String {
    let mut best: Vec<u8> = Vec::new();
    let mut run: Vec<u8> = Vec::new();
    for &byte in payload {
        if (32..127).contains(&byte) {
            run.push(byte);
        } else if run.len() > best.len() {
            best = std::mem::take(&mut run);
        }
    }
    if run.len() > best.len() {
        best = run;
    }
    String::from_utf8_lossy(&best).into_owned()
}

/// Copy `text` (truncated to `max` bytes) into `out` at `offset`, keeping the
/// NUL terminator that the buffer already carries.
fn write_ansi(out: &mut [u8], offset: usize, text: &str, max: usize) {
    let bytes: Vec<u8> = text.bytes().take(max).collect();
    let end = (offset + bytes.len()).min(out.len());
    out[offset..end].copy_from_slice(&bytes[..end.saturating_sub(offset)]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_room_row_table_is_flag_plus_792_bytes() {
        let payload = empty_room_row_table();
        assert_eq!(payload.len(), 794);
        assert_eq!(payload[0], 1);
    }

    #[test]
    fn player_info_holds_both_names() {
        let c = Character::new("test");
        let payload = player_info("Lobby", &c);
        assert_eq!(payload.len(), 453);
        assert_eq!(&payload[4..9], b"Lobby");
        assert_eq!(&payload[0x15..0x19], b"test");
        // Character block mirrors the 3002 char_record field order.
        assert_eq!(&payload[2 + 0x30..2 + 0x34], &1u32.to_le_bytes()); // class
        assert_eq!(&payload[2 + 0x34..2 + 0x38], &0u32.to_le_bytes()); // rank_point
        assert_eq!(&payload[2 + 0x38..2 + 0x3A], &0u16.to_le_bytes()); // win
        assert_eq!(&payload[2 + 0x3A..2 + 0x3C], &0u16.to_le_bytes()); // loss
        assert_eq!(&payload[2 + 0x3C..2 + 0x3E], &0u16.to_le_bytes()); // dishonor_time
        assert_eq!(&payload[2 + 0x3E..2 + 0x40], &0u16.to_le_bytes()); // dishonor_point
    }

    #[test]
    fn player_info_populates_cra_cash_guild_status_and_empty_card_inventory() {
        let c = Character::new("test");
        let payload = player_info("Lobby", &c);
        let block = &payload[2..];
        assert_eq!(block.len(), 451);
        // CRA u64 + Cash u32 at block +0x47 / +0x4f.
        assert_eq!(
            u64::from_le_bytes(block[0x47..0x4F].try_into().unwrap()),
            DEFAULT_CRA
        );
        assert_eq!(
            u32::from_le_bytes(block[0x4F..0x53].try_into().unwrap()),
            DEFAULT_CASH
        );
        // Hero cards were removed from the player inventory.
        let pages = u16::from_le_bytes(block[0x53..0x55].try_into().unwrap());
        assert_eq!(pages, 0);
        assert!(
            block[0x5B..0x5B + CARD_PAGES * CARDS_PER_PAGE * CARD_ENTRY_SIZE]
                .iter()
                .all(|&b| b == 0)
        );
        // Guild membership status must be 2 or MyInfo renders the guild as "-".
        assert_eq!(block[0x5A], GUILD_STATUS_IN_GUILD);
    }

    #[test]
    fn hero_card_entry_encoding_is_retained() {
        let entry = hero_card_entry(10001030, 10);
        assert_eq!(
            u32::from_le_bytes(entry[0..4].try_into().unwrap()),
            10001030 * 100 + 10
        );
        assert_eq!(entry[4], 1); // active/using
        assert_eq!(entry[5], 3); // indestructible
        assert_eq!(u16::from_le_bytes(entry[6..8].try_into().unwrap()), 1);
    }

    #[test]
    fn friend_list_update_is_flag_plus_16_rows() {
        let rows = vec![
            FriendRow {
                name: "Friend 1".to_string(),
                is_online: 1,
                players: 1,
            },
            FriendRow {
                name: "Friend 2".to_string(),
                is_online: 1,
                players: 2,
            },
        ];
        let payload = friend_list_update(&rows);
        assert_eq!(payload.len(), 2 + 16 * 0x16);
        assert_eq!(payload[0], 1);
        assert_eq!(&payload[2..11], b"Friend 1\0");
        assert_eq!(payload[2 + 0x11], 1);
        assert_eq!(&payload[2 + 0x12..2 + 0x16], &1u32.to_le_bytes());
        assert_eq!(&payload[2 + 0x16..2 + 0x1F], b"Friend 2\0");
        // Unused slots stay zero.
        assert!(payload[2 + 2 * 0x16..].iter().all(|&b| b == 0));
    }

    #[test]
    fn waiting_room_page_is_510_bytes_with_rows() {
        let rows = vec![
            None,
            Some(WaitingRoomRow {
                status: 1,
                name: "Room".to_string(),
                players: 7,
                players_max: 12,
                rank_min: 10,
                rank_max: 50,
                has_password: false,
                mode: 2,
                is_random_team: true,
            }),
        ];
        let payload = waiting_room_page(1, &rows);
        assert_eq!(payload.len(), 510);
        // Row 0 is empty but still carries its global index (page 1 -> 10).
        assert_eq!(&payload[0x00..0x02], &10u16.to_le_bytes());
        assert!(payload[0x02..0x33].iter().all(|&b| b == 0));
        // Row 1 field offsets (row stride 0x33), index 11.
        let row = &payload[0x33..0x66];
        assert_eq!(&row[0x00..0x02], &11u16.to_le_bytes());
        assert_eq!(&row[0x02..0x04], &1u16.to_le_bytes());
        assert_eq!(&row[0x04..0x09], b"Room\0");
        assert_eq!(&row[0x23..0x25], &7u16.to_le_bytes());
        assert_eq!(&row[0x25..0x27], &12u16.to_le_bytes());
        assert_eq!(&row[0x27..0x2B], &10u32.to_le_bytes());
        assert_eq!(&row[0x2B..0x2F], &50u32.to_le_bytes());
        assert_eq!(row[0x2F], 0);
        assert_eq!(row[0x30], 2);
        assert_eq!(row[0x32], 1);
        // Row 2 is empty with index 12; numbers continue through the page.
        assert_eq!(&payload[0x66..0x68], &12u16.to_le_bytes());
        assert!(payload[0x68..0x99].iter().all(|&b| b == 0));
        let last = 9 * 0x33;
        assert_eq!(&payload[last..last + 2], &19u16.to_le_bytes());
    }

    #[test]
    fn filtered_wr_page_packs_rows_and_empty_pages_are_zero_slots() {
        let row = |name: &str| WaitingRoomRow {
            status: 1,
            name: name.to_string(),
            players: 2,
            players_max: 12,
            rank_min: 0,
            rank_max: 0,
            has_password: false,
            mode: 1,
            is_random_team: false,
        };
        let rooms = vec![(0u16, row("A")), (3u16, row("B")), (5u16, row("C"))];
        let payload = waiting_room_filtered_page(0, &rooms);
        assert_eq!(payload.len(), 510);
        assert_eq!(&payload[0x00..0x02], &0u16.to_le_bytes());
        assert_eq!(&payload[0x04..0x06], b"A\0");
        // Packed row 1 carries room index 3 (no gap row for index 1/2).
        assert_eq!(&payload[0x33..0x35], &3u16.to_le_bytes());
        assert_eq!(&payload[0x33 + 0x04..0x33 + 0x06], b"B\0");
        assert_eq!(&payload[0x66..0x68], &5u16.to_le_bytes());
        // Trailing rows are fully zeroed empty slots.
        assert!(payload[0x99..].iter().all(|&b| b == 0));
        // Page 2 is a 510-byte list of 10 fully empty slots.
        assert!(waiting_room_filtered_page(1, &rooms)
            .iter()
            .all(|&b| b == 0));
    }

    #[test]
    fn exit_acks() {
        let c = Character::new("test");
        assert_eq!(lobby_exit_ack(), [1, 0]);
        let payload = game_exit_ack("Some Guild", &c);
        assert_eq!(payload.len(), 0x49);
        assert_eq!(&payload[0..2], &[1, 0]);
        assert_eq!(&payload[4..15], b"Some Guild\0");
        assert_eq!(&payload[0x15..0x19], b"test");
        assert_eq!(&payload[2 + 0x30..2 + 0x34], &1u32.to_le_bytes());
        assert_eq!(&payload[2 + 0x34..2 + 0x38], &0u32.to_le_bytes());
        assert_eq!(&payload[2 + 0x3E..2 + 0x40], &0u16.to_le_bytes());
        assert_eq!(room_block_71("Some Guild", &c), payload[2..]);
    }

    #[test]
    fn result_data_layout() {
        let c = Character::new("test");
        let mut slot_cra = [0u32; ROSTER_SLOTS];
        slot_cra[0] = 12_345;
        slot_cra[6] = 67_890;
        let payload = result_data("Some Guild", &c, 0, 1, &slot_cra);
        assert_eq!(payload.len(), 637);
        assert_eq!(&payload[0..2], &[0, 0]);
        assert_eq!(&payload[4..15], b"Some Guild\0");
        assert_eq!(&payload[0x15..0x19], b"test");
        assert_eq!(&payload[2 + 0x30..2 + 0x34], &1u32.to_le_bytes()); // class
        assert_eq!(&payload[2 + 0x34..2 + 0x38], &0u32.to_le_bytes()); // rank_point
        assert_eq!(&payload[2 + 0x3E..2 + 0x40], &0u16.to_le_bytes()); // dishonor_point
        assert_eq!(&payload[0x49..0x51], &c.cra.to_le_bytes()); // CRA balance
        assert_eq!(&payload[0x51..0x55], &12_345u32.to_le_bytes());
        assert_eq!(&payload[0x51 + 6 * 16..0x51 + 6 * 16 + 4], &67_890u32.to_le_bytes());
        assert_eq!(&payload[273..277], &1u32.to_le_bytes());
    }

    #[test]
    fn guild_update_status_and_name() {
        let payload = guild_update("Special Guild", GUILD_STATUS_IN_GUILD);
        assert_eq!(payload.len(), 0x1C);
        assert_eq!(payload[0], 1);
        assert_eq!(payload[6], 2);
        assert_eq!(&payload[7..21], b"Special Guild\0");
    }

    #[test]
    fn char_list_always_has_three_slots() {
        let payload = char_list(&[Character::new("test")]);
        assert_eq!(payload.len(), 1 + 0x14 + 3 * 0x47);
        assert_eq!(&payload[0x15..0x19], b"test");
        assert_eq!(&payload[0x15 + 0x1D..0x15 + 0x21], &1u32.to_le_bytes());
        assert_eq!(&payload[0x15 + 0x21..0x15 + 0x25], &0u32.to_le_bytes());
        assert_eq!(&payload[0x15 + 0x25..0x15 + 0x27], &0u16.to_le_bytes());
        assert_eq!(&payload[0x15 + 0x27..0x15 + 0x29], &0u16.to_le_bytes());
        assert_eq!(&payload[0x15 + 0x29..0x15 + 0x2B], &0u16.to_le_bytes());
        assert_eq!(&payload[0x15 + 0x2B..0x15 + 0x2D], &0u16.to_le_bytes());
        // No guild by default (+0x36 is zero).
        assert_eq!(payload[0x15 + 0x36], 0);
        assert_eq!(payload[0x15 + 0x40], 0);
        assert_eq!(payload[0x15 + 0x46], 0);
    }

    #[test]
    fn roster_block_is_973_bytes_with_header_slots_and_records() {
        let local = {
            let mut character = Character::new("Local");
            character.guild_name = "LocalGuild".to_string();
            character
        };
        let others: Vec<Character> = (0..11)
            .map(|i| {
                let mut character = Character::new(format!("P{i:02}"));
                character.guild_name = format!("Guild{i:02}");
                character
            })
            .collect();
        let mut players = vec![local];
        players.extend(others);
        let room = RoomInfo {
            number: 7,
            name: "Test Room".to_string(),
            password: "pw".to_string(),
            rank_lock_from: 3,
            rank_lock_to: 9,
            mode: 0,
            is_random_team: true,
            max_players: ROSTER_SLOTS as u8,
            camp: 2,
            time_limit_index: 2,
            host_slot: 1,
            map_id: DEFAULT_MAP_ID,
        };
        let block = roster_block(&players, true, &room);
        assert_eq!(block.len(), ROSTER_BLOCK_LEN);

        // Header +0x00..+0x3C.
        assert_eq!(&block[0x00..0x04], &7u32.to_le_bytes()); // room_number
        assert_eq!(&block[0x04..0x0D], b"Test Room");
        assert_eq!(block[0x22], 0); // room_name NUL
        assert_eq!(&block[0x23..0x25], b"pw");
        assert_eq!(block[0x2F], 0); // room_password NUL
        assert_eq!(&block[0x30..0x32], &3u16.to_le_bytes()); // rank_lock_from
        assert_eq!(&block[0x32..0x34], &9u16.to_le_bytes()); // rank_lock_to
        assert_eq!(block[0x34], 0); // reserved
        assert_eq!(block[0x34], 0); // mode = Siege PVP
        assert_eq!(&block[0x35..0x37], &DEFAULT_MAP_ID.to_le_bytes()); // map_id
        assert_eq!(block[0x37], 1); // is_random_team
        assert_eq!(block[0x38], ROSTER_SLOTS as u8); // max_players
        assert_eq!(block[0x39], 2); // camp (PVP)
        assert_eq!(&block[0x3A..0x3C], &2u16.to_le_bytes()); // time_limit_index
        assert_eq!(block[0x3C], 1); // host_slot

        // Slot 0 occupied, team A (parity 0), ready; slot 1 occupied, team B.
        assert_eq!(block[ROSTER_SLOT_OFFSET], SLOT_OCCUPIED);
        assert_eq!(block[ROSTER_SLOT_OFFSET + 1], 0);
        assert_eq!(block[ROSTER_SLOT_OFFSET + 2], SLOT_READY);
        assert_eq!(block[ROSTER_SLOT_OFFSET + 3], 0); // is_changing_team
        assert_eq!(block[ROSTER_SLOT_OFFSET + 4], 0); // unknown
        assert_eq!(block[ROSTER_SLOT_OFFSET + 5], SLOT_OCCUPIED);
        assert_eq!(block[ROSTER_SLOT_OFFSET + 6], 1);

        // Record 0 (non-host here, room.host_slot == 1): host flag 1 at
        // +0x79 (record +0x00), guild at record +0x02, nickname at +0x13,
        // class at +0x30. Record at host_slot (index 1) carries host flag 0.
        assert_eq!(
            &block[ROSTER_RECORD_OFFSET..ROSTER_RECORD_OFFSET + 2],
            &1u16.to_le_bytes()
        );
        assert_eq!(
            &block[ROSTER_RECORD_OFFSET + 0x47..ROSTER_RECORD_OFFSET + 0x47 + 2],
            &0u16.to_le_bytes()
        );
        assert_eq!(
            &block[ROSTER_RECORD_OFFSET + 0x02..ROSTER_RECORD_OFFSET + 0x0C],
            b"LocalGuild"
        );
        assert_eq!(
            &block[ROSTER_RECORD_OFFSET + 0x13..ROSTER_RECORD_OFFSET + 0x18],
            b"Local"
        );
        assert_eq!(
            &block[ROSTER_RECORD_OFFSET + 0x30..ROSTER_RECORD_OFFSET + 0x34],
            &1u32.to_le_bytes()
        );
        // Each row's guild sits at +0x7B + k*0x47, lined up with its own
        // nickname at +0x8C + k*0x47: record 1 is P00 / Guild00.
        assert_eq!(
            &block[ROSTER_RECORD_OFFSET + 0x47 + 0x02..ROSTER_RECORD_OFFSET + 0x47 + 0x09],
            b"Guild00"
        );
        assert_eq!(
            &block[ROSTER_RECORD_OFFSET + 0x47 + 0x13..ROSTER_RECORD_OFFSET + 0x47 + 0x17],
            b"P00\0"
        );
        // The 12 records fill the 973-byte block exactly.
        assert_eq!(ROSTER_RECORD_OFFSET + 12 * 0x47, ROSTER_BLOCK_LEN);
        // Record 11's reserved tail (+0x40..+0x47 = +0x3C6..+0x3CD) is zero.
        assert!(block[0x3C6..].iter().all(|&b| b == 0));
        // Slot 11 occupied too (12 players fill all slots).
        assert_eq!(block[ROSTER_SLOT_OFFSET + 11 * 5], SLOT_OCCUPIED);
    }

    #[test]
    fn roster_block_leaves_unused_slots_empty() {
        let block = roster_block(&[Character::new("solo")], true, &RoomInfo::new("R"));
        assert_eq!(block.len(), ROSTER_BLOCK_LEN);
        assert_eq!(block[ROSTER_SLOT_OFFSET], SLOT_OCCUPIED);
        assert_eq!(block[ROSTER_SLOT_OFFSET + 2], SLOT_READY);
        // Unused slots within the default 12-player cap stay open (0).
        assert_eq!(block[ROSTER_SLOT_OFFSET + 5], 0);
        assert_eq!(block[ROSTER_SLOT_OFFSET + 11 * 5], 0);
        // Default RoomInfo test values: room 1, editable, no random team.
        assert_eq!(&block[0x00..0x04], &1u32.to_le_bytes());
        assert_eq!(block[0x37], 0);
        assert_eq!(block[0x3C], 0);
    }

    #[test]
    fn slot_state_is_60_bytes_matching_roster() {
        let players: Vec<Character> = (0..5).map(|i| Character::new(format!("P{i}"))).collect();
        let state = slot_state(&players, &RoomInfo::new("R"));
        assert_eq!(state.len(), 60);
        assert_eq!(state[0], SLOT_OCCUPIED);
        assert_eq!(state[1], 0);
        assert_eq!(state[2], SLOT_READY);
        assert_eq!(state[3], 0);
        assert_eq!(state[4], 0);
        assert_eq!(state[5], SLOT_OCCUPIED);
        assert_eq!(state[6], 1);
        // Slot 5 and beyond stay empty.
        assert_eq!(state[25], 0);
        assert_eq!(state[59], 0);
    }

    #[test]
    fn roster_and_slot_state_close_slots_above_map_cap() {
        let players: Vec<Character> = (0..6).map(|i| Character::new(format!("P{i}"))).collect();
        let mut room = RoomInfo::new("PVM");
        room.mode = 1;
        room.map_id = 7;
        room.max_players = 6;
        room.camp = 1;
        let block = roster_block(&players, true, &room);
        assert_eq!(block[0x38], 6);
        assert_eq!(block[0x39], 1);
        assert_eq!(
            block[ROSTER_SLOT_OFFSET + 5 * SLOT_ENTRY_LEN],
            SLOT_OCCUPIED
        );
        assert_eq!(block[ROSTER_SLOT_OFFSET + 6 * SLOT_ENTRY_LEN], SLOT_CLOSED);
        assert_eq!(block[ROSTER_SLOT_OFFSET + 11 * SLOT_ENTRY_LEN], SLOT_CLOSED);
        let state = slot_state(&players, &room);
        assert_eq!(state[5 * SLOT_ENTRY_LEN], SLOT_OCCUPIED);
        assert_eq!(state[6 * SLOT_ENTRY_LEN], SLOT_CLOSED);
        assert_eq!(state[11 * SLOT_ENTRY_LEN], SLOT_CLOSED);
    }

    #[test]
    fn pvm_slots_carry_map_faction_team_byte() {
        let players: Vec<Character> = (0..12).map(|i| Character::new(format!("P{i}"))).collect();
        let mut room = RoomInfo::new("PVM Light");
        room.mode = 1;
        room.map_id = 6;
        room.camp = 1;
        let block = roster_block(&players, true, &room);
        let state = slot_state(&players, &room);
        // Light: every occupied slot has team byte 1 so hero-select (team bit
        // == (flags >> 28) & 1) offers Light-side heroes.
        for index in 0..12 {
            assert_eq!(block[ROSTER_SLOT_OFFSET + index * 5 + 1], 1);
            assert_eq!(state[index * 5 + 1], 1);
        }
        // Darkness PVM uses team byte 0 for every occupied slot.
        room.camp = 0;
        let state = slot_state(&players, &room);
        for index in 0..12 {
            assert_eq!(state[index * 5 + 1], 0);
        }
    }

    #[test]
    fn gameplay_spawn_hero_is_20_bytes_with_spawn_branch_zero() {
        let cmd = gameplay_spawn_hero(3, 300, -40, 0x6EC19874, 3);
        assert_eq!(cmd.len(), 20);
        assert_eq!(&cmd[0..4], &[0x09, 0x14, 0x00, 0x03]);
        assert_eq!(&cmd[4..6], &300i16.to_le_bytes());
        assert_eq!(&cmd[6..8], &(-40i16).to_le_bytes());
        assert_eq!(&cmd[8..12], &0u32.to_le_bytes());
        assert_eq!(&cmd[12..16], &0x6EC19874u32.to_le_bytes());
        assert_eq!(&cmd[16..20], &3u32.to_le_bytes());
    }

    #[test]
    fn hero_pools_are_16_unique_hashes_per_team() {
        let mut all = Vec::new();
        for pool in [&HERO_HASHES_DARKNESS, &HERO_HASHES_LIGHT] {
            assert_eq!(pool.len(), 16);
            for &h in pool.iter() {
                assert!(h >= 2, "hero hash must be a real hash, not Random/Empty");
                assert!(!all.contains(&h), "duplicate hero hash 0x{h:08X}");
                all.push(h);
            }
        }
        assert_eq!(all.len(), 32);
        // Spot-check user-verified hashes.
        assert!(HERO_HASHES_DARKNESS.contains(&0x5FC2_B39A)); // Balohan
        assert!(HERO_HASHES_DARKNESS.contains(&0x6EC1_9874)); // Isabelle
        assert!(HERO_HASHES_LIGHT.contains(&0x7C3A_507B)); // Jiyan
        assert_eq!(hero_pool_for_team(0), &HERO_HASHES_DARKNESS);
        assert_eq!(hero_pool_for_team(1), &HERO_HASHES_LIGHT);
    }

    #[test]
    fn hero_state_is_60_bytes_hashes_then_state() {
        let mut hashes = [0u32; 12];
        hashes[0] = 0x5FC2_B39A; // Balohan
        hashes[3] = 1; // Random marker
        let states = [0u8; 12];
        let block = hero_state(&hashes, &states);
        assert_eq!(block.len(), 60);
        assert_eq!(&block[0..4], &0x5FC2_B39Au32.to_le_bytes());
        assert_eq!(&block[4..8], &0u32.to_le_bytes());
        assert_eq!(&block[12..16], &1u32.to_le_bytes());
        assert!(block[48..].iter().all(|&b| b == 0));
    }

    #[test]
    fn channel_list_is_570_bytes_with_ips_and_capacity() {
        let channels: Vec<String> = ["Channel 1", "Channel 2", "Channel 3"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let ips: Vec<String> = ["127.0.0.1", "127.0.0.2", "127.0.0.3"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let loads = [2u16, 10, 24];
        let capacities = [10u16, 20, 30];
        let payload = channel_list(&channels, &ips, &loads, &capacities);
        assert_eq!(payload.len(), 570);
        assert_eq!(&payload[0..9], b"Channel 1");
        assert_eq!(&payload[0x21..0x2A], b"127.0.0.1");
        assert_eq!(&payload[57 + 0x21..57 + 0x2A], b"127.0.0.2");
        assert_eq!(&payload[114 + 0x21..114 + 0x2A], b"127.0.0.3");
        assert_eq!(&payload[57..64], b"Channel");
        for row in 0..3 {
            let base = row * 57;
            assert_eq!(
                u16::from_le_bytes(payload[base + 0x33..base + 0x35].try_into().unwrap()),
                loads[row]
            );
            assert_eq!(
                u16::from_le_bytes(payload[base + 0x35..base + 0x37].try_into().unwrap()),
                capacities[row]
            );
        }
        // Row 3 and beyond stay zero-filled (disabled rows).
        assert!(payload[171..].iter().all(|&b| b == 0));
    }

    #[test]
    fn game_redirect_carries_the_ip_at_0x23() {
        let payload = game_redirect("127.0.0.1");
        assert_eq!(payload.len(), 51);
        assert_eq!(&payload[0x23..0x2B], b"127.0.0.");
    }

    #[test]
    fn cursor_refresh_is_four_zero_bytes() {
        // Opcode 1009 handler ignores the payload; match the registered size.
        let payload = cursor_refresh();
        assert_eq!(payload.len(), 4);
        assert!(payload.iter().all(|&b| b == 0));
    }

    #[test]
    fn extracts_the_longest_printable_run() {
        assert_eq!(extract_name(b"\0\0Hero\0\0\0"), "Hero");
        assert_eq!(extract_name(&[]), "");
    }
}
