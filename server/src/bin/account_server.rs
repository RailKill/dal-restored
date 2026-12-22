//! `account_server` -- mock ACCOUNT server for `DAL.run` (port 10001).

use clap::Parser;

fn main() {
    let args = dal_servers::account::server::Args::parse();
    if let Err(err) = dal_servers::account::run(args) {
        eprintln!("account_server: {err}");
        std::process::exit(1);
    }
}
