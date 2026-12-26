//! Protocol opcodes recovered from `DAL.run` (see `GAME.md`).

// --- connection handshake -------------------------------------------------

/// Server -> client challenge; the first payload dword is the XOR key.
pub const OP_CHALLENGE: u16 = 1002; // 0x3EA (login AND game)
/// Server -> client: "reconnect to the game server" (drives state 4).
pub const OP_GAME_REDIRECT: u16 = 1003; // 0x3EB
/// Client -> server obfuscated credentials (96 bytes).
pub const OP_CREDENTIALS: u16 = 2000; // 0x7D0
/// Server -> client login result; `payload[0] == 1` means success.
pub const OP_LOGIN_RESULT: u16 = 3000; // 0xBB8

// --- game / lobby ---------------------------------------------------------

/// Client -> server key exchange (134 bytes, carries the account name).
pub const OP_KEY_EXCHANGE: u16 = 2009; // 0x7D9
/// Server -> client lobby-entry reply; `payload[0] == 1` enters the lobby.
pub const OP_ENTER_LOBBY_RES: u16 = 3009; // 0xBC1
/// Server -> client: 36 x 22-byte room-row table (flag + 792 bytes), rendered
/// by the lobby page-2 renderer `FUN_00404EE0`.
pub const OP_ROOM_ROW_TABLE: u16 = 3025; // 0xBD1
/// Client -> server: request the character list.
pub const OP_CHAR_LIST_REQ: u16 = 2002; // 0x7D2
/// Client -> server: create a character.
pub const OP_CHAR_CREATE: u16 = 2003; // 0x7D3
/// Client -> server: delete a character (same 70 B layout as 2003: account
/// name at +0x00, character name at +0x33).
pub const OP_CHAR_DELETE: u16 = 2004; // 0x7D4
/// Server -> client: character-list reply.
pub const OP_CHAR_LIST: u16 = 3002; // 0xBBA
/// Client -> server: LOBBY join request (70-byte packet).
pub const OP_LOBBY_JOIN_REQ: u16 = 2005; // 0x7D5
/// Client -> server: "New Room" dialog Accept (58-byte payload); the client
/// idles until answered with `3006` (room creation response).
pub const OP_ROOM_CREATE_REQ: u16 = 2006; // 0x7D6
/// Server -> client: room creation response answering 2006.
/// User-confirmed: this is what the client expects after creating a room.
pub const OP_ROOM_CREATE_RES: u16 = 3006; // 0xBBE
/// Client -> server: room join request, sent when joining an existing room
/// from the waiting-room list. Payload layout is an UNVERIFIED PROBE (not
/// yet reversed); the mock answers with `OP_ROOM_JOIN_RES` (3007) + the
/// room roster (3028/1007/1008), mirroring the confirmed 2006 flow.
pub const OP_ROOM_JOIN_REQ: u16 = 2007; // 0x7D7
/// Server -> client: room join response answering 2007. Same ack shape as
/// `OP_ROOM_CREATE_RES` (`[result u8][reason u8][room_index u16 LE]`); the
/// client pump treats 3006/3007 identically (success stores room_index at
/// `app+0x7038`, calls `FUN_00444B40`).
pub const OP_ROOM_JOIN_RES: u16 = 3007; // 0xBBF
/// Server -> client: PLAYER INFORMATION reply to 2005 (lobby join); 451-byte
/// block seeds `app+0x7040`.
pub const OP_PLAYER_INFO: u16 = 3005; // 0xBBD
/// Server -> client: guild name / phase update.
pub const OP_GUILD_UPDATE: u16 = 3028; // 0xBD4
/// Client -> server: room-page content request, sent right after the page
/// switch into the room (page 2).
pub const OP_ROOM_CONTENT_REQ: u16 = 2036; // 0x7F4
/// Server -> client: IN-ROOM member list, 10 x 0x11-byte names; when
/// `app+0x7099 == 1` the handler also sets `ctx+0xB94 = 1` (list-ready).
/// NOT the lobby room list (that is 3042); reply to 2036 only.
pub const OP_ROOM_MEMBER_LIST: u16 = 3036; // 0xBDC
/// Server -> client: in-room user-list update, 10 x 0x11-byte names
/// (`FUN_00403900`). NOT the lobby room list.
pub const OP_ROOM_USER_LIST: u16 = 3037; // 0xBDD
/// Server -> client: chat user list (channel word + 30 x 0x11-byte names into
/// the chat window). Sent on 2005 (lobby join), broadcast to every connected
/// player on lobby join/leave, and as the reply to 2039 (chat user-list
/// refresh); never part of the 2006 room-join reply.
pub const OP_CHAT_USER_LIST_RES: u16 = 3039; // 0xBDF
/// Server -> client: kicked/removed-from-room notice. Payload `[1][0]` then
/// the removed character's NUL-terminated ANSI name at `+0x02`; the client
/// stores the name at `app+0x7218` and leaves the room page to the lobby.
pub const OP_ROOM_KICK: u16 = 3038; // 0xBDE
/// Client -> server: lobby room-list request. Payload: `[u16 filter]`
/// (0 = All List, 1 = Waiting Room List) + `[u16 page]` (0-based). Sent on
/// lobby entry and by the Prev/Next page buttons.
pub const OP_ROOM_LIST_REQ: u16 = 1005; // 0x3ED
/// Server -> client: friend-list update. Payload: `+0` flag, `+2` 16 x
/// 22-byte rows (name 0x00..0x10, kind byte 0x11, players u32 0x12) ->
/// `FUN_0040BE30` -> `app+0x7250` (count `app+0x739c`); re-rendered by
/// `FUN_00404F30` when page == 0. 3043/3044 are variants with a message.
pub const OP_FRIEND_LIST_UPDATE: u16 = 3042; // 0xBE2
/// Server -> client: waiting-room list answering 1005 -- the lobby "Waiting
/// Room" panel (No. / Mode / Room Name / Players / Status). Raw 510-byte
/// block, no flag byte: the pump copies 127 dwords + 1 word to `ctx+0x980`
/// and `FUN_00445E00` renders 10 rows x 51 bytes. USER-CONFIRMED as the
/// message that populates the list (3042/3025 never rendered there).
pub const OP_WAITING_ROOM_LIST: u16 = 1006; // 0x3EE
/// Server -> client: lobby user-list update, 16 x 17-byte rows ->
/// `FUN_0040BE80` -> `app+0x73A0`; re-rendered by `FUN_00404F70` when page == 1.
pub const OP_LOBBY_USER_LIST_UPDATE: u16 = 3046; // 0xBE6
/// Client -> server: chat user-list refresh request; answered with
/// [`OP_CHAT_USER_LIST_RES`] (3039).
pub const OP_CHAT_USER_LIST_REFRESH_REQ: u16 = 2039; // 0x7F7
/// Client -> game server: game start request (4-byte payload), sent by the
/// room-page sender `FUN_00467910` when the room-created flag (`app2+0x804`)
/// is set and `mode != -1`. USER-VERIFIED: the answer is `3010`
/// ([`OP_GAME_START_RES`]); on success the client proceeds to the hero
/// selection screen.
pub const OP_GAME_START_REQ: u16 = 2010; // 0x7DA
/// Server -> client: game start response answering 2010. Registered size 4;
/// payload `[result u8][reason u8][map_id u16 LE]` -- handler `FUN_0046ADE0`
/// (dispatch `FUN_004693E0` case `0xBC2`): `payload[0] == 1` required (else
/// `FUN_0041cf80(reason)`), `payload[2..3]` u16 map_id -> `app+0x750C` and
/// `app+0x78A4`; map_id must be NONZERO and resolve in the client map list
/// (`FUN_004060d0`, table at `conn+0x954`) or the transition stalls; success
/// also stores the map name at `app+0x6FD8` and calls `FUN_0046B1B0(0)`
/// -> hero selection screen. USER-VERIFIED.
pub const OP_GAME_START_RES: u16 = 3010; // 0xBC2
/// Client -> game server: map-selection request from the room-page map
/// dropdown (send site 0x46865D inside `FUN_00467910`; the id is the word at
/// `map_array[idx]+0x84`; Bridgehead sent `02 00`). Payload `[u16 map_id LE]`
/// (2 B). USER-VERIFIED: the answer is `3011` ([`OP_MAP_SELECT_RES`]).
pub const OP_MAP_SELECT_REQ: u16 = 2011; // 0x7DB
/// Server -> client: map-selection response answering 2011. Registered size
/// 4; same ack shape as [`OP_GAME_START_RES`]: `[result u8][reason u8]
/// [map_id u16 LE]` -- handler `FUN_0040CE70` case `0xBC3`: `payload[0] == 1`
/// -> `app+0x750C` = `payload[2..3]` u16; when `app+0x872C == 0` also sets
/// `*(ctx2+0x92C) = 1`. USER-VERIFIED.
pub const OP_MAP_SELECT_RES: u16 = 3011; // 0xBC3
/// Client -> server: exit-game request from the lobby (51 B payload; send
/// site `0x44482c`). Registered size 0x33. USER-CONFIRMED direction: answer
/// with [`OP_LOBBY_EXIT_RES`] (3001).
pub const OP_LOBBY_EXIT_REQ: u16 = 2001; // 0x7D1
/// Server -> client: lobby exit ack answering 2001. Registered size 2;
/// handler `FUN_00444c00` case `0xBB9` ignores the payload and jumps to
/// `LAB_00445bb3` (`FUN_00444b40`, leaves the room/lobby screen). Send
/// `[result u8 = 1][reason u8 = 0]`.
pub const OP_LOBBY_EXIT_RES: u16 = 3001; // 0xBB9
/// Client -> server: leave-room / exit-in-game request (2 B payload = u16
/// room index at `app+0x7038`; send sites `0x456cd3` in the gameplay screen
/// tick `FUN_00455130` and `0x468c1a` in the room-page tick `FUN_00467910`).
/// Registered size 2.
pub const OP_GAME_EXIT_REQ: u16 = 2008; // 0x7D8
/// Server -> client: leave-room / exit-in-game ack answering 2008.
/// Registered size 0x49 (73 B). Layout: `[result u8 = 1][reserved u8 = 0]`
/// followed by the 71-byte room/session block (same first 71 bytes copied
/// from 3005/1014 into `app+0x7040`: guild at +0x02, char name at +0x13,
/// class/rank/win/loss/dishonor at +0x30..+0x40). Gameplay pump
/// `FUN_00461030` case `0xBC0` requires `payload[0] == 1`, copies 71 B from
/// `payload+2` to `app+0x7040`, and calls `FUN_00456510(0, 0)` to leave the
/// match; lobby dispatcher `FUN_004693e0` case `0xBC0` requires the same
/// flag and calls `FUN_0046b1b0(1)` to return to the waiting room.
pub const OP_GAME_EXIT_RES: u16 = 3008; // 0xBC0
/// Client -> game server: hero-selection request, sent when the player picks
/// a hero on the hero selection screen (reached after a successful `3010`).
/// Registered size 6 (`FUN_00525AC0(0x7E0, 0, 6)`). Layout reversed from the
/// send site (FUN_0043EEB0, call at 0x43EFBD): `[u16 team LE][u32 hero hash
/// LE]`; the team word is the sender's own team byte, the hash is 1 for
/// Random or the hero-list entry value (+0x40).
pub const OP_HERO_SELECT_REQ: u16 = 2016; // 0x7E0
/// Client -> game server: room time-limit selection from the room settings
/// dropdown. Payload: `[u16 time_limit_index LE]` (2 B). Answer with `3017`
/// `[result u8][reason u8][index u16 LE]` and refreshed `1007`/`1008`.
pub const OP_TIME_LIMIT_REQ: u16 = 2017; // 0x7E1
/// Server -> client: hero-selection response answering 2016. Registered size
/// 2 (`FUN_00525AC0(0xBC8, 0, 2)`). Receive handler (FUN_0043C770 case
/// 0xBC8): `payload[0] == 1` sets the confirm flag (screen+0x9A0 = 1) and
/// records the Random marker; anything else is an error popup.
pub const OP_HERO_SELECT_RES: u16 = 3016; // 0xBC8
/// Server -> client: time-limit selection ack answering 2017 (registered
/// size 4, same shape as 3011): `[result u8][reason u8][index u16 LE]`.
/// Handler `FUN_0040CE70` case `0xBC9`: `result == 1` copies `payload+2`
/// word into `app+0x7511` (1007 header `+0x3A` time_limit_index).
pub const OP_TIME_LIMIT_RES: u16 = 3017; // 0xBC9
/// Server -> client: hero-state broadcast (1019), 60 B: 12 x u32 LE hero
/// hashes (0 = empty slot, 1 = Random, >= 2 = hero-list id) followed by 12
/// per-slot state bytes. Handler (FUN_0043C770 case 0x3FB, gated on
/// app2+0x810 != 1) copies the hashes into the hero-selection screen slot
/// array (screen+0x964) and re-renders the grid; the state bytes land in
/// app+0x6669 + slot*0x2E (no reader found -- mock sends zeros).
pub const OP_HERO_STATE: u16 = 1019; // 0x3FB
/// Server -> client: load game / hero-selection complete (1020). Same 60 B
/// hero-state block as [`OP_HERO_STATE`] (12 x u32 LE hashes at +0x00,
/// 12 state bytes at +0x30). Handler (FUN_0043C770 case 0x3FC, gated on
/// app2+0x810 != 1) copies the block into the hero-select screen
/// (screen+0x964 / +0x994), starts the 0.8 s fade-out (screen+0xE4 = 0)
/// and sets the screen state to 3; the hero-select tick (FUN_0043B450 case
/// 3, gated on fade-done screen+0xE4 != 0) then closes the room connection,
/// spawns the game screen (FUN_0044A180, vtable 005A4308, 0xa2c object) and
/// sets app2+0x800 = 1. This is the packet that moves the client off hero
/// selection into the game. RE candidate -- user test pending.
pub const OP_LOAD_GAME: u16 = 1020; // 0x3FC
/// Client -> game server: team-chat request, 50 B: `[u16 channel][char
/// name;17][char message;31]`. The server validates/rewrites the payload and
/// relays it to room members using this same opcode (so it is shared between
/// request and broadcast directions). Client receive handler (case 0x3FD)
/// mute-checks the name and renders `"name : message"` in the Team Chatting
/// box.
pub const OP_TEAM_CHAT_REQ: u16 = 1021; // 0x3FD
/// Server -> client: generic chat line rendered in the active chat widget.
/// Payload matches `build_chat_line(channel, name, message)`:
/// `[channel u16 LE][name;17 bytes][NUL-terminated message]`. Handler
/// `FUN_00436250` case `0xBD2` -> `FUN_0040BBF0`: `channel == 1` renders
/// `"name : message"` (pink, stores `/r` target), `0x6501` (`[1]['e']`)
/// renders `">>name : message"`, and `channel == 0x2600` (`[0]['&']`)
/// renders a red error line. Used for system chat, broadcasts, and whisper
/// delivery/echo.
pub const OP_CHAT_LINE: u16 = 3026; // 0xBD2
/// Client -> game server: hero-selection cancel, sent by the Cancel button
/// on the hero selection screen (send site ~0x43C050, registered size 6).
pub const OP_HERO_CANCEL_REQ: u16 = 2041; // 0x7F9
/// Server -> client: hero-selection cancel response answering 2041.
/// Registered size 2. Handler (case 0xBE1): `payload[0] == 1` clears the
/// confirm flag (screen+0x9A0 = 0) and refreshes; `payload[0] != 1` routes
/// `payload[1]` to the error popup (FUN_0041CF80).
pub const OP_HERO_CANCEL_RES: u16 = 3041; // 0xBE1
/// Server -> client: create-character result; `payload[0] == 1` -> re-request.
pub const OP_CHAR_CREATE_RES: u16 = 3003; // 0xBBB
/// Server -> client: delete-character result; `payload[0] == 1` -> re-request
/// the character list; failure carries the reason in `payload[1]`.
pub const OP_CHAR_DELETE_RES: u16 = 3004; // 0xBBC
/// Server -> client: channel list (10 x 57 bytes).
pub const OP_CHANNEL_LIST: u16 = 1004; // 0x3EC

