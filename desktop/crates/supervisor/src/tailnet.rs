//! The device check's rules (protocol.md section 6.9), on what Tailscale on Windows says.
//!
//! How the answers are read from Tailscale is the Windows layer's part; these are the
//! rules applied to them.

use std::net::Ipv4Addr;

use hive_desktop_audit::DeviceCheckResult;
use hive_desktop_wire::msg::Path;

use crate::files::DeviceRecord;

/// A Tailscale node, as status or `whois` describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    /// Its stable node id.
    pub stable_id: String,
    /// The Tailscale user that owns it.
    pub user_id: u64,
    /// Whether it carries any tag.
    pub tagged: bool,
    /// Whether it is shared in from another tailnet. Only whois says so (its node's
    /// `Sharer`); the status does not, so its peers carry `false`.
    pub shared_in: bool,
    /// Its tailnet IPv4 address.
    pub addr: Ipv4Addr,
    /// Its Tailscale name, shown at the console when it enrols.
    pub name: String,
    /// Its owner's login, shown at the console when it enrols.
    pub owner: String,
    /// The path to it now.
    pub path: Path,
}

/// Tailscale's status on the PC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// Running and connected.
    pub connected: bool,
    /// The PC's own node.
    pub self_node: Peer,
    /// Its peers.
    pub peers: Vec<Peer>,
}

/// The PC's own node: what every peer is compared with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfNode {
    /// Its stable node id: never enrollable, never passes.
    pub stable_id: String,
    /// The PC's Tailscale user.
    pub user_id: u64,
    /// The PC's tailnet address: the only one the net helper binds.
    pub addr: Ipv4Addr,
}

/// Step 2: a peer that may be enrolled or admitted at all: the PC's own user, no tags, not
/// shared in, not the PC itself.
pub fn eligible(peer: &Peer, me: &SelfNode) -> Result<(), DeviceCheckResult> {
    if peer.stable_id == me.stable_id {
        return Err(DeviceCheckResult::SelfNode);
    }
    if peer.user_id != me.user_id || peer.tagged || peer.shared_in {
        return Err(DeviceCheckResult::Owner);
    }
    Ok(())
}

/// Steps 2 and 3: the allowlist. With `enrol`, every eligible peer; otherwise the eligible
/// peers that are enrolled devices.
pub fn allowlist(status: &Status, devices: &[DeviceRecord], enrol: bool) -> Vec<Ipv4Addr> {
    let me = self_node(status);
    let mut out: Vec<Ipv4Addr> = status
        .peers
        .iter()
        .filter(|p| eligible(p, &me).is_ok())
        .filter(|p| enrol || devices.iter().any(|d| d.stable_id == p.stable_id))
        .map(|p| p.addr)
        .filter(|a| *a != me.addr)
        .collect();
    out.sort();
    out.dedup();
    out
}

/// The PC's own node from a status.
pub fn self_node(status: &Status) -> SelfNode {
    SelfNode {
        stable_id: status.self_node.stable_id.clone(),
        user_id: status.self_node.user_id,
        addr: status.self_node.addr,
    }
}

/// Steps 6 to 8 for a connection: the hint must be on the allowlist, and Tailscale's
/// `whois` must name an eligible node that, outside enrolment, is an enrolled device.
pub fn check_connection(
    hint: Option<Ipv4Addr>,
    allowlist: &[Ipv4Addr],
    whois: Option<&Peer>,
    me: &SelfNode,
    devices: &[DeviceRecord],
    enrol: bool,
) -> Result<(), DeviceCheckResult> {
    let hint = hint.ok_or(DeviceCheckResult::Allowlist)?;
    if !allowlist.contains(&hint) {
        return Err(DeviceCheckResult::Allowlist);
    }
    let peer = whois.ok_or(DeviceCheckResult::Whois)?;
    if peer.addr != hint {
        return Err(DeviceCheckResult::Whois);
    }
    eligible(peer, me)?;
    if !enrol && !devices.iter().any(|d| d.stable_id == peer.stable_id) {
        return Err(DeviceCheckResult::NotEnrolled);
    }
    Ok(())
}

