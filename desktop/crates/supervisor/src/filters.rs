//! The operating-system packet filters for the net helper (protocol.md 6.9 step 4 and
//! 10.7), as a plan without I/O: which filters, on which layers, matching what. The
//! Windows layer installs exactly this plan with the Windows Filtering Platform and
//! nothing else. The tests here check the plan's shape against our own model of how WFP
//! weighs it, not against Windows filtering, which only a run on the PC can prove.
//!
//! Every filter matches only the net helper's program (its application id). Within the
//! agent's own sublayer the permits outweigh the blocks, and the blocks are hard: no other
//! sublayer's permit can let the helper past them. What the plan allows:
//!
//! - UDP on the agent's port, on the PC's tailnet address and the interface that holds
//!   it, with the allowlisted addresses only, in both directions (inbound first packets
//!   and outbound first packets);
//! - TCP from the helper to the desk, on loopback, to the desk's one port.
//!
//! Everything else the helper might send or receive, over IPv4 or IPv6, and any listening
//! socket, is blocked.

use std::net::{Ipv4Addr, SocketAddrV4};

/// The IP protocol numbers the plan uses.
pub const UDP: u8 = 17;
/// TCP.
pub const TCP: u8 = 6;

/// A WFP layer the plan uses: the application layer enforcement (ALE) points that see
/// a flow's first packet, in either direction, and listening.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Layer {
    /// An outbound first packet (or connect), IPv4.
    ConnectV4,
    /// An inbound first packet (or accept), IPv4.
    RecvAcceptV4,
    /// A TCP listen, IPv4.
    ListenV4,
    /// An outbound first packet, IPv6.
    ConnectV6,
    /// An inbound first packet, IPv6.
    RecvAcceptV6,
    /// A TCP listen, IPv6.
    ListenV6,
}

impl Layer {
    /// Every layer the plan blocks the helper on.
    pub const ALL: [Layer; 6] = [
        Layer::ConnectV4,
        Layer::RecvAcceptV4,
        Layer::ListenV4,
        Layer::ConnectV6,
        Layer::RecvAcceptV6,
        Layer::ListenV6,
    ];
}

/// What a filter does to what it matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Let it through this sublayer (weight 15).
    Permit,
    /// Hard block (weight 0): no other sublayer can permit it.
    Block,
}

/// One filter. Every filter also matches the net helper's application id. A `None` or
/// empty field matches anything; several remote addresses match any one of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filter {
    /// Where.
    pub layer: Layer,
    /// What.
    pub action: Action,
    /// The IP protocol.
    pub protocol: Option<u8>,
    /// The helper's own address.
    pub local_addr: Option<Ipv4Addr>,
    /// The helper's own port.
    pub local_port: Option<u16>,
    /// Only on the interface that holds the PC's tailnet address.
    pub tailnet_interface: bool,
    /// The far end's address: any one of these.
    pub remote_addrs: Vec<Ipv4Addr>,
    /// The far end's port.
    pub remote_port: Option<u16>,
}

/// Why no plan was made: the arm faults with `port`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanError {
    /// No allowlisted address: nothing to permit.
    EmptyAllowlist,
    /// An address that is not a single unicast host: unspecified, loopback, broadcast,
    /// multicast or link-local, among the allowlist or as the tailnet address.
    BadAddress,
    /// Port 0.
    BadPort,
    /// The desk is not on loopback, or on port 0.
    BadDesk,
}

fn unicast(addr: Ipv4Addr) -> bool {
    !(addr.is_unspecified()
        || addr.is_loopback()
        || addr.is_broadcast()
        || addr.is_multicast()
        || addr.is_link_local())
}

