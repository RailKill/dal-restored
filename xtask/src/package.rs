//! Staging and release packaging for the Windows client bundle and server-only zips.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::patch::{
    build_patched_client, build_patched_data_pack, build_patched_innershrine_mapinfo,
    build_patched_packagelist, build_patched_string_drp,
};

pub const SERVER_BINS: &[&str] = &[
    "dalctl",
    "dal_all",
    "login_server",
    "world_server",
    "game_server",
    "patch_server",
];

pub fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask manifest has no parent")
        .to_path_buf()
}

pub fn target_dir(root: &Path) -> PathBuf {
    root.join("server").join("target")
}

pub fn default_version(root: &Path) -> String {
    if let Ok(out) = Command::new("git")
        .args(["describe", "--tags", "--exact-match", "HEAD"])
        .current_dir(root)
        .output()
    {
        if out.status.success() {
            let tag = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !tag.is_empty() {
                return tag;
            }
        }
    }
    format!("v{}", env!("CARGO_PKG_VERSION"))
}

fn run_cargo(root: &Path, args: &[&str]) -> Result<(), String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let status = Command::new(cargo)
        .args(args)
        .current_dir(root)
        .status()
        .map_err(|e| format!("failed to run cargo: {e}"))?;
    if !status.success() {
        return Err(format!("cargo {} failed with {status}", args.join(" ")));
    }
    Ok(())
}

fn bin_dir_for(root: &Path, profile: &str, target: Option<&str>) -> PathBuf {
    let base = target_dir(root);
    match target {
        Some(t) => base.join(t).join(profile),
        None => base.join(profile),
    }
}

fn build_packages(
    root: &Path,
    release: bool,
    target: Option<&str>,
    packages: &[&str],
) -> Result<PathBuf, String> {
    let profile = if release { "release" } else { "debug" };
    let mut args: Vec<String> = vec!["build".into()];
    if release {
        args.push("--release".into());
    }
    if let Some(t) = target {
        args.push("--target".into());
        args.push(t.into());
    }
    for p in packages {
        args.push("-p".into());
        args.push((*p).into());
    }
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    run_cargo(root, &arg_refs)?;
    Ok(bin_dir_for(root, profile, target))
}

fn copy_or_link(src: &Path, dst: &Path) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    // Remove a stale entry (never follow symlinks/junctions on Windows).
    if let Ok(meta) = fs::symlink_metadata(dst) {
        if meta.is_dir() {
            fs::remove_dir_all(dst).map_err(|e| format!("rmdir {}: {e}", dst.display()))?;
        } else {
            let _ = fs::remove_file(dst);
        }
    }
    match fs::hard_link(src, dst) {
        Ok(()) => Ok(()),
        Err(_) => fs::copy(src, dst)
            .map(|_| ())
            .map_err(|e| format!("copy {} -> {}: {e}", src.display(), dst.display())),
    }
}

fn copy_file(src: &Path, dst: &Path) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    fs::copy(src, dst)
        .map(|_| ())
        .map_err(|e| format!("copy {} -> {}: {e}", src.display(), dst.display()))
}

fn render_default_ini(template: &str) -> String {
    template
        .replace("{LOGIN_SERVER}", "127.0.0.1")
        .replace("{PATCH_SERVER}", "127.0.0.1")
        .replace("{LOGIN_PORT}", "10000")
        .replace("{WORLD_PORT}", "10001")
        .replace("{GAME_PORT}", "10003")
        .replace("{PATCH_PORT}", "10002")
}

fn should_skip_client_entry(rel: &Path) -> bool {
    let mut comps = rel.components();
    let first = comps
        .next()
        .and_then(|c| c.as_os_str().to_str())
        .unwrap_or_default();
    if first.eq_ignore_ascii_case("SAVE") || first.eq_ignore_ascii_case("XTrap") {
        return true;
    }
    let name = rel.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    if name.ends_with(".bak") {
        return true;
    }
    if rel.components().count() == 1
        && matches!(
            name,
            "DUEL.INI" | "DUEL.INI.template" | "DAL.run" | "DALPatch.run" | "FILELIST.DAT"
        )
    {
        return true;
    }
    let rel_slash = rel.to_string_lossy().replace('\\', "/");
    if rel_slash == "PACK/DATA_PACK.DRP"
        || rel_slash == "PACK/STRING.DRP"
        || rel_slash == "PACK/INNERSHRINE_MAPINFO.DRP"
        || rel_slash == "PACKAGELIST.DRL"
    {
        return true;
    }
    false
}

