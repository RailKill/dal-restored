# DAL Real Servers — Architecture & Operations

## Components

| Binary | Default port | Role |
| --- | --- | --- |
| `login_server` | 10000 | Argon2id account auth, session issuance, 3000 + 1003 redirect with session token |
| `world_server` | 10001 | Formerly the ACCOUNT server: character list/create/delete, channel list, login-session handoff |
| `game_server` | 10003 | Authenticated lobby, shared waiting rooms, hero select/loading relay |
| `patch_server` | 80 | HTTP patch/filelist server (unchanged, no DB/TUI) |
| `dal_all` | 10000/10001/10003 | All-in-one LAN/demo binary (defaults `PERSIST=0`, shared in-memory store) |
| `dalctl` | — | Central TUI, log multiplexer, process supervisor, one-shot admin CLI |

Source layout (`server/src/`):

* `domain/` — `Account`, `Session`, `CharacterRecord`, defaults (rank 1, 0 points/dishonor, CRA 30000, Cash 0, no guild).
* `storage/` — `Storage` repository trait + `SqliteStore`, `PostgresStore`, `MemoryStore`.
* `auth.rs` — Argon2id password hashing, 128-bit CSPRNG session tokens (SHA-256 hash stored), constant-time compare.
* `admin/` — newline-delimited JSON admin protocol + `AdminClient`.
* `login/`, `world/`, `game/`, `patch/` — service implementations.
* `protocol/` — framing, opcodes, payload builders, credential encode/decode.
* `config.rs` — `--persist`, `--db-url`, `--admin-*`, common flags.

## Persistence (`PERSIST`)

* Default is `PERSIST=1` on every standalone server, using `dal.sqlite` unless `--db-url` is given.
* `--db-url` accepts a SQLite path (`dal.sqlite`, `sqlite:dal.sqlite`) or `postgres://user:pass@host/db` for split-host deployments. All split servers point at the same Postgres database; server-to-server data queries are not used.
* `PERSIST=0` selects the in-memory backend. Login accepts any username/password and creates a guest account with an ephemeral starter character named after the username (created once at account creation; deleting it stays deleted until restart). Defaults: rank 1, 0 dishonor/rank points, no guild, 30,000 CRA.
* `PERSIST=1` accounts start with zero characters; players create up to 3 via client `2003`/`3003` and delete via `2004`/`3004`.
* `dal_all` defaults to `--persist 0` for LAN/demo use; pass `--persist 1 --db-url ...` to persist.
* Game rooms are ephemeral in-memory state; match submissions (`1013`) are stored in the `matches` table.

### SQLite schema (same logical tables in Postgres)

* `accounts(id, username UNIQUE, password_hash, created_at)`
* `sessions(token_hash PK, account_id FK, username, expires_at, stage, created_at)` with `stage` 0=issued, 1=world-authenticated, 2=game-authenticated.
* `characters(id, account_id FK, name UNIQUE, rank, rank_point, win, loss, dishonor_time, dishonor_point, cra, cash, guild_name, created_at)`
* `matches(id, account_id, character_name, mode, map_id, raw_payload, played_at)`

SQLite runs WAL, `foreign_keys=ON`, and a 5 s busy timeout. `sessions` tokens are only stored as SHA-256 hex digests.

Channel rows in `1004` are game-server endpoints (the client always dials port 10003). Defaults are one channel (`Channel 1` → `127.0.0.1`, capacity 100); add more rows only when additional game-server hosts exist.

## Session token handoff

`DAL.run` is patched (see `GAME.md` §1g): login puts a 16-byte random token in the unused prefix of `1003` payload; a `1003`-handler cave saves it to dedicated client memory `0x568F00` (so it survives resets of `app+0x74A4` during the world→game transition); the patched `2009` sender reads that buffer and echoes it in the credential password field. The `.text` section is marked writable in the PE header solely so the `0x568F00` token buffer can be written by the cave. The real `2009` wire layout is `[u16 flag=1][0x60 encoded credential block][36 extra bytes]`; `world`/`game` decode the block at `payload+2`. `world` validates and promotes the session to `WorldOk` (extends expiry to 12 h); `game` requires `WorldOk`, promotes to `GameOk`, and rejects concurrent duplicate use. Login credentials are never logged; protocol hexdumps require `--debug-protocol`/`DAL_DEBUG_PROTOCOL=true`.

