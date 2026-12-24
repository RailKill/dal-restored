# DAL.run — Reverse Engineering Notes

* **Binary:** `DAL.run` (32-bit PE, image base `0x00400000`, ~1.9 MB)
* **Current `DAL.run` (MD5 `30bf13b2ad027890f927b7ab4ce9246f`, SHA-256 `bf94a8ab71e21e48e3fbf6213f6802788b601060619775ce4987326ecf405e8d`):** XTrap init bypass + two `TerminateProcess` NOPs in XTrap threads + hero card-requirement bypass (see §1c) + New Room, Quick Join and Modify Room mode buttons enabled (see §1d/§1e) + 1003/2009 session-token handoff patch (see §1g) + configurable ports read from `DUEL.INI` (see §1h). Pristine binary is tracked at `tools/pristine/DAL.run` (SHA-256 `d8b554b8673d996b4a1b7fd4d408233f1f51846b62df47ee36929754387581b0`); all active patches are applied reproducibly by `xtask/src/patch.rs` (`cargo xtask patch`).
* **Current `PACK\DATA_PACK.DRP` (MD5 `f02a3aad46f1d160ae2ce4a1ff5cd913`, SHA-256 `cee6155fe621cbfdb2e6e69cb771a0b37a2d1e76d6ecc9644961e7dfd228de90`):** 12 hidden hero unit-record flags patched — bit 30 cleared and bit 31 set (default-owned) — see §1c; trailing MD5 checksum updated.


`DAL.run` is launched by `DALPatch.run` with argument `"go"`. Without patches, loading `XTrap\XTrapVa.dll` / `XPva00.dll` failures or XTrap thread timeouts cause silent windowless exits via `TerminateProcess`. See `PATCHER.md` for launcher-side details.

---

## 1. XTrap Bypass & Watchdog Kill Patch

### Startup & Init Flow

* **`FUN_004EED40` (called from `0x004EF2B5`):** Builds `<root>\XTrap\XTrapVa.dll` (`s__s_XTrap_005b32dc` @ `0x005B32DC`), calls `FUN_004F05D0(path, &DAT_005C9028, &local_528)`, checks status at `[local_528 + 0x24]` (`2` or `0xA5001` expected), copies 24 session dwords into `DAT_005C9668`, sets `DAT_005C8DB4 = 1`, calls `FUN_004F11D0(&local_528)`, and sets `DAT_005C9778 = 0x100`. Failure logs via `FUN_004F1F60` and calls `FUN_004F0CF0()` (`TerminateProcess(GetCurrentProcess(), 0)`).
* **`FUN_004F05D0`:** XTrapVa.dll loader/init (`cdecl` `(path, out2, out3)`). Stores HMODULE in `DAT_005C9764` (written at `0x004F091D`), resolves init export at `0x005B3404`, passes `DAT_005C9784/88/8C/90`, sets callback `LAB_004F0D40` at `param_2[8]` (`DAT_005C9028 + 0x20`).
* **`FUN_004F11D0` & `LAB_004F1260`:** Creates event `DAT_005C976C`, watchdog thread `LAB_004F1260` (`DAT_005C9768`), and tick `DAT_005C9770 = GetTickCount()`. Watchdog loops `Sleep(90000)` → `WaitForSingleObject(DAT_005C976C, 30000)` without referencing `DAT_005C9764`.
* **Handle safety:** Reads of `DAT_005C9764` at `0x004F075E`, `0x004F086F`, `0x004F095C`, and `0x004F09A0` are bypassed/NULL-guarded; downstream send/recv wrappers no-op when the handle is NULL.

### XTrap Status Codes & Key Globals

| Code | Meaning |
| --- | --- |
| `2` | XTrap OK (expected success) |
| `0xA5001` | Tolerated alternate success |
| `0xA500B` | `FUN_004F0850` returned 0 (DLL load failed) |
| `0x5A006` | `DAT_005C9764` HMODULE is NULL |
| `0xA500E` | `GetProcAddress` for init export failed |
| `0x2005` / `0x2006` | `CreateEventA` / `CreateThread` failed |

| Address / Global | Role |
| --- | --- |
| `DAT_005C8DB4` | XTrap active flag (`1` on success) |
| `DAT_005C8DB8` | Optional pre-set game-root path |
| `DAT_005C9028` | XTrap session out (`param_2`), `+0x20` = callback `0x4F0D40` |
| `DAT_005C9668` | 24-dword session info copy |
| `DAT_005C975C` | Worker thread event handle |
| `DAT_005C9760` | Worker thread handle / state |
| `DAT_005C9764` | `XTrapVa.dll` HMODULE (NULL when bypassed) |
| `DAT_005C9768` / `976C` / `9770` | Watchdog thread handle / event handle / `GetTickCount()` |
| `DAT_005C9774` | Watchdog helper state |
| `DAT_005C9778` | XTrap-initialized marker (`0x100`) |
| `DAT_005C977C` / `9780` | Last error code / status |
| `FUN_004F0CF0` | `TerminateProcess(GetCurrentProcess(), 0)` |

### Applied Binary Patches (`file_offset = VA - 0x400C00`)

