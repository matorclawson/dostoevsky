//! The server and the HTTP gateway.
//!
//! Phase 1 mirrors the Go engine module by module. Each module below names the Go file it mirrors and the
//! row of the port in which it is filled in. See `rust/PORT-NOTES.md` for the full map.

pub mod agree;
pub mod clienthttp;
pub mod conn;
pub mod done;
pub mod http;
pub mod pool;
pub mod reads;
pub mod sequencer;
pub mod server;
pub mod sock;
pub mod tls;
pub mod turn;

#[cfg(test)]
mod server_tests;
#[cfg(test)]
#[path = "../../dostoevsky-core/src/testing.rs"]
mod testing;
