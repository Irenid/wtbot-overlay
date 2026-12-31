#![forbid(unsafe_code)]

//! Networking, `127.0.0.1:8111` poller, authentication, SSE room sync, and signed self-updater.
//!
//! Communicates exclusively with `127.0.0.1:8111`, the user's configured
//! `/api/overlay/v1/*` server, and public GitHub Releases (`manifest.json` + Ed25519 `.sig`).

pub mod auth;
pub mod client;
pub mod sse;
pub mod sync;
pub mod updater;
pub mod ws;
pub mod wt8111_poller;
pub mod wt_identity;
