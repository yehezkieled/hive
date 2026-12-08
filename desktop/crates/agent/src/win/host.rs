//! What the supervisor asks of Windows ([`Host`]), carried out.

use std::fs::File;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::mpsc::Sender;
use std::thread;

use hive_desktop_audit::{AuditLog, Event};
use hive_desktop_pipe::media::{Slot, relay_feedback, relay_video};
use hive_desktop_pipe::net::{FromNet, ToNet};
use hive_desktop_pipe::session::{FromSession, ToSession};
use hive_desktop_supervisor::Host;
use hive_desktop_supervisor::files::{DeviceRecord, devices_to_json};
use hive_desktop_supervisor::filters::plan;
use hive_desktop_supervisor::tailnet::{Peer, Status};

use super::diag;
use super::eventlog::Coarse;
use super::files::write_atomic;
use super::filters::{self, Installed};
use super::helper::{Child, media_pipe, start_net, start_role};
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
    net: Option<Child>,
    /// The media relay's ends (10.4): the pipe to the net helper running now, and to the
    /// session helper running now.
    video_to_net: Slot,
    feedback_to_session: Slot,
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
            video_to_net: Slot::default(),
            feedback_to_session: Slot::default(),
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
        clear(&self.feedback_to_session);
    }

    /// Whether `generation` is the net helper running now.
    pub fn is_net(&self, generation: u64) -> bool {
        self.net
            .as_ref()
            .is_some_and(|c| c.generation == generation)
    }

    /// The net helper exited or broke the contract: as [`WinHost::forget_session`].
    pub fn forget_net(&mut self) {
        if let Some(child) = self.net.take() {
            child.stop(0);
        }
        clear(&self.video_to_net);
    }
}

/// Drops the relay's pipe to a helper that is gone.
fn clear(slot: &Slot) {
    if let Ok(mut held) = slot.lock() {
        *held = None;
    }
}

impl Host for WinHost {
    fn start_net_helper(&mut self) -> bool {
        self.forget_net();
        self.generation += 1;
        let generation = self.generation;
        let (child_media, media) = match media_pipe(true) {
            Ok(pipe) => pipe,
            Err(e) => {
                diag::line(
                    "service",
                    &format!("net helper: making its media pipe: {e}"),
                );
                return false;
            }
        };
        let (records, exits) = (self.events.clone(), self.events.clone());
        let started = start_net(
            generation,
            child_media,
            move |frame| match FromNet::decode(&frame) {
                Ok(record) => records.send(Ev::Net(generation, record)).is_ok(),
                Err(e) => {
                    diag::line("service", &format!("net helper sent a bad record: {e}"));
                    false
                }
            },
            move || {
                let _ = exits.send(Ev::NetExit(generation));
            },
            |log| diag::drain("net", log),
        );
        match started {
            Ok(child) => {
                diag::line("service", "net helper started");
                if let Ok(mut held) = self.video_to_net.lock() {
                    *held = Some(Box::new(media.video));
                }
                let to_session = self.feedback_to_session.clone();
                let from_net = media.feedback;
                thread::spawn(move || relay_feedback(from_net, &to_session));
                self.net = Some(child);
                true
            }
            Err(why) => {
                diag::line("service", &format!("net helper did not start: {why}"));
                false
            }
        }
    }

    fn stop_net_helper(&mut self) {
        if let Some(mut child) = self.net.take() {
            if let Ok(bytes) = ToNet::Stop.encode() {
                child.send(&bytes);
            }
            child.stop(HELPER_EXIT_MS);
        }
        clear(&self.video_to_net);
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
        clear(&self.feedback_to_session);
        let Some(session) = console_session() else {
            diag::line("service", "session helper: no session owns the screen");
            return false;
        };
        let (child_media, media) = match media_pipe(false) {
            Ok(pipe) => pipe,
            Err(e) => {
                diag::line(
                    "service",
                    &format!("session helper: making its media pipe: {e}"),
                );
                return false;
            }
        };
        self.generation += 1;
        let generation = self.generation;
        let (records, exits) = (self.events.clone(), self.events.clone());
        let started = start_role(
            session,
            "session-helper",
            generation,
            child_media,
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
                if let Ok(mut held) = self.feedback_to_session.lock() {
                    *held = Some(Box::new(media.feedback));
                }
                let to_net = self.video_to_net.clone();
                let from_session = media.video;
                thread::spawn(move || relay_video(from_session, &to_net));
                self.session = Some(child);
                true
            }
            Err(e) => {
                diag::line("service", &format!("session helper did not start: {e}"));
                false
            }
        }
    }

    fn stop_session_helper(&mut self) {
        if let Some(child) = self.session.take() {
            child.stop(HELPER_EXIT_MS);
        }
        clear(&self.feedback_to_session);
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
            diag::line(
                "service",
                "filters: no tailnet address from the last status read",
            );
            return false;
        };
        let plan = match plan(tailnet, port, allowlist, self.desk) {
            Ok(plan) => plan,
            Err(e) => {
                diag::line("service", &format!("filters: no plan: {e:?}"));
                return false;
            }
        };
        match filters::install(&plan, tailnet, port, allowlist) {
            Ok(installed) => {
                self.filters = Some(installed);
                true
            }
            Err(e) => {
                diag::line("service", &format!("filters did not install: {e}"));
                false
            }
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
        let status = tailscale::status()
            .inspect_err(|e| diag::line("service", &format!("tailscale status: {e}")))
            .ok();
        self.tailnet_addr = status.as_ref().map(|s| s.self_node.addr);
        if status.is_some() {
            self.last_status.clone_from(&status);
        }
        status
    }

    fn whois(&mut self, addr: Ipv4Addr) -> Option<Peer> {
        // The status only adds the path to the answer; whois alone decides who it is.
        tailscale::whois(addr, self.last_status.as_ref())
            .inspect_err(|e| diag::line("service", &format!("tailscale whois: {e}")))
            .ok()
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