fn populate_client_dir(root: &Path, client_out: &Path) -> Result<(), String> {
    let src_root = root.join("client");
    if !src_root.is_dir() {
        return Err(format!("missing client directory {}", src_root.display()));
    }
    let (dal_run, dal_patch) = build_patched_client(root)?;
    let data_pack = build_patched_data_pack(root)?;
    let string_drp = build_patched_string_drp(root)?;
    let innershrine = build_patched_innershrine_mapinfo(root)?;
    let packagelist = build_patched_packagelist(root)?;
    fs::create_dir_all(client_out).map_err(|e| format!("mkdir {}: {e}", client_out.display()))?;

    copy_tree_excluding(&src_root, client_out, Path::new(""))?;

    fs::write(client_out.join("DAL.run"), &dal_run).map_err(|e| format!("write DAL.run: {e}"))?;
    fs::write(client_out.join("DALPatch.run"), &dal_patch)
        .map_err(|e| format!("write DALPatch.run: {e}"))?;
    let pack_dir = client_out.join("PACK");
    fs::create_dir_all(&pack_dir).map_err(|e| format!("mkdir {}: {e}", pack_dir.display()))?;
    fs::write(pack_dir.join("DATA_PACK.DRP"), &data_pack)
        .map_err(|e| format!("write PACK/DATA_PACK.DRP: {e}"))?;
    fs::write(pack_dir.join("STRING.DRP"), &string_drp)
        .map_err(|e| format!("write PACK/STRING.DRP: {e}"))?;
    fs::write(pack_dir.join("INNERSHRINE_MAPINFO.DRP"), &innershrine)
        .map_err(|e| format!("write PACK/INNERSHRINE_MAPINFO.DRP: {e}"))?;
    fs::write(client_out.join("PACKAGELIST.DRL"), &packagelist)
        .map_err(|e| format!("write PACKAGELIST.DRL: {e}"))?;

    let template_path = src_root.join("DUEL.INI.template");
    let template = fs::read_to_string(&template_path)
        .map_err(|e| format!("read {}: {e}", template_path.display()))?;
    fs::write(client_out.join("DUEL.INI.template"), &template)
        .map_err(|e| format!("write DUEL.INI.template: {e}"))?;
    fs::write(client_out.join("DUEL.INI"), render_default_ini(&template))
        .map_err(|e| format!("write DUEL.INI: {e}"))?;

    fs::create_dir_all(client_out.join("SAVE")).map_err(|e| format!("mkdir client/SAVE: {e}"))?;
    Ok(())
}

