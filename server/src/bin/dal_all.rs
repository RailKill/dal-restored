//! All-in-one server for PERSIST=0 LAN/demo use.
//!
//! Runs the login, world and game listeners in one process sharing a single
//! storage backend (default: in-memory PERSIST=0, so guest accounts, starter
//! characters, rooms and match state reset when the process exits).

use std::sync::Arc;
use std::thread;

use clap::{ArgAction, Parser};

use dal_servers::config::{
    parse_bool_flag, AdminArgs, CommonArgs, StorageArgs,
};
use dal_servers::login;
use dal_servers::log;
use dal_servers::storage::open_storage;
use dal_servers::world;
use dal_servers::game;

#[derive(Parser, Debug)]
#[command(name = "dal_all", about = "DAL all-in-one server (PERSIST=0 LAN/demo mode)")]
struct Args {
    /// Login TCP port.
    #[arg(long, default_value_t = 10000)]
    login_port: u16,
    /// World TCP port (client hardcodes 10001 after login redirect).
    #[arg(long, default_value_t = 10001)]
    world_port: u16,
    /// Game TCP port (client hardcodes 10003 on channel join).
    #[arg(long, default_value_t = 10003)]
    game_port: u16,

    /// PERSIST mode; defaults to 0 for the all-in-one LAN/demo binary.
    #[arg(long, env = "PERSIST", default_value = "false", value_parser = parse_bool_flag, action = ArgAction::Set)]
    persist: bool,
    /// Database URL used when PERSIST=1 (default dal.sqlite).
    #[arg(long, env = "DB_URL")]
    db_url: Option<String>,

    #[command(flatten)]
    common: CommonArgs,

    /// Admin bind address.
    #[arg(long, default_value = "127.0.0.1")]
    admin_bind: String,
    /// Admin token (optional).
    #[arg(long, env = "ADMIN_TOKEN")]
    admin_token: Option<String>,
    #[arg(long, default_value_t = 11000)]
    admin_login_port: u16,
    #[arg(long, default_value_t = 11001)]
    admin_world_port: u16,
    #[arg(long, default_value_t = 11003)]
    admin_game_port: u16,
}

fn main() {
    let args = Args::parse();
    let storage = match open_storage(
        args.persist,
        args.db_url.as_deref(),
        dal_servers::config::DEFAULT_SQLITE_PATH,
    ) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("dal_all: storage init failed: {err}");
            std::process::exit(1);
        }
    };
    log::log(&format!(
        "[all] starting all-in-one (login={} world={} game={}, persist={}, backend={})",
        args.login_port, args.world_port, args.game_port, args.persist, storage.backend_name()
    ));

    let storage_args = StorageArgs {
        persist: args.persist,
        db_url: args.db_url.clone(),
    };
    let admin = |port: u16| AdminArgs {
        admin_port: Some(port),
        admin_bind: args.admin_bind.clone(),
        admin_token: args.admin_token.clone(),
    };

    let login_args = login::server::Args {
        port: args.login_port,
        storage: storage_args.clone(),
        common: args.common.clone(),
        admin: admin(args.admin_login_port),
        max_login_fails: 5,
        login_fail_window_secs: 300,
        login_fail_block_days: 1,
    };
    let world_args = world::server::Args {
        port: args.world_port,
        storage: storage_args.clone(),
        common: args.common.clone(),
        admin: admin(args.admin_world_port),
    };
    let game_args = game::server::Args {
        port: args.game_port,
        storage: storage_args,
        common: args.common.clone(),
        admin: admin(args.admin_game_port),
    };

    let s_login = Arc::clone(&storage);
    let s_world = Arc::clone(&storage);
    let s_game = Arc::clone(&storage);
    let handles = [
        thread::spawn(move || login::server::run_with_storage(&login_args, s_login)),
        thread::spawn(move || world::server::run_with_storage(&world_args, s_world)),
        thread::spawn(move || game::server::run_with_storage(&game_args, s_game)),
    ];
    for handle in handles {
        match handle.join() {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                eprintln!("dal_all: service exited with error: {err}");
                std::process::exit(1);
            }
            Err(_) => {
                eprintln!("dal_all: service thread panicked");
                std::process::exit(1);
            }
        }
    }
}
