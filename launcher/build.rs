use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn find_rc() -> Option<PathBuf> {
    if let Ok(rc) = env::var("RC") {
        let p = PathBuf::from(rc);
        if p.is_file() {
            return Some(p);
        }
    }
    // PATH lookup
    if let Ok(paths) = env::var("PATH") {
        for dir in paths.split(';') {
            let p = Path::new(dir).join("rc.exe");
            if p.is_file() {
                return Some(p);
            }
        }
    }
    // Locate the MSVC toolchain through vswhere.
    let vswhere = Path::new(r"C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe");
    if vswhere.is_file() {
        if let Ok(output) = Command::new(vswhere)
            .args(["-latest", "-products", "*", "-property", "installationPath"])
            .output()
        {
            let vs = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let msvc = Path::new(&vs).join("VC").join("Tools").join("MSVC");
            if let Ok(versions) = fs::read_dir(&msvc) {
                let mut vers: Vec<PathBuf> = versions.filter_map(|e| e.ok().map(|e| e.path())).collect();
                vers.sort();
                vers.reverse();
                for v in vers {
                    for host in ["Hostx64\\x64", "Hostx64\\x86", "Hostx86\\x86"] {
                        let rc = v.join("bin").join(host).join("rc.exe");
                        if rc.is_file() {
                            return Some(rc);
                        }
                    }
                }
            }
        }
    }
    // Windows SDK rc.exe (newest version first)
    let kits = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if let Ok(versions) = fs::read_dir(kits) {
        let mut vers: Vec<PathBuf> = versions.filter_map(|e| e.ok().map(|e| e.path())).collect();
        vers.sort();
        vers.reverse();
        for v in vers {
            for arch in ["x64", "x86"] {
                let rc = v.join(arch).join("rc.exe");
                if rc.is_file() {
                    return Some(rc);
                }
            }
        }
    }
    None
}

/// Format a path for a quoted RC string: resolve `..` segments and double
/// every backslash so `rc.exe` does not treat sequences like `\a` in
/// `..\assets` as escape characters.
fn rc_string(path: &Path) -> String {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = resolved.to_string_lossy();
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
    text.replace('\\', "\\\\")
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../assets/images/icon_local.ico");
    println!("cargo:rerun-if-changed=../assets/images/icon_online.ico");
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let host = env::var("HOST").unwrap_or_default();
    let target = env::var("TARGET").unwrap_or_default();
    if target_os != "windows" || target_env != "msvc" || host != target {
        return;
    }
    let Some(rc) = find_rc() else {
        println!("cargo:warning=rc.exe not found; launcher EXE icon resource not embedded");
        return;
    };
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let local = manifest.join("..").join("assets").join("images").join("icon_local.ico");
    let online = manifest.join("..").join("assets").join("images").join("icon_online.ico");
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let script = out.join("launcher_icons.rc");
    let res = out.join("launcher_icons.res");
    let rc_text = format!(
        "1 ICON \"{}\"\r\n2 ICON \"{}\"\r\n",
        rc_string(&local),
        rc_string(&online)
    );
    if fs::write(&script, rc_text).is_err() {
        return;
    }
    let output = Command::new(&rc)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res)
        .arg(&script)
        .output();
    match output {
        Ok(out) if out.status.success() => {
            println!("cargo:rustc-link-arg={}", res.display());
        }
        Ok(out) => {
            let detail = String::from_utf8_lossy(&out.stderr);
            let detail = detail.trim();
            if detail.is_empty() {
                println!(
                    "cargo:warning=failed to compile launcher icon resource with {} ({})",
                    rc.display(),
                    out.status
                );
            } else {
                println!(
                    "cargo:warning=failed to compile launcher icon resource with {}: {}",
                    rc.display(),
                    detail
                );
            }
        }
        Err(err) => {
            println!(
                "cargo:warning=failed to run launcher icon resource compiler {}: {err}",
                rc.display()
            );
        }
    }
}
