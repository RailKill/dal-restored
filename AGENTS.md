# AGENTS.md

## Context & Operating Constraints

- **Context budget:** Keep responses concise, targeted, and low-noise. Do not dump entire large functions, trace unrelated C++ vtables/CRT boilerplate, or write long essays when an address, short finding, and next step suffice.
- **Probe-driven protocol testing:** Do not block on unknown packet or payload formats. When exact field offsets are not yet reversed, construct minimal, reversible **UNVERIFIED PROBE** payloads using known framing (`[u16 opcode LE][u16 payload_len LE][payload ...]`), existing server responses, or observed client packet shapes, log full hex dumps of outbound/inbound packets, and iterate from the client's runtime reaction.
- **Fast, reversible iterations:** Aim for a quick, minimal proof-of-concept change (server probe or binary patch) so you can test and iterate rapidly, without skipping instruction-length, function-boundary, or byte-offset checks.
- **WSL / Windows split:** Do not run or test Windows MFC GUI apps in WSL. Do not build for Windows. Let the user build and test changes on their own, which the user will do in the Windows host.
- **Backups & rollback:** Preserve the unmodified original binary once (e.g., `<file>.bak`) and save numbered/dated backups before each edit (e.g., `<file>.v1.bak`) so any step can be rolled back cleanly. Never list or reference these backup/rollback files in `GAME.md`, `LAUNCHER.md`, or similar RE notes; document only the current binary state.

---

## Reverse Engineering & Ghidra Workflow

1. **Triage before decompiling:** Search strings, imports/exports, symbols, and `xrefs` (`references` / `call_graph`) first to find candidate functions. Rename clear functions, globals, and variables as you go so later outputs stay readable.
2. **Decompile first, slice your attention:** Call `action: "decompile"` to understand control flow, types, and call targets, then focus analysis and output on the ~25–50 lines around the relevant branch, offset, or xref in the cached result.
3. **Summarize before moving up:** Once a helper function's role is clear, summarize its effect (inputs, side effects, return value) in 1–2 lines and drop its raw decompilation from your reasoning before inspecting callers.
4. **Disassemble within verified boundaries:** Before calling `action: "disassemble"`, check function bounds or decompile/xref context so you do not treat mid-function slices, jump targets, or adjacent code as a whole function. Use narrow ranges for custom calling conventions, inline syscalls, suspected decompiler artifacts, or exact instruction boundaries before patching, and inspect narrow raw bytes (`16`–`32` bytes) for code only when disassembly appears misaligned or crosses an unexpected boundary.
5. **Use raw memory reads for data:** Read raw bytes for lookup tables (S-boxes, CRCs), crypto constants, encoded/wide strings, headers, vtables, or verifying exact bytes before/after a patch.

---

## Documentation Scope & Patch Handoff

- **RE reference notes only (no progress/status logs):** When writing or updating `GAME.md`, `LAUNCHER.md`, or similar RE notes, record only lasting technical discoveries and reference facts that help future reverse engineering: function/global addresses and roles, struct/packet/file layouts, state machines, protocol/crypto mechanics, and active binary patches/offsets. Do **not** append session test logs, run-by-run progress updates, temporary mock-server checklists, or "next step" status blocks. Remove or overwrite superseded/contradicted notes instead of leaving stale claims behind.
- **MFC/MSVC signal vs. noise:** Expect heavy CRT startup, `CWinApp`/`CWnd` wrappers, `CString` helpers, and message maps/vtables. Anchor on unique UI strings, error dialogs, resource IDs, or API imports.
- **Patch & probe handoff:** Whenever you update a binary or server probe logic, report:
  1. Exact modified file path(s) and how changes were written/exported.
  2. Address, original bytes/instruction, patched bytes/instruction, and intended effect (for binary edits) or opcode, payload layout, and **UNVERIFIED PROBE** vs. confirmed status (for mock server replies).
  3. Lasting RE reference facts (addresses, layouts, behavior, and active patch state) recorded in the relevant RE doc (e.g., `LAUNCHER.md` for `DALPatch.run`, `GAME.md` for `DAL.run`) - omitting progress/status updates.
