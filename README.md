# DAL Restored

Rust reimplementation of the Darkness and Light servers, plus Windows launchers
for the original (patched) game client.

```
server/    login/world/game/patch servers + dalctl supervisor
launcher/  DAL_Restored_Local.exe / DAL_Restored_Online.exe sources
xtask/     reproducible client patching, staging, packaging
client/    game client files
tools/     pristine client binaries used by the patch pipeline
```

## Quick start (Windows)

Requirements: Rust toolchain, Windows host for launcher/client testing.

Run the full stack the way users do:

```
cargo xtask stage
dist\dev\DAL_Restored_Local.exe
```

`stage` builds debug `server/` + `launcher/` binaries, regenerates the patched
client from `tools/pristine/` into `dist/dev/client/`, and assembles the
release-like layout with both launchers. Use **Host Local Server** to start
servers and the game, or **Join LAN Server** to connect to another host.
Server logs appear in the hosting window and in `dist/dev/logs/server.log`.
Use **Open dalctl Console** for the full admin TUI.

Server-only development (TUI, logs, admin commands):

```
scripts\run_all_developer_test.bat
```

This builds release server binaries and runs `dalctl up` with the TUI.
Defaults: `PERSIST=0`, login 10000, world 10001, game 10003, patch 10002.
Set `HEADLESS=1` for plain logs, `PERSIST=1` for SQLite persistence.

## Common commands

```
cargo xtask patch           # regenerate client/DAL.run + DALPatch.run from pristine
cargo xtask patch --check   # verify working client binaries match the patch pipeline
cargo xtask stage           # runnable dev layout in dist/dev
cargo xtask package --version v0.1.0 --out dist   # release zips
cargo test -p dal-servers
```

Client binary/data edits go in `xtask/src/patch.rs` (never hand-edit `client/DAL.run`,
`client/DALPatch.run`, or `client/PACK/DATA_PACK.DRP`). See `GAME.md`, `PATCHER.md`, and `SERVER.md` for
technical notes, and `launcher/END_USER_README.txt` for end-user instructions.
