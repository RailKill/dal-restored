//! Shared building blocks for the four mock DAL servers.
//!
//! Each server is a standalone binary (`src/bin/*.rs`); everything they have
//! in common -- logging, TCP framing, the wire protocol and its payload
//! builders -- lives here so the binaries stay thin.

pub mod admin;
pub mod auth;
pub mod config;
pub mod domain;
pub mod log;
pub mod net;
pub mod protocol;
pub mod random;
pub mod storage;
pub mod util;

pub mod game;
pub mod login;
pub mod patch;
pub mod world;
