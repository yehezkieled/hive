//! The Linux test agent (protocol.md section 13): one process that serves a test picture
//! through the real protocol, so the client, the transport and the sign-off can be built
//! and measured without the PC.
//!
//! - [`agent::TestAgent`] is the core, without I/O: sign-off, sealing, the session's
//!   timers, input, and the picture with its quality ladder.
//! - [`pattern`] is the test picture; [`encode`] turns it into H.264 (openh264) or into
//!   the simulator's stand-in frames.
//! - [`config`] reads the file with the allowlist, the identity key and the enrolled
//!   passkeys.
//! - The binary adds the desk link and a UDP socket.

#![forbid(unsafe_code)]

pub mod agent;
pub mod config;
pub mod encode;
pub mod pattern;

pub use agent::{Credential, Device, PasskeyCheck, Settings, TestAgent, WebAuthnCheck};