// --- tutorial / result screen ---------------------------------------------

/// Client -> server: "No / don't offer the tutorial again".
pub const OP_TUTORIAL_CANCEL: u16 = 27; // 0x01B
/// Server -> client: result-screen data (637 bytes).
pub const OP_RESULT_DATA: u16 = 1014; // 0x3F6
/// Client -> server: start the tutorial (4-byte payload).
pub const OP_TUTORIAL_REQ: u16 = 1067; // 0x42B
/// Client -> server: tutorial result request; must be answered or the
/// result screen freezes with dead buttons.
pub const OP_RESULT_REQ: u16 = 1069; // 0x42D
/// Server -> client: result-screen go; `payload[0] == 0` -> full player-slot
/// update + phase 3, `payload[0] == 0x19` -> phase 4 (exit-ready render).
pub const OP_RESULT_GO: u16 = 1070; // 0x42E
/// Server -> client: restrict chat (shows MSG_CHAT_MGR_CHAT_OFF and blocks
/// local sends while app+0x7F24 == 1). Registered size 4; payload ignored.
pub const OP_CHAT_RESTRICT: u16 = 1071; // 0x42F
/// Server -> client: lift chat restriction (MSG_CHAT_MGR_CHAT_ON).
pub const OP_CHAT_UNRESTRICT: u16 = 1072; // 0x430

