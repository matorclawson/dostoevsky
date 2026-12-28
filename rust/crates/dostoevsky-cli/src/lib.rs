//! The command-line tools and the conformance driver.
//!
//! Phase 1 mirrors the Go engine module by module. Each module below names the Go file it mirrors and the
//! row of the port in which it is filled in. See `rust/PORT-NOTES.md` for the full map.

pub mod conform;
pub mod entry;
pub mod gateway_tool;
pub mod goflag;
pub mod memory;
pub mod owner_cookie;
pub mod repair_tool;
pub mod server_tool;
pub mod storage_tool;
pub mod upgrade_post;
pub mod upgrade_settings;
pub mod upgrade_target;
pub mod version;

#[cfg(test)]
#[path = "../test-support/core_testing.rs"]
mod testing;
