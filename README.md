# DAL Restored

<p align="center">
  <img src="assets/images/logo_alt.png" alt="DAL Restored Logo" /><br/>
  <i>Still in development. Open, locally playable, and fully unlocked.</i>
</p>

Unofficial community preservation project for **Darkness and Light SEA**;
a Rust implementation of game servers plus Windows launchers and
patches so the original game client can still be played with all the
available heroes and maps. Reverse-engineered with Ghidra and a
locally hosted Qwen4-35B-A3B, with Deepseek Flash-V4.1-Flash-1214 for
more complex problems. Pi coding agent was used.

<p align="center">
  <img width="400" alt="Screenshot of PVP mode in the DAL client." src="https://github.com/user-attachments/assets/edefea4f-b310-4724-9edd-c59a3c0b55fa" />
  <img width="400" alt="Screenshot of PVM mode in the DAL client." src="https://github.com/user-attachments/assets/22d190d6-6477-4885-8fde-dc6d26d95a9c" />
</p>


## Play

1. Go to the [Releases](https://github.com/RailKill/dal-restored/releases) page
   and download the latest `dal-restored-<version>-windows-x64.zip`.
2. Extract the whole archive to a writable folder (not `Program Files`).
3. Run `DAL_Restored_Local.exe` as administrator:
   - **Play Solo**: Completely offline, for Practice or PVM mode.
   - **Host a LAN Server** or **Join a LAN Server**.
   - Use **Allow LAN Through Firewall** once on the host PC if blocked.

<p align="center">
  <img width="400" alt="Screenshot of the local launcher's main view." src="https://github.com/user-attachments/assets/8932c982-6790-4e59-bff0-3179e237bf99" />
  <img width="400" alt="Screenshot of the local launcher's server host view." src="https://github.com/user-attachments/assets/d731d5c1-c51b-4012-afcc-7e7b04abf2a9" />
</p>


## Current State

Do not interact with friendlist, guilds, blocklist, and CRA shop. The current
server build does not respond to those requests yet and your client will
wait indefinitely. This project restores heroes and maps that were
in-development at the time. Feedback and further playtesting is needed.
See release notes for detailed implementations and improvements from the
original client.

> [!CAUTION]
> Do not host the current release for public play on the internet just yet.
> Key features are still missing, there is no server-side validation and there
> is no TLS functionality in the original client, packets are not encrypted
> over the wire. For now, only play with people you trust via LAN, or online
> through a virtual network like Radmin VPN which supports many devices
> for free.


## Roadmap

- [ ] Shop (excluding Hero cards as they are all unlocked by default)
- [ ] Friends
- [ ] Guilds
- [ ] Blocking and muting
- [ ] Hero preview for Glam, Golsagh, and Illaroam
- [ ] Server-side simulation and validation of game matches
- [ ] Proper CRA, points, rewards calculation and awarding
- [ ] Win/loss tracking
- [ ] Applying and enforcing dishonor points
- [ ] Relay server to wrap game connection in TLS
- [ ] Webpage for self-service user account registration
- [ ] Public SEA server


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