// --- waiting-room roster ---------------------------------------------------

/// Client -> server: lobby chat request (`[name;17][message; NUL-terminated]`).
/// The server validates the message, rewrites the name from the authenticated
/// character, and broadcasts the rebuilt payload to every connected client
/// using this same opcode (shared between request and broadcast directions).
pub const OP_LOBBY_CHAT_REQ: u16 = 1017; // 0x3F9
/// Client -> server: whisper (2026 / `0x7EA`), variable length:
/// `[sender name;17][target name;17][NUL-terminated message]` (send site
/// `FUN_004098F0`, called for `/w` and `/r`). Server relays via
/// [`OP_CHAT_LINE`] (3026): to the target as channel word `1` (`[1][0]`,
/// renders `sender : msg` and sets the `/r` reply target), to the sender as
/// channel word `0x6501` (`[1]['e']`, renders `>>target : msg`), and an
/// offline/missing target error as `0x2600` (`[0]['&']` + target name).
pub const OP_WHISPER_REQ: u16 = 2026; // 0x7EA

/// Client -> server: change team request in waiting room.
/// Payload: `u16` target team (0 = A, 1 = B).
pub const OP_CHANGE_TEAM_REQ: u16 = 2012; // 0x7DC
/// Server -> client: change team ack, 2 B `[result][reason]`.
/// Failure reason 14 maps to `MSG_WAITROOM_TEAM_FULL`.
pub const OP_CHANGE_TEAM_RES: u16 = 3012; // 0xBC4

