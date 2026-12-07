//! The enrolled device list (protocol.md section 6.8) and its file.
//!
//! One [`Record`] is one device with one passkey: a label approved at the console, the
//! device's Tailscale stable node id, the credential id, the public key, the counter and
//! the date. A device holds up to 8 passkeys, and one passkey (kept in iCloud Keychain)
//! may be enrolled for more than one device; each pair is its own record.
//!
//! The list lives in `C:\ProgramData\HiveDesktop\devices\`, which only SYSTEM and
//! administrators can read or write (section 10.3). Its file is a small line format with
//! fixed fields, read strictly: a file that is not exactly what [`DeviceList::encode`]
//! writes is refused whole, so there is one way to read it.
//!
//! ```text
//! hive-desktop devices 1
//! <label> TAB <node id> TAB <credential id, hex> TAB <public key, hex> TAB <counter> TAB <date, Unix s>
//! ```

use std::fmt;
use std::io::Write;
use std::path::Path;

use hive_desktop_wire::limits::{FINGERPRINT_LEN, MAX_CREDENTIAL_ID, MAX_CREDENTIALS, POINT_LEN};
use hive_desktop_wire::msg::label_ok;
use hive_desktop_wire::signoff::fingerprint_text;

use crate::passkey::Accepted;

/// The first line of the file.
pub const HEADER: &str = "hive-desktop devices 1";

/// The most records the file holds. The protocol bounds passkeys (8 in all, since
/// enrolment's `CHALLENGE` lists every one), not records; this bounds the file.
pub const MAX_RECORDS: usize = 64;

/// The longest node id accepted.
pub const MAX_NODE_ID: usize = 64;

/// Why the list refused a change, or a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListError {
    /// A label outside letters, digits, space, `.`, `_`, `-`, or longer than 32 bytes.
    Label,
    /// A node id that is empty, too long, or not letters and digits.
    NodeId,
    /// A credential id that is empty or longer than 255 bytes.
    CredentialId,
    /// A public key that is not a valid uncompressed P-256 point.
    PublicKey,
    /// The credential id is enrolled already, with another public key.
    Conflict,
    /// Enrolling it would make more than 8 passkeys in all.
    Full,
    /// More than [`MAX_RECORDS`] records.
    TooMany,
    /// `revoke` named no record.
    NoSuchRecord,
    /// The file is not exactly what this version writes; the text says where.
    File(String),
}

impl fmt::Display for ListError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ListError::Label => {
                f.write_str("a label is letters, digits, space, '.', '_', '-', at most 32")
            }
            ListError::NodeId => f.write_str("not a Tailscale stable node id"),
            ListError::CredentialId => f.write_str("a credential id is 1 to 255 bytes"),
            ListError::PublicKey => f.write_str("not an uncompressed P-256 public key"),
            ListError::Conflict => f.write_str("that credential id is enrolled with another key"),
            ListError::Full => write!(f, "{MAX_CREDENTIALS} passkeys are enrolled already"),
            ListError::TooMany => write!(f, "{MAX_RECORDS} records are enrolled already"),
            ListError::NoSuchRecord => f.write_str("no such device"),
            ListError::File(why) => write!(f, "the device list is not readable: {why}"),
        }
    }
}

impl std::error::Error for ListError {}

/// A device label, as `READY` carries it and the console approves it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Label(String);

impl Label {
    /// The label, if it is letters, digits, space, `.`, `_`, `-`, 1 to 32 bytes.
    pub fn new(label: &str) -> Result<Label, ListError> {
        if label_ok(label) {
            Ok(Label(label.to_string()))
        } else {
            Err(ListError::Label)
        }
    }

    /// The label the console proposes for a device: its Tailscale name with anything
    /// outside the label's characters made `-`, cut to 32 bytes; `device` if nothing is
    /// left.
    pub fn from_device_name(name: &str) -> Label {
        let cleaned: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, ' ' | '.' | '_' | '-') {
                    c
                } else {
                    '-'
                }
            })
            .take(hive_desktop_wire::limits::MAX_LABEL)
            .collect();
        let trimmed = cleaned.trim();
        Label::new(trimmed).unwrap_or_else(|_| Label("device".to_string()))
    }

    /// The label's text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Label {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A Tailscale stable node id (`Node.StableID`), the device's name in the list.