fn copy_tree_excluding(src: &Path, dst: &Path, rel: &Path) -> Result<(), String> {
    let entries = fs::read_dir(src).map_err(|e| format!("read_dir {}: {e}", src.display()))?;
    fs::create_dir_all(dst).map_err(|e| format!("mkdir {}: {e}", dst.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("read_dir entry: {e}"))?;
        let name = entry.file_name();
        let child_rel = if rel.as_os_str().is_empty() {
            PathBuf::from(&name)
        } else {
            rel.join(&name)
        };
        if should_skip_client_entry(&child_rel) {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst.join(&name);
        let meta = entry
            .metadata()
            .map_err(|e| format!("metadata {}: {e}", src_path.display()))?;
        if meta.is_dir() {
            copy_tree_excluding(&src_path, &dst_path, &child_rel)?;
        } else if meta.is_file() {
            copy_or_link(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

fn require_file(path: &Path, what: &str) -> Result<(), String> {
    if path.is_file() {
        Ok(())
    } else {
        Err(format!("missing {what}: {}", path.display()))
    }
}

#[cfg(windows)]
fn patch_exe_icon(exe: &Path, ico: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::LibraryLoader::{
        BeginUpdateResourceW, EndUpdateResourceW, UpdateResourceW,
    };
    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
    }
    let data = fs::read(ico).map_err(|e| format!("read icon {}: {e}", ico.display()))?;
    if data.len() < 6 {
        return Err(format!("invalid icon {}", ico.display()));
    }
    let count = u16::from_le_bytes([data[4], data[5]]) as usize;
    if count == 0 || data.len() < 6 + count * 16 {
        return Err(format!("invalid icon directory {}", ico.display()));
    }
    let exe_w = wide(exe);
    let handle: HANDLE = unsafe { BeginUpdateResourceW(exe_w.as_ptr(), 0) };
    if handle.is_null() {
        return Err(format!(
            "BeginUpdateResourceW failed for {}: {}",
            exe.display(),
            std::io::Error::last_os_error()
        ));
    }
    let mut ok = true;
    let mut group = Vec::with_capacity(6 + count * 14);
    group.extend_from_slice(&0u16.to_le_bytes());
    group.extend_from_slice(&1u16.to_le_bytes());
    group.extend_from_slice(&(count as u16).to_le_bytes());
    for index in 0..count {
        let base = 6 + index * 16;
        let entry = &data[base..base + 16];
        let bytes = u32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]]) as usize;
        let offset = u32::from_le_bytes([entry[12], entry[13], entry[14], entry[15]]) as usize;
        if offset + bytes > data.len() {
            ok = false;
            break;
        }
        let id = (index + 1) as u16;
        let image = &data[offset..offset + bytes];
        let updated = unsafe {
            UpdateResourceW(
                handle,
                3usize as *const u16,
                id as usize as *const u16,
                1033,
                image.as_ptr() as *const std::ffi::c_void,
                image.len() as u32,
            )
        };
        if updated == 0 {
            ok = false;
            break;
        }
        group.extend_from_slice(&entry[0..12]);
        group.extend_from_slice(&id.to_le_bytes());
    }
    if ok {
        let updated = unsafe {
            UpdateResourceW(
                handle,
                14usize as *const u16,
                1usize as *const u16,
                1033,
                group.as_ptr() as *const std::ffi::c_void,
                group.len() as u32,
            )
        };
        ok = updated != 0;
    }
    let ended = unsafe { EndUpdateResourceW(handle, if ok { 0 } else { 1 }) };
    if !ok || ended == 0 {
        return Err(format!("failed to update icon resources on {}", exe.display()));
    }
    Ok(())
}

#[cfg(not(windows))]
fn patch_exe_icon(_exe: &Path, _ico: &Path) -> Result<(), String> {
    Ok(())
}

fn launcher_exe_name() -> &'static str {
    "dal-launcher.exe"
}