/// Client -> server: close/open waiting-room slot request.
/// Payload: `u16` slot index, `u16` action (1 = close, 0 = open),
/// `u16` reserved.
pub const OP_CLOSE_SLOT_REQ: u16 = 2015; // 0x7DF
/// Server -> client: close-slot ack, 2 B `[result][reason]`.
pub const OP_CLOSE_SLOT_RES: u16 = 3015; // 0xBC7

/// Client -> server: quick join request, 16 B:
/// `+0` class-limit/no-restriction word, `+2`/`+4` rank range words,
/// `+6` constant, `+10` nonce, `+14` mode byte, `+15` random-team byte.
pub const OP_QUICK_JOIN_REQ: u16 = 2018; // 0x7E2
/// Server -> client: quick join ack, 4 B `[result][reason][room_index u16]`.
pub const OP_QUICK_JOIN_RES: u16 = 3018; // 0xBCA

/// Client -> server: modify waiting-room details (host).
/// Payload prefix matches `2006`: name at `+0x00`, password at `+0x1F`,
/// rank words at `+0x2C`/`+0x2E`; patched client also appends nonce/zero
/// padding through `+0x37`, mode at `+0x38`, random-team at `+0x39` (58 B).
pub const OP_MODIFY_ROOM_REQ: u16 = 2040; // 0x7F8
/// Server -> client: modify room ack, 2 B `[result][reason]`.
pub const OP_MODIFY_ROOM_RES: u16 = 3040; // 0xBE0

