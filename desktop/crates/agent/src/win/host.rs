//! What the supervisor asks of Windows ([`Host`]), carried out.

use std::fs::File;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::mpsc::Sender;

use hive_desktop_audit::{AuditLog, Event};
use hive_desktop_pipe::net::ToNet;
use hive_desktop_pipe::session::{FromSession, ToSession};
use hive_desktop_supervisor::Host;
use hive_desktop_supervisor::files::{DeviceRecord, devices_to_json};
use hive_desktop_supervisor::filters::plan;
use hive_desktop_supervisor::tailnet::{Peer, Status};

use super::eventlog::Coarse;
use super::files::write_atomic;
use super::filters::{self, Installed};
use super::helper::{Child, start_role};
use super::service::Ev;
use super::sys::console_session;
use super::tailscale;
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
    audit: AuditLog<File, Coarse>,
    /// The desk, on loopback: the net helper's one TCP peer.
    desk: SocketAddrV4,
    /// The PC's tailnet address from the latest status read, which arming reads just
    /// before it installs the filters; `None` when that read failed.
    tailnet_addr: Option<Ipv4Addr>,
    /// The last status read that succeeded, for each peer's path.
    last_status: Option<Status>,
    /// The packet filters while armed.
    filters: Option<Installed>,
}

impl WinHost {
    /// A host that posts helper records to `events`, writes the audit log through
    /// `audit`, and lets the net helper reach `desk`.
    pub fn new(events: Sender<Ev>, audit: AuditLog<File, Coarse>, desk: SocketAddrV4) -> WinHost {
        WinHost {
            events,
            generation: 0,
            session: None,
            net: None,
            audit,
            desk,
            tailnet_addr: None,
            last_status: None,
            filters: None,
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

    fn install_filters(&mut self, port: u16, allowlist: &[Ipv4Addr]) -> bool {
        // Never two sets: whatever is there goes first.
        self.remove_filters();
        // The tailnet address is the one the status just read gave; without it there is
        // nothing to bind the filters to.
        let Some(tailnet) = self.tailnet_addr else {
            return false;
        };
        let Ok(plan) = plan(tailnet, port, allowlist, self.desk) else {
            return false;
        };
        match filters::install(&plan, tailnet, port, allowlist) {
            Ok(installed) => {
                self.filters = Some(installed);
                true
            }
            Err(_) => false,
        }
    }

    fn remove_filters(&mut self) {
        match self.filters.take() {
            Some(installed) => installed.remove(),
            // Nothing of this process's: still clear a firewall rule that a service that
            // died while armed left behind (the supervisor calls this at start).
            None => {
                let _ = filters::remove_firewall_rules();
            }
        }
    }

    fn tailnet(&mut self) -> Option<Status> {
        let status = tailscale::status().ok();
        self.tailnet_addr = status.as_ref().map(|s| s.self_node.addr);
        if status.is_some() {
            self.last_status.clone_from(&status);
        }
        status
    }

    fn whois(&mut self, addr: Ipv4Addr) -> Option<Peer> {
        // The status only adds the path to the answer; whois alone decides who it is.
        tailscale::whois(addr, self.last_status.as_ref()).ok()
    }

    fn write_status(&mut self, json: &str) {
        let _ = write_atomic(
            paths::STATUS,
            json.as_bytes(),
            hive_desktop_audit::acl::PUBLIC,
        );
    }

    fn audit(&mut self, unix_ms: u64, event: &Event) -> bool {
        self.audit.write(unix_ms, event).is_ok()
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