/// The filters for the net helper on `port` at `tailnet`, for `allowlist`, with its link
/// to `desk`.
pub fn plan(
    tailnet: Ipv4Addr,
    port: u16,
    allowlist: &[Ipv4Addr],
    desk: SocketAddrV4,
) -> Result<Vec<Filter>, PlanError> {
    if allowlist.is_empty() {
        return Err(PlanError::EmptyAllowlist);
    }
    if !unicast(tailnet) || allowlist.iter().any(|a| !unicast(*a) || *a == tailnet) {
        return Err(PlanError::BadAddress);
    }
    if port == 0 {
        return Err(PlanError::BadPort);
    }
    if !desk.ip().is_loopback() || desk.port() == 0 {
        return Err(PlanError::BadDesk);
    }
    let mut remote_addrs = allowlist.to_vec();
    remote_addrs.sort();
    remote_addrs.dedup();
    let udp = |layer| Filter {
        layer,
        action: Action::Permit,
        protocol: Some(UDP),
        local_addr: Some(tailnet),
        local_port: Some(port),
        tailnet_interface: true,
        remote_addrs: remote_addrs.clone(),
        remote_port: None,
    };
    let mut out = vec![
        udp(Layer::RecvAcceptV4),
        udp(Layer::ConnectV4),
        Filter {
            layer: Layer::ConnectV4,
            action: Action::Permit,
            protocol: Some(TCP),
            local_addr: None,
            local_port: None,
            tailnet_interface: false,
            remote_addrs: vec![*desk.ip()],
            remote_port: Some(desk.port()),
        },
    ];
    out.extend(Layer::ALL.iter().map(|&layer| Filter {
        layer,
        action: Action::Block,
        protocol: None,
        local_addr: None,
        local_port: None,
        tailnet_interface: false,
        remote_addrs: Vec::new(),
        remote_port: None,
    }));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Our own model of WFP, not Windows itself: whether the plan lets a first packet
    /// through. A matching permit outweighs the catch-all block, which covers every
    /// layer, so no matching permit is a block.
    fn allows(filters: &[Filter], packet: &Packet) -> bool {
        filters
            .iter()
            .any(|f| f.action == Action::Permit && matches(f, packet))
    }

    /// A flow's first packet, as the plan sees it.
    #[derive(Debug, Clone, PartialEq, Eq)]
    struct Packet {
        /// Where it is classified.
        layer: Layer,
        /// Its IP protocol.
        protocol: u8,
        /// The helper's address (`None` for IPv6).
        local_addr: Option<Ipv4Addr>,
        /// The helper's port.
        local_port: u16,
        /// Whether it is on the tailnet interface.
        on_tailnet: bool,
        /// The far end (`None` for IPv6).
        remote_addr: Option<Ipv4Addr>,
        /// The far end's port.
        remote_port: u16,
    }

    fn matches(f: &Filter, p: &Packet) -> bool {
        f.layer == p.layer
            && f.protocol.is_none_or(|x| x == p.protocol)
            && f.local_addr.is_none_or(|x| Some(x) == p.local_addr)
            && f.local_port.is_none_or(|x| x == p.local_port)
            && (!f.tailnet_interface || p.on_tailnet)
            && (f.remote_addrs.is_empty()
                || p.remote_addr.is_some_and(|r| f.remote_addrs.contains(&r)))
            && f.remote_port.is_none_or(|x| x == p.remote_port)
    }

    const PC: Ipv4Addr = Ipv4Addr::new(100, 64, 0, 1);
    const IPAD: Ipv4Addr = Ipv4Addr::new(100, 64, 0, 2);
    const OTHER: Ipv4Addr = Ipv4Addr::new(100, 64, 0, 9);
    const PORT: u16 = 41700;
    const DESK: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 8480);

    fn udp(layer: Layer, remote: Ipv4Addr) -> Packet {
        Packet {
            layer,
            protocol: UDP,
            local_addr: Some(PC),
            local_port: PORT,
            on_tailnet: true,
            remote_addr: Some(remote),
            remote_port: 50000,
        }
    }

    #[test]
    fn the_plan_allows_the_allowlist_both_ways_and_the_desk_only() {
        let f = plan(PC, PORT, &[IPAD], DESK).unwrap();
        // The allowlisted device, both directions.
        assert!(allows(&f, &udp(Layer::RecvAcceptV4, IPAD)));
        assert!(allows(&f, &udp(Layer::ConnectV4, IPAD)));
        // Anyone else, either direction, including the PC's own address and loopback.
        for addr in [
            OTHER,
            PC,
            Ipv4Addr::LOCALHOST,
            Ipv4Addr::new(192, 168, 1, 5),
        ] {
            assert!(!allows(&f, &udp(Layer::RecvAcceptV4, addr)), "{addr}");
            assert!(!allows(&f, &udp(Layer::ConnectV4, addr)), "{addr}");
        }
        // The allowlisted device, but another interface, port, local address or protocol.
        let mut p = udp(Layer::RecvAcceptV4, IPAD);
        p.on_tailnet = false;
        assert!(!allows(&f, &p));
        let mut p = udp(Layer::RecvAcceptV4, IPAD);
        p.local_port = PORT + 1;
        assert!(!allows(&f, &p));
        let mut p = udp(Layer::ConnectV4, IPAD);
        p.local_addr = Some(Ipv4Addr::new(192, 168, 1, 2));
        assert!(!allows(&f, &p));
        let mut p = udp(Layer::ConnectV4, IPAD);
        p.protocol = TCP;
        assert!(!allows(&f, &p));
        // The desk: TCP out to its one port on loopback, nothing else there.
        let desk = Packet {
            layer: Layer::ConnectV4,
            protocol: TCP,
            local_addr: Some(Ipv4Addr::LOCALHOST),
            local_port: 50001,
            on_tailnet: false,
            remote_addr: Some(Ipv4Addr::LOCALHOST),
            remote_port: 8480,
        };
        assert!(allows(&f, &desk));
        assert!(!allows(
            &f,
            &Packet {
                remote_port: 8481,
                ..desk.clone()
            }
        ));
        assert!(!allows(
            &f,
            &Packet {
                protocol: UDP,
                ..desk.clone()
            }
        ));
        assert!(!allows(
            &f,
            &Packet {
                layer: Layer::RecvAcceptV4,
                ..desk.clone()
            }
        ));
        // IPv6 and listening: never.
        for layer in [
            Layer::ConnectV6,
            Layer::RecvAcceptV6,
            Layer::ListenV4,
            Layer::ListenV6,
        ] {
            let p = Packet {
                layer,
                local_addr: None,
                remote_addr: None,
                ..udp(layer, IPAD)
            };
            assert!(!allows(&f, &p), "{layer:?}");
        }
        // Every layer has its hard block.
        for layer in Layer::ALL {
            assert!(f.iter().any(|x| x.layer == layer
                && x.action == Action::Block
                && x.protocol.is_none()
                && x.remote_addrs.is_empty()));
        }
    }

    #[test]
    fn a_bad_plan_is_refused() {
        assert_eq!(plan(PC, PORT, &[], DESK), Err(PlanError::EmptyAllowlist));
        for bad in [
            Ipv4Addr::UNSPECIFIED,
            Ipv4Addr::LOCALHOST,
            Ipv4Addr::BROADCAST,
            Ipv4Addr::new(224, 0, 0, 1),
            Ipv4Addr::new(169, 254, 1, 1),
            PC,
        ] {
            assert_eq!(
                plan(PC, PORT, &[IPAD, bad], DESK),
                Err(PlanError::BadAddress)
            );
        }
        assert_eq!(
            plan(Ipv4Addr::UNSPECIFIED, PORT, &[IPAD], DESK),
            Err(PlanError::BadAddress)
        );
        assert_eq!(plan(PC, 0, &[IPAD], DESK), Err(PlanError::BadPort));
        assert_eq!(
            plan(PC, PORT, &[IPAD], SocketAddrV4::new(PC, 8480)),
            Err(PlanError::BadDesk)
        );
        assert_eq!(
            plan(PC, PORT, &[IPAD], SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)),
            Err(PlanError::BadDesk)
        );
    }

    #[test]
    fn duplicate_addresses_are_listed_once() {
        let f = plan(PC, PORT, &[IPAD, OTHER, IPAD], DESK).unwrap();
        assert_eq!(f[0].remote_addrs, [IPAD, OTHER]);
    }
}
