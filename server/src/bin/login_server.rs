//! `login_server` -- mock LOGIN server for `DAL.run` (port 10000).

use clap::Parser;

fn main() {
    let args = dal_servers::login::server::Args::parse();
    if let Err(err) = dal_servers::login::run(args) {
        eprintln!("login_server: {err}");
        std::process::exit(1);
    }
}
