//! The device check's decisions (protocol.md section 6.9), over what Tailscale on Windows
//! reports.
//!
//! The supervisor reads Tailscale's status and asks `whois`, read-only, through
//! `tailscale.exe` under Program Files or Tailscale's local API. Those calls, and reading
//! their output into the typed [`Node`] below, are Windows work and not here: the field
//! names on the Windows build are open (section 15, point 6). What is here is every
//! decision made from the answers, so each rule is tested on Linux:
//!
//! - which peers may be enrolled, or pass when enrolled (step 2 and step 8);
//! - the allowlist when arming, and in enrolment (step 3);
//! - whether a connection's address hint belongs to a device that passes (steps 6 and 7),
//!   and the re-check every 60 s during a session.

use std::net::Ipv4Addr;

use crate::devices::{DeviceList, NodeId};

/// One node as Tailscale reports it: a peer from the status, or a `whois` answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    /// Its stable node id (`ID` in the status, `Node.StableID` in `whois`).
    pub id: NodeId,
    /// Its owner's Tailscale user id (`UserID`, `Node.User`).
    pub user: u64,
    /// Whether it has any tag (`Tags`, `Node.Tags`).
    pub tagged: bool,
    /// Whether it is shared into the tailnet from another user's. `[UNSURE]` which field
    /// says so on the Windows build (section 15, point 6).
    pub shared_in: bool,
    /// Its tailnet IPv4 addresses (`TailscaleIPs`).
    pub addresses: Vec<Ipv4Addr>,
    /// Its name, shown at the console in enrolment.
    pub name: String,
    /// Its owner's login, shown at the console in enrolment.
    pub owner: String,
}

/// The PC's own node: whose devices may connect, and the one node that never may.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Me {
    /// The PC's stable node id.
    pub id: NodeId,
    /// The PC's Tailscale user id: the captain's.
    pub user: u64,
}

/// Why a device did not pass. The word goes to the audit log (`device-check`), and the
/// client hears only `REFUSE 3`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failed {
    /// Step 6: the address hint is not on the supervisor's allowlist.
    Allowlist,
    /// Step 7: Tailscale did not say who owns the address.
    Whois,
    /// Step 8: the node is the PC itself.
    OwnNode,
    /// Step 7: another user's node.
    User,
    /// Step 7: a tagged node.
    Tagged,
    /// Step 2: a node shared in from another tailnet user.
    SharedIn,
    /// Step 7: the node is not an enrolled device (or not the one expected).
    NotEnrolled,
}

impl Failed {
    /// The audit log's word.
    pub const fn word(self) -> &'static str {
        match self {
            Failed::Allowlist => "allowlist",
            Failed::Whois => "whois",
            Failed::OwnNode => "own-node",
            Failed::User => "user",
            Failed::Tagged => "tagged",
            Failed::SharedIn => "shared-in",
            Failed::NotEnrolled => "not-enrolled",
        }
    }
}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.word())
    }
}

/// Whether a node may be enrolled, or pass when enrolled: the captain's own, untagged,
/// not shared in, and never the PC itself (steps 2 and 8).
pub fn eligible(me: &Me, node: &Node) -> Result<(), Failed> {
    if node.id == me.id {
        return Err(Failed::OwnNode);
    }
    if node.user != me.user {
        return Err(Failed::User);
    }
    if node.tagged {
        return Err(Failed::Tagged);
    }
    if node.shared_in {
        return Err(Failed::SharedIn);
    }
    Ok(())
}

/// The allowlist when arming (step 3): the tailnet IPv4 addresses of the enrolled devices
/// that Tailscale knows and that are eligible. Empty means the `no-device` fault.
pub fn allowlist(me: &Me, peers: &[Node], devices: &DeviceList) -> Vec<Ipv4Addr> {
    addresses(
        peers
            .iter()
            .filter(|p| devices.is_enrolled(&p.id) && eligible(me, p).is_ok()),
    )
}