1. **XTrap init bypass at `0x004F05D0` (file offset `0xEF9D0`):** Replaces `81 EC 24 08 00 00` (`sub esp,0x824`) with `8B 44 24 0C` (`mov eax,[esp+0xC]`), `C7 40 24 02 00 00 00` (`mov dword ptr [eax+0x24],2`), and `C3 90 90 90 90` (`ret` + 4 NOPs).
2. **Thread `TerminateProcess` NOPs (preventing ~120–130 s self-kill when events aren't signaled):**
* `0x004F1465` (file offset `0xF0865`, watchdog thread exit): NOP `E8 86 F8 FF FF` (`call FUN_004F0CF0`) → `90 90 90 90 90`.
* `0x004F15B4` (file offset `0xF09B4`, worker thread `FUN_004F1500` exit after `WSO(event, 120000)` timeout): NOP `E8 37 F7 FF FF` (`call FUN_004F0CF0`) → `90 90 90 90 90`.



### Launcher Interaction (`PATCHER.md`)

* `DAL.exe` invokes `CreateProcess("DALPatch.run")`, which jumps to `0x0040AA6B` → `CreateProcessA("DAL.run", "go", …)`, bypassing launcher security checks and allowing startup without `XPva00.dll` (missing `XPva00.dll` unpatched triggers `"The game security module update has failed [%08X:%08X]"` at file offset `0x5019D`).

---

## 1c. Hero Default-Ownership Flag & Card-Requirement Bypass

Hero unit resources carry a flags dword at `resource+0x48`. Bit 31 (`0x80000000`, tested as signed `< 0`) marks a hero as **default-owned without a card**; heroes without it require an active character card in `app+0x709B` (Seira `flags 0x10804211`, Arca & Urmi `flags 0x01004111` were the only two visible non-starter heroes). The client checks this sign bit in two places:

* MyInfo creation `FUN_0044D520` at `0x44D8D9`: if a hero entry is not already owned and `flags < 0`, it sets owned `entry+0x48 = 1` and increments the normal hero count (`app+0x93c`).
* Hero select `FUN_0043CF00` at `0x43D28E`: same check sets owned `entry+0x48 = 1` so the hero becomes selectable without an active card.

**Applied patch (both branches forced to fall through the sign test):**
* `0x0044D8DE` (file offset `0x4CCDE`): `79 11` (`jns 0x44D8F1`) → `90 90` (`nop; nop`) in `FUN_0044D520`.
* `0x0043D293` (file offset `0x3C693`): `79 07` (`jns 0x43D29C`) → `90 90` (`nop; nop`) in `FUN_0043CF00`.

Effect: every hero entry that is not already owned becomes default-owned, so Seira and Arca & Urmi are playable in MyInfo/hero select with no card in the inventory. The DATA_PACK patch below also sets bit 31 on the 12 formerly hidden hero records, so they are default-owned natively as well; the mock sends an empty card inventory.

### Hidden hero records restored in `DATA_PACK.DRP`

`PACK\DATA_PACK.DRP` stores each category-0 unit record as a length-prefixed display-name string, then the flags dword at `record_start + 4 + name_len` (for `[P] ...` records `name_len` includes the NUL; for Glam/Golsagh the display-name string is empty/length 0). MyInfo/hero-select (`FUN_0044D520` / `FUN_0043CF00`) require `(flags & 0x10) != 0`, `(flags & 0x40000000) == 0`, and `FUN_0040DDb0(resource) == 0` (display-name dedupe). The 12 hidden heroes had `0x40000000` set on their primary unit record, so they were skipped; clearing bit 30 makes them pass the filter.

**Pristine original:** `tools/pristine/DATA_PACK.DRP` (unpatched, SHA-256 `ef78c9ef07007623350e…`). The 12 flag edits and trailing MD5 recompute are applied reproducibly by `xtask/src/patch.rs` (`cargo xtask patch`); output SHA-256 `cee6155fe621cbfdb2e6e69cb771a0b37a2d1e76d6ecc9644961e7dfd228de90`.

**Data-file integrity check:** `FUN_0047A580` → `FUN_004D9C70` validates content files with a trailing 16-byte MD5 digest: the last 16 bytes of `DATA_PACK.DRP` must equal MD5 of every preceding byte (file bytes `[0 : len-16]`). Editing `DATA_PACK.DRP` without recomputing those final 16 bytes makes startup fail with the dialog `Wrong data file (DNL_DATA.DRD)` (message id `0x18`) and exit. Recompute the tail after any `DATA_PACK.DRP` edit.

All 12 flag dwords below were patched in place (clear bit 30 `0x40000000`, set bit 31 `0x80000000` default-owned; same-length 4-byte edits) and the trailing MD5 was recomputed:

| Hero | Record start | Flags file offset | Original flags | Patched flags |
| --- | --- | --- | --- | --- |
| Illaroam | `0x0003DD` | `0x0003EE` | `0x51004811` | `0x91004811` |
| Golsagh | `0x0045BE` | `0x0045C2` | `0x50808411` | `0x90808411` |
| Grain | `0x00496B` | `0x00497A` | `0xC1004811` | `0x81004811` |
| Bhaint | `0x0061C6` | `0x0061D5` | `0x40808211` | `0x80808211` |
| Bacchus | `0x0064B4` | `0x0064C3` | `0x41002811` | `0x81002811` |
| Arina | `0x0091FF` | `0x00920E` | `0xC0808211` | `0x80808211` |
| Janus | `0x009DDF` | `0x009DEE` | `0xC0804111` | `0x80804111` |
| Blade | `0x00CB6B` | `0x00CB7C` | `0xD1004411` | `0x91004411` |
| Glam | `0x00D28E` | `0x00D292` | `0x41002111` | `0x81002111` |
| Jiyan | `0x00E87D` | `0x00E88A` | `0xD0808211` | `0x90808211` |
| Aiant | `0x010763` | `0x010774` | `0x51002411` | `0x91002411` |
| Red Furies | `0x019936` | `0x019949` | `0xD1004811` | `0x91004811` |

After the patch all 32 hero-info entries have an eligible unit record. The alternate records for these heroes (with an empty display-name string and `[P] ...` as the base localized name) remain skipped by `FUN_0040DDb0`: it hashes each resource's display name (`resource+0x1a8`) and looks it up in map `DAT_005D7B7C+0xB0` (keyed by the base localized name); a match pointing back to the candidate makes the candidate a duplicate. The patched records are the canonical unprefixed-name entries, so they are not shadowed. Golsagh/Glam also pass because their display string is empty while their base localized names (`골사그` / `글람`) are unique.

---

## 1d. New Room Game-Mode Buttons (Siege PVP / PVM)

The New Room dialog (`MAKEROOM2.DUI`, class initialized by `FUN_00440060`, proc `FUN_004406B0`) already contains `ID_BUTTON_BEFORE2` / `ID_BUTTON_NEXT2` and the proc's click handler cycles the mode field `dialog+0x180` between `0` (Siege PVP MODE) and `1` (PVM MODE), updating `ID_STATIC_MODE` from the mode-name table at `app+0x7948` and disabling/enabling the random-team checkbox accordingly. The buttons are deliberately hidden/disabled during dialog init:

* `FUN_00440060` looks up `ID_BUTTON_BEFORE2` (`dialog+0x134`) and `ID_BUTTON_NEXT2` (`dialog+0x138`), calls the widget vtable `+0x18(0)` (hide/disable), then sets widget flags `[widget+0xc] |= 4`.

**Applied patch (leave both mode buttons visible/enabled):**
* `0x004402AC` (file `0x3F6AC`): `6A 00` (`push 0`) → `6A 01` (`push 1`).
* `0x004402B3` (file `0x3F6B3`): `83 4E 0C 04` (`or dword [esi+0xC],4`) → `90 90 90 90` (NOP).
* `0x004402BF` (file `0x3F6BF`): `6A 00` (`push 0`) → `6A 01` (`push 1`).
* `0x004402C6` (file `0x3F6C6`): `83 4E 0C 04` (`or dword [esi+0xC],4`) → `90 90 90 90` (NOP).

After this patch the two arrow buttons next to the mode label work and cycle `SIEGE PVP MODE` ↔ `PVM MODE`; the selected mode byte is sent in the `2006` New Room payload at `[0x38]` and must be echoed by the server in the `1007` room header at `+0x34` to switch the waiting-room map list group.

### 1e. Quick Join & Modify Room Mode Controls / 2040 Mode Payload

* **Quick Join (`QUICKJOIN2.DUI`, class vtable `0x5a3bc8`, proc `FUN_004412c0`, control init `FUN_00440e90`):** mode arrows are `dialog+0x134` (`ID_BUTTON_BEFORE2`) and `dialog+0x138` (`ID_BUTTON_NEXT2`), hidden/disabled at `0x44125c`/`0x441263` and `0x44126f`/`0x441279` exactly like New Room. **Patch:** `0x44125c` `6A 00`→`6A 01`; `0x441263` `83 4F 0C 04`→`90 90 90 90`; `0x44126f` `6A 00`→`6A 01`; `0x441279` `83 C8 04`→`90 90 90`. Proc cycles `dialog+0x16c` 0/1 and sends the selected mode in the `2018` quick-join payload at `[0x0E]`.
* **Modify Room (`MAKEROOM2.DUI` same class as New Room, opened by `FUN_00440c90` for `dialog+0x184 == 0`):** `2040` originally sent only 48 B (`name/password/rank`), so mode changes could never reach the server; additionally the room-page init (`0x468F..`) hid `ID_BUTTON_BEFORE2/NEXT2` again at `0x4691B7..0x4691F4`. **Patches:** sender at `0x4407FA..0x440861` now zeroes `+0x30..+0x37`, appends `mode` (`dialog+0x180`) at `+0x38` and random-team bit (`[dialog+0x170]+0xC >> 25`) at `+0x39`; `0x440882` `6A 30`→`6A 3A` (58 B packet). Room-page re-hide patch: `0x46917D` `6A 00`→`6A 01`; `0x4691D2` `0B D3`→`90 90`; `0x4691E5` `6A 00`→`6A 01`; `0x4691EF` `0B C3`→`90 90`. Server accepts both legacy 48 B and patched 58 B. **1007 map-list reload patch:** `1007` handler normally skips `FUN_004667c0` map-list rebuild once `screen+0x920` is set (`0x40D052` `test esi,esi; 0x40D054 jne 0x40D099`). Without rebuild, a mode change to PVM keeps the old PVP map list and `map_id=5` fails `FUN_004060D0` lookup, returning 0 and kicking from the room. Patch `0x40D054` `75 43`→`90 90` so every `1007` rebuilds/validates the map list for the current mode; `3011` (`map_ack`) is then sent before `1007` to set the pending map-widget refresh flag. **Map-dropdown item reset patch:** `FUN_004667C0` only appends entries via `FUN_004A89C0` to the map dropdown list at `[[screen+0x900]+0x304]+0x28C`, never clearing old items. Patched `0x466A47` (after preview loading, before mode branch adds entries) to `jmp 0x4F0D00`; NOP cave at `0x4F0D00` saves ESI, calls `FUN_004A8BE0` on the dropdown subobject to clear its linked item list, restores ESI, executes the overwritten `mov eax,[esi+0x93C]`, and jumps back to `0x466A4D`. The cave also resets the parallel dropdown-item vectors at `screen+0x950` (`+0x958 = +0x954`) and `screen+0x960` (`+0x968 = +0x964`) so preview indices/map lookups do not keep the old PVP entries (which otherwise produced a blank selection and shifted PVM previews onto PVP items). This prevents PVP entries from lingering after PVP→PVM mode changes.

---

## 1b. Rank/Title Index (`rec+0x1D`)

**Crash:** opening the practice game-creation room (scoreboard render `FUN_00469AE0`) → write AV in `msvcrt` `sprintf` path; player record field `rec+0x1D` (rank/title index) is `0` for characters with rank 0, so the rank-title lookup `table + (v-1)*0x1C` reads `table[-1]` and the subsequent MSVC SSO string copy (`cmp [eax+0x18],0x10` / `mov [eax],ecx` + `rep movsb` at `FUN_0043D910`-style inline copies) writes through a garbage destination pointer.

**Rank table layout:** `app+0x7BE0` → array of 28-byte entries; each entry starts with an MSVC `std::string` (SSO: byte 0 = length, inline buffer when len < 16). Entry 0 = `"Trainee"` / `新人`. Lookup pattern everywhere: `index = (v-1)` with `v = rec+0x1D` → OOB when `v == 0`. Same `rec+0x1D` also drives the color table `app+0x7A48 + v*4` (safe for `v=0`).


| Site | VA | file | original | resume |
| --- | --- | --- | --- | --- |
| 1 scoreboard title | `0x0046A1AE` | `0x695AE` | `6B C0 1C 8D 44 03 E4` (7 B) | `0x46A1B5` `cmp [eax+0x18],0x10` |
| 2 char-list title | `0x0043A462` | `0x39862` | `6B D2 1C 8D 44 10 E4` (7 B) | `0x43A469` |
| 3 char-list title 2 | `0x0043DB8C` | `0x3CF8C` | `6B D2 1C 8D 54 17 E4` (7 B) | `0x43DB93` `mov edi,0x10` |
| 4 scoreboard full | `0x0044DCA8` | `0x4D0A8` | 17 B: `8B D1 6B D2 1C AA A1 40 7B 5D 00 8B 80 E0 7B 00 00 8D 44 10 E4` | `0x44DCBD` `mov edx,[eax+0x18]` |

**Server-side sources of the rank/title value (verified):**

* `3005` room block → `app+0x7040`: dword at block `+0x30` (`app+0x7070`) = 1-based rank/title index (also indexes the rank-name table) → site-4 scoreboard title + MyInfo War Point bar percent `FUN_00524610(rank@+0x30, rank_point@+0x34 / app+0x7074)` (see §1f); words `+0x38`/`+0x3A` (`app+0x7078`/`0x707A`) = win/loss; words `+0x3C`/`+0x3E` (`app+0x707C`/`0x707E`) = dishonor_time/dishonor_point. The practice-room player list reads Class / Rank Point / Dishonor Point from this block (verified in-client), so `+0x30..+0x40` mirrors the 3002 record field order. The same 451 B block also carries CRA (u64 at `+0x47`), Cash (u32 at `+0x4f`), the card page count (`+0x53`) and the 5x9 hero-card inventory (`+0x5b..+0x1c2`) — see the 3005 block layout below.
* `3002` char records (offsets verified in-client): `rec+0x1D` class/title index (title + color), `rec+0x21` rank_point dword (3rd arg of the title `sprintf`), `rec+0x25` win word, `rec+0x27` loss word, record 0 `+0x29` dishonor_time word (`"%d"`), record 0 `+0x2B` dishonor_point word (`"%d"`; `v/0x1E` clamped to 6 → name table `app+0x7C0C`, color `app+0x7BEC + tier*4`).
* `1007` in-game records (record array `app+0x7550 + k*0x47`, nickname column `app+0x7563` = record `+0x13`, see §3): record `+0x30` class dword (title/color/result-score source, = `rec+0x1D` from the `app+0x7563` base), record `+0x3E` dishonor_point word (= `rec+0x2B`), record `+0x02` guild name (NUL-terminated ANSI ≤ 16, read at `app+0x7552 + k*0x47`).

A class/title index of `0` anywhere therefore crashes sites 1–4; the server must send ≥ 1 in every rank/class slot (new characters default to rank 1).

**Server state (current):** `Character` is backed by the storage layer (`domain::CharacterRecord`): `class`/rank (`+0x1D`, default 1; client clamps 0→1), `rank_point` (`+0x21`), `win` (`+0x25`), `loss` (`+0x27`), `dishonor_time` (`+0x29`), `dishonor_point` (`+0x2B`), `guild_name` (`+0x36`, NUL-terminated ANSI ≤ 16; empty = no guild), CRA `30000`, Cash `0`. `player_info`/`result_data` mirror the stat fields into the room block `+0x30..+0x40` (class clamped ≥ 1). Channel list advertises per-row IPs (`--channel-ips`) and per-row load/capacity u16s (`--channel-loads`/`--channel-capacities`). After `3006` (room creation response) the server sends `1007` (973 B roster block: 61 B room header mirroring the `2006` request + 12×5 slot state + 12×0x47 player records from `+0x79`, each record: host-flag u16, guild, nickname, stats) then `1008` (60 B slot-state refresh) — confirmed `2006` reply path; `2007` room join is answered the same way with `3007`; layouts in §3.

---

## 1e. Hero Unit Stats (`DATA_PACK.DRP`)

Each hero's stats are stored in its category-0 unit resource record in `PACK\DATA_PACK.DRP`; the client itself computes the level-20 hero-info stats and uses the same resource record for gameplay data (the `2016` hero-select packet sends only the hero hash). Serialized record layout up to the stat block:

1. length-prefixed display string `s1` (4-byte length includes NUL, then bytes);
2. 8 bytes: flags dword (file `record_start + 4 + len(s1)`), then a second dword (usually 0);
3. four length-prefixed strings: model, icon, `cha_d`, profile;
4. four × 12-byte transform/scale blocks (3 floats each);
5. four length-prefixed strings: job/class (`s6_class`), Korean base name (`s7_name`), English name (`s8_en`), description (`s9_desc`);
6. dword `d234` (float `1.0` observed) and dword `d238` (attribute/growth type index, observed 0/1/2);
7. `0x44` bytes = **17 floats** (`block44`, starts at `stats_off`). The first 13 floats are the level-scaled base stats; the last 4 (`stats_off+0x34..+0x40`) are not read by the hero-info stat loop and have unconfirmed semantics.

The file order of these values matches runtime resource offsets for the stat array: `FUN_0043CF00` (hero select) and `FUN_0044D520` (MyInfo) read base stats from `resource+0x78 + 4*i` for indices 0..12, then add a growth term computed by `FUN_00497490` (primary indices 0..2) or `FUN_00497550` (derived indices 3..12) using the growth type at `resource+0x238` and the level-20 constant; the resulting 13 floats are stored at `entry+0x04..+0x34`. `FUN_0044E250` formats those entry fields with `MSG_MYINFO_HERO_INFO` (message id `0x53`) for the MyInfo hero-info panel.

| `stats_off +` | Resource offset | Index | Stat / displayed field |
| --- | --- | --- | --- |
| `+0x00` | `+0x78` | 0 | Strength (primary base) |
| `+0x04` | `+0x7C` | 1 | Dexterity (primary base) |
| `+0x08` | `+0x80` | 2 | Intelligence (primary base) |
| `+0x0C` | `+0x84` | 3 | Damage |
| `+0x10` | `+0x88` | 4 | Defense (base is 0; gained via derived growth) |
| `+0x14` | `+0x8C` | 5 | Life |
| `+0x18` | `+0x90` | 6 | Mana |
| `+0x1C` | `+0x94` | 7 | internal (not shown in hero info; base 0 observed) |
| `+0x20` | `+0x98` | 8 | internal (not shown; base 0 observed) |
| `+0x24` | `+0x9C` | 9 | Attack Speed Factor (`%0.1f`, e.g. 1.1) |
| `+0x28` | `+0xA0` | 10 | internal (not shown in hero info) |
| `+0x2C` | `+0xA4` | 11 | internal (not shown) |
| `+0x30` | `+0xA8` | 12 | internal (not shown) |
| `+0x34..+0x40` | `+0xAC..+0xB8` | 13–16 | remaining block44 floats; semantics unconfirmed/not used by hero-info display |

Hero-info header fields also come from the record: `resource+0x28` = displayed hero name (`s7_name` base name), `resource+0x200` = Job/class (`s6_class`), `resource+0x21C` = description (`s9_desc`), `resource+0x238` = attribute/growth type index (also indexes table `app+0x7A40` for the Attribute label), flags bit 23 (`0x00800000`) selects Attack Type Ranged (`MSG_MYINFO_HERO_LONG_ATTACK` id `0x54`) vs Melee (`0x55`), and `FUN_0044F4C0` derives the Race string from flags bits `0x100`/`0x200`/`0x400`/`0x800`.

**Where to patch for rebalancing:** edit the 4-byte little-endian IEEE-754 float at `stats_off + 4*index` in `PACK\DATA_PACK.DRP` (same-length in-place edit; backup first), then recompute the trailing 16-byte MD5 digest (`md5(file[:-16])` → overwrite `file[-16:]`). Base edits propagate through the client's level-20 growth calculation, so displayed Life/Damage/Defense etc. change as well as gameplay stats. If you need exact displayed numbers, either adjust the base float by the growth delta or patch the growth constants/functions (`FUN_00497490`/`FUN_00497550`, constants at `0x5AAF00..0x5AAF6C`).

Per-hero `stats_off` values (file offsets; `stats_off-4` = `d238` growth/attribute dword):

| Hero | `stats_off` | Growth/attr | Hero | `stats_off` | Growth/attr |
| --- | --- | --- | --- | --- | --- |
| Stinger | `0x008819` | 1 | Blade | `0x00CC53` | 1 |
| Dorothy | `0x0054C0` | 2 | Janus | `0x009EC5` | 1 |
| Ajax | `0x01064C` | 1 | Aiant | `0x010847` | 0 |
| Balohan | `0x006A97` | 0 | Bhaint | `0x006381` | 2 |
| Arca & Urmi | `0x0090DC` | 1 | Illaroam | `0x0004D5` | 1 |
| Seira | `0x0082B1` | 1 | Bacchus | `0x0065A4` | 0 |
| Lien | `0x00DB32` | 2 | Arina | `0x009367` | 2 |
| Belerop | `0x00BDAB` | 2 | Jiyan | `0x00E9BC` | 2 |
| Peiah | `0x00F0BD` | 2 | Grain | `0x004A4A` | 1 |
| Veron | `0x00DF5A` | 1 | Red Furies | `0x019A4C` | 1 |
| Bloondy | `0x007CD7` | 2 | Glam | `0x00D364` | 0 |
| Asiz | `0x009593` | 0 | Golsagh | `0x0046A5` | 2 |
| Isabelle | `0x00B745` | 2 | | | |
| Zenna | `0x00E474` | 0 | | | |
| Terabellum | `0x0008F9` | 0 | | | |
| Lorraine | `0x00D8D0` | 1 | | | |
| Lobelia | `0x009ACD` | 2 | | | |
| Rostin | `0x005F35` | 0 | | | |
| Junas | `0x00A104` | 0 | | | |
| Ireine | `0x00B53C` | 1 | | | |

---

## 1f. Rank / War Point Bar Thresholds

The 3005 block field at `+0x30` (and 3002 `rec+0x1D`) is a **1-based rank index** (also the rank-title/color index; rank 0 crashes the title table). The 3005 `+0x34` (3002 `rec+0x21`) dword is **War Point** (`rank_point`). MyInfo (`FUN_0044DC40`) calls `FUN_00524610(rank, point)` to compute the War Point bar/text:

```text
if rank < 1:    return 0
if rank >= 100: return 100
return ((point - ranks[rank-1]) * 100) / (ranks[rank] - ranks[rank-1])   // signed int division
```

The threshold table is 100 u32 LE values at VA `0x005C85D8` / file offset `0x001C71D8` (the function accesses it as `[0x5C85D4 + rank*4]` because `rank` is 1-based; the dword at `0x5C85D4` is the last entry of the preceding table). `ranks[0..99]` are the **start War Point values** for `Rk1..Rk100`; rank N's bar fills at `ranks[N]` (the next rank's start). The client special-cases rank ≥ 100 to 100%. Rank names/colors come from `app+0x7BE0` (`(rank-1)*0x1C` entry, e.g. rank 1 = `Trainee` / `新人`) and `app+0x7A48 + rank*4`; `RANKNAME.DAT` / `BADRANKNAME.DAT` are loaded by the startup loader.

**Important:** the client does not auto-promote ranks; the server must send a consistent rank index and War Point. A rank index smaller/larger than the point range produces a negative or >100 percentage (e.g. rank 2 with point 10: `(10 - 1199) * 100 / (2387 - 1199) = -100` due integer truncation toward zero). New characters default to rank 1 with 0 rank points; use a rank index whose point range includes the stored `rank_point` or the bar percent will be invalid.

