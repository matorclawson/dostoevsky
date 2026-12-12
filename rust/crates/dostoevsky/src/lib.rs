//! Durable messaging and stream processing in a local directory. This crate is the one dependency line for the
//! engine: `dostoevsky-core` under its public name and, with the feature `workflow`, the workflow layer.
//!
//! ```
//! use dostoevsky::node::{config_from_json, Context, Message, Node, Partition};
//!
//! let dir = std::env::temp_dir().join(format!("dostoevsky-doc-{}", std::process::id()));
//! let config = config_from_json(br#"{"Node":"local","Nodes":["local"],"Topics":{"orders":1}}"#).unwrap();
//! let node = Node::open(&dir, &config).unwrap();
//! let ctx = Context::background();
//!
//! let message = Message {
//!     key: "customer-1".to_string(),
//!     value: Some(b"one order".to_vec()),
//!     id: "order-1".to_string(),
//! };
//! let sent = node.publish(&ctx, "orders", message).unwrap();
//! let read = node
//!     .read(&ctx, &Partition::new("orders", sent.number), sent.offset, false)
//!     .unwrap();
//! assert_eq!(read.id, "order-1");
//!
//! node.close().unwrap();
//! std::fs::remove_dir_all(&dir).unwrap();
//! ```

pub use dostoevsky_core::*;

/// The workflow layer.
#[cfg(feature = "workflow")]
pub mod workflow {
    pub use dostoevsky_workflow::*;
}