///
/// `[UNSURE]` of its exact alphabet on the Windows build (protocol.md section 15, point
/// 6); Tailscale's own are letters and digits, and only those are accepted here.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(String);

impl NodeId {
    /// The node id, if it is 1 to 64 ASCII letters and digits.
    pub fn new(id: &str) -> Result<NodeId, ListError> {
        if !id.is_empty()
            && id.len() <= MAX_NODE_ID
            && id.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            Ok(NodeId(id.to_string()))
        } else {
            Err(ListError::NodeId)
        }
    }

    /// The node id's text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One enrolled device with one passkey.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// Approved at the console; shown in `READY` and the audit log.
    pub label: Label,
    /// The device's Tailscale stable node id.
    pub node: NodeId,
    /// The passkey's credential id, 1 to 255 bytes.
    pub credential_id: Vec<u8>,
    /// The passkey's public key, an uncompressed P-256 point.
    pub public: [u8; POINT_LEN],
    /// The passkey's counter as last stored (section 6.6 check 9).
    pub counter: u32,
    /// When it was enrolled, Unix seconds.
    pub enrolled: u64,
}

impl Record {
    /// The passkey's fingerprint, as `ENROL_WAIT` carries it.
    pub fn fingerprint(&self) -> [u8; FINGERPRINT_LEN] {
        hive_desktop_keys::fingerprint(&self.public)
    }

    fn check(&self) -> Result<(), ListError> {
        if !label_ok(self.label.as_str()) {
            return Err(ListError::Label);
        }
        NodeId::new(self.node.as_str())?;
        if self.credential_id.is_empty() || self.credential_id.len() > MAX_CREDENTIAL_ID {
            return Err(ListError::CredentialId);
        }
        hive_desktop_keys::public_key(&self.public).map_err(|_| ListError::PublicKey)?;
        Ok(())
    }
}

/// What [`DeviceList::add`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Added {
    /// A new record.
    New,
    /// This device already had this passkey; nothing changed.
    Already,
}

/// The enrolled devices.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceList {
    records: Vec<Record>,
}

impl DeviceList {
    /// No device enrolled.
    pub fn new() -> DeviceList {
        DeviceList::default()
    }

    /// Every record, in the order `devices` numbers them (from 1).
    pub fn records(&self) -> &[Record] {
        &self.records
    }

    /// Whether nothing is enrolled.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Whether the device has at least one passkey enrolled.
    pub fn is_enrolled(&self, node: &NodeId) -> bool {
        self.records.iter().any(|r| &r.node == node)
    }

