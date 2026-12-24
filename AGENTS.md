# AGENTS.md

## Context & Operating Constraints

- **Context budget:** Keep responses concise, targeted, and low-noise. Do not dump entire large functions, trace unrelated C++ vtables/CRT boilerplate, or write long essays when an address, short finding, and next step suffice.
- **Probe-driven protocol testing:** Do not block on unknown packet or payload formats. When exact field offsets are not yet reversed, construct minimal, reversible **UNVERIFIED PROBE** payloads using known framing (`[u16 opcode LE][u16 payload_len LE][payload ...]`), existing server responses, or observed client packet shapes, log full hex dumps of outbound/inbound packets, and iterate from the client's runtime reaction.
- **Fast, reversible iterations:** Aim for a quick, minimal proof-of-concept change (server probe or binary patch) so you can test and iterate rapidly, without skipping instruction-length, function-boundary, or byte-offset checks.
- **WSL / Windows split:** Do not run or test Windows MFC GUI apps in WSL. Do not build for Windows. Let the user build and test changes on their own, which the user will do in the Windows host.
- **Reproducible client patches (`xtask`):** The repo is a Cargo workspace (`server`, `launcher`, `xtask`); `.cargo/config.toml` sets the target directory to `server/target` and adds the `cargo xtask` alias. Tracked pristine originals live in `tools/pristine/` (`DAL.run`, `DALPatch.run`, and `DATA_PACK.DRP` are all applied by the xtask patch pipeline). **Never hand-edit `client/DAL.run` or `client/DALPatch.run`**, and do not create `.bak`/numbered backups for them. All client binary changes are declared as named byte patches in `xtask/src/patch.rs` (`legacy.rs` holds the pre-port-patch spans derived once from pristine; add new changes explicitly in `patch.rs`). After adding/changing a patch, update the expected `PATCHED_DAL_RUN_SHA` / `PATCHED_DAL_PATCH_SHA` constants, run `cargo xtask patch`, verify with `cargo xtask patch --check`, and document the offsets/effects in `GAME.md` and/or `PATCHER.md`. `xtask stage`/`package-*` regenerate patched binaries from `tools/pristine/` directly, so release zips never depend on the working `client/` binaries.
- **Backups & rollback (non-client files):** For files not covered by the xtask patch pipeline, preserve the unmodified original once before a manual edit (e.g. in `/tmp`, or an untracked `<file>.bak` for throwaway experiments) so the step can be rolled back cleanly. Never list or reference backup/rollback files in `GAME.md`, `PATCHER.md`, or similar RE notes; document only the current binary state and the reproducible patch entries.

---

## Workspace, Launchers & Release Tooling

- **`server/`** — server binaries (`dalctl`, `dal_all`, `login_server`, `world_server`, `game_server`, `patch_server`). `scripts/run_all_developer_test.bat` remains the quick server-dev/TUI launcher (default `PATCH_PORT=10002`).
- **`launcher/`** — Windows-only launcher crate (`dal-launcher`), staged/packaged as `DAL_Restored_Local.exe` (Host/Join LAN dialog, local server lifecycle) and `DAL_Restored_Online.exe` (endpoint from `launcher.toml` / compiled `DAL_ONLINE_HOST`). Launchers render `client/DUEL.INI` from `client/DUEL.INI.template`; the client only accepts IPv4 literals (`inet_addr`), so hostname resolution happens in the launcher. Current release phase is plaintext (pre-TLS); relay/TLS is future work.
- **`xtask/`** — `cargo xtask patch [--check]`, `cargo xtask stage [--release]` (dev layout in `dist/dev`), `cargo xtask package-client`, `cargo xtask package-server [--triple ...]`, `cargo xtask package [--version vX]`. See `SERVER.md` for commands. Full integration testing is `cargo xtask stage` then running `dist/dev/DAL_Restored_Local.exe` on the Windows host.
- **Releases / CI:** `.github/workflows/release.yml` builds client + server zips on `v*` tag pushes (and `workflow_dispatch`) and creates/updates a **draft** GitHub Release. **Do not create or push git tags, trigger workflow runs, or publish/upload releases unless the user explicitly asks.** Versioning is independent semver (`v0.1.0` style), not tied to the legacy client's version resources.
- **Ignored build outputs:** `dist/`, `logs/`, `data/`, `server/target/`, cached `FILELIST.DAT`; never commit these. Tracked inputs that belong in releases: `tools/pristine/*`, `client/DUEL.INI.template`, `launcher.toml`, `launcher/END_USER_README.txt` (shipped as `README.txt`).

---

## Reverse Engineering & Ghidra Workflow

1. **Triage before decompiling:** Search strings, imports/exports, symbols, and `xrefs` (`references` / `call_graph`) first to find candidate functions. Rename clear functions, globals, and variables as you go so later outputs stay readable.
2. **Decompile first, slice your attention:** Call `action: "decompile"` to understand control flow, types, and call targets, then focus analysis and output on the ~25–50 lines around the relevant branch, offset, or xref in the cached result.
3. **Summarize before moving up:** Once a helper function's role is clear, summarize its effect (inputs, side effects, return value) in 1–2 lines and drop its raw decompilation from your reasoning before inspecting callers.
4. **Disassemble within verified boundaries:** Before calling `action: "disassemble"`, check function bounds or decompile/xref context so you do not treat mid-function slices, jump targets, or adjacent code as a whole function. Use narrow ranges for custom calling conventions, inline syscalls, suspected decompiler artifacts, or exact instruction boundaries before patching, and inspect narrow raw bytes (`16`–`32` bytes) for code only when disassembly appears misaligned or crosses an unexpected boundary.
5. **Use raw memory reads for data:** Read raw bytes for lookup tables (S-boxes, CRCs), crypto constants, encoded/wide strings, headers, vtables, or verifying exact bytes before/after a patch.

---

## Documentation Scope & Patch Handoff

- **RE reference notes only (no progress/status logs):** When writing or updating `GAME.md`, `PATCHER.md`, `SERVER.md`, or similar notes, record only lasting technical discoveries and reference facts that help future work: function/global addresses and roles, struct/packet/file layouts, state machines, protocol/crypto mechanics, active binary patches/offsets, and build/packaging facts. Do **not** append session test logs, run-by-run progress updates, temporary mock-server checklists, or "next step" status blocks. Remove or overwrite superseded/contradicted notes instead of leaving stale claims behind.
- **MFC/MSVC signal vs. noise:** Expect heavy CRT startup, `CWinApp`/`CWnd` wrappers, `CString` helpers, and message maps/vtables. Anchor on unique UI strings, error dialogs, resource IDs, or API imports.
- **Patch & probe handoff:** Whenever you update a binary patch or server probe logic, report:
  1. Exact modified file path(s) and how changes were written/exported (for client binaries: the `xtask/src/patch.rs` entry and `cargo xtask patch` output).
  2. Address, original bytes/instruction, patched bytes/instruction, and intended effect (for binary edits) or opcode, payload layout, and **UNVERIFIED PROBE** vs. confirmed status (for mock server replies). State whether binary patches are runtime-verified on Windows or only byte/disassembly-verified.
  3. Lasting RE reference facts (addresses, layouts, behavior, and active patch state) recorded in the relevant doc (`PATCHER.md` for `DALPatch.run`, `GAME.md` for `DAL.run`, `SERVER.md` for server/launcher/packaging) — omitting progress/status updates.
