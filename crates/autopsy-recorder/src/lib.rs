//! autopsy-recorder: the local data plane of Autopsy.
//!
//! Data flow (details and diagrams in `docs/RECEIVER.md`):
//!
//! ```text
//! sender --POST /v1/traces--> server (handlers) --bounded channel--> aggregator
//!                                   |                                    |
//!                              otlp (decode)                        build_bundle
//!                                                                        |
//!                                                                     export (file)
//! ```
//!
//! `otlp`, `aggregate`, `flags` and `config` are pure (no sockets, no files, no clock),
//! so they can be tested without a network. `server` is the async glue and
//! `export` is the only code that writes files.
pub mod aggregate;
pub mod config;
pub mod export;
pub mod flags;
pub mod mcp;
pub mod otlp;
pub mod server;