/// Server -> client: waiting-room player ban/exit notice (1018 / 0x3FA).
/// Payload: `u16` slot index LE. On the room page: if the slot matches the
/// local player it leaves the room; otherwise the client shows
/// `MSG_WAITROOM_EXIT_PLAYER` ("%s is banned by host.") using that slot's
/// roster nickname.
pub const OP_ROOM_PLAYER_BAN: u16 = 1018; // 0x3FA

/// Server -> client: waiting-room roster block (973 B). Handler
/// `FUN_00450B90` case `0x3EF` copies the raw payload verbatim to
/// `app+0x74D7` (no flag byte). Confirmed answer to the client's `2006`
/// new-room create (sent by the mock after the `3006` room-creation ack);
/// also sent after the `2007` room-join ack.
/// Layout: `+0x00..+0x3C` 61-byte room header (room_number u32, room_name
/// char[30]+NUL, room_password char[12]+NUL, rank-lock words,
/// is_random_team, time_limit_index u16, is_modifiable), `+0x3D` 12 x
/// 5-byte slot state, `+0x79` 12 x 0x47-byte player records (each: host-flag
/// u16 -- record 0's drives the row-0 Host badge -- then guild_name
/// char[16]+NUL, nickname, class, rank, win/loss, dishonor words). The local
/// player is record 0; the 12 records fill the block exactly
/// (0x79 + 12*0x47 = 973).
pub const OP_ROOM_ROSTER: u16 = 1007; // 0x3EF
/// Server -> client: slot-state update (60 B). Handler `FUN_00450B90` case
/// `0x3F0` copies the raw payload to `app+0x7514` (= roster block `+0x3D`),
/// overwriting the slot state. 12 x 5-byte entries: `+0` occupancy (0 open /
/// 1 closed / 2 occupied), `+1` team (0 = A, 1 = B), `+2` is_ready,
/// `+3` is_changing_team, `+4` unknown/reserved.
pub const OP_SLOT_STATE: u16 = 1008; // 0x3F0

