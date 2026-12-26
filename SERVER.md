# DAL Real Servers — Architecture & Operations

## Components

| Binary | Default port | Role |
| --- | --- | --- |
| `login_server` | 10000 | Argon2id account auth, session issuance, 3000 + 1003 redirect with session token |
| `world_server` | 10001 | Formerly the ACCOUNT server: character list/create/delete, channel list, login-session handoff |
| `game_server` | 10003 | Authenticated lobby, shared waiting rooms, hero select/loading relay |
| `patch_server` | 10002 | HTTP patch/filelist server (client reads `PATCH_PORT` from `DUEL.INI`; no DB/TUI) |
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
* Game rooms are ephemeral in-memory state; match submissions (`1013`) are stored in the `matches` table. A PLAYING room keeps a match roster snapshot (including departed players) for result-screen data until all active players submit `1013`; it is then reset to WAITING with only active members, all ready flags cleared, and host transferred if the previous host left. Waiting-room and pre-game/gameplay all-chat (`1021`, channel 2) is broadcast to all room members; team chat is team-only; loading-screen chat (`1015` sub-1, channel flag at `+0x08`) is broadcast by its channel flag (0=team, non-zero=all) with the sender included. Closing slots reduces the `1006` row's `players_max`. A 250 ms watchdog enforces hard PLAYING caps (2 h PVP / 12 h PVM from gameplay entry), sends targeted `3026` system-chat warnings (10m/5m/1m/10s for PVP; 1h/10m/5m/1m/10s for PVM), force-exits affected players with `3008`, resets the room to WAITING, and pushes a waiting-room `1021` timeout notice; a player leaving after gameplay entry also arms a 45 s result-completion deadline.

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

Each service binds an admin TCP listener on `127.0.0.1` by default: login `11000`, world `11001`, game `11003` (override with `--admin-port`; `0` disables). Optional `--admin-token` must match the request `token`. Requests/responses are JSON lines. In `dal_all` (one process, three admin ports, one shared in-process log bus) each `subscribe_logs` stream filters to lines tagged for its own service (`login`/`world`/`game`), so attached `dalctl` consoles do not see or mislabel other services' logs; `OP_CHANNEL_LIST` (1004) is emitted only by the world service.

```
{"cmd":"status"}
{"ok":true,"data":{"service":"login","persist":true,"backend":"sqlite","ip":"127.0.0.1"}}
{"cmd":"subscribe_logs"}  -> streams {"event":"log","line":"..."}
```

Commands:

* `login`: `status`, `create_user {username,password}`, `delete_user {username}`, `set_password {username,password}`, `list_users`, `set_verbose {enabled}`, `shutdown` (alias `kick_all`) — shuts down all tracked client sockets for graceful disconnect
* `world`: `status`, `list_users`, `list_characters {username}`, `create_character {username,name}`, `delete_character {username,name}`, `set_cra {username,amount,character?}`, `set_rank {username,rank,character?}`, `set_verbose {enabled}`, `shutdown` (alias `kick_all`) — shuts down all tracked client sockets for graceful disconnect
* `game`: `status`, `list_rooms`, `kick {username|character}`, `broadcast {message}`, `set_verbose {enabled}`, `shutdown` (alias `kick_all`) — shuts down all connected game/lobby client sockets for graceful disconnect
* `set_verbose` (alias `verbose`) toggles runtime protocol payload hexdumps via the shared log atomic; `status` includes `verbose`. Credential/token-bearing payloads (`2000`, `2009`, `1003`) are always replaced by a `<payload redacted ...>` line even in verbose mode. Startup flag: `--debug-protocol` / `DAL_DEBUG_PROTOCOL=true` (also `dalctl up --verbose`).
* `subscribe_logs` first replays an atomic snapshot of the server process's bounded in-memory log ring (`RING_CAPACITY = 10_000` lines in `log.rs`, shared per process so `dal_all` filters by service on both replay and live lines), then streams live lines with no gap or duplicate. `dalctl attach` consoles therefore show the current server run from the start; a slow subscriber never blocks logging.

`dalctl` usage:

