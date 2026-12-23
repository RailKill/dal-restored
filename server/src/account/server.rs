//! ACCOUNT server (port 10001).
//!
//! The client's connection manager dials here after the login server sends
//! opcode 1003. We send the 1002 challenge on connect; the client answers with
//! the 2009 key exchange, which we acknowledge with 3025 + 3009 to move it
//! into the lobby/nickname phase. From there we serve the character list and keep
//! pushing the channel list until the client leaves.

use std::io;
use std::net::{SocketAddr, TcpStream};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use clap::Parser;

use crate::account::state::CharacterStore;
use crate::config::CommonArgs;
use crate::log;
use crate::net;
use crate::protocol::payload::{self, Character};
use crate::protocol::{
    OP_CHALLENGE, OP_CHANNEL_LIST, OP_CHAR_CREATE, OP_CHAR_CREATE_RES, OP_CHAR_LIST,
    OP_CHAR_LIST_REQ, OP_ENTER_LOBBY_RES, OP_KEY_EXCHANGE, OP_ROOM_ROW_TABLE,
};
use crate::random;
use crate::util::{addr_string, hex};

/// Port the client dials after the login redirect.
pub const DEFAULT_PORT: u16 = 10001;
/// How often the channel list is re-pushed while a client is connected.
const CHANNEL_PUSH_INTERVAL: Duration = Duration::from_millis(1500);
/// Gap between the 3025 init and the 3009 entry signal.
const ENTER_DELAY: Duration = Duration::from_millis(100);

/// CLI for `account_server`.
#[derive(Parser, Debug)]
#[command(name = "account_server", about = "Mock DAL account server")]
pub struct Args {
    /// TCP port to listen on.
    #[arg(default_value_t = DEFAULT_PORT)]
    pub port: u16,

    #[command(flatten)]
    pub common: CommonArgs,
}

/// Per-connection server state.
struct Session {
    stream: TcpStream,
    store: Arc<CharacterStore>,
    common: Arc<CommonArgs>,
    /// Set once the 3025 row table + 3009 lobby-entry sequence has been sent.
    entered: bool,
    /// Signalled to stop the channel-list pusher.
    push_stop: mpsc::Sender<()>,
    /// Receiver half handed to the pusher thread when it starts.
    push_done: Option<mpsc::Receiver<()>>,
    pusher: Option<JoinHandle<()>>,
}

impl Session {
    fn send(&mut self, opcode: u16, body: &[u8]) -> io::Result<()> {
        net::write_packet(&mut self.stream, opcode, body)
    }

