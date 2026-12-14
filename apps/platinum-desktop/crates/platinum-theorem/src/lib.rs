//! Production Theorem transport (`/api/chat/v1`, `/v1/theorem/agent/stream`,
//! `/api/resources/v1`), per-environment connection supervisor, real OS PTY
//! terminal registry, real scoped Git/hunk/review service, and loopback Theorem
//! contract server.

pub mod auth;
pub mod chat_client;
pub mod cloud;
pub mod connection;
pub mod environment_terminal;
pub mod files;
#[cfg(feature = "local-server")]
pub mod local_server;
pub mod pattern_language;
pub mod resources;
pub mod scm;
pub mod terminal;
