DAL Restored
============

Extract this whole folder somewhere writable (not Program Files) and run one
of the two launchers:

  DAL_Restored_Local.exe   - Host a local/LAN game, or join a LAN host.
  DAL_Restored_Online.exe  - Connect to the configured online server.

Local / LAN
-----------
The Local launcher opens a dialog:

  Host Local Server  Starts the servers on this PC. Choose the LAN adapter
                     or type the IPv4 address to advertise (a VPN adapter is
                     deprioritised automatically), and leave "Launch game
                     client on this PC" checked to also start the game, or
                     uncheck it to host for others without entering the
                     game. The window then shows the hosting status and a
                     live server log. Other players on your LAN join with
                     your LAN IP (shown in the status line) and the same port
                     values.
  Join LAN Server    Enter the host's IPv4 address or hostname and click
                     Join LAN Server. No local servers are started.

While hosting, use "Open dalctl Console" for the full server admin TUI
(live logs, commands such as create_user / set_cra / list_rooms). Only one
dalctl console can be open at a time. Closing the hosting window asks for
confirmation and disconnects all players. When the game exits, the servers
stop and the host/join form returns.

Only one DAL_Restored_Local.exe can run at a time on a Windows session.

Use "Allow LAN Through Firewall" once on the host PC so other LAN machines
can reach the server ports (Windows will ask for administrator approval;
Windows XP fallback uses the legacy firewall command). Logs are saved under
logs\ (launcher.log and server.log; netsh output is logged there too).

"Store accounts & progress on this PC (SQLite)" enables SQLite persistence
(PERSIST=1); default is in-memory (PERSIST=0, accepts any login and discards
accounts when hosting stops). A fresh SQLite database has no accounts: while
hosting, click "Open dalctl Console" and run
`login create_user <username> <password>` for each player. The small "?"
button next to the checkbox lists the account commands. Advanced ports can be
changed for all four services.

Pre-TLS notice: this release does not encrypt LAN traffic yet. Passwords
sent to a PERSIST=1 host are visible to anyone sniffing the LAN; prefer
PERSIST=0 on networks you do not trust.

Online
------
Edit launcher.toml next to the launcher and set [online] host to the server
hostname (or IPv4 address). Then run DAL_Restored_Online.exe.

All players joining a LAN host should use the same release package
version. The launcher verifies client\DAL.exe, DALPatch.run and DAL.run
against the release hashes and reports a clear error if the client folder
is from a different/older package.

Files
-----
  client/       game client files (patched); the launcher rewrites DUEL.INI
  server/       server binaries used by Local hosting
  launcher.toml launcher configuration
