//! Small formatting helpers shared by the servers.

use std::net::SocketAddr;

/// Lower-case hex, e.g. `01ab`.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `"ip:port"`, the form every log line uses.
pub fn addr_string(addr: SocketAddr) -> String {
    format!("{}:{}", addr.ip(), addr.port())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_is_lower_case_and_padded() {
        assert_eq!(hex(&[0x00, 0xff, 0x0a]), "00ff0a");
    }

    #[test]
    fn addr_string_joins_ip_and_port() {
        let addr: SocketAddr = "127.0.0.1:10000".parse().unwrap();
        assert_eq!(addr_string(addr), "127.0.0.1:10000");
    }
}
