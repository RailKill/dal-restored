use crate::config::Ports;
use std::path::Path;

pub const EMBEDDED_TEMPLATE: &str = include_str!("../../client/DUEL.INI.template");

pub fn render(template: &str, server_ip: &str, ports: &Ports) -> String {
    template
        .replace("{LOGIN_SERVER}", server_ip)
        .replace("{PATCH_SERVER}", server_ip)
        .replace("{LOGIN_PORT}", &ports.login.to_string())
        .replace("{WORLD_PORT}", &ports.world.to_string())
        .replace("{GAME_PORT}", &ports.game.to_string())
        .replace("{PATCH_PORT}", &ports.patch.to_string())
}

/// Render a DUEL.INI into `dst` from the client template for `server_ip` and `ports`.
pub fn write_duel_ini_to(
    root: &Path,
    dst: &Path,
    server_ip: &str,
    ports: &Ports,
) -> Result<(), String> {
    let template_path = root.join("client").join("DUEL.INI.template");
    let template =
        std::fs::read_to_string(&template_path).unwrap_or_else(|_| EMBEDDED_TEMPLATE.to_string());
    let contents = render(&template, server_ip, ports);
    if contents.contains('{') && contents.matches('{').count() != contents.matches('}').count() {
        return Err("rendered DUEL.INI has unresolved placeholders".into());
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    std::fs::write(dst, contents).map_err(|e| format!("failed to write {}: {e}", dst.display()))
}

/// Rewrite `<root>/client/DUEL.INI` from the template for `server_ip` and `ports`.
pub fn write_duel_ini(root: &Path, server_ip: &str, ports: &Ports) -> Result<(), String> {
    let dst = root.join("client").join("DUEL.INI");
    write_duel_ini_to(root, &dst, server_ip, ports)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_all_placeholders() {
        let out = render(
            "A={LOGIN_SERVER}\nB={PATCH_SERVER}\nL={LOGIN_PORT} W={WORLD_PORT} G={GAME_PORT} P={PATCH_PORT}\n",
            "192.168.1.5",
            &Ports::default(),
        );
        assert!(out.contains("A=192.168.1.5"));
        assert!(out.contains("B=192.168.1.5"));
        assert!(out.contains("L=10000 W=10001 G=10003 P=10002"));
        assert!(!out.contains('{'));
    }
}
