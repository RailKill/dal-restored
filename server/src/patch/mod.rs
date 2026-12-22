//! Mock patch server: the HTTP/1.0 file server `DALPatch.run` talks to.

pub mod filelist;
pub mod http;
pub mod server;

pub use server::run;
