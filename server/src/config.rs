//! Shared, developer-tunable server settings.
//!
//! Every value here has a sensible default (the same test values the Python
//! mocks used) but can be overridden per-run with CLI flags, so payload
//! contents are never baked into the binary.

use clap::Parser;

use crate::protocol::payload;

/// Default IP advertised to the client for the account/game servers.
pub const DEFAULT_IP: &str = "127.0.0.1";
/// Default channels shown on the "Select a Channel" screen.
pub const DEFAULT_CHANNELS: [&str; 3] = ["Channel 1", "Channel 2 [6/8]", "Channel 3"];
/// Player's guild name (announced in the 3005 / 3028 / 1014 payloads and
/// the 1007 roster records).
pub const DEFAULT_GUILD: &str = payload::DEFAULT_GUILD_NAME;
/// Distinct game-server IPs advertised per channel row (default).
pub const DEFAULT_CHANNEL_IPS: [&str; 3] = ["127.0.0.1", "127.0.0.2", "123456"];
/// Default seeded character name.
pub const DEFAULT_CHARACTER: &str = "test";

/// Flags shared by every server binary; flatten into a server's `Args`.
#[derive(Parser, Debug, Clone)]
pub struct CommonArgs {
    /// IP advertised for the account/game servers (1003 / 1004 payloads).
    #[arg(long, default_value = DEFAULT_IP)]
    pub ip: String,

    /// Channel names for the 1004 payload (comma-separated, max 10).
    #[arg(long, value_delimiter = ',', default_values_t = DEFAULT_CHANNELS.iter().map(|s| s.to_string()))]
    pub channels: Vec<String>,

    /// Player guild name announced in 3005 / 3028 / 1014 payloads.
    #[arg(long, default_value = DEFAULT_GUILD)]
    pub room: String,

    /// Game-server IP per channel row (parallel to --channels; Join dials
    /// these on port 10003). Distinct defaults so row selection is testable.
    #[arg(long, value_delimiter = ',', default_values_t = DEFAULT_CHANNEL_IPS.iter().map(|s| s.to_string()))]
    pub channel_ips: Vec<String>,

    /// Character name seeded into the room block and result data.
    #[arg(long, default_value = DEFAULT_CHARACTER)]
    pub character: String,

    /// Room map ID: written at 1007 roster-header +0x35..+0x37
    /// and echoed as the u16 map_id in the 3010/3011 acks. Bridgehead = 2;
    /// must be nonzero (and a real client map) for the 3010 handler to
    /// proceed to hero selection.
    #[arg(long, default_value_t = payload::DEFAULT_MAP_ID)]
    pub map_id: u16,
}

impl Default for CommonArgs {
    fn default() -> Self {
        Self {
            ip: DEFAULT_IP.into(),
            channels: DEFAULT_CHANNELS.iter().map(|s| s.to_string()).collect(),
            room: DEFAULT_GUILD.into(),
            channel_ips: DEFAULT_CHANNEL_IPS.iter().map(|s| s.to_string()).collect(),
            character: DEFAULT_CHARACTER.into(),
            map_id: payload::DEFAULT_MAP_ID,
        }
    }
}