/// Stage the full Windows layout (client + server + both launchers) into `out_dir`.
#[allow(clippy::too_many_arguments)]
pub fn stage_client(
    root: &Path,
    out_dir: &Path,
    release: bool,
    no_build: bool,
    bin_dir_override: Option<&Path>,
) -> Result<(), String> {
    let bin_dir = if no_build {
        bin_dir_override
            .map(Path::to_path_buf)
            .unwrap_or_else(|| bin_dir_for(root, if release { "release" } else { "debug" }, None))
    } else {
        let built = build_packages(root, release, None, &["dal-servers", "dal-launcher"])?;
        bin_dir_override.map(Path::to_path_buf).unwrap_or(built)
    };

    let launcher_src = bin_dir.join(launcher_exe_name());
    require_file(&launcher_src, "launcher binary")?;
    for bin in SERVER_BINS {
        require_file(
            &bin_dir.join(format!("{bin}.exe")),
            &format!("server binary {bin}.exe"),
        )?;
    }

    if out_dir.exists() {
        fs::remove_dir_all(out_dir).map_err(|e| format!("clean {}: {e}", out_dir.display()))?;
    }
    fs::create_dir_all(out_dir).map_err(|e| format!("mkdir {}: {e}", out_dir.display()))?;

    let local_exe = out_dir.join("DAL_Restored_Local.exe");
    let online_exe = out_dir.join("DAL_Restored_Online.exe");
    copy_file(&launcher_src, &local_exe)?;
    copy_file(&launcher_src, &online_exe)?;
    let icon_local = root.join("assets").join("images").join("icon_local.ico");
    let icon_online = root.join("assets").join("images").join("icon_online.ico");
    if icon_local.is_file() {
        patch_exe_icon(&local_exe, &icon_local)?;
    }
    if icon_online.is_file() {
        patch_exe_icon(&online_exe, &icon_online)?;
    }

    // Launcher branding assets (logo + icons), copied for the runtime UI.
    let assets_out = out_dir.join("assets").join("images");
    fs::create_dir_all(&assets_out).map_err(|e| format!("mkdir {}: {e}", assets_out.display()))?;
    for name in [
        "logo_alt.png",
        "icon_local.png",
        "icon_online.png",
        "icon_local.ico",
        "icon_online.ico",
    ] {
        let src = root.join("assets").join("images").join(name);
        if src.is_file() {
            copy_file(&src, &assets_out.join(name))?;
        }
    }

    let server_out = out_dir.join("server");
    fs::create_dir_all(&server_out).map_err(|e| format!("mkdir {}: {e}", server_out.display()))?;
    for bin in SERVER_BINS {
        let name = format!("{bin}.exe");
        copy_or_link(&bin_dir.join(&name), &server_out.join(&name))?;
    }

    populate_client_dir(root, &out_dir.join("client"))?;

    let launcher_toml = root.join("launcher.toml");
    if launcher_toml.is_file() {
        copy_file(&launcher_toml, &out_dir.join("launcher.toml"))?;
    }
    let readme = root.join("launcher").join("END_USER_README.txt");
    if readme.is_file() {
        copy_file(&readme, &out_dir.join("README.txt"))?;
    }

    Ok(())
}

fn zip_tree(zip_path: &Path, src_dir: &Path) -> Result<(), String> {
    if let Some(parent) = zip_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    let file =
        fs::File::create(zip_path).map_err(|e| format!("create {}: {e}", zip_path.display()))?;
    let mut zip = zip::ZipWriter::new(file);

    let mut stack: Vec<PathBuf> = vec![PathBuf::new()];
    while let Some(rel_dir) = stack.pop() {
        let abs_dir = if rel_dir.as_os_str().is_empty() {
            src_dir.to_path_buf()
        } else {
            src_dir.join(&rel_dir)
        };
        let entries =
            fs::read_dir(&abs_dir).map_err(|e| format!("read_dir {}: {e}", abs_dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("read_dir entry: {e}"))?;
            let name = entry.file_name();
            let rel = if rel_dir.as_os_str().is_empty() {
                PathBuf::from(&name)
            } else {
                rel_dir.join(&name)
            };
            let meta = entry
                .metadata()
                .map_err(|e| format!("metadata {}: {e}", entry.path().display()))?;
            if meta.is_dir() {
                let mut dir_name = rel.to_string_lossy().replace('\\', "/");
                if !dir_name.ends_with('/') {
                    dir_name.push('/');
                }
                let opts = zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Stored);
                zip.add_directory(dir_name, opts)
                    .map_err(|e| format!("zip dir {}: {e}", rel.display()))?;
                stack.push(rel);
            } else if meta.is_file() {
                let ext = rel
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let method = match ext.as_str() {
                    "ogg" | "drp" | "drz" | "dll" => zip::CompressionMethod::Stored,
                    _ => zip::CompressionMethod::Deflated,
                };
                let opts = if method == zip::CompressionMethod::Deflated {
                    zip::write::SimpleFileOptions::default()
                        .compression_method(method)
                        .compression_level(Some(1))
                } else {
                    zip::write::SimpleFileOptions::default().compression_method(method)
                };
                let name = rel.to_string_lossy().replace('\\', "/");
                zip.start_file(name, opts)
                    .map_err(|e| format!("zip start {}: {e}", rel.display()))?;
                let mut f = fs::File::open(entry.path())
                    .map_err(|e| format!("open {}: {e}", entry.path().display()))?;
                std::io::copy(&mut f, &mut zip)
                    .map_err(|e| format!("zip write {}: {e}", rel.display()))?;
            }
        }
    }
    zip.finish().map_err(|e| format!("finish zip: {e}"))?;
    Ok(())
}

