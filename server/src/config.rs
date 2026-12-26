//! Shared, developer-tunable server settings.

use clap::{ArgAction, Parser};


/// Default IP advertised to the client for the world/game servers.
pub const DEFAULT_IP: &str = "127.0.0.1";
/// Default channels shown on the "Select a Channel" screen. One channel maps
/// to the one locally configured game server (each channel row is a separate
/// game-server endpoint on port 10003).
pub const DEFAULT_CHANNELS: [&str; 1] = ["Channel 1"];
/// Default current player counts per channel row (kept for static fallbacks).
pub const DEFAULT_CHANNEL_LOADS: [u16; 1] = [0];
/// Default channel capacities per row.
pub const DEFAULT_CHANNEL_CAPACITIES: [u16; 1] = [100];
/// Default guild name for characters (empty = no guild).
pub const DEFAULT_GUILD: &str = "";
/// Game-server IP advertised per channel row (client always dials port 10003).
pub const DEFAULT_CHANNEL_IPS: [&str; 1] = ["127.0.0.1"];
/// Default character name fallback when a client does not provide one.
pub const DEFAULT_CHARACTER: &str = "Guest";
/// Default SQLite database file shared by all services on one machine.
pub const DEFAULT_SQLITE_PATH: &str = "dal.sqlite";

/// Parse `1/0`, `true/false`, `yes/no`, `on/off`.
pub fn parse_bool_flag(value: &str) -> Result<bool, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        other => Err(format!(
            "expected 1/0 or true/false, got {other:?}"
        )),
    }
}

/// Storage / persistence options shared by login, world and game servers.
#[derive(Parser, Debug, Clone)]
pub struct StorageArgs {
    /// PERSIST mode: 1/true persists to the database, 0/false uses an
    /// ephemeral in-memory store (PERSIST=0 accepts any username/password).
    #[arg(
        long,
        env = "PERSIST",
        default_value = "true",
        value_parser = parse_bool_flag,
        action = ArgAction::Set
    )]
    pub persist: bool,

    /// Database URL: SQLite path (or sqlite://path) or postgres://...
    /// Defaults to `dal.sqlite` when PERSIST=1.
    #[arg(long, env = "DB_URL")]
    pub db_url: Option<String>,
}

impl Default for StorageArgs {
    fn default() -> Self {
        Self {
            persist: true,
            db_url: None,
        }
    }
}

/// Admin control-protocol options.
#[derive(Parser, Debug, Clone)]
pub struct AdminArgs {
    /// Admin protocol port on 127.0.0.1 (unset = service default, 0 = disabled).
    #[arg(long, env = "ADMIN_PORT")]
    pub admin_port: Option<u16>,

    /// Admin bind address (keep 127.0.0.1 unless you know what you are doing).
    #[arg(long, env = "ADMIN_BIND", default_value = "127.0.0.1")]
    pub admin_bind: String,

    /// Optional shared token required in admin requests.
    #[arg(long, env = "ADMIN_TOKEN")]
    pub admin_token: Option<String>,
}

impl Default for AdminArgs {
    fn default() -> Self {
        Self {
            admin_port: None,
            admin_bind: "127.0.0.1".to_string(),
            admin_token: None,
        }
    }
}

impl AdminArgs {
    pub fn port_or(&self, default_port: u16) -> u16 {
        self.admin_port.unwrap_or(default_port)
    }
}

/// Flags shared by every server binary; flatten into a server's `Args`.
#[derive(Parser, Debug, Clone)]
pub struct CommonArgs {
    /// Bind address for client-facing listener(s) (127.0.0.1 = local only).
    #[arg(long, env = "DAL_BIND", default_value = "0.0.0.0")]
    pub bind: String,

    /// IP advertised for the world/game servers (1003 / 1004 payloads).
    #[arg(long, default_value = DEFAULT_IP)]
    pub ip: String,

    /// Channel names for the 1004 payload (comma-separated, max 10).
    #[arg(long, value_delimiter=',', default_values_t = DEFAULT_CHANNELS.iter().map(|s| s.to_string()))]
    pub channels: Vec<String>,

    /// Default guild name (empty = no guild).
    #[arg(long, default_value = DEFAULT_GUILD)]
    pub room: String,

    /// Game-server IP per channel row (parallel to --channels; Join dials
    /// these on port 10003).
    #[arg(long, value_delimiter=',', default_values_t = DEFAULT_CHANNEL_IPS.iter().map(|s| s.to_string()))]
    pub channel_ips: Vec<String>,

    /// Current player load per channel row (1004 row +0x33 u16, parallel to
    /// --channels). Used when live load reporting is unavailable.
    #[arg(long, value_delimiter=',', default_values_t = DEFAULT_CHANNEL_LOADS)]
    pub channel_loads: Vec<u16>,

    /// Capacity per channel row (1004 row +0x35 u16, parallel to --channels).
    #[arg(long, value_delimiter=',', default_values_t = DEFAULT_CHANNEL_CAPACITIES)]
    pub channel_capacities: Vec<u16>,

    /// Fallback character name when the client does not provide one.
    #[arg(long, default_value = DEFAULT_CHARACTER)]
    pub character: String,

    /// Room map ID fallback. 0 = Random Map (default for new PVP rooms;
    /// resolved to a concrete map at game start). First Blood = 1, Bridgehead = 2.
    #[arg(long, default_value_t = 0)]
    pub map_id: u16,

    /// Log protocol payload hexdumps on every packet (noisy; off by default).
    #[arg(long, env = "DAL_DEBUG_PROTOCOL", default_value_t = false)]
    pub debug_protocol: bool,
}

impl Default for CommonArgs {
    fn default() -> Self {
        Self {
            bind: "0.0.0.0".into(),
            ip: DEFAULT_IP.into(),
            channels: DEFAULT_CHANNELS.iter().map(|s| s.to_string()).collect(),
            room: DEFAULT_GUILD.into(),
            channel_ips: DEFAULT_CHANNEL_IPS.iter().map(|s| s.to_string()).collect(),
            channel_loads: DEFAULT_CHANNEL_LOADS.to_vec(),
            channel_capacities: DEFAULT_CHANNEL_CAPACITIES.to_vec(),
            character: DEFAULT_CHARACTER.into(),
            map_id: 0,
            debug_protocol: false,
        }
    }
}