    /// The device's records: what `CHALLENGE` lists for intents 1 and 2.
    pub fn for_device<'a>(&'a self, node: &NodeId) -> impl Iterator<Item = &'a Record> + 'a {
        let node = node.clone();
        self.records.iter().filter(move |r| r.node == node)
    }

    /// The device's label: that of its first record.
    pub fn label(&self, node: &NodeId) -> Option<&Label> {
        self.for_device(node).next().map(|r| &r.label)
    }

    /// The credentials the passkey check accepts for this device (intents 1 and 2).
    pub fn accepted_for(&self, node: &NodeId) -> Vec<Accepted<'_>> {
        self.for_device(node).map(accepted).collect()
    }

    /// Every enrolled passkey once: what `CHALLENGE` lists for intent 3, and what the
    /// check accepts for an existing passkey in enrolment.
    pub fn accepted_all(&self) -> Vec<Accepted<'_>> {
        let mut out: Vec<Accepted<'_>> = Vec::new();
        for r in &self.records {
            if !out.iter().any(|a| a.id == r.credential_id.as_slice()) {
                out.push(accepted(r));
            }
        }
        out
    }

    /// The labels of the devices that hold this passkey.
    pub fn holders(&self, credential_id: &[u8]) -> Vec<&Label> {
        let mut out: Vec<&Label> = Vec::new();
        for r in self
            .records
            .iter()
            .filter(|r| r.credential_id == credential_id)
        {
            if !out.contains(&&r.label) {
                out.push(&r.label);
            }
        }
        out
    }

    /// The stored public key of an enrolled passkey.
    pub fn public_key(&self, credential_id: &[u8]) -> Option<&[u8; POINT_LEN]> {
        self.records
            .iter()
            .find(|r| r.credential_id == credential_id)
            .map(|r| &r.public)
    }

    /// Stores a passkey's counter after a verified answer (section 6.6 check 9). A
    /// passkey enrolled for more than one device has one counter, so every record of it
    /// moves.
    pub fn store_counter(&mut self, credential_id: &[u8], counter: u32) {
        for r in self
            .records
            .iter_mut()
            .filter(|r| r.credential_id == credential_id)
        {
            r.counter = counter;
        }
    }

    /// Adds a device's passkey. A passkey enrolled already keeps its key and counter: its
    /// credential id must come with the same public key.
    pub fn add(&mut self, mut record: Record) -> Result<Added, ListError> {
        record.check()?;
        if let Some(known) = self
            .records
            .iter()
            .find(|r| r.credential_id == record.credential_id)
        {
            if known.public != record.public {
                return Err(ListError::Conflict);
            }
            record.counter = known.counter;
        }
        let exists = |r: &Record| r.node == record.node && r.credential_id == record.credential_id;
        if self.records.iter().any(exists) {
            return Ok(Added::Already);
        }
        let new_passkey = !self
            .records
            .iter()
            .any(|r| r.credential_id == record.credential_id);
        if new_passkey && self.accepted_all().len() >= MAX_CREDENTIALS {
            return Err(ListError::Full);
        }
        if self.records.len() >= MAX_RECORDS {
            return Err(ListError::TooMany);
        }
        self.records.push(record);
        Ok(Added::New)
    }

    /// Whether a new passkey could be added now.
    pub fn has_room_for_passkey(&self) -> bool {
        self.accepted_all().len() < MAX_CREDENTIALS && self.records.len() < MAX_RECORDS
    }

    /// `revoke <n>`: removes record `n`, counted from 1 as `devices` lists them. The
    /// supervisor then ends that device's session with reason 10 (section 4.4).
    pub fn revoke(&mut self, n: usize) -> Result<Record, ListError> {
        if n == 0 || n > self.records.len() {
            return Err(ListError::NoSuchRecord);
        }
        Ok(self.records.remove(n - 1))
    }

    /// What `devices` prints: one numbered line per record.
    pub fn listing(&self) -> Vec<String> {
        self.records
            .iter()
            .enumerate()
            .map(|(i, r)| {
                format!(
                    "{}. {}  node {}  passkey {}  enrolled {}",
                    i + 1,
                    r.label,
                    r.node,
                    fingerprint_text(&r.fingerprint()),
                    date(r.enrolled),
                )
            })
            .collect()
    }

    /// The file's text.
    pub fn encode(&self) -> String {
        let mut out = String::from(HEADER);
        out.push('\n');
        for r in &self.records {
            out.push_str(&format!(
                "{}\t{}\t{}\t{}\t{}\t{}\n",
                r.label,
                r.node,
                hex(&r.credential_id),
                hex(&r.public),
                r.counter,
                r.enrolled
            ));
        }
        out
    }

    /// Reads the file's text. Anything but exactly what [`DeviceList::encode`] writes
    /// is refused.
    pub fn decode(text: &str) -> Result<DeviceList, ListError> {
        let bad = |line: usize, why: &str| ListError::File(format!("line {line}: {why}"));
        let body = text
            .strip_prefix(HEADER)
            .and_then(|rest| rest.strip_prefix('\n'))
            .ok_or_else(|| bad(1, "not a version 1 device list"))?;
        let mut list = DeviceList::new();
        if !body.is_empty() {
            let body = body
                .strip_suffix('\n')
                .ok_or_else(|| bad(0, "the last line has no end"))?;
            for (i, line) in body.split('\n').enumerate() {
                let n = i + 2;
                let fields: Vec<&str> = line.split('\t').collect();
                let [label, node, credential_id, public, counter, enrolled] = fields[..] else {
                    return Err(bad(n, "not six fields"));
                };
                let record = Record {
                    label: Label::new(label).map_err(|e| bad(n, &e.to_string()))?,
                    node: NodeId::new(node).map_err(|e| bad(n, &e.to_string()))?,
                    credential_id: unhex(credential_id).ok_or_else(|| bad(n, "credential id"))?,
                    public: unhex(public)
                        .and_then(|p| p.try_into().ok())
                        .ok_or_else(|| bad(n, "public key"))?,
                    counter: counter.parse().map_err(|_| bad(n, "counter"))?,
                    enrolled: enrolled.parse().map_err(|_| bad(n, "date"))?,
                };
                // Counters of one passkey must agree, or add() would drop one silently.
                if list
                    .records
                    .iter()
                    .any(|r| r.credential_id == record.credential_id && r.counter != record.counter)
                {
                    return Err(bad(n, "a passkey with two counters"));
                }
                match list.add(record) {
                    Ok(Added::New) => {}
                    Ok(Added::Already) => return Err(bad(n, "the same device and passkey twice")),
                    Err(e) => return Err(bad(n, &e.to_string())),
                }
            }
        }
        if list.encode() != text {
            return Err(ListError::File(
                "not written the way this version writes it".into(),
            ));
        }
        Ok(list)
    }

    /// Reads the list from its file. A missing file is an empty list; anything else
    /// that cannot be read is an error (the supervisor's `settings` fault).
    pub fn load(path: &Path) -> Result<DeviceList, ListError> {
        match std::fs::read(path) {
            Ok(bytes) => {
                let text =
                    String::from_utf8(bytes).map_err(|_| ListError::File("not UTF-8".into()))?;
                DeviceList::decode(&text)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(DeviceList::new()),
            Err(e) => Err(ListError::File(e.to_string())),
        }
    }

    /// Writes the list to its file: to a new file beside it, flushed to disk, then
    /// renamed over the old one, so a crash leaves the old list or the new one, whole.
    /// The new file takes the folder's access list.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let mut temporary = path.as_os_str().to_owned();
        temporary.push(".new");
        let temporary = std::path::PathBuf::from(temporary);
        {
            let mut file = std::fs::File::create(&temporary)?;
            file.write_all(self.encode().as_bytes())?;
            file.sync_all()?;
        }
        std::fs::rename(&temporary, path)
    }
}