/// Build the full Windows release zip (`CLIENT` layout minus dev/test leftovers).
pub fn package_client(
    root: &Path,
    version: &str,
    out_dir: &Path,
    release: bool,
    no_build: bool,
    bin_dir_override: Option<&Path>,
) -> Result<PathBuf, String> {
    if version.is_empty() {
        return Err("empty version".into());
    }
    let stage_dir = out_dir.join(".stage-client");
    stage_client(root, &stage_dir, release, no_build, bin_dir_override)?;
    let zip_name = format!("dal-restored-{version}-windows-x64.zip");
    let zip_path = out_dir.join(&zip_name);
    let res = zip_tree(&zip_path, &stage_dir);
    let _ = fs::remove_dir_all(&stage_dir);
    res?;
    Ok(zip_path)
}

fn host_triple() -> String {
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    match (os, arch) {
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu".to_string(),
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu".to_string(),
        ("windows", "x86_64") => "x86_64-pc-windows-msvc".to_string(),
        ("macos", "aarch64") => "aarch64-apple-darwin".to_string(),
        ("macos", "x86_64") => "x86_64-apple-darwin".to_string(),
        _ => format!("{arch}-unknown-{os}"),
    }
}

fn target_label(triple: &str) -> Result<&'static str, String> {
    if triple.starts_with("x86_64-unknown-linux") {
        Ok("linux-x64")
    } else if triple.starts_with("aarch64-unknown-linux") {
        Ok("linux-arm64")
    } else if triple.starts_with("x86_64-pc-windows") {
        Ok("windows-x64")
    } else if triple.starts_with("aarch64-apple-darwin") {
        Ok("macos-arm64")
    } else if triple.starts_with("x86_64-apple-darwin") {
        Ok("macos-x64")
    } else {
        Err(format!("unsupported target triple {triple}"))
    }
}

/// Build a server-only zip for `triple` (or the native host when `None`).
#[allow(clippy::too_many_arguments)]
pub fn package_server(
    root: &Path,
    version: &str,
    triple: Option<&str>,
    out_dir: &Path,
    release: bool,
    no_build: bool,
    bin_dir_override: Option<&Path>,
) -> Result<PathBuf, String> {
    let host = host_triple();
    let triple_eff = triple.unwrap_or(&host);
    let label = target_label(triple_eff)?;
    let profile = if release { "release" } else { "debug" };

    let bin_dir = if no_build {
        bin_dir_override
            .map(Path::to_path_buf)
            .unwrap_or_else(|| bin_dir_for(root, profile, triple))
    } else {
        let built = build_packages(root, release, triple, &["dal-servers"])?;
        bin_dir_override.map(Path::to_path_buf).unwrap_or(built)
    };

    let suffix = if label.starts_with("windows") {
        ".exe"
    } else {
        ""
    };
    for bin in SERVER_BINS {
        require_file(
            &bin_dir.join(format!("{bin}{suffix}")),
            &format!("server binary {bin}{suffix}"),
        )?;
    }

    let stage_dir = out_dir.join(format!(".stage-server-{label}"));
    if stage_dir.exists() {
        fs::remove_dir_all(&stage_dir)
            .map_err(|e| format!("clean {}: {e}", stage_dir.display()))?;
    }
    fs::create_dir_all(&stage_dir).map_err(|e| format!("mkdir {}: {e}", stage_dir.display()))?;
    for bin in SERVER_BINS {
        let name = format!("{bin}{suffix}");
        copy_or_link(&bin_dir.join(&name), &stage_dir.join(&name))?;
    }

    let zip_name = format!("dal-servers-{version}-{label}.zip");
    let zip_path = out_dir.join(&zip_name);
    let res = zip_tree(&zip_path, &stage_dir);
    let _ = fs::remove_dir_all(&stage_dir);
    res?;
    Ok(zip_path)
}