| Rank | Start War Point | Next rank at | Rank | Start War Point | Next rank at |
| --- | --- | --- | --- | --- | --- |
| Rk1 | 0 | 1199 | Rk51 | 1063666 | 1099966 |
| Rk2 | 1199 | 2387 | Rk52 | 1099966 | 1136622 |
| Rk3 | 2387 | 4739 | Rk53 | 1136622 | 1173623 |
| Rk4 | 4739 | 8232 | Rk54 | 1173623 | 1210958 |
| Rk5 | 8232 | 12842 | Rk55 | 1210958 | 1248617 |
| Rk6 | 12842 | 18547 | Rk56 | 1248617 | 1286590 |
| Rk7 | 18547 | 25325 | Rk57 | 1286590 | 1324867 |
| Rk8 | 25325 | 33154 | Rk58 | 1324867 | 1363438 |
| Rk9 | 33154 | 42012 | Rk59 | 1363438 | 1402293 |
| Rk10 | 42012 | 51877 | Rk60 | 1402293 | 1441422 |
| Rk11 | 51877 | 62729 | Rk61 | 1441422 | 1480817 |
| Rk12 | 62729 | 74547 | Rk62 | 1480817 | 1520468 |
| Rk13 | 74547 | 87310 | Rk63 | 1520468 | 1560366 |
| Rk14 | 87310 | 100999 | Rk64 | 1560366 | 1600502 |
| Rk15 | 100999 | 115593 | Rk65 | 1600502 | 1640867 |
| Rk16 | 115593 | 131074 | Rk66 | 1640867 | 1681453 |
| Rk17 | 131074 | 147421 | Rk67 | 1681453 | 1722251 |
| Rk18 | 147421 | 164617 | Rk68 | 1722251 | 1763253 |
| Rk19 | 164617 | 182642 | Rk69 | 1763253 | 1804451 |
| Rk20 | 182642 | 201478 | Rk70 | 1804451 | 1845837 |
| Rk21 | 201478 | 221107 | Rk71 | 1845837 | 1887403 |
| Rk22 | 221107 | 241512 | Rk72 | 1887403 | 1929141 |
| Rk23 | 241512 | 262675 | Rk73 | 1929141 | 1971044 |
| Rk24 | 262675 | 284578 | Rk74 | 1971044 | 2013104 |
| Rk25 | 284578 | 307205 | Rk75 | 2013104 | 2055314 |
| Rk26 | 307205 | 330539 | Rk76 | 2055314 | 2097666 |
| Rk27 | 330539 | 354564 | Rk77 | 2097666 | 2140154 |
| Rk28 | 354564 | 379263 | Rk78 | 2140154 | 2182770 |
| Rk29 | 379263 | 404621 | Rk79 | 2182770 | 2225508 |
| Rk30 | 404621 | 430622 | Rk80 | 2225508 | 2268361 |
| Rk31 | 430622 | 457251 | Rk81 | 2268361 | 2311323 |
| Rk32 | 457251 | 484492 | Rk82 | 2311323 | 2354387 |
| Rk33 | 484492 | 512331 | Rk83 | 2354387 | 2397546 |
| Rk34 | 512331 | 540753 | Rk84 | 2397546 | 2440795 |
| Rk35 | 540753 | 569743 | Rk85 | 2440795 | 2484127 |
| Rk36 | 569743 | 599287 | Rk86 | 2484127 | 2527537 |
| Rk37 | 599287 | 629372 | Rk87 | 2527537 | 2571018 |
| Rk38 | 629372 | 659983 | Rk88 | 2571018 | 2614565 |
| Rk39 | 659983 | 691107 | Rk89 | 2614565 | 2658172 |
| Rk40 | 691107 | 722731 | Rk90 | 2658172 | 2701833 |
| Rk41 | 722731 | 754841 | Rk91 | 2701833 | 2745544 |
| Rk42 | 754841 | 787425 | Rk92 | 2745544 | 2789298 |
| Rk43 | 787425 | 820470 | Rk93 | 2789298 | 2833091 |
| Rk44 | 820470 | 853963 | Rk94 | 2833091 | 2876917 |
| Rk45 | 853963 | 887892 | Rk95 | 2876917 | 2920771 |
| Rk46 | 887892 | 922246 | Rk96 | 2920771 | 2964649 |
| Rk47 | 922246 | 957012 | Rk97 | 2964649 | 3008545 |
| Rk48 | 957012 | 992178 | Rk98 | 3008545 | 3052455 |
| Rk49 | 992178 | 1027733 | Rk99 | 3052455 | 3096374 |
| Rk50 | 1027733 | 1063666 | Rk100 | 3096374 | — (cap 100%) |

---

## 1g. Session Token Handoff Patch (`1003` / `2009`)

The real server requires an authenticated login session on the world and game connections. The client's legacy `2009` key-exchange carries only the account name (password field zeroed), so the binary is patched to echo back a 16-byte random token issued by the login server in its `1003` redirect:

