//! `game_server` -- mock GAME server for `DAL.run` (port 10003).

use clap::Parser;

fn main() {
    let args = dal_servers::game::server::Args::parse();
    if let Err(err) = dal_servers::game::run(args) {
        eprintln!("game_server: {err}");
        std::process::exit(1);
    }
}