/// Write the patched client binaries/data into the working `client/` directory.
pub fn write_patched_client(
    root: &Path,
) -> Result<(String, String, String, String, String, String), String> {
    let (run, patch) = build_patched_client(root)?;
    let data_pack = build_patched_data_pack(root)?;
    let string_drp = build_patched_string_drp(root)?;
    let innershrine = build_patched_innershrine_mapinfo(root)?;
    let packagelist = build_patched_packagelist(root)?;
    let client = root.join("client");
    fs::write(client.join("DAL.run"), &run).map_err(|e| format!("write DAL.run: {e}"))?;
    fs::write(client.join("DALPatch.run"), &patch)
        .map_err(|e| format!("write DALPatch.run: {e}"))?;
    fs::create_dir_all(client.join("PACK")).map_err(|e| format!("mkdir client/PACK: {e}"))?;
    fs::write(client.join("PACK").join("DATA_PACK.DRP"), &data_pack)
        .map_err(|e| format!("write PACK/DATA_PACK.DRP: {e}"))?;
    fs::write(client.join("PACK").join("STRING.DRP"), &string_drp)
        .map_err(|e| format!("write PACK/STRING.DRP: {e}"))?;
    fs::write(
        client.join("PACK").join("INNERSHRINE_MAPINFO.DRP"),
        &innershrine,
    )
    .map_err(|e| format!("write PACK/INNERSHRINE_MAPINFO.DRP: {e}"))?;
    fs::write(client.join("PACKAGELIST.DRL"), &packagelist)
        .map_err(|e| format!("write PACKAGELIST.DRL: {e}"))?;
    Ok((
        crate::patch::sha256_hex(&run),
        crate::patch::sha256_hex(&patch),
        crate::patch::sha256_hex(&data_pack),
        crate::patch::sha256_hex(&string_drp),
        crate::patch::sha256_hex(&innershrine),
        crate::patch::sha256_hex(&packagelist),
    ))
}

/// Verify that the working `client/` binaries/data match the pristine + patch pipeline.
pub fn check_patched_client(root: &Path) -> Result<(), String> {
    let (run, patch) = build_patched_client(root)?;
    let data_pack = build_patched_data_pack(root)?;
    let string_drp = build_patched_string_drp(root)?;
    let innershrine = build_patched_innershrine_mapinfo(root)?;
    let packagelist = build_patched_packagelist(root)?;
    let client = root.join("client");
    let run_now = fs::read(client.join("DAL.run")).map_err(|e| format!("read DAL.run: {e}"))?;
    let patch_now =
        fs::read(client.join("DALPatch.run")).map_err(|e| format!("read DALPatch.run: {e}"))?;
    let pack_now = fs::read(client.join("PACK").join("DATA_PACK.DRP"))
        .map_err(|e| format!("read PACK/DATA_PACK.DRP: {e}"))?;
    let string_now = fs::read(client.join("PACK").join("STRING.DRP"))
        .map_err(|e| format!("read PACK/STRING.DRP: {e}"))?;
    let innershrine_now = fs::read(client.join("PACK").join("INNERSHRINE_MAPINFO.DRP"))
        .map_err(|e| format!("read PACK/INNERSHRINE_MAPINFO.DRP: {e}"))?;
    let packagelist_now = fs::read(client.join("PACKAGELIST.DRL"))
        .map_err(|e| format!("read PACKAGELIST.DRL: {e}"))?;
    if run_now != run {
        return Err("client/DAL.run does not match the reproducible patch pipeline".into());
    }
    if patch_now != patch {
        return Err("client/DALPatch.run does not match the reproducible patch pipeline".into());
    }
    if pack_now != data_pack {
        return Err(
            "client/PACK/DATA_PACK.DRP does not match the reproducible patch pipeline".into(),
        );
    }
    if string_now != string_drp {
        return Err("client/PACK/STRING.DRP does not match the reproducible patch pipeline".into());
    }
    if innershrine_now != innershrine {
        return Err(
            "client/PACK/INNERSHRINE_MAPINFO.DRP does not match the reproducible patch pipeline"
                .into(),
        );
    }
    if packagelist_now != packagelist {
        return Err("client/PACKAGELIST.DRL does not match the reproducible patch pipeline".into());
    }
    Ok(())
}