* **Receive side:** the `1003` handler copies all 51 payload bytes to `app+0x74A4`; the token-save cave below immediately copies the 16-byte token to dedicated buffer `0x568F00` so it survives later resets of `app+0x74A4`. Bytes `+0x00..+0x0F` carry the session token; the world IP stays at `+0x23` (`app+0x74C7`).
* **`2009` sender patch:**
  * `0x0046B8CF` (file offset `0x6ACCF`): original `8B 54 24 0C` + `8B 82 00 01 00 00` (`mov edx,[esp+0xC]; mov eax,[edx+0x100]`) replaced by `E9 E0 D5 0F 00` (`jmp 0x568EB4`) + five NOPs.
  * Code cave `0x00568EB4` (file offset `0x1682B4`, 52 bytes in `.text` tail slack): loads the saved token from `0x568F00` (`B8 00 8F 56 00`), copies 16 bytes into the input credential buffer at `[esp+0x53..0x62]` (password field offset `0x33`), executes the two overwritten instructions, then `jmp 0x46B8D9`.
  * **Second `2009` sender** at `0x00437C40` (state-2/game path) — original `8B 8B 00 01 00 00 89 4C 24 64` at `0x00437C7A` (file offset `0x3707A`) replaced by `E9 E1 12 13 00` (`jmp 0x568F60`) + five NOPs; cave `0x568F60` (47 B) copies the token from `0x568F00` into its input buffer at `[esp+0x4F..0x5E]` (that sender's buffer base is `esp+0x1C`), executes `mov ecx,[ebx+0x100]; mov [esp+0x64],ecx`, then `jmp 0x437C84`. Both world and game `2009` senders now inject the token.
  * Token-save patch at `0x0046B9AE` (file offset `0x6ADAE`): original `C7 40 08 04 00 00 00` (`mov dword [eax+8],4`) replaced by `E9 6D D5 0F 00` (`jmp 0x568F20`, two skipped bytes); cave `0x568F20` (48 B) copies 16 bytes from `[edi-0x33]` (= `app+0x74A4` right after the 51-byte copy) into `0x568F00`, executes `mov dword [eax+8],4`, then `jmp 0x46B9B5`. This keeps the token across the world→game connection transition.
  * PE section header `.text` characteristics changed from `0x60000020` (CODE|EXECUTE|READ) to `0xE0000020` (adds `IMAGE_SCN_MEM_WRITE`) so the token buffer at `0x568F00` writes succeed; without this the `1003` save cave faults at `0x568F23` (`0xC0000005`, write to `0x568F00`).
* **`2009` wire layout (verified from the sender at `0x46B8A8..0x46B938`):** `0x86` (134) bytes = `[u16 flag = 1]` at `+0x00`, then the standard `0x60`-byte encoded credential block at `+0x02` (`username` at block `+0x00`, password region at block `+0x33`, challenge at `+0x48`, random at `+0x4C`, hash at `+0x50`), followed by 36 bytes of stack data. The token is written into the input password region before encoding, so it appears at wire offsets `+0x35..+0x44`.
* **Server validation:** `world` and `game` decode the credential block at `payload+2`, read the password region as fixed-length raw binary (16-byte token, not NUL-trimmed), verify the echoed `1002` challenge, SHA-256 the token, look up `sessions.token_hash`, check expiry/stage and that the decoded username matches the token's account. DB stores only the token hash. Login sessions are `Issued`; `world` promotes to `WorldOk` and extends expiry; `game` requires `WorldOk`/`GameOk`, promotes to `GameOk`, and rejects concurrent duplicate use of the same token.
* The game server also sends `1003` during hero select (`OP_HERO_SELECT_REQ`); that redirect echoes the same token so the saved token buffer stays populated before any reconnect.

### Character delete opcode (`2004` / `3004`)

The nickname screen's delete flow was previously undocumented. Verified from `FUN_00443B70`/`0x439D60`:

* Client `2004` (`0x7D4`), 70 B, same layout as `2003`: account name at `+0x00`, selected character name at `+0x33`.
* Server `3004` (`0xBBC`) result: `payload[0] == 1` -> client re-requests the character list (`0x43A870`); failure carries the reason in `payload[1]`.

---

## 1h. Configurable Ports Patch (`DUEL.INI`)

`DAL.run` reads all client-side TCP ports from the `[INFO]` section of `DUEL.INI`; each key falls back to its original hardcoded default when missing. The client still only accepts IPv4 literals (`inet_addr`), and ports for world/game are not carried in `1003`/`1004`, so all peers must agree on the port values.

* **Keys:** `LOGIN_PORT` (default `10000`), `WORLD_PORT` (default `10001`), `GAME_PORT` (default `10003`), `PATCH_PORT` (default `10002`; read by `DALPatch.run`, see `PATCHER.md`).
* **Call-site patches:** four 5-byte `mov ecx, imm32` instructions (port passed in `ECX` to `FUN_0041c950`) become `call rel32` to per-port stubs:
  * `0x004487BA` (file offset `0x47BBA`) login → `0x005EF0C1`
  * `0x0046B6BE` (file offset `0x6AABE`) world → `0x005EF0CF`
  * `0x00437675` (file offset `0x36A75`) world → `0x005EF0CF`
  * `0x0043797B` (file offset `0x36D7B`) game → `0x005EF0DD`
* **New `.cave` section:** appended at RVA `0x1EF000` (VA `0x5EF000`, file offset `0x1DD400`, 0x1000 bytes, RWX); PE `NumberOfSections` 4→5, `SizeOfImage` `0x1EF000`→`0x1F0000`, `SizeOfInitializedData` `0x84600`→`0x85600`. Contains:
  * `ensure_init` (`0x5EF000`): one-time lazy parser. `cmp byte [init_flag],0` → `pushad` → three `GetPrivateProfileStringA` calls via IAT `0x569098` (`INFO` / `LOGIN_PORT` | `WORLD_PORT` | `GAME_PORT` / defaults `"10000"` | `"10001"` | `"10003"`, 16-byte buffer) → decimal parse helper (`0x5EF0A7`, returns in `EAX`) → stores `port_login` (`0x5EF0EC`), `port_world` (`0x5EF0F0`), `port_game` (`0x5EF0F4`) → sets `init_flag` (`0x5EF0EB`) → `popad` → `ret`. Preserves all caller registers (call sites keep the IP pointer in `EAX`).
  * Stubs (`0x5EF0C1` login, `0x5EF0CF` world, `0x5EF0DD` game): `pushfd; call ensure_init; popfd; mov ecx, [port_global]; ret` (flags/registers preserved).
  * Strings/globals/buffer at `0x5EF0EB`..`0x5EF158` inside the same section.
* **Runtime cave space:** the pre-existing `.text` tail caves (`0x568EB4`..`0x568F8F`) only leave ~185 zero bytes; `DAL.run` was already near-full, so the new code uses the appended section rather than squeezing into `.text`.

---

## 2. Core Network Framing, Crypto & Connection State Machine

### Wire Framing & Winsock Mapping

* **Frame layout (both directions):** `[u16 opcode LE][u16 payload_len LE][payload ...]`
* **Winsock ordinals via `DAT_0056941C`:** `4=connect`, `9=htons`, `10=inet_addr`, `16=recv`, `19=send`, `23=socket`, `115=WSAStartup`, `116=WSACleanup`.
* **Core socket/packet helpers:**
* `FUN_0041C950`: `Connect(this, port=CX, ip=EAX)` (TCP failure → error `10000` → `"No response from the server"`).
* `FUN_0041C9D0`: Close connection helper.
* `FUN_0041CA00`: `send` wrapper building `[u16 opcode][u16 len][payload]`.
* `FUN_0041CB20`: Send primitive `(opcode, payload, len, socket)`.
* `FUN_0041CC80`: Recv header `[u16 opcode][u16 len]` and `len` payload bytes into `conn+0x100` (opcode at `conn+0xFC`, len at `conn+0xFE`).
* `FUN_0041CD40`: Network error handler (`FUN_00525650` `WSAGetLastError`: e.g. `0x2741` `WSAENETUNREACH` → `0x1d` `MSG_ERROR_NETWORK_NOT_ADDRESS` / `"Wrong server IP address."`, `0x1a` `WSAECONNREFUSED`, `0x1b` `WSAETIMEDOUT`, `0x1c` `WSAECONNRESET`, `0x20` `WSAEHOSTUNREACH`).
* `FUN_0041CB80` (read helper): returns `-5` when `recv` returns 0 (graceful peer socket close/FIN) and `-4` on socket error; callers map `-5` to network error code `0x1c` → `MSG_ERROR_NETWORK_DISCONNECT` ("You are disconnected from the server."). No dedicated server-shutdown opcode was needed for graceful close; `MSG_HACK_PROGRAM_EXIT` / `MSG_TIME_SHUTDOWN_SERVER_*` keys exist in `MSG.DAT` but their trigger flow is not reversed.



### Credential Obfuscation (`FUN_005244C0`, 96-byte opcode 2000)

1. Pack `input[0x00:0x33]` = username (51 B, NUL-padded), `input[0x33:0x48]` = password (21 B, NUL-padded), `input[0x48:0x4C]` = LE dword challenge from opcode `1002` (`0x3EA`), `input[0x4C:0x50]` = two random words.
2. XOR `input[0:0x50]` with repeating 4-byte challenge (`FUN_00524450`) and nibble-swap each byte (`FUN_005243E0`).
3. Append 16-byte hash of `input[0:0x50]` (keyed with challenge) at `out[0x50:0x60]`.
4. Scramble via 96-dword permutation table `DAT_005C87E8` (`FUN_005242C0`): `sent[T[i]] = out[i]`. *Opcode `2009` / `0x7D9` is 134 B on the wire but uses the same 96-byte credential block: account name at `+0x00`, password region zeroed (patched client writes the 16-byte session token at `+0x33..+0x42`), challenge at `+0x48`. See §1g.*

### Key `app` (`DAT_005D7B40`) & Connection Offsets

| Offset / Addr | Meaning |
| --- | --- |
| `app+0x53A0` | Shared connection-manager object (vtable `0x5A5044`, tick slot 3 @ `0x5A5050` → `FUN_0046B600`) |
| `app+0x53A4` / `0x53A8` | Shared socket / active recv flag |
| `app+0x6FF4` | Account name string (set on login success by `FUN_00447D10`) |
| `app+0x7038` | Current room index |
| `app+0x7040` | Room / session block (451 B on login/3005; 71 B in 1014) |
| `app+0x7042` | Guild name (**ANSI**, NUL-terminated) |
| `app+0x7053` | Character name (**ANSI**, NUL-terminated; used for `SAVE\<name>.INI` via `FUN_0040E370` and 2005 join) |
| `app+0x7070` / `0x7074` | Room block `+0x30`/`+0x34`: 1-based rank index / War Point dword (scoreboard title via `app+0x7BE0` table; War Point bar percent via `FUN_00524610`) |
| `app+0x7078` / `0x707A` | Room block `+0x38`/`+0x3A`: win / loss words |
| `app+0x707C` / `0x707E` | Room block `+0x3C`/`+0x3E`: two more words (2nd scoreboard format) |
| `app+0x74D7` | Waiting-room block (973 B) from opcode `1007`: `+0x00..+0x3C` room header, `+0x3D` slot state, `+0x79 + k*0x47` player records |
| `app+0x7514` | Slot state (12 × 5 B) from opcode `1008` / `1007` block `+0x3D`: `+0` occupancy (`0` open / `1` closed / `2` occupied), `+1` team (`0` = A, `1` = B), `+2` is_ready, `+3` is_changing_team, `+4` reserved |
| `app+0x7550` | Record-array base (12 × `0x47`, from `1007` block `+0x79`): record `+0x00` host-flag u16 (`0` = host → Host badge on the row), `+0x02` guild name char[16] + NUL |
| `app+0x7563` | Nickname-column base = record `+0x13`; row renderers read the row's nickname here and its guild at `app+0x7552` (= record `+0x02`) |
| `app+0x7A48` | Color-by-rank table (`app+0x7A48 + rec+0x1D * 4`) |
| `app+0x7BEC` / `app+0x7C0C` | Color-by-tier / tier-name table (tier = `rec+0x2B / 0x1E`, clamped to 6) |
| `app+0x871C` | Set to 1 on opcode `1018` when payload word == own id |
| `app+0x7086` | Tutorial-skip / room flag byte (3005 block `+0x46`; nonzero suppresses tutorial prompt at `0x442985`) |
| `app+0x7087` / `0x708B` | 64-bit CRA balance: low dword (`+0x47`) / high dword (`+0x4b`) in the 3005 block; `3028` payload `+0x18` also writes low + sign-extends high, and `FUN_004236f0` adds to the pair with carry |
| `app+0x708F` | Cash u32 (3005 block `+0x4f`; also written by card-inventory opcodes in `FUN_0040D490`) |
| `app+0x7093` | u16 card-inventory page count (1..5; 9 cards/page, 3005 block `+0x53`) |
| `app+0x7095` | Room/guild token dword from 3005 block `+0x55` / 3028 payload `+2`; echoed by client room requests (`2025`/`2035`/`2036`/`2046`) |
| `app+0x7099` / `0x709A` | UI refresh flag (`0x7099`) / guild membership status (`0x709A`: `0`=no guild, `2`=in guild; MyInfo renders the guild name only when `2`) |
| `app+0x709B` | 360-byte card inventory = 5 pages × 9 slots × 8 B (3005 block `+0x5b`; also overwritten by `1014` reward-card data when `card_count > 1`) |
| `app+0x7218` | Name buffer (updated by `1060` / `3038`) |
| `app+0x74A4` / `0x74C7` | 51-byte copy target from opcode `1003` (`0x46B9A4`); `app+0x74C7` (`+0x23`) receives game IP |
| `app+0x7F28` | 36 × 22-byte room-row buffer populated by opcode `3025` (`FUN_0040BF90` marks kind=1 for names matching the static wide-string table at `app+0x8240`); rendered by `FUN_00404EE0` (name + players u32 `+0x12`, magenta/gray by kind `+0x11`) only when lobby view page (`lobby+0x930`)+0x1C4 == 2 |
| `app+0x8740` | Login server IP string from `DUEL.INI` `[INFO] LOGIN_SERVER` (e.g. `"127.0.0.1"`; IPv4 literal only — `inet_addr`) |
| `app+0x956C` | `TUTORIAL_CANCEL` flag loaded from `SAVE\<name>.INI` (`FUN_0040E370` / `FUN_0040E490`) |

### Connection Manager (`FUN_0046B600`) & Dispatcher (`FUN_0046B7C0`)

* **Login (`:LOGIN_PORT`, default 10000):** Connects to `app+0x8740:LOGIN_PORT` (`FUN_00448700`, `FUN_00449130`; port comes from the §1h stub). Flow: Server `1002` (`0x3EA`, 4-byte challenge) → Client `2000` (`0x7D0`, 96 B creds) → Server `3000` (`0xBB8`, `payload[0]==1` = success, fade via `FUN_004A9250`).
* **Opcode `1003` (`0x3EB`, 51 B):** Copies 51 B (`12` dwords + word + byte) to `app+0x74A4` (placing IP at `app+0x74C7` / offset `0x23` in payload) and transitions manager to **state 4**. *(The earlier `0x00437670` and `0x0046B6B9` IP-redirect patches were reverted once `1003` offset `0x23` was found to populate `app+0x74C7` natively.)* **Structure re-verified:** only the IP string at `+0x23` is consumed -- state 4 dials `app+0x74C7` on `WORLD_PORT` (default `10001`, §1h) and nothing else in the 51-byte window is read, so bytes `+0x00..+0x22` / `+0x24..+0x32` are stored but unused and may stay zero (no recoverable field semantics beyond the IP). The opcode is registered with a `510`-byte (`0x1FE`) buffer, but the handler copies only the first 51 bytes, so the client never reads past them.
* **State 4 (`0x46B690`):** Closes existing socket if `app+0x53A4 != 0`, clears `app+0x53A8`, connects to the world server on `WORLD_PORT` (default `10001`; stub at `0x46B6BE`) using `app+0x74C7` (reverted from `app+0x8740`). Success → **state 5**; failure → **state 1**.
* **State 5 / `FUN_0046B7C0`:**
* `1002` (`0x3EA`) → Client replies `2009` (`0x7D9`, 134 B).
* `3009` (`0xBC1`) with `payload[0] == 1` → calls `FUN_004A9250` and enters **state 6** (lobby / nickname screen). `payload[0] != 1` disconnects.
* `3025` (`0xBD1`) and other high opcodes → dispatched to `FUN_00436250` (does **not** advance state by itself).



### Cursor & Reserved Opcodes (1009-1013)

Opcode table registered by `FUN_005246E0` (each `FUN_00525AC0(opcode, flag, size)`); dispatch is `FUN_004693E0`. Verified sizes/purposes:

* **Opcode `1009` (`0x3F1`, 4 B) -- cursor refresh, server -> client. VERIFIED.** Handler `FUN_004693E0` case `0x3F1` **ignores the payload**: it re-evaluates the global cursor stack at `DAT_005D7B70 + 0x160` (begin) .. `+0x164` (end). Non-empty -> clears `+0x16C`, `SetCursor(stack[0])`, `ShowCursor(TRUE)`; empty -> `SetCursor(NULL)`, `ShowCursor(FALSE)`. The 4 payload bytes are registered for buffer sizing only and never read; `payload::cursor_refresh()` sends 4 zero bytes to match the registered size.
* **Opcode `1010` (`0x3F2`, 91 B) -- registered but NO dispatch case.** Falls through `FUN_004693E0`'s specific cases into the generic dispatcher and is dropped; harmless no-op probe. Constant `OP_RESERVED_1010` exists for probing.
* **Opcode `1011` (`0x3F3`, 2 B) = `OP_GAME_ENTER_ACK` (client -> server).** The loading tick `FUN_0044b340` sends `[u16 word LE]` (observed `00 00`) from `0x44b645` only after its full loading success chain completes (map load, hero spawn, etc.), then sets the loading screen state to 4. The server answers `1011` with `1019`+`1008` presence and the game-entry pair `1023` (word = local slot -> sets `app2+0x804`) + `1012` (word 0 -> loading screen state 3); the actual match-start handshake then runs over `1015` gameplay command batches on the gameplay screen -- details in the gameplay-screen bullet below.
* **Opcode `1012` (`0x3F4`, 2 B) = `OP_LOADING_COMPLETE` (server -> client).** Handled by the loading pump `FUN_0044af40` case `0x3F4`: when the word == 0 it sets the loading-screen state (`screen+8`) to 3. **USER-CONFIRMED: this is the packet that moves the client off the loading screen.** (Distinct from `1020`/`OP_LOAD_GAME`, hero-select -> loading/game.)
* **Opcode `1013` (`0x3F5`, 30 B) -- client -> server result submission.** Sent by `FUN_00456920` once the result screen has sorted the score objects; the mock RECEIVES it (no server->client builder). Payload: `+0x00` dword session value (`param_1+0x1AC0`), `+0x04` dword slot-occupancy-derived counter, the local player's sorted score-record fields (`+0x08..+0x1B` from record `+0x54..+0x6C`), and a `FUN_00560E9C` tick/random word at `+0x1C..+0x1D`.

---

## 3. Lobby, Channel Join, Game Entry & Result Screen

### Nickname & Channel Screens (`FUN_004375F0`–`FUN_0043AC50`)

* **State 6 (Nickname / Lobby UI, `FUN_00439230`, vtable `PTR_LAB_005A3810`, `FUN_00439FE0`):**
* Client `2002` (`0x7D2`, `FUN_0043A870`) requests character list → Server `3002` (`0xBBA`, `FUN_0043A2E0`): `payload[0]==1`, 20 reserved bytes (`[1:0x15]`), then a FIXED 3 rows of stride `0x47` (71 B) starting at `payload+0x15`. Per record: name at `+0x00` (ANSI, ≤ 28 chars; empty name skips the row's UI update), **1-based** class dword at `+0x1D` (title lookup `app+0x7BE0 - 0x1C + v*0x1C`, color `app+0x7A48 + v*4`; `0` crashes on `table[-1]`), rank_point dword at `+0x21` (3rd arg of the title `sprintf`), win word `+0x25`, loss word `+0x27`, reserved `+0x2D..+0x35`, guild name at `+0x36` (NUL-terminated ANSI ≤ 16 chars; `+0x46` terminator). After the loop, from record 0 only: dishonor_time word at `+0x29` (`sprintf "%d"`), dishonor_point word at `+0x2B` (`sprintf "%d"`; `v/0x1E` clamped to 6 → name table `app+0x7C0C`, color `app+0x7BEC + tier*4`). Field semantics verified in-client.
* Client `2003` (`0x7D3`) creates character → Server `3003` (`0xBBB`) / `3004` (`0xBBC`).


* **Channel list (`1004` / `0x3EC`, `FUN_00437B80` / `FUN_00438000`):** 570 bytes (`10` rows × `0x39` / 57 B) copied to `this+0x908`, setting `this+0xB44 = 1`. Each row: NUL-terminated channel name at `+0x00` (33 B, ≤ 32 chars; empty row disables it), NUL-terminated game-server IP string at **`+0x21`** (18 B through `+0x32`, ≤ 17 chars; valid IPv4 so `inet_addr` succeeds on Join), `u16` current load at **`+0x33`**, `u16` capacity at **`+0x35`** (LE; `+0x37..+0x38` padding). `FUN_00438000` reads both u16s, computes load/capacity, and updates the per-row fullness/status gauge (stored per row at UI `+0x18C+4k`). Because the nickname screen drops `1004`, the mock pushes `1004` periodically (~1.5 s) after `3009` until the game socket closes. Server advertises per-row IPs via `--channel-ips` (default single `127.0.0.1`), loads via `--channel-loads` (default `0`), and capacities via `--channel-capacities` (default `100`). Each channel row is a game-server endpoint on the client's `GAME_PORT` (default 10003; §1h); add rows only when running additional game servers.
* **Channel Join → `GAME_PORT` (default 10003):** Selecting a channel with `this+0xB44` set and row selected (`ui+0x1B4`) closes the world socket (`FUN_0041C9D0`) and connects to the channel record's IP (`+0x21`) on `GAME_PORT` (stub at `0x43797B`, §1h; `FUN_0041C950`).

### 3005 Player Info Block Layout (`app+0x7040`, 451 B)

`3005` payload = `[0x01][0x00]` + 451 B copied verbatim to `app+0x7040` (handler branch in `FUN_00444C00`). Offsets below are block-relative (`app+0x7040 + off`):

| Offset | Size | Field |
| --- | --- | --- |
| `+0x00` | 2 | reserved (zero) |
| `+0x02` | 17 | ANSI guild name, 16 chars + NUL (`+0x12`), → `app+0x7042` |
| `+0x13` | 29 | ANSI character name, 28 chars + NUL (`+0x2f`), → `app+0x7053` |
| `+0x30` | 4 | class/title index dword (1-based; 0 crashes title lookup) |
| `+0x34` | 4 | rank / War Point dword (MyInfo `ID_STATIC_EXP` shows this) |
| `+0x38` / `+0x3a` | 2+2 | win / loss words |
| `+0x3c` / `+0x3e` | 2+2 | dishonor_time / dishonor_point words |
| `+0x40` | 6 | reserved (zero) |
| `+0x46` | 1 | tutorial-skip flag (`app+0x7086`; nonzero suppresses tutorial prompt) |
| `+0x47` | 8 | **CRA** u64 LE (low dword `app+0x7087`, high `app+0x708b`) |
| `+0x4f` | 4 | **Cash** u32 LE (`app+0x708f`) |
| `+0x53` | 2 | **card page count** u16 LE (`app+0x7093`, 1..5; 9 slots/page) |
| `+0x55` | 4 | room/guild token (`app+0x7095`; echoed in client room requests) |
| `+0x59` | 1 | UI refresh flag (`app+0x7099`, zero in lobby) |
| `+0x5a` | 1 | **guild membership status** (`app+0x709a`: 0=no guild, 2=in guild; must be 2 for MyInfo `ID_STATIC_MYINFO_GUILD` to show `app+0x7042` instead of `-`, and for guild chat) |
| `+0x5b` | 360 | **hero-card inventory**: 5 pages × 9 slots × 8-byte entries (`app+0x709b`) |

No guild-application-status field was found in the 451 B block; the only guild-related fields read by the client are the guild name (`+0x02`) and the room/guild token (`+0x55`). Unreferenced gaps stay zero.

**Card entry (8 B, `slot = page*9 + index`):**

| Entry offset | Size | Meaning |
| --- | --- | --- |
| `+0` | 4 | card id u32 LE = `hero_id * 100 + level`; hero id = `id / 100`, card level = `id % 100` |
| `+4` | 1 | active/using flag: `1` required for the hero to count as owned/usable |
| `+5` | 1 | duration type: `0`=days, `1`=times, `2`=games, `3`=indestructible |
| `+6` | 2 | remaining value (u16 LE); must be nonzero |
| `+7` | 1 | unused/zero |

Ownership rule in `FUN_0044d520` (MyInfo) and `FUN_0043cf00` (hero select): for each card whose `id / 100` matches a hero-info map key, the owned count increments; the hero is marked owned/card-active (`entry+0x48 = 1`, level `[+0x50] = id % 100`) when `entry+4 == 1`, `entry+6 != 0`, and `(id == 0 || entry+6 < 100 || entry+5 == 3)`. The UI displays this card level as `+N` on the hero button; it is the character-card upgrade/combination tier (1..12+, combined with jewels via the card-combination system), not a stack count of cards. The client's hero combat data is fixed from DATA_PACK and the `2016` hero-select request sends only the hero hash, so the client itself does not apply a hero base-stat multiplier from `+N`. Hero ids come from `DATA_PACK.DRP`'s hero-info map (records `10000130`..`10003230`, step `0x64`): Seira = `10001030`, Arca & Urmi = `10000730`; lookup helper `FUN_0040E2F0(card_id)` divides by 100 to find the map record. Non-card availability: if no card matched and the hero resource has bit `0x80000000` set, the client still marks it owned and increments the normal count (`+0x93c`); hidden/legendary resources (`flag & 0x08000000`) increment `+0x938`.

**All 32 hero-info entries are exposed after the §1c `DATA_PACK.DRP` patch.** MyInfo/hero-select iterate the category-0 unit-resource map `DAT_005D7B7C+0xB0` (keyed by hash of resource `+0x8`, i.e. the unprefixed localized name) and require `flags & 0x10`, `(flags & 0x40000000) == 0`, and `FUN_0040DDb0` display-name dedupe. The original 20 visible records are the 10 Light (`flags & 0x10000000`) + 10 Darkness heroes: Stinger, Dorothy, Ajax, Balohan, Arca & Urmi, Seira, Lien, Belerop, Peiah, Veron, Bloondy, Asiz, Isabelle, Zenna, Terabellum, Lorraine, Lobelia, Rostin, Junas, Ireine. The other 12 hero-info records (Blade, Janus, Aiant, Bhaint, Illaroam, Bacchus, Arina, Jiyan, Grain, Red Furies, Glam, Golsagh) were previously blocked by `0x40000000` on their primary unit records; clearing bit 30 and setting bit 31 (default-owned) in §1c exposes them without any card. Alternate duplicate/PVM records for the same heroes remain filtered by `FUN_0040DDb0` / missing flags. Of the original 20, only Seira and Arca & Urmi lacked bit `0x80000000`, which is why the §1c binary branch patch was originally needed for them.

**Server state (`payload::player_info`):** sends the stored character profile (CRA/Cash from the database; default CRA `30000`, Cash `0`), guild status `0` when `guild_name` is empty (otherwise `2`), card page count `0` and an all-zero 360-byte card inventory (hero cards removed now that §1c makes Seira/Arca & Urmi default-owned; `HERO_IDS` / `hero_card_entry` remain as reference test helpers). `payload::guild_update` also writes the CRA low dword at `+0x18` and is sent with `GUILD_STATUS_IN_GUILD` (2) when in guild so the subsequent `3028` does not clear the balance or hide the guild.

**Item / consumable cards:** the same `app+0x709B` 360-byte card inventory holds non-hero cards. The info map `DAT_005D7B7C+0xC4C` loaded from `DATA_PACK.DRP` has 133 records: 32 character cards (`10000130`..`10003230`) plus item/consumable/cash/jewel records (`2000xxxx` equipment, `2100xxxx` consumables/scrolls/potions, `301xxxx` random cards, `302xxxx` boosters/storage, `310xxxx` jewels). Record layout: `+0x00` id u32, `+0x08`/`+0x24`/`+0x40` strings (icon, name, description), `+0x5c` type (`0`=character, `1`=item, `2`=special/cash/jewel), `+0x60`/`+0x64`/`+0x68`/`+0x6c` metadata (`+0x68` default duration type: 0=Days, 1=Times, 2=Games, 3=Indestructible; `+0x6c` flags), `+0x70` localized name. The item record id's low two digits encode the duration/charge variant (e.g., Prymoha's Sword `20000107` = 7-day and `20000130` = 30-day; Greater Dispel Scroll `21000110` / `21000130`). Card entry uses the same 8-byte layout: `id = record_id * 100 + level/0`, `+4` active/using byte, `+5` duration type, `+6` u16 remaining (`<100` requirement or type `3`), `+7` reserved. Example 30-day Prymoha's Sword entry: `id = 20000130*100 = 2000013000`, `+4=1`, `+5=0`, `+6=30`. These were not populated in the current mock (inventory intentionally empty).

### Map Config (`PACK/STRING.DRP`), PVM Mode & Hidden Maps

`PACK/STRING.DRP` is a plain config/string pack containing the map groups read by `FUN_00406C50`:
* `LOAD_MAPCOUNT = 2` with `LOAD_MAP_1 = First_Blood(Original).DRR` (`LOAD_KEY_1 = 1`), `LOAD_MAP_2 = Bridgehead(Original).DRR` (`LOAD_KEY_2 = 2`); `LOAD_MAP_3 = InnerShrine.DRR` (key 3) and `LOAD_MAP_4 = Neo_Frontier.DRR` (key 4) are present but ignored because the count is 2.
* `PVM_MAPCOUNT = 3` with `PVM_MAP_1 = BATTLEOFSEA_DARKNESS.DRR` (key 5), `PVM_MAP_2 = BATTLEOFSEA_LIGHT.DRR` (key 6), `PVM_MAP_3 = CARAVAN.DRR` (key 7).
* `TUTORIAL_MAPCOUNT = 1` with `TUTORIAL_MAP_1 = Tutorial.DRR` (key 1000).
* **PVM map player caps / camps are server-advertised in the `1007` room header**, not derived by the client from the `.DRR` file: `+0x38` max-players byte (client check `FUN_0046AC90` at `0x46AD8B`, signed `movsx ebx, byte [app+0x750F]`; compares the count of occupied slots against it and displays `MSG_WAITROOM_MAP_LIMIT_ERROR` = "Exceed the maximum number of players in the map." when exceeded) and `+0x39` camp byte (read at `app+0x7510`, passed to `FUN_00467540` for team headers). Working map rules for the mock: key 5 Battle of SEA (Darkness) = 12 players / camp 0 (both teams `Empire of the Darkness 1/2`); key 6 Battle of SEA (Light) = 12 / camp 1 (both teams `Alliance of the Light 1/2`); key 7 Road to the Kingdom = 6 (six `Player 01..06` map spawn markers) / camp 1 (inferred Light; no explicit faction text in the map); keys 1/2 PVP = 12 / camp 2 (team A `Empire of the Darkness`, team B `Alliance of the Light`, no numeric suffix; format strings at `0x5A4D98`/`0x5A4DA8` include " 2"/" 1" and `0x5A4DB8` omits the number). Slots at index `>= max_players` are sent with occupancy `1` (closed). **Hero-select faction filter (critical):** `FUN_0043CF00` at `0x43CF7F..0x43CF90` computes `(resource.flags >> 28) & 1` (bit `0x10000000` = Light; 0 = Darkness) and requires it to equal the **local player's slot team byte** (`app + local_slot*5 + 0x7515`, i.e. `1007`/`1008` slot entry `+1`). Therefore PVM rooms must set the team byte of every occupied slot to the map faction (`camp` 0 = Darkness, 1 = Light) so every player's hero grid shows the right side; PVP keeps team A/B bytes.

The loader stores three map vectors at `app+0x78a8` (group 0 = LOAD, group 1 = PVM, group 2 = Tutorial; stride 0x10), and the room-page map dropdown/list uses the active game mode `DAT_005D7B90+0xD34` as the vector index (`0x4665C0`, `0x466B96`, `0x466C45`): mode `0` = Siege PVP (First Blood / Bridgehead), mode `1` = PVM (`BATTLEOFSEA_DARKNESS` / `BATTLEOFSEA_LIGHT` / `CARAVAN`), mode `2` = Tutorial. The mode is taken from the `1007` room-header byte at block `+0x34` (`app+0x750B`) in `FUN_004667C0` (`0x46687A`): `0` → mode 0, `1` → mode 1, other values leave mode unchanged.

Server parses the `2006` New Room mode byte at `[0x38]`, stores it in `RoomInfo.mode`, echoes it back at `1007` header `+0x34`, and selects a matching default map id: `mode 0` (Siege PVP) defaults to `0` = **Random Map** (client adds a synthetic Random Map entry at dropdown index 0 / `screen+0x970` with `+0x84 = 0`; `--map-id 1..4` can force First Blood/Bridgehead), `mode 1` (PVM) defaults to map 5 Battle of Sea Darkness, `mode 2` (Tutorial) to 1000. At `2010` game start a room whose header `map_id` is 0 resolves to a concrete map for `3010`: PVP randomly 1 or 2, PVM 5, tutorial 1000.

Therefore:
* The PVM maps are **loaded and supported by the client** (assets `BATTLEOFSEA_*_MAPINFO.DRP`/`BATTLEOFSEA_MAPTEX.DRP`, `CARAVAN_MAPINFO.DRP`/`CARAVAN_MAPTEX.DRP`, PVM UI text/rank title, mode-1 map vector). They are mode-gated, not missing: with the §1d mode-button patch the client can send `mode=1` and the mock echoes `1007` header `+0x34 = 1` and uses map ids 5/6/7 in `3010`/`3011`. Full PVM mission/gameplay behaviour remains untested.
* `InnerShrine` and `Neo_Frontier` have map-info/maptex packs present and config entries, but are excluded because `LOAD_MAPCOUNT = 2`. Raising it to `4` in `PACK/STRING.DRP` (same-length byte edit) should load them into mode 0; `FRONTIER_MAPINFO.DRP`/`FRONTIER_MAPTEX.DRP` exist but have no map entry in this config.
* `BLADE_DEFAULT.DRP` (and `BLADE_DETAIL.DRP`/`BLADE_ETC.DRP`/`BLADE_AVATAR.DRP`) are only model/animation/texture asset packs; playability comes from the category-0 unit record in `DATA_PACK.DRP`. Blade was previously excluded by flags bit 30 and is restored by the §1c `DATA_PACK.DRP` patch.

### Game Socket (`:GAME_PORT`, default 10003), Waiting Room & Result Screen (`FUN_00444C00`, `FUN_004505F0`, `FUN_00450B90`)

* **Game handshake:** Server sends `1002` → Client sends `2009` (134 B) → Server sends `3025` (794 B) and `3009` (`01 00 00 00`).
* **Game dispatcher (`FUN_00450B90`) waiting-room opcodes** (opcode at `ctx+0xFC`, payload at `ctx+0x100`; no flag byte — the payload is the raw block):
* `1006` (`0x3EE`): **waiting-room list** (lobby "Waiting Room" panel, No. / Mode / Room Name / Players / Status) -- **user-confirmed to populate the visible list**; the answer to `1005`. Raw 510 B block (no flag byte): pump `FUN_00444C00` case `0x3EE` copies 127 dwords + 1 word from `+0x100` to `ctx+0x980` (no view-page gating), then `FUN_00445E00` renders 10 rows × 51 B (stride `0x33`) into row slots `(lobby+0x900)+[0x194+i*4]`. Row layout (verified in `FUN_00445E00` asm `0x445FEA..0x4464CA`): `+0x00` room number/index u16 (global zero-based slot `page*10+row`, rendered `%03d` of value+1; filled even on empty rows so numbering continues across the client's 99 pages, packet page 0..98); `+0x02` status u16 (0 = empty slot, 1 = waiting, 2 = playing, with the `0x02000000` style bit; only status ≥ 1 renders name/players; on the W.R. tab status-0 rows are blanked when filter `ctx+0x974` == 1); `+0x04` room name ANSI ≤ 30 + NUL (region ends `+0x23`); `+0x23`/`+0x25` players current/max u16 (`(%d/%d)`); `+0x27`/`+0x2B` rank-lock min/max u32 (rendered `Rk.%d ~ Rk.%d` unless exactly 1..=100, which hides it); `+0x2F` byte == 1 shows the lock widget (slot `+0xcc`); `+0x30` mode index u8 → dword table `ctx+0x960` (Mode column); `+0x32` byte == 1 shows the random team badge (slot `+0x144`). All-zero rows render as placeholder name + `001`. **Mode column crash hazard:** `ctx+0x960` is only a 2-entry resource table (mode 0/1; mode 0/1 map to valid texture pointers at `ctx+0x960/0x964`). Active rows copy `ctx+0x960 + mode*4` into the mode widget `+0x4`; a row with mode ≥ 2 reads adjacent fields (e.g. mode 3 reads the page counter at `ctx+0x96c`, often `1`), storing a non-pointer in the widget and crashing on draw at `FUN_00477050+0x5e2` (`0x477632`). Keep 1006 row mode bytes to 0/1.
* `1007` (`0x3EF`): 973 B block → `app+0x74D7` verbatim (no flag byte); confirmed answer to `2006` new-room create. Block layout:
  * `+0x00..+0x3C` (61 B) room header, ends at `app+0x7513` right before the slot-state array: `+0x00` room_number u32 LE (**zero-based**: the room renderer `0x469925` reads the low word, increments it, and formats `%03d`, so server index 0 renders as `001`), `+0x04` room_name char[30] + NUL `+0x22`, `+0x23` room_password char[12] + NUL `+0x2F`, `+0x30`/`+0x32` rank_lock_from/to u16 LE (min/max rank allowed to join), `+0x34` room game mode byte (`0`=Siege PVP, `1`=PVM; copied to `app+0x750b` and used to pick the map-list group), `+0x35` u16 LE map_id (**user-verified offset**; occupies `+0x35..+0x36`; the room map, e.g. Bridgehead = 2; echoed as the u16 map_id in the `3010`/`3011` acks), `+0x37` is_random_team (0 off / 1 on), `+0x38` max_players signed byte (client `FUN_0046AC90` limit check at `app+0x750F`), `+0x39` camp byte (read at `app+0x7510` -> `FUN_00467540` team labels: 0 = PVM Darkness both teams, 1 = PVM Light both teams, 2 = PVP Darkness vs Light), `+0x3A` time_limit_index u16 LE, `+0x3C` host slot index u8 (0-based slot of the host; waiting-room renderer `FUN_00469AE0` compares each slot index against this byte to show `MSG_WAITROOM_SLOT_STATUS_HOST`).
  * `+0x3D..+0x78` (60 B) slot state — same block opcode `1008` carries (see below).
  * `+0x79` 12 × 0x47 B player records (record-array base `app+0x7550`), each record: `+0x00` host-flag u16 LE (`0` = host → Host badge on the row, non-zero = normal Ready row), `+0x02` guild_name char[16] + NUL `+0x12`, `+0x13` nickname char[28] + NUL (nickname column `app+0x7563`), `+0x30` class/title index dword — title/color/result-score source, `+0x34` rank_point dword, `+0x38`/`+0x3A` win/loss words, `+0x3C`/`+0x3E` dishonor_time/dishonor_point words, `+0x40..+0x47` reserved. The row renderer reads row k's guild from `app+0x7552 + k*0x47` and its nickname from `app+0x7563 + k*0x47`, so each row's guild lines up with its own nickname. The local player is record 0; the 12 records fill the 973 B block exactly (`0x79 + 12*0x47 = 0x3CD`).
* `1008` (`0x3F0`): 60 B → `app+0x7514` = the `1007` block's `+0x3D` slot-state array: 12 × 5 B entries (`B = slot*5`): `B+0` occupancy (`0` open / `1` closed / `2` occupied), `B+1` team (`0` = A, `1` = B), `B+2` is_ready (`0`/`1`), `B+3` is_changing_team (`0`/`1`), `B+4` reserved.
* `1014` (`0x3F6`): `payload+0x100` word result code. `0`: 71 B room block `+0x102` → `app+0x7040`, dwords `+0x149`/`+0x14D` → `app+0x7087`/`app+0x708B`, 192 B `+0x151` → `obj+0x964`, `obj+0x958 = 1`; then card_count `obj+0x211` (`1` → phase 4, `>1` → 360 B card data → `app+0x709B`). `0x22`: same 71 B copy, `obj+0x958 = 0`. Any other code → INVEN_FULL (`0xF1`). Finally `FUN_004510F0(obj, app+0x74D7, obj+0x958)`.
* `1018` (`0x3FA`): payload word == own id → `app+0x871C = 1`.
* `3017` (`0xBC9`): `payload+0x100 == 1` → `app+0x7511` ← word `payload+0x102`.
* `1070` (`0x42E`): `payload[0]==0` → team dwords `app+0x704B + (x*9+y)*8` (x<4, y<6), `obj+0x960 = 3`, `FUN_004510F0(obj, 0, 1)`; `payload[0]==0x19` → `obj+0x960 = 4`.
* **Result-screen render (`FUN_004510F0`):** 12 slots; slot k occupied when `app+0x7514 + k*5 == 2`, team from the next byte (`0` → team A else B); team score totals accumulate the dword at `1007` record `+0x1D` (`block+0xA9 + k*0x47`). Score objects `app+0x6634 + k*0xB8` (field `+0x68` clamped to 6000) are sorted by `FUN_004C1120`; rows render name `app+0x7563 + k*0x47` (compared against `app+0x7053` for highlight) and color `app+0x7A48 + rec+0x1D*4`; per-player score string from `obj+0x964 + k*0x10` (`+0x968` bonus, `+0x96C` penalty); own-name match decides win/lose tint (`DAT_005D7B90+0xD34`: `0`/`1`/`2` branches). Sets `app+0x703C = 1` and `obj+8 = 2` (result screen active).
* **Waiting room (`FUN_00444C00` pump):** recv-packet layout in the pump context: opcode at `ctx+0xFC`, `payload[0]` (success flag) at `ctx+0x100`, `payload[1]` at `ctx+0x101`, payload tail at `ctx+0x102`. `2005` (`70` B) is the **lobby join**: client sends it on lobby entry (and sends `1005` room-list request right after), plus `2039` (`00 00`, `0x7F7`) every ~10 s as a chat user-list refresh. Mock answers `2005` with `3005` player info (`01 00` + 451 B block with ANSI guild name at `+2`, ANSI char name at `+0x13`, rank dword at `+0x30`) and `3039` chat user list; `2039` refreshes are also answered with `3039`. Never `3036`/`3037` on lobby join.
* **`3005` (`0xBBD`) pump branch:** requires `payload[0] == 1`; copies 451 B from `+0x102` → `app+0x7040`; then `FUN_004465b0` must succeed (it sends a 4 B packet, opcode = word at `ctx+0x974`); sets `ctx+0xB80 = 1`; client then sends `2042` (`0x7FA`), `2046` (`0x7FE`), `2025` (`0x7E9`) — plus `2035` (`0x7F3`) when guild status `app+0x709a == 2` (in guild). `payload[1]` in `0x3A..0x40`/`0x42`/`0x43` → `app+0x957C = 1`, `app+0x9580 = payload[1]`.
* **`3028` (`0xBD4`) pump branch -- guild info/update:** requires `payload[0] == 1`; dword `+0x118` → `app+0x7087` (sign bit → `app+0x708B`), dword `+0x102` → `app+0x7095`, byte `+0x106` = guild status → `app+0x709a` (0 = no guild, 2 = in guild; MyInfo shows the guild name only when 2), NUL guild name `+0x107` → `app+0x7042`; sets `app+0x7099 = 1`; client then sends `2025` + `2035`. `payload[1]` == `-2`/`-3` → error dialog.
* **New Room (`2006`, `0x7D6`):** dialog Accept builds a 58 B packet at `0x44680F` (name/password validation at `0x446600`): `[0x00]` room name ANSI ≤ 30 (edit `[lobby+0x160]+0xF0`), `[0x1F]` password ANSI ≤ 12 (`[lobby+0x164]+0xF0`), `[0x2C]`/`[0x2E]` rank-range words (`lobby+0x174`/`+0x178`), `[0x30]` constant `0x3F809082`, `[0x34]` nonce (`FUN_0040CD00(app)`), `[0x38]` mode byte (`lobby+0x180`; 0 = Siege PVP), `[0x39]` random-team bit (bit 25 of `[[lobby+0x170]+0xC]`). The client idles (hourglass) until answered; the expected reply is `3006` (room creation response, **user-confirmed**), which the mock sends as `[result=1][reason=0][room_index u16 LE]` where `room_index` is the first free waiting-room store slot, then `1007` (973 B roster; header mirrors the dialog's name/password/rank-range/random-team fields) + `1008` (slot-state refresh). No `3028`/`3036`/`3037`/`3039` in the `2006` reply. The dialog proc is `FUN_004406B0` (modeless; registered in the proc table at `0x5A3C54`; data ptr `this+0x154`, name edit `this+0x160`, password `this+0x164`, mode `this+0x180`); sends go through `FUN_0041CB20` (1 = ok); dialog destroy is `FUN_00435EC0` and is wired only to validation-error paths, never to a pump success path -- teardown on success rides with the page switch (`FUN_00404FD0`).
* **List opcodes (pump cases):** `1005` (`0x3ED`, client→server): room-list request `[u16 filter][u16 page]` (filter 0 = All tab, 1 = W.R tab; page 0-based pagination, sender `FUN_004465B0`, filter stored at `lobby+0x974`), sent on tab clicks and by the Prev/Next buttons. On the W.R. tab (filter 1) the mock sends only rooms whose status is waiting (1), with `players > 0` and `players < players_max` (excluding empty, full, and playing rows), packed from row 0 with no gaps; each packed row keeps its real store index in `+0x00` (join selection reads that word), and unused/trailing rows are all-zero empty slots (status 0, index 0), so an out-of-range page is a clean 510 B list of 10 empty slots. Confirmed answer is `1006` (user-confirmed; layout above) -- the mock answers `1005` with `1006`, **not** `3042`; waiting rooms live in the game server's in-memory table of 990 slots (99 pages × 10), empty at startup; `2006` room create inserts at the first free slot (returned as `3006` `room_index` and used as `room_info.number`), and `2008` leave frees that slot. `3042` (`0xBE2`): friend-list update -- `+2` = 16 × 22-byte rows (`FUN_0040BE30` copies them to `app+0x7250`, non-empty count → `app+0x739c`; row: name `0x00..0x10`, `is_online` byte `0x11` (render color selector in `FUN_004050D0`), u32 `0x12` best-guess players); re-rendered by `FUN_00404F30` only when page == 0. That 3042/3025 widget set (`(lobby+0x930)+0x1B4`) is a different widget group from the 1006 list (`(lobby+0x900)+[0x194+i*4]`); 3042 does not feed the visible lobby list. `3043`/`3044` (`0xBE3`/`0xBE4`): same store + message popup (`FUN_0040C440`), rows read at `+0x113`/`+0x102`. `3046` (`0xBE6`): user-list update -- 16 × 17-byte rows → `FUN_0040BE80` → `app+0x73A0` (count `app+0x74A0`), re-rendered by `FUN_00404F70` when page == 1; `3047`/`3048` add a message. `3025` (`0xBD1`): waiting-room list -- `[0x01][0x00]` + 36 × 22-byte rows → `app+0x7F28`, rendered by `FUN_00404EE0` when view page == 2 (the only list message whose renderer fills the Players column, row `+0x12`); `3027` (`0xBD3`) re-reads the room header and, when its name-flag byte == 0, clears the 36-row store and re-renders. All list widgets live on the lobby page object: left room list `(lobby+0x930)+0x1B4` (3042/3025 renderers), waiting-room list `(lobby+0x900)+[0x194+i*4]` (1006, `FUN_00445E00`), in-room team lists `(session+0x940)+0x13C` (3036) and `(session+0x958)+0x140` (3037). `MSG_LOBBY_ROOM_SLOT_EMPTY` ("(Empty)", id 0x3E) is registered from MSG.DAT but **never fetched at runtime** (only 0x45 "Total %d" is, for 3043/3044 status); every row renderer skips empty names, so empty slots render as blank bands and 3037 with 10 empty rows pops a status-bar message instead. `3036` (`0xBDC`): **in-room** member list, `payload+2` = 10 × 0x11 NUL names; non-empty rows go to the member-list widget and, when `app+0x7099 == 1`, also set `ctx+0xB94 = 1` (member-list ready; cleared again by room-page state-machine transitions). `3037` (`0xBDD`): in-room user list, same 10 × 0x11 shape via `FUN_00403900`; pops an error message when every row is empty. `3039` (`0xBDF`): **chat user list** (reply to `2039` refresh and sent with the `2005` lobby-join reply) -- word at `+2` (sprintf number), `+4` = 30 × 0x11 names into the chat window (own-name rows tinted). `3034` (`0xBDA`) / `3038` (`0xBDE`): leave-room notices (`app+0x7099 = 0`, `FUN_00446D00`). `3006` (`0xBBE`) = room creation response (ack of `2006`, user-confirmed); `3007` (`0xBBF`) = room join response (ack of `2007`). Same ack shape for both: payload `[0]` result u8 (1 = success), `[1]` reason u8, `[2..3]` room_index u16 LE. Success: `app+0x7038` = room_index, call `FUN_00444B40` (session state `+8` = 4). Failure: `FUN_0041cf80(reason, 0)` (lobby error message, next bullet). The pump treats 3006/3007 identically. Server: `2007` room join (first u16 = room index; payload layout beyond that not fully reversed) is answered with `3007` + `3028` (guild update) + `1007` + `1008`, mirroring the confirmed `2006` flow; the joining player is not host (1007 record-0 host flag = 1).
* **Room interaction opcodes (mock implemented):** `1017` (`0x3F9`) general lobby chat = `[char name;17][char message;31]` (46 B) echoed verbatim to every connected client so `FUN_00444c00` case `0x3F9` renders `name : message`. `2012` (`0x7DC`) change team = `u16` target team (0=A,1=B; client derives opposite of local slot team) -> `3012` (`0xBC4`) `[result][reason]`; failure reason 14 = `MSG_WAITROOM_TEAM_FULL` ("Unable to move, team is full."); on success the mock moves the local player's roster record/slot from the current slot to a free vacated slot on the target team (old slot becomes open empty, new slot carries team byte), then sends refreshed `1007`/`1008`. `1009` (`0x3F1`) ready/unready request (4-byte nonce payload; same opcode number as server->client cursor refresh; host not affected): server toggles the local slot's `is_ready` byte and resends `1007`/`1008`. `2015` (`0x7DF`) close-slot = `[u16 slot][u16 action][u16 reserved]` (action 1 = close -> occupancy 1, remove roster record; 0 = open -> occupancy 0 empty slot) -> `3015` (`0xBC7`) `[result][reason]` + refreshed `1007`/`1008`. `2018` (`0x7E2`) quick join = 16 B (`+0` class/limit word, `+2`/`+4` rank range, `+6` constant `0x3F809082`, `+10` nonce, `+14` mode byte, `+15` random-team) -> `3018` (`0xBCA`) `[result][reason][room_index u16]`; mock picks a random waiting non-full non-password room matching mode and sends `3018` + `3028` + `1007`/`1008` (failure reason 17 = `MSG_LOBBY_NOT_ENTER_ROOM`). `2040` (`0x7F8`) modify room = legacy 48 B name/password/rank prefix, patched 58 B adds mode at `+0x38`/random at `+0x39` -> `3040` (`0xBE0`) `[result][reason]` + refreshed `1007`/`1008`; server updates name/password/rank/mode/random, map/rules and waiting-room store row. When the mode changes, the server also sends `3011` (`map_ack`) with the new mode's map (`mode 1` → map id 5) before `1007` so the client's pending map-refresh flag redraws the room map widget. Room membership is tracked per client in `ServerState`; an abrupt disconnect or `2008`/`2001` leave removes that client from its room, hands host to the next member if any remain, and deletes the room from the waiting-room table when no real members remain.`
* **Game start (`2010`, `0x7DA`):** sent by room-page sender `FUN_00467910` (gated on `FUN_0046ac90(...) != 0` and `mode != -1`; 4 B payload, e.g. `ab ee 1e 73`). `FUN_0046ac90` validates the 12 slot-state entries at `app+0x7514` before the send (`0x468273..0x4682a3`): it scans occupied slots (`occupancy == 2`), in PVP mode (`[ctx+0x93c] == 0`) requires the team bytes (`entry+1`, team A = 0 / team B = 1) to be **balanced** (equal counts; otherwise it displays "The number of players in each base is not the same." and returns 0, blocking the `2010` send); in PVM mode (`mode == 1`) the balance check is skipped and only the player-count limit runs: at `0x46AD8B` it reads `movsx ebx, byte [app+0x750F]` (= `1007` header `+0x38` max players) and rejects `total occupied > max` with `MSG_WAITROOM_MAP_LIMIT_ERROR` ("Exceed the maximum number of players in the map."). Occupancy byte `1` marks a closed slot and is not counted. **USER-VERIFIED answer: `3010`** (`0xBC2`, registered size 4) -- on success the client proceeds to the **hero selection screen**; no `1003` redirect happens here (the game connection stays open for hero selection). Handler `FUN_0046ADE0` (dispatch `FUN_004693E0` case `0xBC2`): requires `payload[0] == 1` (else `FUN_0041cf80(payload[1])`); `payload[2..3]` u16 map_id → `app+0x750C` and `app+0x78A4`; map_id in the `3010` ack must be **nonzero** and resolve in the client map list (`FUN_004060d0`, table at `conn+0x954`) or the transition stalls, so a room stored as Random Map (`0`) is resolved to a concrete map id before replying; success stores the map name at `app+0x6FD8` and `FUN_0046B1B0(0)` shows hero selection. Server ack `[result=1][reason=0][map_id u16 LE]` (`payload::map_ack`; resolved map id, also written as the `1007` header u16 at `+0x35`; `--map-id` defaults to `0` = Random Map). **Random Team modifier:** when `1007` header `+0x37` (`room.is_random_team`) is 1 and mode is PVP, the mock shuffles at `2010` before the `3010` reply: the local player is moved to a random occupied slot (slot halves stay 0-5 = team 0 / 6-11 = team 1, so occupied counts stay balanced and the local team is random) and fake-player identities are permuted; refreshed `1007`+`1008` are sent before `3010` so the client derives its new local slot (roster nickname scan) and team for hero select.
* **Time limit select (`2017`, `0x7E1`):** room-setting dropdown change sends `[u16 time_limit_index LE]` (2 B; selected dropdown index). Server replies `3017` (`0xBC9`, registered size 4) `[result=1][reason=0][index u16 LE]` (same shape as `3011`), stores it in `1007` header `+0x3A`, and refreshes `1007`/`1008`. Handler `FUN_0040CE70` case `0xBC9` copies `payload+2` to `app+0x7511` (room header `+0x3A`) when `payload[0]==1`.
* **Map select (`2011`, `0x7DB`):** room-page map-dropdown selection. Send site `0x46865D` in `FUN_00467910` fires when the room-settings dialog's map field (`[dlg+0x344]`) changes; payload `[u16 map_id LE]` = the word at `map_array[idx]+0x84` (dropdown: Random Map / First Blood / Bridgehead; Bridgehead sent `02 00`). **USER-VERIFIED answer: `3011`** (`0xBC3`, registered size 4), same ack shape as `3010` (`[result=1][reason=0][map_id u16 LE]`). Handler `FUN_0040CE70` case `0xBC3`: `payload[0] == 1` → `app+0x750C` = `payload[2..3]`; when `app+0x872C == 0` also sets `*(ctx2+0x92C) = 1` -- a pending room-refresh flag. **The 3011 ack alone does not redraw the room map widget:** the server must immediately re-send `1007` (and `1008` for the slot state) with the new room-header `map_id` at block `+0x35` (which lands at the same `app+0x74D7+0x35 = app+0x750C`). The `1007` handler consumes `ctx+0x92C` and calls `FUN_0046A720` to refresh the map display, then clears the flag. Because the §1d reload patch makes every `1007` rebuild the map list, any non-map-related `1007` refresh (Change Team, Ready, time limit, etc.) must be preceded by a `3011` with the current map id; otherwise `screen+0x920 != 0` skips `FUN_0046A720` and the rebuilt dropdown resets to Random Map. The server tracks the current `map_id` server-side (initialised from `--map-id` default `0` = Random Map, updated by `2011`), preserves the other room-header fields captured from `2006`/`2007`, sends `3011` + refreshed `1007`/`1008`, and uses that same `map_id` in the subsequent `3010` game-start ack. `3035` is NOT the map response (guild-info update, below).
* **Lobby exit (`2001`/`3001`, `0x7D1`/`0xBB9`):** client `2001` (registered size `0x33` = 51 B; send site `0x44482C`, payload carries account/host data) asks to exit from the lobby. Server reply `3001` (registered size 2); waiting-room dispatcher `FUN_00444C00` case `0xBB9` ignores the body and jumps to `LAB_00445BB3` (`FUN_00444B40`, leave the room/lobby screen). Mock answers `[result u8 = 1][reason u8 = 0]`.
* **Leave room / in-game exit (`2008`/`3008`, `0x7D8`/`0xBC0`):** client `2008` (registered size 2; payload = u16 room index from `app+0x7038`) is sent at `0x456CD3` in the gameplay screen tick `FUN_00455130` and at `0x468C1A` in the room-page tick `FUN_00467910`. Server reply `3008` (registered size `0x49` = 73 B): `[result u8 = 1][reserved u8 = 0]` + 71-byte room/session block (same first 71 B copied to `app+0x7040` from `3005`/`1014`: guild at `+0x02`, char name at `+0x13`, class/rank/win/loss/dishonor at `+0x30..+0x40`). Gameplay pump `FUN_00461030` case `0xBC0` requires `payload[0] == 1`, copies 71 B from `payload+2` into `app+0x7040`, then calls `FUN_00456510(0,0)` to leave the match; lobby dispatcher `FUN_004693E0` case `0xBC0` requires the same flag and calls `FUN_0046B1B0(1)` to return to the waiting room. Mock answers with `[1, 0]` + `payload::room_block_71` from the configured guild/character.
* **Hero select (`2016`, `0x7E0`):** sent by the Select button (send site `FUN_0043EEB0`, call at `0x43EFBD`), registered size 6, payload `[u16 team LE][u32 hero hash LE]` -- the team word is the sender's own team byte (`MOVSX byte[app + slot*5 + 0x7515]`; asm computes `app + slot*4 + slot + 0x7515`, slot-state table `app+0x7514` stride 5), the hash is 1 for Random (`screen+0x95C == -1`) or the hero-list entry value (`[vtable+0x40]`). **Hero hashes (all 32, extracted from `PACK\DATA_PACK.DRP`):** each hash = `djb2(0x1505, signed bytes)` of the record's CP949 base name (s7 string without NUL); faction = `flags & 0x10000000` (bit 28): 0 = Darkness (team byte 0, Empire of Darkness), 1 = Light (team byte 1, Alliance of Light). Random = `1`. **Darkness (16):** Stinger `0x6681D35A`, Balohan `0x5FC2B39A`, Arca & Urmi `0x69A7EF13`, Lien `0x7C342EC4`, Belerop `0x6F3DAFC3`, Veron `0x7C3517C9`, Bloondy `0x6314B5B9`, Asiz `0x69AB34F8`, Isabelle `0x6EC19874`, Zenna `0x7C38FA89`, Janus `0x6B6A3AD6`, Bhaint `0x5DDF0D24`, Bacchus `0x5F5DC3FF`, Arina `0x69A81BAC`, Grain `0x4C88504B`, Glam `0x7C31169E`. **Light (16):** Dorothy `0x53760A94`, Ajax `0x88EC5130`, Seira `0x644DB8B2`, Peiah `0x7E7523FF`, Terabellum `0x06C29B8D`, Lorraine `0x7C34297C`, Lobelia `0x6A513675`, Rostin `0x59E7B6C5`, Junas `0x6CAF6BC8`, Ireine `0x6EBEA42F`, Blade `0x7BAF3142`, Aiant `0x88ED04F7`, Illaroam `0x01A6F908`, Jiyan `0x7C3A507B`, Red Furies `0xE079D866`, Golsagh `0x4C0C9810`. **USER-CONFIRMED flow: `3016`** (`0xBC8`, registered size 2) then **`1019`** hero-state push so the grid re-renders, then **`1007`** redirect, then **`1020`** (`0x3FC`) enter-game push (same 60 B hero-state block) -- 1020 is the packet that moves the client off hero selection (state-machine bullet below); 1003 does NOT do this. **Random hero:** when the local player picks Random (`2016` hash = 1), the `1019` grid broadcast must keep hash `1` for that slot so the client shows the `?` icon (handler writes the Random marker at `app+0x6678 + slot*0x2E = 1`), while the `1020` LOAD_GAME block must carry the resolved concrete hero hash: the `1020` handler (`FUN_0043C770` case `0x3FC`) only copies hashes `> 1` into `app+0x6638 + slot*0xB8` and leaves hash 1/0 untouched, so a hash `1` in `1020` never reaches the loading hero spawner `FUN_0044b780`. Server: occupied room slots get unique heroes from their own team's pool (team byte 0 = Darkness pool, 1 = Light pool; no duplicates, Random never duplicates an assigned hero), `1019` sends raw local pick (1 for Random), `1020` sends the resolved hash. 3016 handler (`FUN_0043C770` case `0xBC8`): `payload[0]==1` -> confirm flag `screen+0x9A0=1` + per-slot Random-marker write (`app+0x6678 + slot*0xB8`); else error popup `FUN_0041CF80(payload[1])`.
* **Hero-state broadcast (`1019`, `0x3FB`):** 60 B = 12 x u32 LE hero hashes + 12 per-slot state bytes. Handler `FUN_0043C770` case `0x3FB` (gated `app2+0x810 != 1`): copies hashes to the hero-select slot array `screen+0x964` (the grid renders from there; own-team half starts at `screen+0x964 + (app2+0xCC < 6 ? 0 : 6)`), per-slot state bytes -> `app+0x6669 + slot*0x2E` (no reader found), hash copy -> `app+0x6668 + slot*0x2E` (only written when hash >= 2; hash 1 = Random marker at `app+0x6678 + slot*0x2E`), then `FUN_0043D910` re-render + `FUN_0040F0F0` refresh. Mock pushes after each 2016 with slot 0 = pick, rest 0, state bytes zero. The hash copy is unconditional, so an all-zero 1019 clears the grid (used by the 2041 cancel reply).
* **Hero-select screen state machine (tick `FUN_0043B450`, pump `FUN_0043C770`):** screen object carries a fade struct at `screen+0x44` (`FUN_004A9250` sets `+0xE4` fade-done = 0 and kicks the 0.8 s fade) and a state word at `screen+0xE8` (== fade struct `+0xA4`). Tick cases on `screen+0xE8`: 0 -> create screen objects (`FUN_0043AC50`/`FUN_0043B060`) -> 1; 1 -> wait `screen+0xE4 != 0` -> 2 (hero selection becomes interactive); 2 -> active; **3 -> wait `screen+0xE4 != 0`, close the room connection (vtable+0x24 on `[DAT_005D7B40]+0x493C`), alloc 0xa2c screen, `FUN_0044A180` (vtable `005A4308`) + `FUN_00449C60` push, set `app2+0x800 = 1`** (enter game / loading); 4 -> close connection, `app+0x703C = 1`, `app+0x87B0 = 1`, alloc 0x9f8 screen, `FUN_00466470` (vtable `005A4CE8`) + `FUN_00409330` push. Pump cases: `0x3FC` (1020) copies the 60 B hero-state block (hashes `+0x100` -> `screen+0x964`, state dwords `+0x130` -> `screen+0x994`), gated `app2+0x810 != 1`, then `FUN_004A9250` fade + `screen+0xE8 = 3`; `0x427` (1063) sets `app+0x703C = 1`, `app+0x87B0 = 1`, fade + `screen+0xE8 = 4`; `0x3FE` (1022) = player **LEFT** (not ready): `app2+0x8F8 + slot*4 = 1` + red "… has left the game" chat line; `0x3EF` (1007) copies the 973 B roster to `app+0x74D7`. Fade-done writer (sets `screen+0xE4 = 1`) not located yet; state 1->2 proves it fires without a packet. `1020` is the user-confirmed enter-game path (loading screen); `1063` sets the same app flags via state 4 but is not used by the mock.
* **Loading screen (tick `FUN_0044b340`, pump `FUN_0044af40`):** screen object: state word `screen+8`, fade struct `+0x44` (same layout as hero-select). On entry (`app2+0x810 = 1`) the client sends `1015` (`0x3F7`) sub-0 handshake (20 B: `[u32 0][u32 slot=0][u32 0][u32 1][u32 0]`) once, then `1015` sub-2 (12 B: `[u32 2][u32 slot][f32 value]`, value ramping from ~2.0 up to ~100.0) every ~500 ms -- this is the heartbeat that drives the server's progress replies, NOT a keepalive to ignore. **Server→client pump cases (`FUN_0044af40`):** `0x3F7` sub 0 = slot load-complete (payload `+0x04` slot, `+0x08` count, `+0x0C`/`+0x10` dwords → `app+0x6678`/`app+0x6680` + slot*0xB8; sets `app2+0xD00 + slot*4 = 1` when slot != `app2+0xCC`); sub 1 = chat (slot at `+0x04`, NUL text at `+0x0C`, rendered via `FUN_0044cd30` -- client's own chat packets arrive as sub 1 and the mock echoes them back); sub 2 = progress (`+0x08` f32 → `app2+0x920 + slot*4`, **the loading-bar value**; never sent ⇒ bar stays 0). `0x3FE` (1022) = `[u16 slot]` **player LEFT**: `app2+0x8F8 + slot*4 = 1` + red (`0xff0000`) "… has left the game" line in the loading chat window (names from the 0x47-stride roster `app+0x7563 + slot*0x47`). Sending 1022 for all slots therefore disconnects every fake player and trips the "Drawed by one of more player's disconnection" dialog -- a clean load must NEVER send it. `0x3FF` (1023) and `0x42A` (1066) = `[u16 word]`: `app2+0xD48 = word`, `app2+0x804 = (word == app2+0xCC)`. **RE correction: `app2+0xCC` is the LOCAL player's slot, not a roster count** -- sub-0 skips setting the per-slot loaded flag for `slot == app2+0xCC`, and frame `FUN_0044a560` case 0 sets the local slot's loaded flag via `0xD00 + 0xCC*4`. So the `0x804` latch is `(word == local_slot)`, i.e. word must equal the client's **actual** local slot, NOT 12 and NOT hardcoded 0. The client derives its local slot by scanning the 12 roster nickname records (`FUN_0040d420`, byte-compare against own name at `app+0x7053`) and stores it into `app2+0xCC` at the room-page→hero-select transition (`FUN_00467910` case 4, `0x468d32`); after a `2012` team switch the local player occupies a different roster slot, so `app2+0xCC` is nonzero and the server's `1023` latch word must carry `local_slot`. `0x3F4` (1012, `OP_LOADING_COMPLETE`) word 0 = `screen+8 = 3` -- the state-3 transition trigger (USER-CONFIRMED). The pump `FUN_0044af40` returns early (processes NOTHING) when `screen+8` is 0, 3, or 6, so any server packet sent after 1012 is ignored by the loading pump; frame `FUN_0044a560` then runs case 3 -> state 6, and case 6 spawns the game screen only when `screen+0xE4 != 0` (fade/ready flag). `app2+0x800` (used by the waiting/progress logic in `FUN_0044beb0`/`FUN_0044a560`) is set by 1020; that loading-screen waiting/progress logic is gated on `app2+0x800 != 0` and `app2+0x810` in {0,4} (an analogous gate shape also appears in the gameplay tick `FUN_00455130`). **The post-load "Waiting for other players..." stall is NOT here -- it is on the gameplay screen; see the next bullet.** **Tick `FUN_0044b340`:** state 0 → 1019 request (vtable+0x10, send `FUN_0041CB20`) → 2; state 2 runs a per-record bar loop (stride 0x450 records from `app+0x66f0`, 2 iterations) with target clamped to 2.0 while `app2+0x804 == 0`, then sends progress via `FUN_0044c090` (send gate at `FUN_0044bf20`, param_2+0x1C) every 0x1F4 ticks; failure paths (`FUN_004ad8a0` returns 0 only when the local `.DRR` map fails to load; it returns nonzero against local maps) set state 3. **Bottom bar (overall) is client-side only:** frame handler `FUN_0044a560` (vtable+3) renders the 12 per-player top bars from `app2+0x8C8` (occupied) / `app2+0x8F8` (left) / `app2+0x920` (value) and ends in ramp `FUN_0044beb0`, which drives the overall bottom bar `screen+0x904` toward a cap `screen+0x8FC`. The tick (`FUN_0044b340`) ZEROES `screen+0x904` at entry (`0x44b34d mov %ebx,0x904`) and sets the cap `screen+0x8FC` stepwise 0.2/1.0/**2.0** (`0x44b3ec`/`0x44b417`/`0x44b464`); the 96/100 cap writes (`0x44b5bd`/`0x44b5fe`) only run behind the real map-load completion chain (`FUN_004ad8a0` etc., which succeeds because the `.DRR` maps are local), so the bottom bar reaches 96/100 and `FUN_0044b780` spawns the player heroes. State 3/4 in the ramp forces `0x904=100`. Server strategy (REACTIVE, no fixed ticks; `1015` progress replies are sent for real occupied rooms slots): on 1015 sub-0 handshake reply sub-0 load-complete for every **occupied** slot (this unlocks the client's bottom bar); on each 1015 sub-2 reply sub-2 `load_progress` for every **occupied** slot echoing the received f32 value (closed/vacated slots get no `load_slot_done`/`load_progress`, so stale per-slot flags are not set for empty slots) (client ramps its own bottom bar and reports it; the echo keeps every player's top bar in sync). No 1022 ever. **Loading completion / game entry:** the client's bottom-bar ramp can report a `sub-2` progress value of 100.0 **before** the loading tick finishes its full success chain (`FUN_004ad8a0` map load, `FUN_0044b780` hero spawn, `FUN_0044bca0`, `FUN_0044b750`, `FUN_0044bfd0(100.0)`), so `sub-2 >= 100.0` must NOT trigger game entry (an early 1012 gets overwritten when the tick later sets `screen+8 = 4`). The tick itself sends `1011` (`0x3F3`, 2 B word 0) at `0x44b645` only after that full chain succeeds, then sets `screen+8 = 4` (`0x44b6cd`); the server answers `1011` with presence (`1019`+`1008`) then `1023` with word = local slot (`slots.local_slot`; sets `app2+0x804=1`) and `1012` word=0 (pump sets `screen+8 = 3` → render case 3 fade → case 6 spawns the gameplay screen). The game connection is reused across games (leave room → create/join again), so the server resets its per-game latches (`entered`, `entry_pair_sent`, `gameplay_ready_sent`, `gameplay_confirm_sent`, `hero_hashes`) on 2006/2007/2018/2010; otherwise a stale 1011 latch swallows the next game's entry pair and it stalls on the loading screen.
* **Gameplay screen (post-load) & the "Waiting for other players..." stall:** After the `1023`+`1012` entry latch the client leaves the loading screen into the full-3D **gameplay screen** (object vtable `PTR_LAB_005A487C`; tick `FUN_00455130`, state word `screen+8`: state 0 = init -- fade-in, class sound `WAREWOLF/HUNTER/MAGE/VAMPIRE.OGG` by `app2+0xCC` hero, and when `app2+0x810 == 1` a 30 s timer `FUN_0048E210(app, app2+0xCC, 30000, 1)`; state `0x2711` (10001) = close socket `app+0x53A4` / clear active flag `app+0x53A8`). The in-game state(s) call the **game recv pump `FUN_00461030`** each tick (screen destroyed via `FUN_00435EC0` when the pump returns 0). **Pump `FUN_00461030`** (opcode `ctx+0xFC`, payload `ctx+0x100`; returns 1 immediately while `app+0x53A8 == 0` or `ctx+8 == 3`): `0x3FF`/`0x42A` -> `app2+0xD48 = word`, `app2+0x804 = (word == app2+0xCC)`; `0x3F7` -> slot = payload byte 1 -- slot == local slot => store `FUN_00560E9C()` tick at `ctx+0x1B0C`, else per-slot distance/counter path (`app2+0x808` position float, `ctx+0x1F8C + slot*4` counters, present/left arrays `app2+0x8C8`/`app2+0x8F8` gated on `app2+0x810 != 4`) then `FUN_0048D4B0(payload)`; `0x3FE` -> `ctx+0x1F8C + slot*4 = 0`, `app2+0x8F8 + slot*4 = 1`, `FUN_0048E970(app, 1, slot)`; `0xBC0` (3008) -> requires `payload[0] == 1`, copies 71 B from `payload+2` -> room block `app+0x7040`, `FUN_00456510(0, 0)`; **all other opcodes -> `FUN_00436250` dispatcher**, and post-dispatch opcodes {`0x402`, `0x403`, `0x404`, `0x405`, `0xBD2`} also call `FUN_00452E30()`; a branch for opcodes in (1, 1000) stages a 10 s error string (`DAT_005D7BA0+0x20 = 10000`) and returns 0. **Gameplay `1015` command-batch protocol (RE-confirmed, fixes the stall):** on the gameplay screen 1015 is no longer the loading-sync layout; `FUN_00461030` case `0x3F7` reads `slot = payload[1]` (distance/tick bookkeeping) and then passes the whole payload to `FUN_0048D4B0`. Batch layout: 8-byte header `[u8 count][u8 slot][u16 len/tag][f32 x]` followed by `count` variable-length commands `[u8 type u8 total_len body...]` (`total_len` includes type+len; loop advances by it). The client's first gameplay 1015 is 16 B `01 00 10 00 00 00 00 00 | 14 08 0a 00 00 00 00 00`: one command type `0x14` len `8`, subtype (`+2`) `0x0a` (10), word `+4` = `0`, word `+6` = own slot `0`. Wire handler `FUN_0048E9F0` queues local event type `0x14`; `FUN_0045E580` subtype 10 with `word+4 == 0` sets `app2+0x928[word+6] = 1` and, provided `FUN_00464C50(app2)` is nonzero (requires `app2+0x800 == 0` OR `app2+0x804 != 0`; `1023` word=local slot sets `0x804=1`), scans all 12 slot-state entries: every slot with `app+0x7514[slot].occupancy == 2` and `app2+0x8F8[slot] == 0` must have `app2+0x928[slot] != 0`. When all occupied slots are ready it queues local event `0x14` subtype 10 with `word+4 = 1, word+6 = 0xFFFF`, whose handler disables the wait widgets, sets `screen+0x18 = 0` and `screen+8 = 1`, and starts gameplay. If `0x804 == 0` (or any occupied slot stays unready because the server never broadcast ready for it), the handler returns early and the "Waiting for other players..." overlay persists forever. Server (implemented, user-confirmed): send `1023` with word=local slot (`slots.local_slot`), then after entering the gameplay screen answer the client's first gameplay `1015` with a server `1015` batch (`slot=local slot`, count=12) containing command `14 08 0a 00 00 00 <slot u16 LE>` for slots 0..11. The client's all-ready path then emits a confirm command `14 08 0a 00 01 00 ff ff` (`word+4=1, word+6=0xFFFF`) in its next `1015` batch **to the server only** (in network mode `manager+0x10 != 0`, `FUN_0045E580` skips local insertion); the server must send that confirm command back in a `1015` batch. Only on **receipt** does the wire decoder (`FUN_0048E9F0`) queue the local event whose `word+4 == 1` branch hides the message box (`or [msgbox+0xC], 2`, render skipped by `FUN_00476780` test `0x802`) and sets `screen+8 = 1`. **Negative results:** `FUN_00436250` is the lobby/battle dispatcher (cases `0x402`-`0x406`, `0x410`, `0x411`, `0x413`, `0x421`-`0x426`, `0x428`, `0x42F`-`0x431`, `0xBD2`, `0xBD3`, `0xBE3`, `0xBE7`, `0xBF1`-`0xBF9` -- chat/battle-status/misc/result words), NOT a hero-spawn handler; `FUN_00475B40` is a file/map loader (ReadFile), not a network recv. Gameplay entity commands travel in the same `1015` -> `FUN_0048D4B0` -> local event queue (`FUN_0045A690`) command-batch channel (event types `0x00`-`0x21`, with wire decoders `FUN_0048DCD0`..`FUN_0048F060` and local handlers `FUN_0045B230`..`FUN_0045FC30`); the `0x14/10` ready handshake is the match-start gate.
* **Gameplay action echo and hero/entity spawn (`1015` command `0x09`):** after the match-start confirm, the client sends its gameplay actions (e.g. `0x00` move order 24 B, `0x0A` 8 B, `0x0C` 8 B, `0x09` 20 B visual effect, `0x1E` 4 B heartbeat) in `1015` batches to the server; in network mode these are not queued locally, so the server must relay the non-control commands back in a `1015` batch (preserve the client batch header clock f32 so movement/skill timing works). The game server implements this relay. Ready/confirm commands (`0x14` subtype `0x0a`) are control-only and are handled by the server broadcast/confirm logic, not echoed. **Player hero creation (mock vs real):** in a real client the 12 player heroes are created on the loading screen by `FUN_0044b780` (called from loading tick `0x44b5a3` **only after** the map-load chain `FUN_004ad8a0` returns nonzero): it loops slots 0..11, reads the slot hero hash at `app+0x6638 + slot*0xB8` (filled from the `1019`/`1020` 60 B hero-state block), looks it up in category-0 unit map `DAT_005D7B7C+0xB0`, and when room mode `DAT_005D7B90+0xD34 == 1` (PVM) re-hashes the record's display string at `resource+0x1a8` (djb2 `FUN_00478570`) and re-looks-up in the same map to select the **PVM variant record** (e.g. Lobelia canonical `0x6A513675` -> PVM variant `0x62205FDD`). It then calls resource vtable `+8` (`FUN_004BB870`), which loads model string `resource+0x58` through `FUN_00477DB0` into `resource+0x50`, allocates an entity via `FUN_004806D0`, calls entity init vtable `+0x50` (`FUN_0049A660` -> `FUN_0049CEF0`), and inserts it at index = slot via `FUN_0047FD60`. `FUN_004ad8a0` is the map loader (reads the local `.DRR` file) and returns nonzero because the maps are local, so `FUN_0044b780` runs and the client spawns every player hero itself at its team's spawn point. The mock must therefore **not** re-spawn player heroes with `0x09` (that duplicates them beside the local player); it only assigns a distinct, nonzero hero hash to **every occupied slot** in `1019`/`1020` so `FUN_0044b780` builds a varied roster. Sending `0x09` player-hero spawns with the canonical hash on a **PVM** map crashes at `0x49CF03` (`inc dword ptr [eax+4]` with `eax = [resource+0x50] = 0`) because the client only loaded the PVM variant record, not the canonical record. `0x09` remains valid only for NPC/effect templates in either mode. **Spawn command `0x09` layout (20 B):** `[0x09][len=0x14][+2 byte=0][+3 owner slot][+4 i16 x][+6 i16 z][+8 u32=0][+0xc u32 template key][+0x10 u32 entity index]`. Wire decoder `FUN_0048D4B0` case `0x09` -> `FUN_0048E150` queues local event type 9; handler `FUN_0045C800` takes the **spawn branch when `event+8 == 0`**: looks up `event+0xc` in map `DAT_005D7B7C+0xb0` (hero hash, e.g. `0x6EC19874` Isabelle), sets owner slot/team (`app+0x34[owner]`), position `(x,0,z)`, assigns template model/name, inserts the entity at index `event+0x10` into `app+0x14` via `FUN_0047FD60` (index 0 is the local hero; use 1..11 for the other players). When `event+8 != 0`, the same handler instead takes the visual-effect branch (keyed by `event+8` in the `DAT_005D7B84` effect map, `event+2` = effect count, `event+0xc` = effect template); echoing the client's own `0x09` effect packets therefore also needs the non-control relay. Team bytes in the slot state (`1007` embedded and `1008`: `+1` per 5-byte slot entry, 0=A / 1=B) determine `app+0x34` and also feed the hero-select faction filter (see §3 waiting-room header + 1007 notes). In PVP mode teams must be balanced (6 vs 6 for 12 players) or `FUN_0046ac90` blocks the `2010` send and shows "The number of players in each base is not the same."; in PVM mode the balance check is skipped and all occupied slots use the map faction byte. The server assigns default PVP team bytes by contiguous slot halves (slots 0..max/2-1 = A, rest = B) to match the waiting-room top/bottom team panels and close-slot/change-team flow; PVP balance validation still requires equal team counts (6/6 for 12 players).
* **Team chat (`1021`, `0x3FD`):** 50 B = `[u16 channel][char name;17][char message;31]`. Handler `FUN_0043C770` case `0x3FD`: mute check `FUN_0040C0B0` (name vs `app+0x73A0`, 15 x 0x11 entries; match = muted -> drop), message resolve `FUN_004096B0(payload+0x13)`, renders `sprintf("%s : %s", name, msg)` via `FUN_00408B50`; line color: channel != own team byte -> `0xFFFFFF`, equal -> `0xFFFF00`, `[` in name -> `0xFF00FF`. Mock echoes the payload back verbatim.
* **Hero-select cancel (`2041`/`3041`, `0x7F9`/`0xBE1`):** Cancel button sends 2041 (registered size 6, send site ~`0x43C050`). Answer 3041; handler `FUN_0043C770` case `0xBE1`: `payload[0]==1` -> `FUN_0040F0F0` + `FUN_0043C3A0` + clear confirm flag `screen+0x9A0=0`; `payload[0]!=1` -> error popup `FUN_0041CF80(payload[1])`. Mock answers `[1, 0]` then pushes a cleared `1019` (all-zero hashes) so the grid wipes the pick.
* **Untried server→client opcodes (dispatch inventory):** lobby pump: `3029`/`3030`/`3031` guild-status/layout switches (`app+0x709a`, `FUN_00404DC0`), `3032`/`3033` acks, `3035` 76-B guild-info block → `app+0x7203` + `FUN_00403C60` (renders `MSG_GUILD_UI_INFO_1..5` "Name/Master/Member/Points/Since" into widgets `obj+0x12C..+0x13C`; NOT a map/room-info response), `3043`/`3044` room-list + popup + forced page-0 re-render, `3047`/`3048` user-list + popup + page-1 re-render. Router `FUN_0040D490`: `3019`/`3020`/`3022`/`3024`/`3045`/`3049`/`3050`/`3052`–`3056` room/result data blocks (card block → `app+0x709B`, rank words `0x7087/8B/8F`), `3021` ack-only, `1071`–`1073` result words. `FUN_00436250`: `3026` chat-status text (`"%s : %s"`), `3057`–`3065` battle status, `1026`–`1030`/`1040`/`1041`/`1043`/`1057`–`1062`/`1064` misc. `1018` (`FUN_00450B90`): confirm token → `app+0x871c = 1`. View page `(lobby+0x930)+0x1C4` is read-only in all cached handlers; its writer (tab handler) not yet located.
* **Lobby error messages (`FUN_0041cf80`):** pump failure paths call `FUN_0041cf80(reason, 0)` (the `3006` failure branch reads reason at `ctx+0x101`). It is a reason-code dispatcher (`switch(reason-1)`, jump table `0x41d8b4`): each case stages a message ID in `eax` and fetches text via `FUN_00403600(DAT_005d7bb0, id)` -- an index into a 28-byte-record SSO-string array at `ctx+8`. The array is built by registration fn `FUN_004b27a0`, which calls `FUN_004e6420("MESSAGE", "MSG_XXX")` = `GetPrivateProfileStringA` against **MSG.DAT (an INI file)**, storing text at index = message ID = the `[MESSAGE]` key's registration index. Reason → msg-ID (MSG_LOBBY_* key): `8`→`0x33` NOT_CREATE_ROOM, `9`→`0x34` ROOM_FULL, `12`→`0x35` NOT_LEVEL_ROOM, `16`→`0x36` NOT_ENTER_ROOM, `29`→`0x37` INVALID_CLIENT_VERSION, `30`→`0x38` INVALID_MAP_CHECKSUM, `31`→`0x3a` ALREADY_STARTED, `32`→`0x3b` GAMEROOM_NOT_EXIST (`0x39` PROGRAM_EXIT unused). **Client-side only (no server reason code):** `0x3c` MAX_ROOMNAME, `0x3d` MAX_ROOMPASS, `0x3e` ROOM_SLOT_EMPTY -- New-Room-dialog validations (`0x446600`); a `3006` reply cannot trigger them, only the server codes above are reachable via `3006`.
* **Room-page state machine (`FUN_00442870`, page proc for the lobby/room page):** state at `obj+8`; case 1 consumes `ctx+0xB80` (set by the `3005` branch) to advance `obj+8` 2 → 6 (or 2 when `app+0x703c` pending). After the `3028` page switch the client sends room-page requests `2025` (`0x7E9`), `2035` (`0x7F3`), `2036` (`0x7F4`, on entering page 2), `2042` (`0x7FA`), `2046` (`0x7FE`); reply shapes not reversed yet. Server answers `2036` with `3036` and `1005` with `1006` (user-confirmed waiting-room list; pages show real waiting rooms only).
* **Tutorial prompt (`FUN_00442870` @ `0x442980`):** Shown if `app+0x7086 == 0` and `app+0x956C == 0` (`SAVE\<char_name>.INI` `[INFO] TUTORIAL_CANCEL`). **Yes** (`FUN_004478B0`) sends `1067` (`0x42B`) and runs solo mission; **No** (`0x4448D5`) sends `27` (`0x1B`) and writes `TUTORIAL_CANCEL = TRUE` via `FUN_0040E490`.
* **Result screen (`FUN_00451EC0` / `FUN_004505F0` / `FUN_00450B90`):** In tutorial mode (`DAT_005D7B90+0xD34 == 2`), client sends `1069` (`0x42D`, 4 zero bytes) at state 0 (`0x4506A4`). Mock responds with `1014` (`0x3F6`, 637 B: `result_code=0`, 71 B room block preserving ANSI guild/char names, `card_count=1`) followed by `1070` (`0x42E`, `b"\x19"`). Any `1014` `result_code` outside `{0, 0x22}` sets `INVEN_FULL` (`0xF1`).