/// A device label from a Tailscale name: the allowed characters kept, others made `-`, at
/// most 32 bytes. The captain sees it at the console before he answers.
pub fn label_from_name(name: &str) -> String {
    let short = name.split('.').next().unwrap_or("");
    let label: String = short
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, ' ' | '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .take(32)
        .collect();
    let label = label.trim().to_string();
    if label.is_empty() {
        "device".to_string()
    } else {
        label
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(id: &str, user: u64, addr: [u8; 4]) -> Peer {
        Peer {
            stable_id: id.into(),
            user_id: user,
            tagged: false,
            shared_in: false,
            addr: Ipv4Addr::from(addr),
            name: format!("{id}.tail.ts.net"),
            owner: "captain@example.com".into(),
            path: Path::Direct,
        }
    }

    fn device(id: &str) -> DeviceRecord {
        DeviceRecord {
            label: id.into(),
            stable_id: id.into(),
            credential_id: vec![1],
            public: [4; 65],
            counter: 0,
            enrolled_s: 0,
        }
    }

    fn status() -> Status {
        let mut tagged = peer("tagged", 1, [100, 64, 0, 4]);
        tagged.tagged = true;
        let mut shared = peer("shared", 1, [100, 64, 0, 5]);
        shared.shared_in = true;
        Status {
            connected: true,
            self_node: peer("pc", 1, [100, 64, 0, 1]),
            peers: vec![
                peer("ipad", 1, [100, 64, 0, 2]),
                peer("phone", 1, [100, 64, 0, 3]),
                tagged,
                shared,
                peer("stranger", 2, [100, 64, 0, 6]),
                peer("pc", 1, [100, 64, 0, 7]),
            ],
        }
    }

    #[test]
    fn the_allowlist_holds_only_eligible_enrolled_devices() {
        let s = status();
        let devices = [
            device("ipad"),
            device("tagged"),
            device("stranger"),
            device("pc"),
        ];
        assert_eq!(
            allowlist(&s, &devices, false),
            [Ipv4Addr::new(100, 64, 0, 2)]
        );
        assert_eq!(
            allowlist(&s, &devices, true),
            [Ipv4Addr::new(100, 64, 0, 2), Ipv4Addr::new(100, 64, 0, 3)]
        );
    }

    #[test]
    fn a_connection_passes_only_with_hint_allowlist_and_whois_agreeing() {
        let s = status();
        let me = self_node(&s);
        let devices = [device("ipad")];
        let list = allowlist(&s, &devices, false);
        let ipad = &s.peers[0];
        let hint = Some(ipad.addr);
        assert_eq!(
            check_connection(hint, &list, Some(ipad), &me, &devices, false),
            Ok(())
        );
        assert_eq!(
            check_connection(None, &list, Some(ipad), &me, &devices, false),
            Err(DeviceCheckResult::Allowlist)
        );
        assert_eq!(
            check_connection(hint, &list, None, &me, &devices, false),
            Err(DeviceCheckResult::Whois)
        );
        // Whois names another node than the hint.
        assert_eq!(
            check_connection(hint, &list, Some(&s.peers[1]), &me, &devices, false),
            Err(DeviceCheckResult::Whois)
        );
        // The owner changed since arming.
        let mut moved = ipad.clone();
        moved.user_id = 2;
        assert_eq!(
            check_connection(hint, &list, Some(&moved), &me, &devices, false),
            Err(DeviceCheckResult::Owner)
        );
        // The PC itself never passes, whatever the lists say.
        let mut pc = s.self_node.clone();
        pc.addr = ipad.addr;
        assert_eq!(
            check_connection(hint, &list, Some(&pc), &me, &[device("pc")], false),
            Err(DeviceCheckResult::SelfNode)
        );
        // In enrolment an unenrolled eligible device passes; outside it does not.
        let phone = &s.peers[1];
        let enrol_list = allowlist(&s, &devices, true);
        assert_eq!(
            check_connection(
                Some(phone.addr),
                &enrol_list,
                Some(phone),
                &me,
                &devices,
                true
            ),
            Ok(())
        );
        assert_eq!(
            check_connection(
                Some(phone.addr),
                &enrol_list,
                Some(phone),
                &me,
                &devices,
                false
            ),
            Err(DeviceCheckResult::NotEnrolled)
        );
    }

    #[test]
    fn labels_from_names_keep_the_rules() {
        assert_eq!(label_from_name("ipad-pro.tail1234.ts.net"), "ipad-pro");
        assert_eq!(label_from_name("Captain's iPad"), "Captain-s iPad");
        assert_eq!(label_from_name(""), "device");
        assert_eq!(label_from_name(&"x".repeat(50)).len(), 32);
        assert!(hive_desktop_wire::msg::label_ok(&label_from_name("ü\"=")));
    }
}
