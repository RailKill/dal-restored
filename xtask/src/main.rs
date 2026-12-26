//! Workspace automation: reproducible client patching, dev staging and release packaging.
//!
//! Usage:
//!   cargo xtask patch [--check]
//!   cargo xtask stage [--release] [--no-build] [--bin-dir DIR] [--out DIR]
//!   cargo xtask package-client [--version V] [--out DIR] [--no-build] [--bin-dir DIR]
//!   cargo xtask package-server [--triple T] [--version V] [--out DIR] [--no-build] [--bin-dir DIR]
//!   cargo xtask package [--version V] [--out DIR]

mod legacy;
mod package;
mod patch;

use std::path::PathBuf;

use package::{
    check_patched_client, default_version, package_client, package_server, repo_root, stage_client,
    write_patched_client,
};
use patch::{
    build_patched_client, build_patched_innershrine_mapinfo, build_patched_packagelist,
    build_patched_string_drp,
};

fn main() {
    if let Err(err) = run() {
        eprintln!("xtask: {err}");
        std::process::exit(1);
    }
}

fn usage() -> ! {
    eprintln!(
        "usage:\n  cargo xtask patch [--check]\n  cargo xtask stage [--release] [--no-build] [--bin-dir DIR] [--out DIR]\n  cargo xtask package-client [--version V] [--out DIR] [--no-build] [--bin-dir DIR] [--debug]\n  cargo xtask package-server [--triple T] [--version V] [--out DIR] [--no-build] [--bin-dir DIR] [--debug]\n  cargo xtask package [--version V] [--out DIR]"
    );
    std::process::exit(2);
}

fn take_value(args: &[String], i: &mut usize, flag: &str) -> Result<String, String> {
    *i += 1;
    args.get(*i)
        .cloned()
        .ok_or_else(|| format!("{flag} requires a value"))
}

struct CommonOpts {
    version: Option<String>,
    out: Option<PathBuf>,
    release: bool,
    no_build: bool,
    bin_dir: Option<PathBuf>,
    triple: Option<String>,
}

impl Default for CommonOpts {
    fn default() -> Self {
        Self {
            version: None,
            out: None,
            release: true,
            no_build: false,
            bin_dir: None,
            triple: None,
        }
    }
}

fn parse_opts(args: &[String]) -> Result<CommonOpts, String> {
    let mut opts = CommonOpts::default();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "--release" => opts.release = true,
            "--debug" => opts.release = false,
            "--no-build" => opts.no_build = true,
            "--version" => opts.version = Some(take_value(args, &mut i, "--version")?),
            "--out" => opts.out = Some(PathBuf::from(take_value(args, &mut i, "--out")?)),
            "--bin-dir" => {
                opts.bin_dir = Some(PathBuf::from(take_value(args, &mut i, "--bin-dir")?))
            }
            "--triple" => opts.triple = Some(take_value(args, &mut i, "--triple")?),
            other => return Err(format!("unknown argument {other}")),
        }
        i += 1;
    }
    Ok(opts)
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        usage();
    };
    let root = repo_root();
    let rest = &args[1..];

    match cmd {
        "patch" => {
            let check = rest.iter().any(|a| a == "--check");
            if rest.iter().any(|a| a != "--check") {
                return Err("patch accepts only --check".into());
            }
            if check {
                check_patched_client(&root)?;
                let (run, patch) = build_patched_client(&root)?;
                let data_pack = patch::build_patched_data_pack(&root)?;
                let string_drp = build_patched_string_drp(&root)?;
                let innershrine = build_patched_innershrine_mapinfo(&root)?;
                let packagelist = build_patched_packagelist(&root)?;
                println!("DAL.run            {}", patch::sha256_hex(&run));
                println!("DALPatch.run       {}", patch::sha256_hex(&patch));
                println!("PACK/DATA_PACK.DRP {}", patch::sha256_hex(&data_pack));
                println!("PACK/STRING.DRP    {}", patch::sha256_hex(&string_drp));
                println!(
                    "PACK/INNERSHRINE_MAPINFO.DRP {}",
                    patch::sha256_hex(&innershrine)
                );
                println!("PACKAGELIST.DRL    {}", patch::sha256_hex(&packagelist));
                println!("client files match the reproducible patch pipeline");
            } else {
                let (run_sha, patch_sha, pack_sha, string_sha, inner_sha, plist_sha) =
                    write_patched_client(&root)?;
                println!("wrote client/DAL.run            {run_sha}");
                println!("wrote client/DALPatch.run       {patch_sha}");
                println!("wrote client/PACK/DATA_PACK.DRP {pack_sha}");
                println!("wrote client/PACK/STRING.DRP    {string_sha}");
                println!("wrote client/PACK/INNERSHRINE_MAPINFO.DRP {inner_sha}");
                println!("wrote client/PACKAGELIST.DRL    {plist_sha}");
            }
            Ok(())
        }
        "stage" => {
            let mut opts = parse_opts(rest)?;
            opts.release = rest.iter().any(|a| a == "--release");
            let out = opts.out.unwrap_or_else(|| root.join("dist").join("dev"));
            stage_client(
                &root,
                &out,
                opts.release,
                opts.no_build,
                opts.bin_dir.as_deref(),
            )?;
            println!("staged {}", out.display());
            Ok(())
        }
        "package-client" => {
            let opts = parse_opts(rest)?;
            let version = opts.version.unwrap_or_else(|| default_version(&root));
            let out = opts.out.unwrap_or_else(|| root.join("dist"));
            let zip = package_client(
                &root,
                &version,
                &out,
                opts.release,
                opts.no_build,
                opts.bin_dir.as_deref(),
            )?;
            println!("wrote {}", zip.display());
            Ok(())
        }
        "package-server" => {
            let opts = parse_opts(rest)?;
            let version = opts.version.unwrap_or_else(|| default_version(&root));
            let out = opts.out.unwrap_or_else(|| root.join("dist"));
            let zip = package_server(
                &root,
                &version,
                opts.triple.as_deref(),
                &out,
                opts.release,
                opts.no_build,
                opts.bin_dir.as_deref(),
            )?;
            println!("wrote {}", zip.display());
            Ok(())
        }
        "package" => {
            let opts = parse_opts(rest)?;
            let version = opts.version.unwrap_or_else(|| default_version(&root));
            let out = opts.out.unwrap_or_else(|| root.join("dist"));
            if cfg!(windows) {
                let zips = [
                    package_client(
                        &root,
                        &version,
                        &out,
                        opts.release,
                        opts.no_build,
                        opts.bin_dir.as_deref(),
                    )?,
                    package_server(
                        &root,
                        &version,
                        None,
                        &out,
                        opts.release,
                        opts.no_build,
                        opts.bin_dir.as_deref(),
                    )?,
                ];
                for z in zips {
                    println!("wrote {}", z.display());
                }
            } else {
                let zip = package_server(
                    &root,
                    &version,
                    opts.triple.as_deref(),
                    &out,
                    opts.release,
                    opts.no_build,
                    opts.bin_dir.as_deref(),
                )?;
                println!("wrote {}", zip.display());
            }
            Ok(())
        }
        other => Err(format!("unknown command {other}")),
    }
}