/// The allowlist in enrolment (step 3): the addresses of every eligible peer.
pub fn enrol_allowlist(me: &Me, peers: &[Node]) -> Vec<Ipv4Addr> {
    addresses(peers.iter().filter(|p| eligible(me, p).is_ok()))
}

fn addresses<'a>(nodes: impl Iterator<Item = &'a Node>) -> Vec<Ipv4Addr> {
    let mut out: Vec<Ipv4Addr> = nodes.flat_map(|n| n.addresses.iter().copied()).collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// What a connection is for, which decides whether its device must be enrolled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum For {
    /// `open` or `off`: the device must be enrolled.
    Enrolled,
    /// Enrolment: any eligible device.
    Enrol,
}

/// Steps 6 to 8 for a new connection: its address hint must be on `allowlist`, Tailscale's
/// `whois` for that address must name a node that owns it and is eligible, and, unless in
/// enrolment, is enrolled. Returns the node, which names the device from then on.
///
/// The hint only says which peer to check; it is not proof of where the packets came from
/// (the operating-system filters are).
pub fn vouch<'a>(
    me: &Me,
    allowlist: &[Ipv4Addr],
    hint: Ipv4Addr,
    whois: Option<&'a Node>,
    devices: &DeviceList,
    purpose: For,
) -> Result<&'a Node, Failed> {
    if !allowlist.contains(&hint) {
        return Err(Failed::Allowlist);
    }
    let node = whois.ok_or(Failed::Whois)?;
    if !node.addresses.contains(&hint) {
        return Err(Failed::Whois);
    }
    eligible(me, node)?;
    if purpose == For::Enrolled && !devices.is_enrolled(&node.id) {
        return Err(Failed::NotEnrolled);
    }
    Ok(node)
}

