# DALPatch.run — Reverse Engineering Notes

* **Binary:** `DALPatch.run` (32-bit MFC app, VS2003/VC7, image base `0x00400000`)
* **PDB:** `\DNLProject_SG_20070821\Obj\PDB\DNLPatch_GameRelease.pdb`
* **Pristine SHA-256:** `5a4513a12f26622977af89094a264969adfc0d36208a0a9e5376a879e6db8937` (tracked at `tools/pristine/DALPatch.run`)
* **Pristine MD5:** `c346e3fb730b56e5272d7b54af4ec7f7`
* **Current patched SHA-256:** `36eb50a609b654c67b47554581096cf40518321944e7d0775dbf685590dd1dd8` (MD5 `3adbfeeadb8f17c58ce99c640c1f2caf`)
* **Reproducible patch source:** `xtask/src/patch.rs` (applied to `tools/pristine/DALPatch.run`; output pinned by the SHA above)

`DAL.exe` (53 KB) spawns `DALPatch.run` via `CreateProcess`; `DALPatch.run` handles startup configuration, file verification/patching, and launching `DAL.run` with `"go"`.

---

## 1. Startup, Connection & HTTP Layer

### Startup & INI (`FUN_0040af60`, 1529 B)
* `GetCurrentDirectoryA` is stored at `this+0xa8` (used with `SetCurrentDirectoryA`).
* Opens `<root>\DUEL.INI` (`"rb"`); missing file yields error `0x6b`.
* Reads `DUEL.INI` via `GetPrivateProfileStringA`:
  * `[INFO] PATCH_SERVER` → `this+0x1c0`
  * `[INFO] ROOT_PATH` → `this+0x1c4` (e.g., `.\DAL\DAL_OBT_SG`)
  * `[INFO] CONNECT` → if prefix is `"FTP"`, sets `this+0x918 = 1` (FTP mode), else HTTP mode (`0`)
  * `[INFO] USER` / `[INFO] PASS` / `[INFO] LANGUAGE` → `this+0x91c` / `this+0x920` / `this+0x924`
  * `[PATCH] NOTICE_URL` / `[PATCH] HOMEPAGE_URL` → `this+0x1c8` / `this+0x1cc`
* Reads `HKCU` (`0x80000002`) under module path key: `PassStop` (DWORD) sets `this+0x93c |= 0x40`; `PatchKey` (DWORD) sets `this+0x910` (default `1`).
* Also contains a fallback `ShellExecuteA(NULL,"open","DAL.exe","DAL",NULL,SW_SHOWNORMAL)` path.

### Connection & HTTP (`FUN_0040b9f0`, 394 B)
* HTTP mode (`0x0040bb6a`): `GetHttpConnection` (`0x0043b423`) to `PATCH_SERVER` on the port from `[INFO] PATCH_PORT` (default `10002`; original hardcoded `0x50`/80 is bypassed by the port cave, see Applied Patches); connection stored at `this+0x8c`.
* FTP mode (`0x0040bb4e`): `GetFtpConnection` (`0x0043b3d8`) on port `21` using `USER`/`PASS`; connection stored at `this+0x88`.
* `OpenRequest` wrapper `0x0043b4eb` maps verb index `0–6` via table `0x00445188` (`POST GET HEAD PUT LINK DELETE UNLINK`; index `1` = `GET`); inner `0x0043b46b` calls `HttpOpenRequestA` with `HTTP/1.0` (`0x00445368`), flags `0x20200000`, timeout `100000` ms (`local_140[2]=100000`), and `SendRequest(..., NULL, 0, NULL, 0)`. (`"http://"` at `0x004451d4` is unreferenced by app code.)

### Downloader (`FUN_0040c740`)
* Formats remote object path with `%s\\%s` (`0x00441ad4`) using `ROOT_PATH` (`+0x1c4`) and `filename`, then sends `GET <obj> HTTP/1.0` (WinINet normalizes backslashes to forward slashes).
* If `filename` ends with `.DRP` (`0x00442cf0`) at `0x0040c80b–0x0040c84a`, appends `.DRZ` (`0x00442ce8`) to request `<file>.DRP.DRZ` (re-checked during cleanup at `0x0040cd40–0x0040cda0`; `.DRZ` decompression location not yet traced).
* Saves body to local path `desc+8` via `CreateFileA` (truncate) using `Content-Length` from `CHttpFile` vtable+`0x30`. Statuses `400/404/405/500/503` count as not found; returns `1` (downloaded), `0` (failed), or non-zero (not present).

---

## 2. Patch Flow, `FILELIST.DAT` & MD5 Verification

### Main Orchestrator (`FUN_0040edd0`, 556 B)
1. Connects via `FUN_0040b9f0` (`PATCH_SERVER`).
2. Posts status `0x6e` and `SendMessageA(hwnd, 0x27db, ...)`.
3. Unless `this+0x93c & 0x40` (`PassStop`), requests `<ROOT_PATH>\PatchStop.txt`; if present (`1`), calls `FUN_0040c560(..., "PatchStop.txt")` and aborts.
4. Calls `FUN_0040e2c0` to fetch and process `FILELIST.DAT`.
5. Requests `<ROOT_PATH>\TestReport.txt`; if present, opens via `ShellExecuteA("open", "TestReport.txt")`.