// --- cursor & reserved opcodes (1009-1013) --------------------------------
//
// Registered sizes come from the client opcode table `FUN_005246E0` (each
// `FUN_00525AC0(opcode, flag, size)` call); dispatch is `FUN_004693E0`.

/// Server -> client: cursor refresh (4 bytes). Handler `FUN_004693E0` case
/// `0x3F1` IGNORES the payload: it re-evaluates the global cursor stack at
/// `DAT_005D7B70 + 0x160` (begin) .. `+0x164` (end). Non-empty -> clears
/// `+0x16C`, `SetCursor(stack[0])`, `ShowCursor(TRUE)`; empty ->
/// `SetCursor(NULL)`, `ShowCursor(FALSE)`. The 4 payload bytes are
/// registered for buffer sizing only and never read.
pub const OP_CURSOR_REFRESH: u16 = 1009; // 0x3F1
/// Client -> server: ready/unready toggle request in waiting room (same
/// opcode number as the server->client cursor refresh).
pub const OP_READY_REQ: u16 = 1009; // 0x3F1
/// Registered (91 bytes) but NO dispatch case exists in `FUN_004693E0` or
/// `FUN_00436250`; it falls through to the generic dispatcher and is dropped.
/// Sending it is a harmless no-op probe.
pub const OP_RESERVED_1010: u16 = 1010; // 0x3F2
/// Client -> server: gameplay enter ack (2 bytes, `[u16 word LE]`), sent
/// immediately after processing the 1012 loading-complete packet. The
/// loading pump ignores replies once screen state >= 3; gameplay presence is
/// driven by 1015 command batches.
pub const OP_GAME_ENTER_ACK: u16 = 1011; // 0x3F3
/// Server -> client: loading-screen -> game transition (0x3F4). Payload
/// `[u16 word LE]`; loading pump `FUN_0044af40` case `0x3F4`: when word == 0
/// it sets the loading-screen state (`screen+8`) to 3. Frame `FUN_0044a560`
/// then runs case 3 -> state 6 -> case 6 spawns the game screen. CONFIRMED by
/// the user: this is the packet that moves the client off the loading screen.
/// (Distinct from [`OP_LOAD_GAME`] = 1020, which is hero-select -> loading.)
pub const OP_LOADING_COMPLETE: u16 = 1012; // 0x3F4
/// Client -> server: result-screen submission (30 bytes), sent by
/// `FUN_00456920` once the result screen has sorted the score objects. The
/// mock RECEIVES this (there is no server->client builder). Payload:
/// `+0x00` dword (session value `param_1+0x1AC0`), `+0x04` dword
/// (slot-occupancy-derived counter), `+0x08..+0x1B` fields of the local
/// player's sorted score record (`+0x54..+0x6C`), `+0x1C..+0x1D` a
/// `FUN_00560E9C` tick/random word pair.
pub const OP_RESULT_SUBMIT: u16 = 1013; // 0x3F5
/// Client -> server: match-end notice from the gameplay screen's draw /
/// auto-cancel transition. Registered size 4: little-endian code
/// `4` = draw accepted, `5` = auto game cancel (one or more players
/// disconnected). The client transitions directly to the waiting-room page
/// (gameplay tick state 3, jump-table cases 4/5) while keeping the same
/// room membership, so the server must reset the room to WAITING and push
/// fresh 1007/1008 after the fade.
pub const OP_MATCH_END: u16 = 1035; // 0x40B
/// Multiplexed stage sync (0x3F7): loading-screen sync (sub 0/1/2) and, once
/// loading is complete, the gameplay command-batch channel. Sub-opcode =
/// u32 at payload[+0x00] on the loading screen (handler: loading-screen pump
/// `FUN_0044af40` case `0x3F7`):
/// * sub 0 -- slot load-complete: `+0x04` slot, `+0x08` count, `+0x0C`/`+0x10`
///   dwords copied to `app+0x6678`/`app+0x6680` + slot*0xB8; sets
///   `app2+0xD00 + slot*4 = 1` (per-slot loaded flag) when slot != `app2+0xCC`.
/// * sub 1 -- chat: `+0x04` slot, `+0x0C` NUL-terminated text; rendered via
///   `FUN_0044cd30` into the loading-screen chat window.
/// * sub 2 -- progress: `+0x04` slot, `+0x08` f32 -> `app2+0x920 + slot*4`
///   (the loading-bar value). The client sends sub 2 with its own progress
///   (~every 500 ms on the loading screen); the server answers with the
///   authoritative per-slot values.
///
/// After `1012` the client is on the gameplay screen and 1015 switches to
/// the gameplay command-batch framing parsed by `FUN_00461030` ->
/// `FUN_0048d4b0`: 8-byte header `[u8 count][u8 slot][u16 len/tag][f32 x]`
/// then `count` commands `[u8 type][u8 total_len][body...]`. The client's
/// first gameplay batch contains command `0x14` subtype `0x0a` (10) with
/// word `+4 = 0` and word `+6 = own slot` (slot-ready). The server marks
/// every occupied slot ready by broadcasting 1015 batches containing
/// `14 08 0a 00 00 00 <slot u16 LE>`; when all occupied slots are ready the
/// client's all-ready handler appends the `word +4 = 1, word +6 = 0xFFFF`
/// confirm command to its outgoing batch **and sends it to the server**
/// instead of queuing it locally (network mode skips local insertion in
/// `FUN_0045e580`). The server must send that confirm command back: on
/// receipt the wire decoder queues a local event whose `FUN_0045e580`
/// subtype 10 `word +4 == 1` branch hides the "Waiting for other players..."
/// message box (`or [msgbox+0xC], 2`) and sets `screen+8 = 1`.
pub const OP_STAGE_SYNC: u16 = 1015; // 0x3F7
/// Server -> client: player LEAVES (0x3FE). CONFIRMED by the user. Payload
/// `[u16 slot LE]`; pump `FUN_0044af40` case `0x3FE` sets the per-slot left
/// flag `app2+0x8F8 + slot*4 = 1` and renders a red (0xff0000) "<player
/// name>" line in the loading chat window (name read from the 0x47-stride
/// roster at `app+0x7563 + slot*0x47`). Do NOT send for fake players that are
/// staying; it marks them as having left.
pub const OP_PLAYER_LEAVE: u16 = 1022; // 0x3FE
/// Server -> client: local-slot latch (0x3FF; 0x42A/1066 handled the same).
/// Payload `[u16 word LE]`; pump `FUN_0044af40` case `0x3FF`/`0x42A` sets
/// `app2+0xD48 = word` and `app2+0x804 = (word == app2+0xCC)`, where
/// `app2+0xCC` is the LOCAL player's slot. The word must equal the local slot
/// (0), NOT a player count. This latch is required by the gameplay ready
/// handshake (`FUN_00464c50` returns 0 while `app2+0x800 != 0 &&
/// app2+0x804 == 0`, silently dropping ready events).
pub const OP_LOCAL_SLOT_LATCH: u16 = 1023; // 0x3FF