/// The re-check every 60 s during a session, and at every arm: Tailscale must still vouch
/// for the session's device at its address. A failure ends the session with reason 10.
pub fn recheck(
    me: &Me,
    device: &NodeId,
    hint: Ipv4Addr,
    whois: Option<&Node>,
    devices: &DeviceList,
) -> Result<(), Failed> {
    let node = whois.ok_or(Failed::Whois)?;
    if &node.id != device || !node.addresses.contains(&hint) {
        return Err(Failed::NotEnrolled);
    }
    eligible(me, node)?;
    if !devices.is_enrolled(device) {
        return Err(Failed::NotEnrolled);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices::{Label, Record};

    const CAPTAIN: u64 = 7;

    fn me() -> Me {
        Me {
            id: NodeId::new("nPC").unwrap(),
            user: CAPTAIN,
        }
    }

    fn node(id: &str, ip: [u8; 4]) -> Node {
        Node {
            id: NodeId::new(id).unwrap(),
            user: CAPTAIN,
            tagged: false,
            shared_in: false,
            addresses: vec![Ipv4Addr::from(ip)],
            name: id.to_string(),
            owner: "captain@example.com".into(),
        }
    }

    fn enrolled(ids: &[&str]) -> DeviceList {
        let mut list = DeviceList::new();
        for (i, id) in ids.iter().enumerate() {
            let seed = [i as u8 + 1; 32];
            list.add(Record {
                label: Label::new(id).unwrap(),
                node: NodeId::new(id).unwrap(),
                credential_id: vec![i as u8 + 1],
                public: hive_desktop_keys::Ephemeral::from_bytes(&seed)
                    .unwrap()
                    .public(),
                counter: 0,
                enrolled: 0,
            })
            .unwrap();
        }
        list
    }

    #[test]
    fn only_the_captains_untagged_unshared_other_nodes_are_eligible() {
        let me = me();
        assert_eq!(eligible(&me, &node("nIpad", [100, 64, 0, 2])), Ok(()));
        let mut pc = node("nPC", [100, 64, 0, 1]);
        assert_eq!(eligible(&me, &pc), Err(Failed::OwnNode));
        pc.id = NodeId::new("nOther").unwrap();
        pc.user = 8;
        assert_eq!(eligible(&me, &pc), Err(Failed::User));
        let mut tagged = node("nServer", [100, 64, 0, 3]);
        tagged.tagged = true;
        assert_eq!(eligible(&me, &tagged), Err(Failed::Tagged));
        let mut shared = node("nShared", [100, 64, 0, 4]);
        shared.shared_in = true;
        assert_eq!(eligible(&me, &shared), Err(Failed::SharedIn));
    }

    #[test]
    fn the_allowlists() {
        let me = me();
        let mut tagged = node("nTagged", [100, 64, 0, 9]);
        tagged.tagged = true;
        let peers = vec![
            node("nIpad", [100, 64, 0, 2]),
            node("nPhone", [100, 64, 0, 3]),
            node("nPC", [100, 64, 0, 1]),
            tagged,
        ];
        // The PC's own node and the tagged one never pass, even when listed as enrolled.
        let devices = enrolled(&["nIpad", "nPC", "nTagged", "nGone"]);
        assert_eq!(
            allowlist(&me, &peers, &devices),
            vec![Ipv4Addr::new(100, 64, 0, 2)]
        );
        assert_eq!(
            enrol_allowlist(&me, &peers),
            vec![Ipv4Addr::new(100, 64, 0, 2), Ipv4Addr::new(100, 64, 0, 3)]
        );
        assert!(allowlist(&me, &peers, &DeviceList::new()).is_empty());
    }

    #[test]
    fn vouching_for_a_connection() {
        let me = me();
        let ipad = node("nIpad", [100, 64, 0, 2]);
        let phone = node("nPhone", [100, 64, 0, 3]);
        let devices = enrolled(&["nIpad"]);
        let allow = allowlist(&me, &[ipad.clone(), phone.clone()], &devices);
        let ip = Ipv4Addr::new(100, 64, 0, 2);

        assert_eq!(
            vouch(&me, &allow, ip, Some(&ipad), &devices, For::Enrolled),
            Ok(&ipad)
        );
        assert_eq!(
            vouch(
                &me,
                &allow,
                Ipv4Addr::new(100, 64, 0, 3),
                Some(&phone),
                &devices,
                For::Enrolled
            ),
            Err(Failed::Allowlist)
        );
        assert_eq!(
            vouch(&me, &allow, ip, None, &devices, For::Enrolled),
            Err(Failed::Whois)
        );
        // Whois names a node that does not hold the address.
        assert_eq!(
            vouch(&me, &allow, ip, Some(&phone), &devices, For::Enrolled),
            Err(Failed::Whois)
        );
        // The address moved to an unenrolled node of the captain's.
        let mut moved = phone.clone();
        moved.addresses = vec![ip];
        assert_eq!(
            vouch(&me, &allow, ip, Some(&moved), &devices, For::Enrolled),
            Err(Failed::NotEnrolled)
        );
        // In enrolment, any eligible node on the enrolment allowlist.
        let enrol = enrol_allowlist(&me, &[ipad.clone(), phone.clone()]);
        let pip = Ipv4Addr::new(100, 64, 0, 3);
        assert_eq!(
            vouch(&me, &enrol, pip, Some(&phone), &devices, For::Enrol),
            Ok(&phone)
        );
    }

    #[test]
    fn rechecking_during_a_session() {
        let me = me();
        let ipad = node("nIpad", [100, 64, 0, 2]);
        let ip = Ipv4Addr::new(100, 64, 0, 2);
        let mut devices = enrolled(&["nIpad"]);
        assert_eq!(recheck(&me, &ipad.id, ip, Some(&ipad), &devices), Ok(()));
        // Removed from the tailnet: whois has no answer.
        assert_eq!(
            recheck(&me, &ipad.id, ip, None, &devices),
            Err(Failed::Whois)
        );
        // Changed owner.
        let mut sold = ipad.clone();
        sold.user = 9;
        assert_eq!(
            recheck(&me, &ipad.id, ip, Some(&sold), &devices),
            Err(Failed::User)
        );
        // Revoked at the PC.
        devices.revoke(1).unwrap();
        assert_eq!(
            recheck(&me, &ipad.id, ip, Some(&ipad), &devices),
            Err(Failed::NotEnrolled)
        );
    }
}
