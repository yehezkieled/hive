//! What the supervisor asks of Windows ([`Host`]), carried out.

use std::fs::File;
use std::net::Ipv4Addr;
use std::sync::mpsc::Sender;

use hive_desktop_audit::{AuditLog, Event};
use hive_desktop_pipe::net::ToNet;
use hive_desktop_pipe::session::{FromSession, ToSession};
use hive_desktop_supervisor::Host;
use hive_desktop_supervisor::files::{DeviceRecord, devices_to_json};
use hive_desktop_supervisor::tailnet::{Peer, Status};

use super::eventlog::Coarse;
use super::files::write_atomic;
use super::helper::{Child, start_role};
use super::service::Ev;
use super::sys::console_session;
use crate::paths;

/// How long a helper has to exit after its pipe closes.
const HELPER_EXIT_MS: u32 = 2_000;

/// The supervisor's Windows.
pub struct WinHost {
    events: Sender<Ev>,
    generation: u64,
    session: Option<Child>,
    /// Always `None` until the net helper exists (see `start_net_helper`).
    net: Option<Child>,
    audit: Option<AuditLog<File, Coarse>>,
}

impl WinHost {
    /// A host that posts helper records to `events` and writes the audit log through
    /// `audit` (none when the file could not be opened).
    pub fn new(events: Sender<Ev>, audit: Option<AuditLog<File, Coarse>>) -> WinHost {
        WinHost {
            events,
            generation: 0,
            session: None,
            net: None,
            audit,
        }
    }

    /// Whether `generation` is the session helper running now.
    pub fn is_session(&self, generation: u64) -> bool {
        self.session
            .as_ref()
            .is_some_and(|c| c.generation == generation)
    }

    /// The session helper exited or sent a record that did not decode: make sure it is
    /// gone, without telling the supervisor that it stopped it.
    pub fn forget_session(&mut self) {
        if let Some(child) = self.session.take() {
            child.stop(0);
        }
    }
}

impl Host for WinHost {
    fn start_net_helper(&mut self) -> bool {
        // The net helper is lane C's, and it runs under its own low-rights account, which
        // the installer (lane I) creates. Neither exists yet: refusing here makes arming
        // fault with `helper` and leaves nothing running.
        false
    }

    fn stop_net_helper(&mut self) {
        if let Some(mut child) = self.net.take() {
            if let Ok(bytes) = ToNet::Stop.encode() {
                child.send(&bytes);
            }
            child.stop(HELPER_EXIT_MS);
        }
    }

    fn to_net(&mut self, record: ToNet) {
        if let (Some(child), Ok(bytes)) = (&mut self.net, record.encode()) {
            child.send(&bytes);
        }
    }

    fn start_session_helper(&mut self) -> bool {
        if let Some(child) = self.session.take() {
            child.stop(0);
        }
        let Some(session) = console_session() else {
            return false;
        };
        self.generation += 1;
        let generation = self.generation;
        let (records, exits) = (self.events.clone(), self.events.clone());
        let started = start_role(
            session,
            "session-helper",
            generation,
            move |frame| match FromSession::decode(&frame) {
                Ok(record) => records.send(Ev::Session(generation, record)).is_ok(),
                Err(_) => false,
            },
            move || {
                let _ = exits.send(Ev::SessionExit(generation));
            },
        );
        match started {
            Ok(child) => {
                self.session = Some(child);
                true
            }
            Err(_) => false,
        }
    }

    fn stop_session_helper(&mut self) {
        if let Some(child) = self.session.take() {
            child.stop(HELPER_EXIT_MS);
        }
    }

    fn to_session(&mut self, record: ToSession) {
        if let (Some(child), Ok(bytes)) = (&mut self.session, record.encode()) {
            child.send(&bytes);
        }
    }

    fn install_filters(&mut self, _port: u16, _allowlist: &[Ipv4Addr]) -> bool {
        // Windows Filtering Platform filters are open point 12: refusing makes arming
        // fault with `port` before the net helper could start.
        false
    }

    fn remove_filters(&mut self) {
        // Nothing is ever installed (see install_filters).
    }

    fn tailnet(&mut self) -> Option<Status> {
        // How the service reads Tailscale is open point 6 (and 10.1 forbids starting
        // anything but its own helpers, so not `tailscale.exe`): no answer, so arming
        // faults with `tailscale`.
        None
    }

    fn whois(&mut self, _addr: Ipv4Addr) -> Option<Peer> {
        None
    }

    fn write_status(&mut self, json: &str) {
        let _ = write_atomic(
            paths::STATUS,
            json.as_bytes(),
            hive_desktop_audit::acl::PUBLIC,
        );
    }

    fn audit(&mut self, unix_ms: u64, event: &Event) {
        if let Some(log) = &mut self.audit {
            let _ = log.write(unix_ms, event);
        }
    }

    fn save_devices(&mut self, devices: &[DeviceRecord]) -> bool {
        write_atomic(
            paths::DEVICES,
            devices_to_json(devices).as_bytes(),
            hive_desktop_audit::acl::ADMIN_ONLY,
        )
        .is_ok()
    }

    fn save_off(&mut self, off: bool) -> bool {
        if off {
            write_atomic(
                paths::OFF_MARKER,
                b"off\n",
                hive_desktop_audit::acl::ADMIN_ONLY,
            )
            .is_ok()
        } else {
            match std::fs::remove_file(paths::OFF_MARKER) {
                Ok(()) => true,
                Err(e) => e.kind() == std::io::ErrorKind::NotFound,
            }
        }
    }
}
