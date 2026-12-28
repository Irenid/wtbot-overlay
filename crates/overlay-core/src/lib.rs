#![forbid(unsafe_code)]

//! Core OS-independent domain logic for `wtbot-overlay`.
//!
//! Contains configuration types, RBAC capabilities mirroring `/api/overlay/v1/*`,
//! protocol DTOs, `127.0.0.1:8111` telemetry models/match detection, and fast
//! local scoreboard frame verification.

pub mod capture_verify;
pub mod config;
pub mod permissions;
pub mod protocol;
pub mod state;
pub mod tactical_map;
pub mod wt8111;
pub mod wt_identity;
