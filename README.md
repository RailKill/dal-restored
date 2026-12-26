# DAL Restored

Still in development. Open, locally playable, and fully unlocked.

Unofficial community preservation project for **Darkness and Light SEA**: a
Rust implementation of game servers, plus Windows launchers and
patches so the original game client can still be played with all the
available heroes and maps.


## Play

1. Go to the [Releases](https://github.com/RailKill/dal-restored/releases) page
   and download the latest `dal-restored-<version>-windows-x64.zip`.
2. Extract the whole archive to a writable folder (not `Program Files`).
3. Run `DAL_Restored_Local.exe`:
   - **Play Solo**: Completely offline, for Practice or PVM mode.
   - **Host a LAN Server** or **Join a LAN Server**.
   - Use **Allow LAN Through Firewall** once on the host PC if blocked.

Do not interact with friendlist, guilds, blocklist, and shop. The server
does not respond to those requests yet and your client will wait indefinitely.


## Current State
Do not host the current release for public play on the internet just yet
Key features are still missing, there is no server-side validation and there
is no TLS functionality in the original client, packets are not encrypted
over the wire.

For now, only play with people you trust via LAN, or online through
a virtual network like Radmin VPN which supports many devices for free.

This project restores heroes and maps that were in-development at the time.
Feedback and playtesting is needed. See release notes for detailed
implementations and improvements from the original client.


## Roadmap

- Shop (excluding Hero cards as they are all unlocked by default)
- Friends
- Guilds
- Blocking and muting
- Hero preview for Glam, Golsagh, and Illaroam
- Server-side simulation and validation of game matches
- Proper CRA, points, rewards calculation and awarding
- Win/loss tracking
- Applying and enforcing dishonor points
- Webpage for user account registration
- Public SEA server


## Development

`cargo xtask stage` builds the servers and launchers, regenerates the patched
client from `tools/pristine/`, and writes `dist/dev`. Run
`dist/dev/DAL_Restored_Local.exe` on Windows to test the full stack.

```sh
cargo test -p dal-servers
cargo xtask stage --release           # runnable dev layout in dist/dev
cargo xtask package --version v0.1.0  # release zips
```

Other useful commands:

```sh
cargo xtask patch          # regenerate DAL.run + DALPatch.run from pristine
cargo xtask patch --check  # verify client binaries match the patch pipeline
```

Client binary/data changes go in `xtask/src/patch.rs`; never hand-edit
`client/DAL.run`, `client/DALPatch.run`, or files under `client/PACK/`. See
`GAME.md`, `PATCHER.md`, and `SERVER.md` for technical notes.
