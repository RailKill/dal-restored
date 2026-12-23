//! `world_server` -- DAL world server (characters/channels, port 10001).

use clap::Parser;

fn main() {
    let args = dal_servers::world::server::Args::parse();
    if let Err(err) = dal_servers::world::run(args) {
        eprintln!("world_server: {err}");
        std::process::exit(1);
    }
}
