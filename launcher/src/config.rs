use serde::Deserialize;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ports {
    pub login: u16,
    pub world: u16,
    pub game: u16,
    pub patch: u16,
}

impl Default for Ports {
    fn default() -> Self {
        Self {
            login: 10000,
            world: 10001,
            game: 10003,
            patch: 10002,
        }
    }
}

impl Ports {
    pub fn validate(&self) -> Result<(), String> {
        let all = [
            ("login", self.login),
            ("world", self.world),
            ("game", self.game),
            ("patch", self.patch),
        ];
        for (name, port) in all {
            if port == 0 {
                return Err(format!("{name} port cannot be 0"));
            }
        }
        for i in 0..all.len() {
            for j in (i + 1)..all.len() {
                if all[i].1 == all[j].1 {
                    return Err(format!(
                        "ports must be distinct ({} and {} are both {})",
                        all[i].0, all[j].0, all[i].1
                    ));
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct OnlineConfig {
    pub host: String,
    pub ports: Ports,
}

#[derive(Deserialize, Default)]
struct FileConfig {
    #[serde(default)]
    online: Option<OnlineSection>,
}

#[derive(Deserialize, Default)]
struct OnlineSection {
    host: Option<String>,
    login_port: Option<u16>,
    world_port: Option<u16>,
    game_port: Option<u16>,
    patch_port: Option<u16>,
}

/// Host baked in at build time via `DAL_ONLINE_HOST` (empty if unset).
pub fn compiled_online_host() -> &'static str {
    option_env!("DAL_ONLINE_HOST").unwrap_or("")
}

/// Load `launcher.toml` from the install root, falling back to compiled defaults.
pub fn load_online_config(root: &Path) -> Result<OnlineConfig, String> {
    let mut host = compiled_online_host().trim().to_string();
    let mut ports = Ports::default();

    let path = root.join("launcher.toml");
    if path.is_file() {
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        let file: FileConfig = toml::from_str(&text)
            .map_err(|e| format!("failed to parse {}: {e}", path.display()))?;
        if let Some(online) = file.online {
            if let Some(h) = online.host {
                let h = h.trim();
                if !h.is_empty() {
                    host = h.to_string();
                }
            }
            if let Some(p) = online.login_port {
                ports.login = p;
            }
            if let Some(p) = online.world_port {
                ports.world = p;
            }
            if let Some(p) = online.game_port {
                ports.game = p;
            }
            if let Some(p) = online.patch_port {
                ports.patch = p;
            }
        }
    }
    ports.validate()?;
    Ok(OnlineConfig { host, ports })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_defaults_and_distinct_ports() {
        let p = Ports::default();
        assert_eq!(
            (p.login, p.world, p.game, p.patch),
            (10000, 10001, 10003, 10002)
        );
        assert!(p.validate().is_ok());
        let bad = Ports {
            patch: p.login,
            ..p
        };
        assert!(bad.validate().is_err());
        let zero = Ports { game: 0, ..p };
        assert!(zero.validate().is_err());
    }
}