    /// REPEATING 1004 pusher.
    ///
    /// The channel screen is only reached some seconds AFTER 3002, and a
    /// one-shot push fired too early is silently dropped by the lobby recv
    /// dispatcher. Re-pushing every 1.5s is idempotent and harmless while the
    /// nickname screen is up; `this+0xB44` (the join gate) only opens once a
    /// 1004 has actually arrived.
    fn spawn_channel_pusher(&mut self) {
        let stream = self
            .stream
            .try_clone()
            .expect("duplicate socket for channel pusher");
        let done = self.push_done.take().expect("channel pusher started once");
        let self_common = Arc::clone(&self.common);
        self.pusher = Some(std::thread::spawn(move || {
            let mut stream = stream;
            let mut count = 0u32;
            loop {
                match done.recv_timeout(CHANNEL_PUSH_INTERVAL) {
                    Ok(()) => break,
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
                count += 1;
                let body = payload::channel_list(
                    &self_common.channels,
                    &self_common.channel_ips,
                    &self_common.channel_loads,
                    &self_common.channel_capacities,
                );
                log::log(&format!(
                    "[ACCOUNT] >> pushing channel list (1004) #{count}: {:?} loads={:?} caps={:?}",
                    self_common.channels, self_common.channel_loads, self_common.channel_capacities
                ));
                if let Err(err) = net::write_packet(&mut stream, OP_CHANNEL_LIST, &body) {
                    log::log(&format!("[ACCOUNT] !! channel push failed: {err}"));
                    break;
                }
            }
        }));
    }

    fn shutdown(&mut self) {
        let _ = self.push_stop.send(());
        if let Some(pusher) = self.pusher.take() {
            let _ = pusher.join();
        }
    }
}

fn handle(
    stream: TcpStream,
    addr: SocketAddr,
    store: Arc<CharacterStore>,
    common: Arc<CommonArgs>,
) {
    log::log(&format!(
        "[ACCOUNT] connection from {}  (port {DEFAULT_PORT})",
        addr_string(addr)
    ));

    let (push_stop, push_done) = mpsc::channel();
    let mut session = Session {
        stream,
        store,
        common,
        entered: false,
        push_stop,
        push_done: Some(push_done),
        pusher: None,
    };

    if let Err(err) = run_session(&mut session) {
        log::log(&format!("[ACCOUNT] connection error: {err}"));
    }
    session.shutdown();
    log::log(&format!(
        "[ACCOUNT] connection from {} closed",
        addr_string(addr)
    ));
}

fn run_session(session: &mut Session) -> io::Result<()> {
    // The connection manager (FUN_0046B7C0, state 5) recv's on this socket and,
    // on opcode 1002, replies with opcode 2009. Send the challenge so the
    // handshake can proceed and we can observe the client's 2009.
    let challenge = random::challenge();
    log::log(&format!(
        "[ACCOUNT] generated challenge = {}",
        hex(&challenge)
    ));
    let mut payload = Vec::with_capacity(16);
    payload.extend_from_slice(&challenge);
    payload.extend_from_slice(&[0u8; 12]);
    session.send(OP_CHALLENGE, &payload)?;

    while let Some(packet) = net::read_packet(&mut session.stream)? {
        log::log(&format!(
            "[ACCOUNT] <-- RECV opcode={} (0x{:X}) len={}",
            packet.opcode,
            packet.opcode,
            packet.payload.len()
        ));
        log::log_hexdump(&packet.payload);

        match packet.opcode {
            OP_KEY_EXCHANGE if !session.entered => {
                // 3009/payload[0]=1 is the lobby-entry signal; send 3025 first
                // so the dispatcher initialises the 36-row table at app+0x7F28.
                log::log(
                    "[ACCOUNT] >> key-exchange received; sending 3025 (empty \
                          36-row table) then 3009 (0xBC1, payload[0]=1 -> \
                          enter lobby)",
                );
                session.send(OP_ROOM_ROW_TABLE, &payload::empty_room_row_table())?;
                std::thread::sleep(ENTER_DELAY);
                session.send(OP_ENTER_LOBBY_RES, &[0x01, 0x00, 0x00, 0x00])?;
                session.entered = true;
                session.spawn_channel_pusher();
            }
            OP_CHAR_LIST_REQ => {
                let characters = session.store.list();
                log::log(&format!(
                    "[ACCOUNT] >> character-list request; sending 3002 with {} \
                     character(s): {:?}",
                    characters.len(),
                    names(&characters)
                ));
                session.send(OP_CHAR_LIST, &payload::char_list(&characters))?;
            }
            OP_CHAR_CREATE => {
                let name = created_name(&packet.payload);
                let count = {
                    session.store.add(name.clone());
                    session.store.list().len()
                };
                log::log(&format!(
                    "[ACCOUNT] >> create-character '{name}' (now {count}); sending \
                     3003 (payload[0]=1) -> client should re-request the list"
                ));
                session.send(OP_CHAR_CREATE_RES, &[0x01, 0x00, 0x00, 0x00])?;
            }
            OP_ENTER_LOBBY_RES => log::log("[ACCOUNT]     (opcode 3009 echoed back by client?)"),
            OP_CHALLENGE => log::log("[ACCOUNT]     (opcode 1002 echoed back by client?)"),
            other => {
                log::log(&format!("[ACCOUNT]     (unhandled opcode {other})"));
                // Safety net: if this is the character-select packet, answer
                // with the channel list so the channel screen gets populated.
                if other > 2000 && session.entered {
                    log::log(&format!(
                        "[ACCOUNT] >> re-sending channel list (1004) in response \
                         to opcode {other}"
                    ));
                    let body = payload::channel_list(
                        &session.common.channels,
                        &session.common.channel_ips,
                        &session.common.channel_loads,
                        &session.common.channel_capacities,
                    );
                    session.send(OP_CHANNEL_LIST, &body).ok();
                }
            }
        }
    }
    log::log("[ACCOUNT] connection closed by client");
    Ok(())
}

fn names(characters: &[Character]) -> Vec<&str> {
    characters
        .iter()
        .map(|character| character.name.as_str())
        .collect()
}

/// Best-effort character name from a 2003 create payload.
fn created_name(payload: &[u8]) -> String {
    let name = payload::extract_name(payload);
    if name.is_empty() {
        "Hero".to_string()
    } else {
        name
    }
}

/// Run the account server until the process is killed.
pub fn run(args: Args) -> io::Result<()> {
    log::log(&"=".repeat(70));
    log::log("DAL mock ACCOUNT server");
    log::log(&format!("  account port: {}", args.port));
    log::log(&"=".repeat(70));

    let listener = net::bind_listener(args.port, "ACCOUNT");
    let store = Arc::new(CharacterStore::new());
    let common = Arc::new(args.common);
    let handler: net::listener::ConnectionHandler =
        Arc::new(move |stream, addr| handle(stream, addr, Arc::clone(&store), Arc::clone(&common)));
    net::listener::accept_loop(listener, "ACCOUNT", handler)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn created_name_falls_back_to_hero() {
        assert_eq!(created_name(&[0, 0, 0]), "Hero");
        assert_eq!(created_name(b"abc\0def"), "abc");
    }
}
