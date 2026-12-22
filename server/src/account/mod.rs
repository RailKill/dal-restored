//! Mock ACCOUNT server (port 10001): handshake, character list, channel push.

pub mod server;
pub mod state;

pub use server::run;
