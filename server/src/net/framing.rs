//! Wire framing for the DAL client/server protocol.
//!
//! Every packet is `[u16 opcode][u16 payload_len][payload]`, little-endian,
//! with no byteswap (GAME.md: `FUN_0041CA00` / `FUN_0041CC80`).

use std::io::{self, Read, Write};
use std::net::TcpStream;

use crate::log::{debug_protocol_enabled, log_hexdump_if, service_log};

/// Size of the `[opcode][length]` header.
pub const HEADER_LEN: usize = 4;

/// One decoded protocol packet.
#[derive(Debug, Clone)]
pub struct Packet {
    pub opcode: u16,
    pub payload: Vec<u8>,
}

impl Packet {
    /// `true` when the payload holds at least one byte and its first byte is 1.
    pub fn flag_ok(&self) -> bool {
        self.payload.first() == Some(&1)
    }
}

/// Read one packet. `Ok(None)` means the peer closed the connection.
pub fn read_packet(stream: &mut TcpStream) -> io::Result<Option<Packet>> {
    let mut header = [0u8; HEADER_LEN];
    match stream.read_exact(&mut header) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(err) => return Err(err),
    }
    let opcode = u16::from_le_bytes([header[0], header[1]]);
    let length = u16::from_le_bytes([header[2], header[3]]) as usize;

    let payload = if length == 0 {
        Vec::new()
    } else {
        let mut payload = vec![0u8; length];
        match stream.read_exact(&mut payload) {
            Ok(()) => payload,
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(err) => return Err(err),
        }
    };
    Ok(Some(Packet { opcode, payload }))
}

/// Send one packet and log it, exactly like the Python mock did.
pub fn write_packet(stream: &mut TcpStream, opcode: u16, payload: &[u8]) -> io::Result<()> {
    let mut header = [0u8; HEADER_LEN];
    header[..2].copy_from_slice(&opcode.to_le_bytes());
    header[2..].copy_from_slice(&(payload.len() as u16).to_le_bytes());

    stream.write_all(&header)?;
    stream.write_all(payload)?;
    stream.flush()?;

    service_log(&format!(
        "  --> SEND opcode={opcode} (0x{opcode:X}) len={}",
        payload.len()
    ));
    log_hexdump_if(debug_protocol_enabled(), payload);
    Ok(())
}
