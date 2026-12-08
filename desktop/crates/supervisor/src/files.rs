//! The supervisor's files (protocol.md sections 5.5 and 10.3): the settings and the
//! enrolled devices, which only SYSTEM and administrators can write, and the public status
//! file it writes for the desk.
//!
//! The settings and the device list are read strictly: an unknown key, a missing key or a
//! value out of range is an error, and the agent faults with `settings` rather than run on
//! a guess. Nothing the captain's unraised account can write is read here (S15).

use std::net::SocketAddrV4;

use hive_desktop_pipe::session::{App, Command, MAX_ARGS, MAX_PROGRAM, MAX_WINDOW_TITLE, Tiles};
use hive_desktop_wire::limits::{MAX_APPS, MAX_CREDENTIAL_ID, MAX_LABEL, POINT_LEN};
use hive_desktop_wire::msg::label_ok;
use serde::{Deserialize, Serialize};

use crate::State;

/// Why a file could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileError(pub String);

impl std::fmt::Display for FileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for FileError {}

fn bad(what: &str) -> FileError {
    FileError(what.to_string())
}

/// `config\settings.json`, written by the installer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// The desk page's origin, as `location.origin` gives it.
    pub origin: String,
    /// The desk's host name: the passkeys' RP ID.
    pub rp_id: String,
    /// The UDP port.
    pub port: u16,
    /// The desk, on loopback.
    pub desk: SocketAddrV4,
    /// The captain's Windows account, as a SID: the one account besides SYSTEM and
    /// administrators that reads the audit log (10.3).
    pub owner_sid: String,
    /// What the tiles start.
    pub tiles: Tiles,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommandFile {
    program: String,
    #[serde(default)]
    args: String,
    #[serde(default)]
    elevate: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AppFile {
    label: String,
    #[serde(flatten)]
    command: CommandFile,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsFile {
    v: u8,
    origin: String,
    rp_id: String,
    #[serde(default = "default_port")]
    port: u16,
    desk: String,
    owner_sid: String,
    admin_shell: Option<CommandFile>,
    wsl: Option<CommandFile>,
    firstmate_window: Option<String>,
    firstmate: Option<CommandFile>,
    #[serde(default)]
    apps: Vec<AppFile>,
}

fn default_port() -> u16 {
    48446
}

fn command(c: CommandFile) -> Result<Command, FileError> {
    // A program is a full path: the agent never searches PATH for it.
    let full =
        c.program.len() > 3 && c.program.as_bytes()[1] == b':' && c.program.as_bytes()[2] == b'\\';
    if !full || c.program.len() > MAX_PROGRAM || c.args.len() > MAX_ARGS {
        return Err(bad("a command's program must be a full path, and short"));
    }
    if c.program.contains('"') || c.program.chars().any(char::is_control) {
        return Err(bad(
            "a command's program holds a quote or a control character",
        ));
    }
    if c.args.chars().any(char::is_control) {
        return Err(bad("a command's arguments hold a control character"));
    }
    Ok(Command {
        program: c.program,
        args: c.args,
        elevate: c.elevate,
    })
}

impl Settings {
    /// Reads the settings file.
    pub fn from_json(text: &str) -> Result<Settings, FileError> {
        let f: SettingsFile =
            serde_json::from_str(text).map_err(|e| FileError(format!("settings: {e}")))?;
        if f.v != 1 {
            return Err(bad("settings: version"));
        }
        if !f.origin.starts_with("https://") || f.origin.ends_with('/') {
            return Err(bad(
                "settings: origin must be https:// with no trailing slash",
            ));
        }
        let authority = &f.origin[8..];
        let host = authority
            .rsplit_once(':')
            .map_or(authority, |(host, _)| host);
        if f.rp_id.is_empty() || f.rp_id != host {
            return Err(bad("settings: rp_id must be the origin's host name"));
        }
        if f.port == 0 {
            return Err(bad("settings: port"));
        }
        let desk: SocketAddrV4 = f
            .desk
            .parse()
            .map_err(|_| bad("settings: desk must be an IPv4 address and port"))?;
        if !desk.ip().is_loopback() {
            return Err(bad("settings: the desk must be on loopback"));
        }
        if hive_desktop_audit::acl::check_user_sid(&f.owner_sid).is_err() {
            return Err(bad("settings: owner_sid must be a user account SID"));
        }
        if f.apps.len() > MAX_APPS {
            return Err(bad("settings: at most 16 apps"));
        }
        if let Some(w) = &f.firstmate_window
            && (w.is_empty() || w.len() > MAX_WINDOW_TITLE)
        {
            return Err(bad("settings: firstmate_window"));
        }
        let mut apps = Vec::new();
        for a in f.apps {
            if a.label.is_empty() || a.label.len() > MAX_LABEL {
                return Err(bad("settings: an app label must be 1 to 32 bytes"));
            }
            apps.push(App {
                label: a.label,
                command: command(a.command)?,
            });
        }
        Ok(Settings {
            origin: f.origin,
            rp_id: f.rp_id,
            port: f.port,
            desk,
            owner_sid: f.owner_sid,
            tiles: Tiles {
                admin_shell: f.admin_shell.map(command).transpose()?,
                wsl: f.wsl.map(command).transpose()?,
                firstmate_window: f.firstmate_window,
                firstmate: f.firstmate.map(command).transpose()?,
                apps,
            },
        })
    }
}

/// One enrolled device and its passkey (section 6.8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceRecord {
    /// Its label.
    pub label: String,
    /// Its Tailscale stable node id.
    pub stable_id: String,
    /// The passkey's credential id.
    pub credential_id: Vec<u8>,
    /// The passkey's public key.
    pub public: [u8; POINT_LEN],
    /// The signature counter last seen.
    pub counter: u32,
    /// When it was enrolled, Unix seconds.
    pub enrolled_s: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeviceFile {
    label: String,
    stable_id: String,
    credential_id: String,
    public: String,
    counter: u32,
    enrolled: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DevicesFile {
    v: u8,
    devices: Vec<DeviceFile>,
}

/// The most devices the list holds.
pub const MAX_DEVICES: usize = 64;

/// Reads `devices\devices.json`.
pub fn devices_from_json(text: &str) -> Result<Vec<DeviceRecord>, FileError> {
    let f: DevicesFile =
        serde_json::from_str(text).map_err(|e| FileError(format!("devices: {e}")))?;
    if f.v != 1 || f.devices.len() > MAX_DEVICES {
        return Err(bad("devices: version or count"));
    }
    f.devices
        .into_iter()
        .map(|d| {
            let credential_id = hex::decode(&d.credential_id).map_err(|_| bad("devices: id"))?;
            let public: [u8; POINT_LEN] = hex::decode(&d.public)
                .ok()
                .and_then(|p| p.try_into().ok())
                .ok_or(bad("devices: public key"))?;
            if !label_ok(&d.label)
                || credential_id.is_empty()
                || credential_id.len() > MAX_CREDENTIAL_ID
                || d.stable_id.is_empty()
                || d.stable_id.len() > 64
                || hive_desktop_keys::public_key(&public).is_err()
            {
                return Err(bad("devices: a record is out of range"));
            }
            Ok(DeviceRecord {
                label: d.label,
                stable_id: d.stable_id,
                credential_id,
                public,
                counter: d.counter,
                enrolled_s: d.enrolled,
            })
        })
        .collect()
}

/// Writes `devices\devices.json`.
pub fn devices_to_json(devices: &[DeviceRecord]) -> String {
    let f = DevicesFile {
        v: 1,
        devices: devices
            .iter()
            .map(|d| DeviceFile {
                label: d.label.clone(),
                stable_id: d.stable_id.clone(),
                credential_id: hex::encode(&d.credential_id),
                public: hex::encode(d.public),
                counter: d.counter,
                enrolled: d.enrolled_s,
            })
            .collect(),
    };
    // Serialising plain strings and numbers cannot fail.
    serde_json::to_string_pretty(&f).unwrap_or_default()
}

/// `public\status.json` (section 5.5): at most 1024 bytes, nothing about which device,
/// session or path.
pub fn status_json(
    state: State,
    since_s: u64,
    ends_s: Option<u64>,
    fault: &str,
    version: &str,
) -> String {
    let ends = match (state, ends_s) {
        (State::Live | State::Ending, Some(e)) => format!(",\"ends\":{e}"),
        _ => String::new(),
    };
    format!(
        "{{\"v\":1,\"state\":\"{}\",\"since\":{since_s}{ends},\"fault\":\"{fault}\",\"version\":\"{version}\"}}",
        state.word()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const SETTINGS: &str = r#"{
        "v": 1,
        "origin": "https://desk.example.ts.net:8446",
        "rp_id": "desk.example.ts.net",
        "desk": "127.0.0.1:8480",
        "owner_sid": "S-1-5-21-1004336348-1177238915-682003330-1001",
        "admin_shell": {"program": "C:\\Program Files\\WindowsApps\\wt.exe", "args": "-p PowerShell", "elevate": true},
        "wsl": {"program": "C:\\wt.exe", "args": "-p Ubuntu"},
        "firstmate_window": "firstmate",
        "apps": [{"label": "Notepad", "program": "C:\\Windows\\notepad.exe"}]
    }"#;

    #[test]
    fn settings_are_read_strictly() {
        let s = Settings::from_json(SETTINGS).unwrap();
        assert_eq!(s.port, 48446);
        assert_eq!(s.owner_sid, "S-1-5-21-1004336348-1177238915-682003330-1001");
        assert!(s.tiles.admin_shell.as_ref().unwrap().elevate);
        assert_eq!(s.tiles.apps[0].label, "Notepad");
        for broken in [
            SETTINGS.replace("\"v\": 1", "\"v\": 2"),
            SETTINGS.replace("https://", "http://"),
            SETTINGS.replace("127.0.0.1", "100.64.0.1"),
            SETTINGS.replace("C:\\\\Windows\\\\notepad.exe", "notepad.exe"),
            SETTINGS.replace("\"v\": 1,", "\"v\": 1, \"extra\": 0,"),
            SETTINGS.replace("\"owner_sid\"", "\"apps\": [], \"owner\""),
            SETTINGS.replace("S-1-5-21-1004336348-1177238915-682003330-1001", "S-1-1-0"),
            SETTINGS.replace("S-1-5-21-1004336348-1177238915-682003330-1001", "S-1-5-18"),
            SETTINGS.replace("-682003330-1001", "-682003330-1001)(A;;FA;;;WD"),
            SETTINGS.replace("\"rp_id\": \"desk.example.ts.net\"", "\"rp_id\": \"evil\""),
            SETTINGS.replace(
                "\"rp_id\": \"desk.example.ts.net\"",
                "\"rp_id\": \"desk.exa\"",
            ),
            SETTINGS.replace("\"rp_id\": \"desk.example.ts.net\"", "\"rp_id\": \"d\""),
            SETTINGS.replace(
                "\"rp_id\": \"desk.example.ts.net\"",
                "\"rp_id\": \"desk.example.ts.net:8446\"",
            ),
        ] {
            assert!(Settings::from_json(&broken).is_err(), "{broken}");
        }
    }

    #[test]
    fn the_installers_settings_are_read() {
        // deploy/windows/desktop-settings.json is what the installer writes, with the
        // captain's SID added (HiveDesktop.ps1, ConvertTo-HiveDesktopSettingsJson).
        let shipped = include_str!("../../../../deploy/windows/desktop-settings.json");
        let installed = shipped.replacen(
            "\"v\": 1,",
            "\"v\": 1, \"owner_sid\": \"S-1-5-21-1004336348-1177238915-682003330-1001\",",
            1,
        );
        let s = Settings::from_json(&installed).unwrap();
        assert_eq!(s.port, 48446);
        assert!(s.tiles.admin_shell.as_ref().unwrap().elevate);
        assert!(s.tiles.wsl.is_some());
        assert!(!s.tiles.apps.is_empty());
        // Without the SID the agent refuses it: the installer must add one.
        assert!(Settings::from_json(shipped).is_err());
    }

    #[test]
    fn devices_round_trip_and_refuse_bad_records() {
        let point = {
            use p256::elliptic_curve::sec1::ToSec1Point;
            let k = p256::SecretKey::from_slice(&[7; 32]).unwrap();
            let mut out = [0; 65];
            out.copy_from_slice(k.public_key().to_sec1_point(false).as_bytes());
            out
        };
        let d = DeviceRecord {
            label: "iPad".into(),
            stable_id: "nABC123CNTRL".into(),
            credential_id: vec![1, 2, 3],
            public: point,
            counter: 0,
            enrolled_s: 1_796_600_000,
        };
        let text = devices_to_json(std::slice::from_ref(&d));
        assert_eq!(devices_from_json(&text).unwrap(), [d]);
        assert!(devices_from_json(&text.replace("iPad", "i\\\"Pad")).is_err());
        assert!(devices_from_json(&text.replace(&hex::encode(point), &"00".repeat(65))).is_err());
    }

    #[test]
    fn status_says_only_what_section_5_5_allows() {
        assert_eq!(
            status_json(State::Live, 10, Some(20), "", "0.1.0"),
            r#"{"v":1,"state":"live","since":10,"ends":20,"fault":"","version":"0.1.0"}"#
        );
        assert_eq!(
            status_json(State::Fault, 10, Some(20), "tailscale", "0.1.0"),
            r#"{"v":1,"state":"fault","since":10,"fault":"tailscale","version":"0.1.0"}"#
        );
        let long = status_json(
            State::Ending,
            u64::MAX,
            Some(u64::MAX),
            "no-device",
            "0.1.0",
        );
        assert!(long.len() <= 1024);
    }
}
