//! What the supervisor asks of Windows ([`Host`]), carried out.

use std::fs::File;
use std::net::Ipv4Addr;
use std::sync::mpsc::Sender;
use std::thread;

use hive_desktop_audit::{AuditLog, Event};
use hive_desktop_pipe::media::{Slot, relay_feedback, relay_video};
use hive_desktop_pipe::net::{FromNet, ToNet};
use hive_desktop_pipe::session::{FromSession, ToSession};
use hive_desktop_supervisor::Host;
use hive_desktop_supervisor::files::{DeviceRecord, devices_to_json};
use hive_desktop_supervisor::tailnet::{Peer, Status};

use super::diag;
use super::eventlog::Coarse;
use super::files::write_atomic;
use super::helper::{Child, media_pipe, start_net, start_role};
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
    net: Option<Child>,
    /// The media relay's ends (10.4): the pipe to the net helper running now, and to the
    /// session helper running now.
    video_to_net: Slot,
    feedback_to_session: Slot,
    audit: AuditLog<File, Coarse>,
}

impl WinHost {
    /// A host that posts helper records to `events` and writes the audit log through
    /// `audit`.
    pub fn new(events: Sender<Ev>, audit: AuditLog<File, Coarse>) -> WinHost {
        WinHost {
            events,
            generation: 0,
            session: None,
            net: None,
            video_to_net: Slot::default(),
            feedback_to_session: Slot::default(),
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
