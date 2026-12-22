//! LOGIN server (port 10000).
//!
//! Flow (see `GAME.md`): the server speaks first with the 1002 challenge, the
//! client answers with the obfuscated 2000 credentials, and we reply 3000
//! (success) followed by 1003 (game-server redirect) so the client dials
//! port 10001.

use std::io;
use std::net::{SocketAddr, TcpStream};

use clap::Parser;

use crate::config::CommonArgs;
use crate::log;
use crate::net;
use crate::protocol::credentials;
use crate::protocol::payload;
use crate::protocol::{
    OP_CHALLENGE, OP_CREDENTIALS, OP_ENTER_LOBBY_RES, OP_GAME_REDIRECT, OP_KEY_EXCHANGE,
    OP_LOGIN_RESULT,
};
use crate::random;
use crate::util::{addr_string, hex};

/// Port the client dials for `LOGIN_SERVER`.
pub const DEFAULT_PORT: u16 = 10000;
/// Credentials that count as a valid login (mock only -- no database).
pub const VALID_USER: &[u8] = b"localhost";
pub const VALID_PASS: &[u8] = b"1234";

/// CLI for `login_server`.
#[derive(Parser, Debug)]
#[command(name = "login_server", about = "Mock DAL login server")]
pub struct Args {
    /// TCP port to listen on.
    #[arg(default_value_t = DEFAULT_PORT)]
    pub port: u16,

    /// Reject anything other than the hardcoded credentials (`STRICT=1` works too).
    #[arg(long, env = "STRICT")]
    pub strict: bool,

    #[command(flatten)]
    pub common: CommonArgs,
}

/// Opcode-1002 challenge payload: 16 bytes, first dword = the 4-byte
/// challenge the client XORs the credentials with (same shape the Python
/// mock sent: `challenge + b"\x00" * 12`).
fn challenge_payload(challenge: &[u8; 4]) -> Vec<u8> {
    let mut payload = Vec::with_capacity(16);
    payload.extend_from_slice(challenge);
    payload.extend_from_slice(&[0u8; 12]);
    payload
}

fn handle(stream: TcpStream, addr: SocketAddr, strict: bool, ip: String) {
    let mut stream = stream;
    log::log(&format!("[LOGIN] connection from {}", addr_string(addr)));

    if let Err(err) = run_session(&mut stream, strict, &ip) {
        log::log(&format!("[LOGIN] connection error: {err}"));
    }
    log::log(&format!(
        "[LOGIN] connection from {} closed",
        addr_string(addr)
    ));
}

fn run_session(stream: &mut TcpStream, strict: bool, ip: &str) -> io::Result<()> {
    // Step 1: server speaks first -- send the challenge. The client uses the
    // first dword as the XOR key for the credentials.
    let challenge = random::challenge();
    log::log(&format!(
        "[LOGIN] generated challenge = {}",
        hex(&challenge)
    ));
    net::write_packet(stream, OP_CHALLENGE, &challenge_payload(&challenge))?;

    // Step 2: read packets until the credentials arrive.
    let mut sent_result = false;
    while let Some(packet) = net::read_packet(stream)? {
        log::log(&format!(
            "[LOGIN] <-- RECV opcode={} (0x{:X}) len={}",
            packet.opcode,
            packet.opcode,
            packet.payload.len()
        ));
        log::log_hexdump(&packet.payload);

        if packet.opcode == OP_CREDENTIALS && !sent_result {
            sent_result = true;
            handle_credentials(stream, &packet.payload, strict, ip)?;
        } else if packet.opcode == OP_KEY_EXCHANGE {
            log::log(
                "[LOGIN]     (opcode 2009 seen on LOGIN conn; the game \
                      key-exchange normally happens on 10001)",
            );
        } else if packet.opcode == OP_ENTER_LOBBY_RES {
            log::log("[LOGIN]     (opcode 3009 seen)");
        } else {
            log::log(&format!("[LOGIN]     (unhandled opcode {})", packet.opcode));
        }
    }
    log::log("[LOGIN] connection closed by client");
    Ok(())
}

fn handle_credentials(
    stream: &mut TcpStream,
    payload: &[u8],
    strict: bool,
    ip: &str,
) -> io::Result<()> {
    let Some(decoded) = credentials::decode(payload) else {
        log::log("[LOGIN] !! opcode 2000 payload too short, cannot decode");
        return Ok(());
    };

    log::log(&format!(
        "[LOGIN]     challenge (from packet) = {}",
        hex(&decoded.challenge)
    ));
    log::log(&format!(
        "[LOGIN]     USER  = {:?}",
        String::from_utf8_lossy(&decoded.user)
    ));
    // The client sends the password obfuscated (XOR challenge + nibble swap),
    // not hashed -- after decoding this is the typed password in plaintext.
    log::log(&format!(
        "[LOGIN]     PASS  = {:?} ({})",
        String::from_utf8_lossy(&decoded.pass),
        hex(&decoded.pass)
    ));
    log::log(&format!(
        "[LOGIN]     random       = {}",
        hex(&decoded.random)
    ));
    log::log(&format!(
        "[LOGIN]     hash(16)     = {}",
        hex(&decoded.hash)
    ));

    let ok = decoded.user == VALID_USER && decoded.pass == VALID_PASS;
    if ok {
        log::log("[LOGIN]     >> credentials MATCH localhost/1234");
    } else {
        log::log(&format!(
            "[LOGIN]     >> credentials DO NOT match {}/{}",
            String::from_utf8_lossy(VALID_USER),
            String::from_utf8_lossy(VALID_PASS)
        ));
    }

    if strict && !ok {
        log::log("[LOGIN]     STRICT mode: sending FAILURE");
        // failure: payload[0]=0, error code, ... arg at payload[4]
        net::write_packet(
            stream,
            OP_LOGIN_RESULT,
            &[0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
        )
    } else {
        log::log("[LOGIN]     sending SUCCESS (payload[0]=1)");
        net::write_packet(
            stream,
            OP_LOGIN_RESULT,
            &[0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
        )?;
        // Opcode 1003 drives the connection manager (FUN_0046B7C0) to state 4,
        // which reconnects the shared socket to the game server. Without it
        // the client sits after login and never connects.
        log::log(
            "[LOGIN]     sending opcode 1003 (game-server redirect -> \
                  client should dial 127.0.0.1:10001)",
        );
        net::write_packet(stream, OP_GAME_REDIRECT, &payload::game_redirect(ip))
    }
}

/// Run the login server until the process is killed.
pub fn run(args: Args) -> io::Result<()> {
    let strict = args.strict;
    log::log(&"=".repeat(70));
    log::log("DAL mock LOGIN server");
    log::log(&format!(
        "  strict mode : {strict}  (valid = {}/{})",
        String::from_utf8_lossy(VALID_USER),
        String::from_utf8_lossy(VALID_PASS)
    ));
    log::log(&format!("  login port  : {}", args.port));
    log::log(&"=".repeat(70));

    let listener = net::bind_listener(args.port, "LOGIN");
    let ip = args.common.ip.clone();
    let handler: net::listener::ConnectionHandler =
        std::sync::Arc::new(move |stream, addr| handle(stream, addr, strict, ip.clone()));
    net::listener::accept_loop(listener, "LOGIN", handler)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenge_payload_is_sixteen_bytes_with_challenge_first() {
        let payload = challenge_payload(&[1, 2, 3, 4]);
        assert_eq!(payload.len(), 16);
        assert_eq!(&payload[..4], &[1, 2, 3, 4]);
        assert!(payload[4..].iter().all(|&b| b == 0));
    }
}
