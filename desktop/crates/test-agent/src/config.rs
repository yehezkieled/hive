//! The test agent's file: its address, the page's origin, its key files, and the enrolled
//! devices with their passkeys (protocol.md section 13). JSON, read strictly: an unknown
//! key is an error.
//!
//! ```json
//! {
//!   "address": "100.64.0.1:48446",
//!   "origin": "https://desktop-lfme032.tailfb3900.ts.net:8446",
//!   "identity_key": "identity.key",
//!   "desk": { "address": "127.0.0.1:8480", "pairing_key": "pairing.key" },
//!   "devices": [
//!     { "label": "iPad", "address": "100.64.0.2",
//!       "credentials": [ { "id": "<hex>", "public": "<130 hex: 04 || x || y>" } ] }
//!   ],
//!   "desktop": [1280, 720]
//! }
//! ```
//!
//! Key files hold 64 hex digits (32 bytes). Paths are relative to the file's folder.

use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::agent::{Credential, Device};
use hive_desktop_wire::limits::{MAX_CREDENTIAL_ID, MAX_CREDENTIALS};
use hive_desktop_wire::msg::label_ok;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileCredential {
    id: String,
    public: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileDevice {
    label: String,
    address: IpAddr,
    credentials: Vec<FileCredential>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileDesk {
    address: SocketAddr,
    pairing_key: PathBuf,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    address: SocketAddr,
    origin: String,
    identity_key: PathBuf,
    desk: Option<FileDesk>,
    devices: Vec<FileDevice>,
    desktop: Option<[u16; 2]>,
    max_decode_pixels: Option<u32>,
}

/// The desk link's settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Desk {
    /// The desk's loopback address.
    pub address: SocketAddr,
    /// The pairing key.
    pub pairing_key: [u8; 32],
}

/// The file, read and checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// The tailnet address and UDP port to bind.
    pub address: SocketAddr,
    /// The desk page's origin.
    pub origin: String,
    /// The identity key's 32 private bytes.
    pub identity_key: [u8; 32],
    /// The desk link, if any.
    pub desk: Option<Desk>,
    /// The enrolled devices.
    pub devices: Vec<Device>,
    /// The test picture's size.
    pub desktop: (u16, u16),
    /// The largest picture the client decodes.
    pub max_decode_pixels: Option<u32>,
}

/// Reads a key file: 64 hex digits, surrounding white space allowed.
pub fn read_key(path: &Path) -> Result<[u8; 32], String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut key = [0u8; 32];
    hex::decode_to_slice(text.trim(), &mut key).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(key)
}

/// Reads and checks the file at `path`.
pub fn load(path: &Path) -> Result<Config, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    parse(&text, path.parent().unwrap_or(Path::new(".")))
}

/// Checks the file's text; key paths are relative to `dir`.
pub fn parse(text: &str, dir: &Path) -> Result<Config, String> {
    let file: File = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let mut devices = Vec::new();
    for d in file.devices {
        if !label_ok(&d.label) {
            return Err(format!("device label {:?} is not 1 to 32 bytes", d.label));
        }
        if d.credentials.len() > MAX_CREDENTIALS {
            return Err(format!("{}: more than {MAX_CREDENTIALS} passkeys", d.label));
        }
        let mut credentials = Vec::new();
        for c in d.credentials {
            let id = hex::decode(&c.id).map_err(|e| format!("{}: credential id: {e}", d.label))?;
            if id.is_empty() || id.len() > MAX_CREDENTIAL_ID {
                return Err(format!(
                    "{}: a credential id is not 1 to 255 bytes",
                    d.label
                ));
            }
            let mut public = [0u8; 65];
            hex::decode_to_slice(&c.public, &mut public)
                .map_err(|e| format!("{}: public key: {e}", d.label))?;
            hive_desktop_keys::public_key(&public).map_err(|e| format!("{}: {e}", d.label))?;
            credentials.push(Credential { id, public });
        }
        devices.push(Device {
            label: d.label,
            address: d.address,
            credentials,
        });
    }
    let (w, h) = file.desktop.map_or((1280, 720), |[w, h]| (w, h));
    if w < 64 || h < 64 || w % 2 != 0 || h % 2 != 0 {
        return Err("desktop must be even and at least 64 × 64".into());
    }
    let desk = match file.desk {
        Some(d) => Some(Desk {
            address: d.address,
            pairing_key: read_key(&dir.join(d.pairing_key))?,
        }),
        None => None,
    };
    if desk.as_ref().is_some_and(|d| !d.address.ip().is_loopback()) {
        return Err("the desk link is loopback only".into());
    }
    Ok(Config {
        address: file.address,
        origin: file.origin,
        identity_key: read_key(&dir.join(file.identity_key))?,
        desk,
        devices,
        desktop: (w, h),
        max_decode_pixels: file.max_decode_pixels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const POINT: &str = "046b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c2964fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5";

    /// A folder of key files for one test. Tests run side by side, so each has its own.
    fn dir(test: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("hive-desktop-config-{}-{test}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("id.key"), format!("{}\n", "11".repeat(32))).unwrap();
        std::fs::write(d.join("pair.key"), "22".repeat(32)).unwrap();
        d
    }

    #[test]
    fn a_good_file_is_read() {
        let text = format!(
            r#"{{"address":"100.64.0.1:48446","origin":"https://pc.example:8446","identity_key":"id.key",
               "desk":{{"address":"127.0.0.1:8480","pairing_key":"pair.key"}},
               "devices":[{{"label":"iPad","address":"100.64.0.2","credentials":[{{"id":"0a0b","public":"{POINT}"}}]}}]}}"#
        );
        let c = parse(&text, &dir("good")).unwrap();
        assert_eq!(c.identity_key, [0x11; 32]);
        assert_eq!(c.desk.unwrap().pairing_key, [0x22; 32]);
        assert_eq!(c.devices[0].credentials[0].id, vec![0x0a, 0x0b]);
        assert_eq!(c.desktop, (1280, 720));
    }

    #[test]
    fn bad_files_are_refused() {
        let base = r#""address":"100.64.0.1:48446","origin":"o","identity_key":"id.key""#;
        let dir = dir("bad");
        for bad in [
            format!(r#"{{{base},"devices":[],"extra":1}}"#),
            format!(
                r#"{{{base},"devices":[{{"label":"","address":"100.64.0.2","credentials":[]}}]}}"#
            ),
            format!(
                r#"{{{base},"devices":[{{"label":"x","address":"100.64.0.2","credentials":[{{"id":"","public":"{POINT}"}}]}}]}}"#
            ),
            format!(
                r#"{{{base},"devices":[{{"label":"x","address":"100.64.0.2","credentials":[{{"id":"01","public":"{}"}}]}}]}}"#,
                &POINT[..128]
            ),
            format!(r#"{{{base},"devices":[],"desktop":[641,360]}}"#),
            format!(
                r#"{{{base},"devices":[],"desk":{{"address":"100.64.0.1:8480","pairing_key":"pair.key"}}}}"#
            ),
        ] {
            assert!(parse(&bad, &dir).is_err(), "{bad}");
        }
    }
}
