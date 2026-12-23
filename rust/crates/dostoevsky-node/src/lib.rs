//! The Node addon (row 14b): a store of the Rust engine, opened and used from JavaScript.
//!
//! The library is loaded by Node as `dostoevsky.node` and speaks Node-API, the C interface Node keeps stable
//! across its releases. Its declarations are written out in [`napi`], so the addon needs no outside crate and no
//! Node headers to build. `index.js` beside this crate is the interface a program uses; the functions here take
//! plain positional arguments and are not meant to be called directly.
//!
//! Every call runs on the JavaScript thread and returns when the engine has answered: a publish returns once its
//! record is durable, as the engine's own `publish` does.
//!
//! The parts that call Node are left out of the test build, whose program is not loaded by Node and so has none
//! of its functions to link with.

#[cfg(not(test))]
mod addon;
#[cfg(not(test))]
mod napi;

mod plain;
mod stores;

#[cfg(feature = "sdk-alloc")]
#[global_allocator]
static SDK_ALLOC: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;