### `FILELIST.DAT` Parser (`FUN_0040e2c0`)
* Downloads `<ROOT_PATH>\FILELIST.DAT` to `.\FILELIST.DAT` (or `GetFile` in FTP mode), parses little-endian fields, records MD5 via `FUN_0042ff7d("FILELIST.DAT", 0x80)`, and deletes `.\FILELIST.DAT` via `FUN_0041eb44` (`DeleteFileA`).
* Layout:
  * `int32 count` → `this+0xa0`
  * `int32 mode` (`local_14c`; must equal `2`, else status `0x6b` and abort)
  * `count` entries (`0x124` bytes each): `uint32 key` at `+0x000` (djb2 hash `h = 0x1505; h = (h * 33 + c) & 0xffffffff` via `FUN_0040101d` over `name` **including** `.\` prefix), `int32 size` at `+0x004`, `int32 nameLen` / `char name[nameLen]` at `+0x008` (NUL-terminated with `.\` prefix, e.g. `".\\DUEL.INI"`), `byte md5[16]` at `+0x10c`.
  * `int32 trailer` → `this+0x914` (read at `0x0040d841`, never compared).
* Inserts entries by `key` into `std::map` at `this+0x94` (`FUN_0040e210` insert, `FUN_0040a1a0` lookup). When `mode == 2`, posts status `0x75` and calls `FUN_0040dad0`.

### Auto-Verify & Repair (`FUN_0040dad0`)
* Sets cwd to `this+0xa8` and checks three hardcoded files against the map (`.\DUEL.INI`, `.\DALPatch.run`, `.\DAL.exe`):
  * Verifies local existence (`FindFirstFileA`) and computes MD5 (`FUN_00401117`, constants `67452301/efcdab89/98badcfe/10325476`).
  * On MD5 mismatch, posts `0x6c`, re-downloads from `<ROOT_PATH>\<basename>` (`name+2` stripped of `.\`) via `FUN_0040c740(this, entry, 0)` overwriting `entry->name`, posts `0x75`, and sets `this+0x93c |= 0x18` (`8 | 0x10`).
  * **Patched (`0x0040dbec`, file offset `0xDBEC`):** the `jne` (`75 0E`) after the four-dword MD5 compare in the **DUEL.INI** block is NOPed (`90 90`), so a local `DUEL.INI` mismatch is ignored and the flow continues to the `DALPatch.run`/`DAL.exe` checks (which still verify and repair normally). The launchers own `DUEL.INI` (server IP + ports), so each client may have a different one. The `Not Found DUEL.INI` (missing local file) and `Not Found DUEL.INI [ServerList]` branches are unchanged (neither downloads; keep the `DUEL.INI` entry in `FILELIST.DAT`).
* Other `FILELIST.DAT` entries remain in the map for on-demand lookup rather than auto-verification here.

### Resource Strings & Unrelated Features
* String loader `FUN_0040a780(this, out, id)`: `0x6b` (failure/bad mode), `0x6c` (mismatch/updating), `0x6d` (FILELIST.DAT not found), `0x6e` (checking/OK), `0x6f` (TestReport open error), `0x75` (checking/updated).
* Dialogs/messages: `"Patch Message"` (`0x004429dc`, xref `0x0040a97f`), `"Patch Error"` (`0x00442710`), checksum/missing-file messages (`PATCH CheckSum Error!`, `DUEL.INI CheckSum Error!`, `EXCUTE CheckSum Error!`, `Not Found PATCH [ServerList]`, `Not Found EXCUTE [ServerList]`, `Not Found DUEL.INI [ServerList]`, `CheckSum Failed! [%s]`).
* SMTP/uuencode strings (`RCPT TO:<%s>`, `MAIL FROM:<%s>`, `begin 666 %s` @ `0x00441d20`, xref `0x004062ae`) are unused crash/feedback email routines.

---

## 3. Start Button Handler (`0x0040a930`) & Applied Patch

* Triggered by command ID `0x35` at `0x0040a930`; requires `this+0x93c & 0x6` (else dialog `0x76` / `"Patch Message"`).
* Calls `GetVersionExA` (`0x441310`) into a `0x94`-byte `OSVERSIONINFOEX` at `[esp+0xa0]`, then checks `cmp major, 6` / `jne 0x40aa47` at `0x40aa12/0x40aa22`.
* Without a compat manifest on Windows 10/11, `GetVersionExA` reports major `6`, taking the `runas` (`0x442b34`) `ShellExecuteExA` (`0x441368`) path on `DAL.run` (`0x442b2c`) and failing with no shell association. (`[esi+0x934]` at `0x40aa47` is zeroed in ctor and never written.)
* Normal launch path (`0x40aa47`+) calls `CreateProcessA` (`0x44129c`) with `lpApplicationName = "DAL.run"` and `lpCommandLine = "go"` (`0x442b28`).
* **Patches:** At VA `0x0040aa22` (file offset `0xAA22`), changed `75 23` (`jne +0x23`) to `EB 23` (`jmp +0x23`) so `CreateProcessA("DAL.run", "go")` runs unconditionally. A second `jcc→jmp` at VA `0x0040aa4f` (file offset `0xAA4F`), `74 1A` → `EB 1A`, forces the same launch path past the second `GetVersionExA`/shell check.

---

### Configurable Patch Port Patch

`DALPatch.run` no longer hardcodes HTTP port 80; it reads `[INFO] PATCH_PORT` from `DUEL.INI` (default `10002`).

* **Site `0x0040bb5e` (file offset `0xBB5E`):** original `8B 86 C0 01 00 00` + `push 0x50; push eax; lea ecx,[esi+0x74]; call 0x43b423`; the first 5 bytes are replaced by `E9 EB 52 03 00` (`jmp 0x440E4E`). The 6th byte of the old `mov` is unreachable.
* **Cave `0x00440e4e` (file offset `0x40E4E`, 116 bytes in the `.text` VirtualSize padding; the remaining bytes to raw end `0x441000` stay zero):**
  * Allocates a 0x20-byte stack buffer; calls `GetPrivateProfileStringA` via IAT `0x4412a0` with `("INFO", "PATCH_PORT", "10002", buf, 16, "DUEL.INI")`.
  * Parses the decimal string (returns in `EAX`), frees the buffer, pushes **port** first, then reloads `PATCH_SERVER` (`mov eax,[esi+0x1c0]`) and pushes **server** (`GetHttpConnection` stack order is server, port, user, pass; the caller already pushed the two NULL strings at `0x40bb32/33`).
  * Reproduces `lea ecx,[esi+0x74]`, calls `GetHttpConnection` (`0x43b423`), then `jmp 0x40bb6f` (original continuation storing the connection at `this+0x8c`).
  * Registers other than `EAX/ECX/EDX` are preserved; FTP mode (port 21, `0x43b3d8`) is unchanged.

---

## 4. Address & Member Reference

| Address | Role |
|---|---|
| `0x0040101d` | djb2 hash (`h=0x1505`, `h=h*33+c`) |
| `0x00401117` | Local file MD5 |
| `0x0040a780` | Resource string loader (`id` → CString) |
| `0x0040a930` | Start button handler (command `0x35`) |
| `0x0040a97f` | Xref to `"Patch Message"` (`0x004429dc`) |
| `0x0040aa22` | Patched branch (`75 23` → `EB 23`, file offset `0xAA22`) |
| `0x0040aa4f` | Patched branch (`74 1A` → `EB 1A`, file offset `0xAA4F`) |
| `0x0040bb5e` | HTTP port site patched to `jmp 0x440E4E` (file offset `0xBB5E`) |
| `0x0040dbec` | DUEL.INI MD5-mismatch `jne` NOPed (`75 0E` → `90 90`, file offset `0xDBEC`) |
| `0x00440e4e` | `PATCH_PORT` INI reader cave (file offset `0x40E4E`) |
| `0x0040af60` | INI reader / startup |
| `0x0040b9f0` | Connect helper (`0x0040bb4e` FTP :21, `0x0040bb6a` HTTP → `PATCH_PORT`) |
| `0x0040c560` | `PatchStop.txt` abort handler |
| `0x0040c740` | Downloader (`GET`, save local, `.DRP`→`.DRZ` @ `0x0040c80b`) |
| `0x0040d841` | `FILELIST.DAT` trailer read (`this+0x914`) |
| `0x0040dad0` | MD5 verify & repair for `DUEL.INI`, `DALPatch.run`, `DAL.exe` |
| `0x0040e210` | `std::map` insert (`0x0040a1a0` lookup) |
| `0x0040e2c0` | `FILELIST.DAT` fetch, parse, delete, and dispatch |
| `0x0040edd0` | Main patcher orchestrator |
| `0x0041eb44` | `DeleteFileA` wrapper |
| `0x0043b46b` / `0x0043b4eb` | Inner `OpenRequest` (`HTTP/1.0` @ `0x00445368`) / verb wrapper (`0x00445188`) |

* **Patch-config `this` offsets:** `+0x88` FTP conn · `+0x8c` HTTP conn · `+0x94` entry map · `+0xa0` entry count · `+0xa8` cwd · `+0x1c0` `PATCH_SERVER` · `+0x1c4` `ROOT_PATH` · `+0x1c8` `NOTICE_URL` · `+0x1cc` `HOMEPAGE_URL` · `+0x294/+0x298` status CStrings · `+0x910` `PatchKey` · `+0x914` unused trailer · `+0x918` mode (`0`=HTTP, `1`=FTP) · `+0x91c/+0x920` `USER`/`PASS` · `+0x924` `LANGUAGE` · `+0x930` module state · `+0x934` unused flag · `+0x93c` flags (`0x6` launch-ready, `0x8/0x10` updated, `0x40` skip `PatchStop`, `0x100` abort).