* `dalctl up` — with `--persist 1`, spawns separate `login_server`, `world_server`, `game_server` processes sharing the configured DB; with `--persist 0`, spawns one `dal_all` process so the in-memory store (accounts/sessions/characters) is shared across the three listeners. Aggregates stdout/stderr and opens the TUI. `--with-patch --game-dir <client>` also spawns `patch_server` (default `--patch-port 10002`); `--headless` prints prefixed logs instead of the TUI. `--ip <addr>` and `--channel-ips <list>` override the advertised world/game IPs (passed through to the spawned servers; used by `DAL_Restored_Local.exe` to advertise the host's LAN IP). `--bind <addr>` (env `DAL_BIND`, default `0.0.0.0`; also accepted by every server and `patch_server`) controls the client-facing listener bind address; `127.0.0.1` keeps local play loopback-only. `--verbose` enables payload hexdumps at startup, and `--log-file <path>` tees raw output to a size-rotated file (10 MB × 5).
* `dalctl attach` — TUI connected to already-running admin ports (`--login`, `--world`, `--game`, `--token`). Used by the launcher's **Open dalctl Console** button (only one attach console per launcher session).
* On quit/Ctrl+C `dalctl up` sends `shutdown` to the three admin endpoints before killing its children so connected clients close their sockets instead of waiting for a timeout.
* TUI input: the prompt shows the active target (`[login >]`, `[world >]`, `[game >]`); **Tab** cycles it and bare commands go to that server (e.g. `[login >] create_user alice secret`, then Tab to world and type `set_cra alice 50000`). Explicit prefixes (`login ...`, `world ...`, `game ...`) still work and switch the active target. TUI-local commands: `verbose on|off` broadcasts `set_verbose` to all three services, `settings` prints their `status` (including `persist`/`backend`/`verbose`); also `help`, `clear`, `quit`.
* TUI layout: colored aligned log pane on top (`[login]`, `[world]`, `[game ]` with neutral timestamps), a blank separator, the `[dalctl]` command-output pane, another blank separator, and the `[login >]` input line. Server `======` banners were removed and log tags are lowercase. The log pane has a right-side scrollbar (centered heavy `┃` idle thumb, full `█` while clicked/dragging, over a light `│` track): mouse wheel scrolls, dragging the thumb/track scrolls, PgUp/PgDn/Home/End also work. Left-dragging over log text selects it inline and copies it to the OS clipboard on release (Windows clipboard API; OSC 52 fallback elsewhere). **F2** toggles mouse capture off for terminal-native selection. Bracketed paste is enabled. Ctrl+C/Esc quits, Tab cycles target server, Up/Down recalls command history.
* Quick Join (`2018`): filters waiting rooms by mode, no-password, rank allowance, requested **Rank restriction** flag at `+0` (word 1 = require a real rank restriction, word 0 = require unrestricted `0/0` or `1..=100`), and PVP **Random Team** flag at `+15` matching the room's setting.
* Room defaults: `1007` header `room_number` is zero-based (client displays `+1`); new PVP rooms default to Random Map (`map_id = 0`, resolved at `2010` among 1/2/3/4); PVP accepts map ids 0/1/2/3/4 (First Blood, Bridgehead, InnerShrine, Neo Frontier); PVM defaults to map 5 and accepts 5/6/7. PVM map changes rewrite every slot team byte to the map camp (`Room::sync_teams`); PVM map 5 Darkness = camp 0, maps 6/7 Light = camp 1. Switching modes into PVP resets slots to default team halves. Opcode `2017` (time-limit index u16) is answered with `3017` and persisted in `1007` header `+0x3A`. Refreshed `1007` packets in a room are preceded by `3011` (`map_ack` with the room's map id) so the client's forced map-list rebuild keeps the selected map instead of resetting the dropdown to Random Map on team/ready/etc. changes.
* `dalctl cmd <login|world|game> <command...>` — one-shot command printing JSON.
* `scripts/run_all_developer_test.bat` builds release binaries and calls `dalctl up` (defaults `PERSIST=0`, `PATCH_PORT=10002`, TUI; set `HEADLESS=1` for plain aggregated logs, `PERSIST=1`/`DB_URL` for persistence).

`patch_server` rebuilds `FILELIST.DAT` from `--game-dir` on every request (writing an inspection copy to `FILELIST.DAT`/`--filelist`) instead of serving a cached manifest, because the launcher rewrites `DUEL.INI` on every launch and stale manifests would trigger verification loops after upgrades. `--duel-ini <path>` (passed by `dalctl up --patch-duel-ini`) makes both the `DUEL.INI` fallback download and its `FILELIST.DAT` entry use a joiner-facing file rendered with the host's advertised LAN IP and ports, instead of the host's local `127.0.0.1` copy; request logs include the peer address.

## Notes / limits

* Transport is plaintext by design for now; use Tailscale/VPN or a future TLS relay for untrusted networks. The legacy client has no TLS stack.
* Thread-per-connection networking and synchronous storage remain; the service/storage split is in place for a later `tokio` + connection-pool migration.
* Guilds and friends are not implemented in storage yet; old demo/fake social data was removed.
* Gameplay match outcome parsing is not complete: `1013` raw submissions are recorded in `matches`, while profile CRA/rank changes come from admin commands (and character create/delete is fully persisted).
* Gameplay `1015` relay policy (`gameplay_relay_decision` in `server/src/game/server.rs`): the client does not apply network-mode actions locally, so accepted commands are echoed to the sender and broadcast to the rest of the room. To prevent N-player multiplication of client-simulated world results, `0x07` ground-item drops and `0x0a`/`0x0b` XP/gold rewards are accepted only from the current room host (`room.host_client`, updated by existing host transfer on leave/disconnect); `0x0d` item acquisition is accepted only from the sender whose `local_slot` matches payload byte `+2`; `0x14` subtype `4` pickup interaction only from the sender whose local slot matches payload word `+6`. Non-authoritative copies are dropped with a `[game] dropped gameplay 1015 ...` log line. Other commands, including player-vs-player damage `0x06`, remain relayed from their sender unchanged. Special-control commands are server-authoritative:
* `0x14` subtype `7` pause/resume: server validates actor slot and paused state; one pause per player per match (solo PVM and tutorial/practice are unlimited), any active player may resume, server never auto-resumes, invalid/repeated pause attempts are dropped and the sender gets a targeted `3026` system-chat notice.
* `0x14` subtype `9` draw: server validates action/slot; one draw request per player per match (initiating action 1 consumes the request; accepting/declining another player's draw does not); one pending draw at a time; completion requires all active occupied slots to accept (requester auto-counted); a decline/timeout clears the pending request and is relayed to all; pending request timeout broadcasts action 3.
* `1035` (`0x40B`) match-end notice (4-byte payload 4=draw, 5=auto game cancel): points from client-reported draw/auto-cancel transitions; server resets the room from PLAYING to WAITING (clears match snapshot/ready/hero/loading/result/draw/pause/deadline state, keeps active members) and pushes fresh `1007`/`1008` + `1006` list after the ~1 s client fade; a 2 s fallback timer covers missing notices.

## Launchers (`launcher/`)

`launcher/` builds one Windows binary (`dal-launcher`), packaged under two names by `xtask`:

* **`DAL_Restored_Local.exe`** — opens a Win32 dialog (single instance per Windows session, named mutex `Local\DAL_Restored_Local_Launcher`):
  * **Adapter selection / LAN IP**: enumerates IPv4 adapters with `GetAdaptersInfo` (XP–11), filters loopback/APIPA, and ranks physical Ethernet/Wi-Fi with a gateway/private address above VPN/virtual adapters (`TAP`, `TUN`, `WireGuard`, `OpenVPN`, `Eddie`, `Wintun`, `Hyper-V`, `VMware`, `VirtualBox`, `WSL`, etc.). An editable IPv4 field plus dropdown lets the user pick an adapter or type an address. The chosen IP is only advertised in `1003`/`1004` (LAN hosting binds `0.0.0.0`, default; local play binds `127.0.0.1`); changing it requires stopping and restarting hosting.
  * **Window layout**: a top primary **Play Local (single PC, 127.0.0.1 only)** button, then **Host LAN Server** (LAN IP/adapter, SQLite checkbox, Start Hosting LAN Server, initial **Launch game client on this PC** checkbox), **Join LAN Server**, collapsed-style **Advanced ports** (`LOGIN/WORLD/GAME/PATCH`), and **Allow LAN Through Firewall** / **Cancel**. The hosting view shows status, a monospace (`Consolas`, fallback default) read-only live log pane, and buttons **Launch game client**, **Open dalctl Console**, **Stop hosting**, **Allow LAN Through Firewall**.
  * **Play Local**: writes `client/DUEL.INI` for `127.0.0.1` + chosen ports, starts servers with `--bind 127.0.0.1 --ip 127.0.0.1 --channel-ips 127.0.0.1`, skips LAN advertisement, and auto-launches the game client. Loopback-only listeners avoid LAN exposure and the Windows firewall prompt.
  * **Host LAN Server**: writes `client/DUEL.INI` with `127.0.0.1` + chosen ports for a local client, switches to the hosting view, and starts a worker thread. The worker renders a joiner-facing `data/DUEL.JOINER.INI` with the advertised LAN IP/ports, then spawns `server/dalctl.exe up --headless --persist 0|1 --login-port/--world-port/--game-port/--patch-port ... --ip <lan-ip> --channel-ips <lan-ip> --bind 0.0.0.0 --with-patch --game-dir <client> --patch-duel-ini data/DUEL.JOINER.INI` with piped stdout/stderr (tee'd to the dialog log and `logs/server.log`, cwd `data/`). With persistence enabled it passes `--db-url <root>/data/dal.sqlite`. Hosting lifetime is independent of the game client: the client is launched on demand by the **Launch game client** button (or the initial checkbox) and may be relaunched after it exits; client exit does not stop the servers. Only **Stop hosting**, window close confirmation, or a supervisor failure stops servers; the job object uses `KILL_ON_JOB_CLOSE`. **Open dalctl Console** attaches a live TUI (history replayed by its admin endpoints). **Allow LAN Through Firewall** adds inbound rules for the five server binaries (`patch_server`, `dal_all`, `login_server`, `world_server`, `game_server`).
  * **Port preflight/readiness**: port checks use the passive TCP listener table (`GetExtendedTcpTable`) rather than connect probes, so waiting for servers to come up does not open/close short-lived client sockets or produce spurious `connection from`/`10053` log lines. TCP-connect probing remains only as a fallback if the table API fails.
  * **Leftover server cleanup**: before starting hosting, the launcher enumerates TCP listeners on the configured ports (`GetExtendedTcpTable`), considers only known server basenames (`dal_all.exe`, `patch_server.exe`, `login_server.exe`, `world_server.exe`, `game_server.exe`) whose image path is under this installation's `server/`, sends admin `shutdown`, then terminates any survivors. Unrelated or other-installation port owners are logged and left alone (hosting then reports the port conflict).
  * **Open dalctl Console**: spawns `server/dalctl.exe attach --login 127.0.0.1:11000 --world 127.0.0.1:11001 --game 127.0.0.1:11003` in a new console window for the full TUI (live logs plus replay of the current server run from the admin log ring, Tab-target admin commands, command history, `verbose on|off`, `settings`). Only one attach console may run at a time; closing it does not stop the servers.
  * **Join LAN Server**: accepts an IPv4 literal or hostname, resolves it to IPv4 in the launcher (the client only accepts `inet_addr` literals), preflights TCP to the host's patch + login ports, writes `DUEL.INI`, closes the dialog, and launches the client without local servers. Before showing/using the dialog `ensure_client` verifies SHA-256 of `client/DAL.exe`, `DALPatch.run`, and `DAL.run` against the release constants in `launcher/src/main.rs` (kept in sync with `xtask/src/patch.rs`) and rejects mismatched/older client folders with a clear message.
  * **Allow LAN Through Firewall**: re-launches itself elevated (`--firewall-helper <root>`) and adds inbound program-scoped rules for `patch_server.exe`, `dal_all.exe`, `login_server.exe`, `world_server.exe`, `game_server.exe`. Paths have the `\\?\` verbatim prefix stripped before being passed to netsh. Vista+ uses `netsh advfirewall ... profile=private,domain`; XP/2003 uses the legacy `netsh firewall add allowedprogram ... scope=SUBNET` syntax. The helper checks elevation, logs every netsh command/stdout/stderr to `logs/launcher.log`, and writes per-rule failures to `logs/firewall-error.txt` for the error dialog. (Play Local does not need these rules because it binds loopback only.)
  * **Advanced ports**: `LOGIN_PORT` 10000, `WORLD_PORT` 10001, `GAME_PORT` 10003, `PATCH_PORT` 10002 (see `GAME.md` §1h and `PATCHER.md`).
  * **Stop hosting / Close**: the hosting view's **Stop hosting** button stops the servers and returns to the main form (window stays open). The window X while hosting asks for confirmation, stops hosting, and closes the launcher; both paths send admin `shutdown` to kick all clients and terminate the job (including the local game client).
  * Current release is plaintext (pre-TLS); the dialog shows a warning when persistence is relevant.
* **`DAL_Restored_Online.exe`** — no local servers; reads `launcher.toml` `[online]` (`host`, four ports; hostname/IPv4; empty host disables unless compiled `DAL_ONLINE_HOST` is set), resolves to IPv4, renders `DUEL.INI`, launches the client.
* **`DUEL.INI` ownership:** the launchers render `client/DUEL.INI` from `client/DUEL.INI.template` on every run (`{LOGIN_SERVER}`, `{PATCH_SERVER}`, `{LOGIN_PORT}`, `{WORLD_PORT}`, `{GAME_PORT}`, `{PATCH_PORT}`). `DALPatch.run` is patched to ignore `DUEL.INI` MD5 mismatches, so per-client IP/port differences are allowed while `DALPatch.run`/`DAL.exe` verification stays active (release versions must match between host and joiners).
* **Dev options / console:** `--root <dir>` (or `DAL_RESTORED_ROOT`; default = exe directory), `--mode local|online` (default inferred from exe filename), `--console` (best-effort stderr logging). Debug builds (`cargo xtask stage`) keep the console subsystem, title it `DAL Restored launcher [debug build]`, print a banner + launcher log lines to it; release builds are GUI-subsystem with no console window. Runtime logs under `<root>/logs/launcher.log`; per-session server output in `<root>/logs/server.log`. Both roll at 10 MB with 5 retained files (`.1`…`.5`, via `launcher/src/rotation.rs`); `server.log` starts each hosting session with a header line (timestamp/ports/bind mode/persist). `dalctl up --log-file` uses the same 10 MB × 5 rotation.

## Release build & packaging (`xtask`)

The repo is a Cargo workspace (`server`, `launcher`, `xtask`) with `.cargo/config.toml` setting the target directory to `server/target`. Patched client files (`DAL.run`, `DALPatch.run`, `PACK/DATA_PACK.DRP`, `PACK/STRING.DRP`, `PACK/INNERSHRINE_MAPINFO.DRP`, `PACKAGELIST.DRL`) are reproduced from pristine originals in `tools/pristine/` by the patch pipeline in `xtask` (see `GAME.md` §1h and `PATCHER.md`); `STRING.DRP` carries the mode-0 map-list expansion (InnerShrine key 3, Neo_Frontier key 4, `LOAD_MAPCOUNT = 4`; classic Frontier left out because its 1.54 terrain format is incompatible).

```
cargo xtask patch            # regenerate client/DAL.run + client/DALPatch.run from pristine
cargo xtask patch --check    # verify working client binaries match the pipeline
cargo xtask stage            # assemble the runnable Windows layout in dist/dev (debug build)
cargo xtask package-client --version v0.1.0 --out dist
cargo xtask package-server --triple x86_64-pc-windows-msvc --version v0.1.0 --out dist
cargo xtask package --version v0.1.0 --out dist
```

* `stage` copies the patched client, server binaries and both launcher names (`DAL_Restored_Local.exe` / `DAL_Restored_Online.exe`) into `dist/dev` and hardlinks the large asset directories, so the real layout can be tested without packaging.
* `package-client` builds `dal-restored-<version>-windows-x64.zip` (`client/`, `server/`, both launchers, `launcher.toml`, `README.txt` copied from `launcher/END_USER_README.txt`; excludes `*.bak`, `SAVE`, `XTrap`, cached `FILELIST.DAT`).
* `package-server` builds `dal-servers-<version>-<linux-x64|linux-arm64|windows-x64|macos-arm64|macos-x64>.zip`.
* `.github/workflows/release.yml` runs the same `xtask` commands on `v*` tag pushes (and `workflow_dispatch`), then creates/updates a **draft** GitHub Release with all zips attached. Publishing is manual.
