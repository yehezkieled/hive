//! The Windows layer. It decides nothing: the supervisor's rules are in
//! `hive-desktop-supervisor`, the session helper's in `hive-desktop-session`, the records
//! in `hive-desktop-pipe`, the audit lines in `hive-desktop-audit`. This carries them out
//! with Win32 and is the only place in the agent that uses `unsafe`.
//!
//! Not here yet, and failing safe until they are:
//!
//! - The net helper (lane C) and its low-rights account (lane I): `start_net_helper`
//!   refuses, so arming faults with `helper`.
//! - Reading Tailscale's status and `whois` (open point 6): refused, so arming faults with
//!   `tailscale` before anything is started.
//! - The packet filters (open point 12): refused, so arming faults with `port`.
//! - Capture and encoding (lane D): the session helper sends no picture.
//! - Ctrl+Alt+Del (open point 14): the session helper does nothing on `SAS`.

mod console;
mod eventlog;
mod files;
mod helper;
mod host;
mod service;
mod session;
mod sys;

use crate::cli::Command;

/// Runs a command other than `version`.
pub fn run(command: Command) -> i32 {
    match command {
        Command::Version => 0,
        Command::Status => files::print_status(),
        Command::Service => service::run(),
        Command::SessionHelper => session::run(),
        Command::NetHelper => {
            eprintln!(
                "hive-desktop: the net helper is not built yet; it is started only by the \
                 supervisor"
            );
            1
        }
        Command::Enrol | Command::Devices | Command::Revoke(_) | Command::Off | Command::On => {
            console::client(command)
        }
    }
}
