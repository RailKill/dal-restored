//! `patch_server` -- mock HTTP patch server for `DALPatch.run`.

use clap::Parser;

fn main() {
    let args = dal_servers::patch::server::Args::parse();
    if let Err(err) = dal_servers::patch::run(args) {
        eprintln!("patch_server: {err}");
        std::process::exit(1);
    }
}