## Admin protocol & `dalctl`

Each service binds an admin TCP listener on `127.0.0.1` by default: login `11000`, world `11001`, game `11003` (override with `--admin-port`; `0` disables). Optional `--admin-token` must match the request `token`. Requests/responses are JSON lines:

```
{"cmd":"status"}
{"ok":true,"data":{"service":"login","persist":true,"backend":"sqlite","ip":"127.0.0.1"}}
{"cmd":"subscribe_logs"}  -> streams {"event":"log","line":"..."}
```

Commands:

* `login`: `status`, `create_user {username,password}`, `delete_user {username}`, `set_password {username,password}`, `list_users`
* `world`: `status`, `list_users`, `list_characters {username}`, `create_character {username,name}`, `delete_character {username,name}`, `set_cra {username,amount,character?}`, `set_rank {username,rank,character?}`
* `game`: `status`, `list_rooms`, `kick {username|character}`, `broadcast {message}`

`dalctl` usage:

* `dalctl up` — with `--persist 1`, spawns separate `login_server`, `world_server`, `game_server` processes sharing the configured DB; with `--persist 0`, spawns one `dal_all` process so the in-memory store (accounts/sessions/characters) is shared across the three listeners. Aggregates stdout/stderr and opens the TUI. `--with-patch --game-dir <client>` also spawns `patch_server`; `--headless` prints prefixed logs instead of the TUI.
* `dalctl attach` — TUI connected to already-running admin ports (`--login`, `--world`, `--game`, `--token`).
* TUI input: the prompt shows the active target (`[login >]`, `[world >]`, `[game >]`); **Tab** cycles it and bare commands go to that server (e.g. `[login >] create_user alice secret`, then Tab to world and type `set_cra alice 50000`). Explicit prefixes (`login ...`, `world ...`, `game ...`) still work and switch the active target. Also `help`, `clear`, `quit`.
* TUI layout: colored aligned log pane on top (`[login]`, `[world]`, `[game ]` with neutral timestamps), a blank separator, the `[dalctl]` command-output pane, another blank separator, and the `[login >]` input line. Server `======` banners were removed and log tags are lowercase. The log pane has a right-side scrollbar (centered heavy `┃` idle thumb, full `█` while clicked/dragging, over a light `│` track): mouse wheel scrolls, dragging the thumb/track scrolls, PgUp/PgDn/Home/End also work. Left-dragging over log text selects it inline and copies it to the OS clipboard on release (Windows clipboard API; OSC 52 fallback elsewhere). **F2** toggles mouse capture off for terminal-native selection. Bracketed paste is enabled. Ctrl+C/Esc quits, Tab cycles target server, Up/Down recalls command history.
* Room defaults: `1007` header `room_number` is zero-based (client displays `+1`); new PVP rooms default to Random Map (`map_id = 0`, resolved to map 1/2 at `2010`); PVM defaults to map 5. Opcode `2017` (time-limit index u16) is answered with `3017` and persisted in `1007` header `+0x3A`. Refreshed `1007` packets in a room are preceded by `3011` (`map_ack` with the room's map id) so the client's forced map-list rebuild keeps the selected map instead of resetting the dropdown to Random Map on team/ready/etc. changes.
* `dalctl cmd <login|world|game> <command...>` — one-shot command printing JSON.
* `scripts/run_all_developer_test.bat` builds release binaries and calls `dalctl up` (defaults `PERSIST=0`, TUI; set `HEADLESS=1` for plain aggregated logs, `PERSIST=1`/`DB_URL` for persistence).

## Notes / limits

* Transport is plaintext by design for now; use Tailscale/VPN or a future TLS relay for untrusted networks. The legacy client has no TLS stack.
* Thread-per-connection networking and synchronous storage remain; the service/storage split is in place for a later `tokio` + connection-pool migration.
* Guilds and friends are not implemented in storage yet; old demo/fake social data was removed.
* Gameplay match outcome parsing is not complete: `1013` raw submissions are recorded in `matches`, while profile CRA/rank changes come from admin commands (and character create/delete is fully persisted).