fn accepted(r: &Record) -> Accepted<'_> {
    Accepted {
        id: &r.credential_id,
        public: &r.public,
        counter: r.counter,
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if text.is_empty() || !text.len().is_multiple_of(2) {
        return None;
    }
    let digit = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    };
    text.as_bytes()
        .chunks(2)
        .map(|pair| Some(digit(pair[0])? << 4 | digit(pair[1])?))
        .collect()
}

/// A Unix time in seconds as a UTC date, `YYYY-MM-DD`.
pub fn date(unix_seconds: u64) -> String {
    // Howard Hinnant's days-to-civil algorithm, for days since 1970-01-01.
    let days = (unix_seconds / 86_400) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(seed: u8) -> [u8; POINT_LEN] {
        let key = hive_desktop_keys::Ephemeral::from_bytes(&[seed; 32]).unwrap();
        key.public()
    }

    fn record(label: &str, node: &str, cred: &[u8], seed: u8) -> Record {
        Record {
            label: Label::new(label).unwrap(),
            node: NodeId::new(node).unwrap(),
            credential_id: cred.to_vec(),
            public: point(seed),
            counter: 0,
            enrolled: 1_796_601_600,
        }
    }

    #[test]
    fn labels_and_node_ids() {
        assert!(Label::new("iPad Pro_2.0-x").is_ok());
        assert_eq!(Label::new(""), Err(ListError::Label));
        assert_eq!(Label::new(&"a".repeat(33)), Err(ListError::Label));
        assert_eq!(Label::new("tab\there"), Err(ListError::Label));
        assert_eq!(
            Label::from_device_name("hezki's iPad").as_str(),
            "hezki-s iPad"
        );
        assert_eq!(Label::from_device_name("\u{1b}[31m").as_str(), "--31m");
        assert_eq!(Label::from_device_name("").as_str(), "device");
        assert_eq!(Label::from_device_name(&"x".repeat(40)).as_str().len(), 32);
        assert!(NodeId::new("nXy12CNTRL").is_ok());
        assert_eq!(NodeId::new("n-1"), Err(ListError::NodeId));
        assert_eq!(NodeId::new(""), Err(ListError::NodeId));
    }

    #[test]
    fn one_passkey_on_two_devices_has_one_counter() {
        let mut list = DeviceList::new();
        assert_eq!(list.add(record("iPad", "nA", b"c1", 1)), Ok(Added::New));
        assert_eq!(list.add(record("iPhone", "nB", b"c1", 1)), Ok(Added::New));
        assert_eq!(
            list.add(record("iPhone", "nB", b"c1", 1)),
            Ok(Added::Already)
        );
        assert_eq!(
            list.add(record("iPhone", "nB", b"c1", 2)),
            Err(ListError::Conflict)
        );
        list.store_counter(b"c1", 9);
        assert!(list.records().iter().all(|r| r.counter == 9));
        // A record added later for that passkey takes the stored counter.
        list.add(record("Mac", "nC", b"c1", 1)).unwrap();
        assert_eq!(list.records()[2].counter, 9);
        assert_eq!(list.accepted_all().len(), 1);
        assert_eq!(list.holders(b"c1").len(), 3);
        assert_eq!(list.accepted_for(&NodeId::new("nB").unwrap()).len(), 1);
    }

    #[test]
    fn at_most_eight_passkeys() {
        let mut list = DeviceList::new();
        for i in 0..8u8 {
            list.add(record("iPad", "nA", &[i + 1], i + 1)).unwrap();
        }
        assert!(!list.has_room_for_passkey());
        assert_eq!(
            list.add(record("iPad", "nA", &[99], 99)),
            Err(ListError::Full)
        );
        // An enrolled passkey can still go to another device.
        assert_eq!(list.add(record("iPhone", "nB", &[1], 1)), Ok(Added::New));
    }

    #[test]
    fn revoke_counts_from_one() {
        let mut list = DeviceList::new();
        list.add(record("iPad", "nA", b"c1", 1)).unwrap();
        list.add(record("iPhone", "nB", b"c2", 2)).unwrap();
        assert_eq!(list.revoke(0), Err(ListError::NoSuchRecord));
        assert_eq!(list.revoke(3), Err(ListError::NoSuchRecord));
        assert_eq!(list.revoke(1).unwrap().label.as_str(), "iPad");
        assert!(!list.is_enrolled(&NodeId::new("nA").unwrap()));
        assert_eq!(list.records().len(), 1);
    }

    #[test]
    fn the_file_reads_back_and_nothing_else_reads() {
        let mut list = DeviceList::new();
        list.add(record("iPad", "nA", b"c1", 1)).unwrap();
        list.add(record("iPhone", "nB", b"c1", 1)).unwrap();
        list.add(record("Key", "nB", &[0xab; 255], 3)).unwrap();
        list.store_counter(b"c1", 42);
        let text = list.encode();
        assert_eq!(DeviceList::decode(&text), Ok(list.clone()));
        assert_eq!(
            DeviceList::decode(&format!("{HEADER}\n")),
            Ok(DeviceList::new())
        );

        let line = text.lines().nth(1).unwrap().to_string();
        for broken in [
            String::new(),
            HEADER.to_string(),
            "hive-desktop devices 2\n".to_string(),
            text.replace('\t', " "),
            text.trim_end().to_string(),
            format!("{text}\n"),
            text.replace("\t42\t", "\t042\t"),
            text.replace("\t42\t", "\t+42\t"),
            text.replacen("abab", "ABAB", 1),
            format!("{text}{line}\n"),
            text.replacen("\t42\t", "\t41\t", 1),
            text.replace("iPad", "i\u{e9}Pad"),
            format!("{text}x\tnZ\t01\t{}\t0\t0\n", hex(&[4; 65])),
        ] {
            assert!(DeviceList::decode(&broken).is_err(), "read: {broken:?}");
        }
    }

    #[test]
    fn save_and_load() {
        let dir = std::env::temp_dir().join(format!("hive-desktop-auth-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("devices");
        assert_eq!(DeviceList::load(&path), Ok(DeviceList::new()));
        let mut list = DeviceList::new();
        list.add(record("iPad", "nA", b"c1", 1)).unwrap();
        list.save(&path).unwrap();
        assert_eq!(DeviceList::load(&path), Ok(list));
        std::fs::write(&path, b"junk").unwrap();
        assert!(DeviceList::load(&path).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn listing_and_dates() {
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(date(951_782_400), "2000-02-29");
        assert_eq!(date(1_796_601_600), "2026-12-07");
        let mut list = DeviceList::new();
        list.add(record("iPad", "nA", b"c1", 1)).unwrap();
        let line = &list.listing()[0];
        assert!(line.starts_with("1. iPad  node nA  passkey "), "{line}");
        assert!(line.ends_with("enrolled 2026-12-07"), "{line}");
    }
}
