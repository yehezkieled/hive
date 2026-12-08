//! Reading Tailscale's answers from its local API (protocol.md section 6.9): the request
//! bytes, the HTTP response and the JSON, turned into [`Status`] and [`Peer`].
//!
//! The Windows layer carries the bytes over tailscaled's named pipe; this part has no
//! I/O, so it is tested on Linux. Everything here is strict and bounded: a response that
//! is not a plain `200` with a complete body, or JSON without the fields the device check
//! needs, gives no answer, and no answer makes arming fault with `tailscale` and a
//! connection fail its `whois`. Unknown fields are ignored, so a newer Tailscale that adds
//! fields still reads.
//!
//! The field names are Tailscale's (`ipnstate.Status`, `ipnstate.PeerStatus`,
//! `apitype.WhoIsResponse`, `tailcfg.Node`, `tailcfg.UserProfile`), read from its source
//! and from the CLI's `--json` output of Tailscale 1.104.5 on the PC. `[UNSURE]` that the
//! local API returns the same shape over the pipe: the read-only probe settles it.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;

use hive_desktop_wire::msg::Path;
use serde::Deserialize;

use crate::tailnet::{Peer, Status};

/// The most bytes of a response read from the pipe, headers included. The status of a
/// small tailnet is a few tens of KiB.
pub const MAX_RESPONSE: usize = 4 << 20;

/// The most bytes of the status line and headers.
const MAX_HEAD: usize = 16 << 10;

/// The host name tailscaled's local API accepts (`apitype.LocalAPIHost`).
const HOST: &str = "local-tailscaled.sock";

/// The request for the status.
pub fn status_request() -> Vec<u8> {
    request("/localapi/v0/status")
}

/// The request for `whois` of a tailnet address. The address is formatted here from four
/// bytes, so nothing from outside reaches the request line.
pub fn whois_request(addr: Ipv4Addr) -> Vec<u8> {
    request(&format!("/localapi/v0/whois?addr={addr}"))
}

fn request(path: &str) -> Vec<u8> {
    format!(
        "GET {path} HTTP/1.1\r\nHost: {HOST}\r\nAccept: application/json\r\n\
         Connection: close\r\n\r\n"
    )
    .into_bytes()
}

/// Why a response gave no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Not an HTTP/1.x response, or its framing does not add up.
    Malformed,
    /// A status code other than 200.
    Status(u16),
    /// Larger than [`MAX_RESPONSE`], or headers larger than 16 KiB.
    TooLarge,
    /// The JSON is not the shape the device check needs.
    Json,
}

/// The body of a complete `200` response read until the server closed the pipe.
pub fn body(response: &[u8]) -> Result<Vec<u8>, Error> {
    if response.len() > MAX_RESPONSE {
        return Err(Error::TooLarge);
    }
    let head_end = find(response, b"\r\n\r\n").ok_or(if response.len() > MAX_HEAD {
        Error::TooLarge
    } else {
        Error::Malformed
    })?;
    if head_end > MAX_HEAD {
        return Err(Error::TooLarge);
    }
    let head = std::str::from_utf8(&response[..head_end]).map_err(|_| Error::Malformed)?;
    let rest = &response[head_end + 4..];
    let mut lines = head.split("\r\n");
    let status_line = lines.next().ok_or(Error::Malformed)?;
    let mut parts = status_line.splitn(3, ' ');
    let version = parts.next().unwrap_or("");
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err(Error::Malformed);
    }
    let code = parts.next().unwrap_or("");
    if code.len() != 3 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Error::Malformed);
    }
    let code: u16 = code.parse().map_err(|_| Error::Malformed)?;
    if code != 200 {
        return Err(Error::Status(code));
    }
    let mut length = None;
    let mut chunked = false;
    for line in lines {
        let (name, value) = line.split_once(':').ok_or(Error::Malformed)?;
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-length") {
            if length.is_some()
                || value.is_empty()
                || value.len() > 9
                || !value.bytes().all(|b| b.is_ascii_digit())
            {
                return Err(Error::Malformed);
            }
            length = Some(value.parse::<usize>().map_err(|_| Error::Malformed)?);
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            if !value.eq_ignore_ascii_case("chunked") || chunked {
                return Err(Error::Malformed);
            }
            chunked = true;
        }
    }
    match (chunked, length) {
        (true, Some(_)) => Err(Error::Malformed),
        (true, None) => dechunk(rest),
        (false, Some(n)) if rest.len() == n => Ok(rest.to_vec()),
        (false, Some(_)) => Err(Error::Malformed),
        (false, None) => Ok(rest.to_vec()),
    }
}

/// Decodes a chunked body that must end with its last chunk.
fn dechunk(mut rest: &[u8]) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    loop {
        let line_end = find(rest, b"\r\n").ok_or(Error::Malformed)?;
        let line = std::str::from_utf8(&rest[..line_end]).map_err(|_| Error::Malformed)?;
        let size = line.split(';').next().unwrap_or("").trim();
        if size.is_empty() || size.len() > 8 || !size.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::Malformed);
        }
        let size = usize::from_str_radix(size, 16).map_err(|_| Error::Malformed)?;
        rest = &rest[line_end + 2..];
        if size == 0 {
            // Trailers, if any, are ignored; the body is complete.
            return Ok(out);
        }
        if rest.len() < size + 2 || &rest[size..size + 2] != b"\r\n" {
            return Err(Error::Malformed);
        }
        if out.len() + size > MAX_RESPONSE {
            return Err(Error::TooLarge);
        }
        out.extend_from_slice(&rest[..size]);
        rest = &rest[size + 2..];
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

// ---- the JSON -------------------------------------------------------------------------

#[derive(Deserialize)]
#[allow(non_snake_case)]
struct StatusJson {
    BackendState: String,
    #[serde(rename = "Self")]
    SelfNode: Option<PeerJson>,
    #[serde(default)]
    Peer: Option<BTreeMap<String, PeerJson>>,
    #[serde(default)]
    User: Option<BTreeMap<String, UserJson>>,
}

#[derive(Deserialize)]
#[allow(non_snake_case)]
struct PeerJson {
    ID: String,
    UserID: i64,
    #[serde(default)]
    TailscaleIPs: Option<Vec<String>>,
    #[serde(default)]
    DNSName: String,
    #[serde(default)]
    HostName: String,
    #[serde(default)]
    Tags: Option<Vec<String>>,
    #[serde(default)]
    ShareeNode: bool,
    #[serde(default)]
    CurAddr: String,
    #[serde(default)]
    Relay: String,
    #[serde(default)]
    PeerRelay: String,
}

#[derive(Deserialize)]
#[allow(non_snake_case)]
struct UserJson {
    #[serde(default)]
    LoginName: String,
}

#[derive(Deserialize)]
#[allow(non_snake_case)]
struct WhoisJson {
    Node: NodeJson,
    UserProfile: ProfileJson,
}

#[derive(Deserialize)]
#[allow(non_snake_case)]
struct NodeJson {
    StableID: String,
    User: i64,
    #[serde(default)]
    Sharer: i64,
    #[serde(default)]
    Name: String,
    #[serde(default)]
    ComputedName: String,
    #[serde(default)]
    Addresses: Option<Vec<String>>,
    #[serde(default)]
    Tags: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[allow(non_snake_case)]
struct ProfileJson {
    ID: i64,
    #[serde(default)]
    LoginName: String,
}

/// The status from `/localapi/v0/status`'s body. `None` when the JSON lacks the PC's own
/// node, its user or its tailnet IPv4 address. A peer without an IPv4 address, or with a
/// user id that is not a positive number, is left out: it can never be on the allowlist.
pub fn status_from_json(body: &[u8]) -> Result<Status, Error> {
    let json: StatusJson = serde_json::from_slice(body).map_err(|_| Error::Json)?;
    let users = json.User.unwrap_or_default();
    let owner = |id: u64| {
        users
            .get(&id.to_string())
            .map(|u| u.LoginName.clone())
            .unwrap_or_default()
    };
    let me = json.SelfNode.ok_or(Error::Json)?;
    let self_node = peer_from_status(&me, &owner).ok_or(Error::Json)?;
    let peers = json
        .Peer
        .unwrap_or_default()
        .values()
        .filter_map(|p| peer_from_status(p, &owner))
        .collect();
    Ok(Status {
        connected: json.BackendState == "Running",
        self_node,
        peers,
    })
}

fn peer_from_status(p: &PeerJson, owner: &impl Fn(u64) -> String) -> Option<Peer> {
    if p.ID.is_empty() {
        return None;
    }
    let user_id = user_id(p.UserID)?;
    let addr = first_v4(p.TailscaleIPs.as_deref().unwrap_or_default())?;
    let name = if p.DNSName.is_empty() {
        p.HostName.clone()
    } else {
        p.DNSName.trim_end_matches('.').to_string()
    };
    let path = if !p.CurAddr.is_empty() {
        Path::Direct
    } else if !p.PeerRelay.is_empty() {
        Path::PeerRelay
    } else if !p.Relay.is_empty() {
        Path::Relay
    } else {
        Path::Unknown
    };
    Some(Peer {
        stable_id: p.ID.clone(),
        user_id,
        tagged: p.Tags.as_ref().is_some_and(|t| !t.is_empty()),
        shared_in: p.ShareeNode,
        addr,
        name,
        owner: owner(user_id),
        path,
    })
}

/// The node that owns `addr`, from `/localapi/v0/whois`'s body. `None` unless the node
/// lists `addr` among its addresses and the user profile is the node's own user. The path
/// is taken from `status` (whois does not say it); unknown without one.
pub fn whois_from_json(
    body: &[u8],
    addr: Ipv4Addr,
    status: Option<&Status>,
) -> Result<Peer, Error> {
    let json: WhoisJson = serde_json::from_slice(body).map_err(|_| Error::Json)?;
    let node = json.Node;
    if node.StableID.is_empty() || json.UserProfile.ID != node.User {
        return Err(Error::Json);
    }
    let user_id = user_id(node.User).ok_or(Error::Json)?;
    let addresses = node.Addresses.unwrap_or_default();
    if !addresses.iter().any(|a| v4_of(a) == Some(addr)) {
        return Err(Error::Json);
    }
    let name = if node.Name.is_empty() {
        node.ComputedName
    } else {
        node.Name.trim_end_matches('.').to_string()
    };
    let path = status
        .and_then(|s| s.peers.iter().find(|p| p.stable_id == node.StableID))
        .map_or(Path::Unknown, |p| p.path);
    Ok(Peer {
        stable_id: node.StableID,
        user_id,
        tagged: node.Tags.as_ref().is_some_and(|t| !t.is_empty()),
        shared_in: node.Sharer != 0,
        addr,
        name,
        owner: json.UserProfile.LoginName,
        path,
    })
}

/// A Tailscale user id: always positive.
fn user_id(id: i64) -> Option<u64> {
    u64::try_from(id).ok().filter(|id| *id != 0)
}

/// The first IPv4 address among Tailscale's `TailscaleIPs` or `Addresses` (the latter
/// carry a prefix length, `/32` for a node's own address).
fn first_v4(addresses: &[String]) -> Option<Ipv4Addr> {
    addresses.iter().find_map(|a| v4_of(a))
}

fn v4_of(text: &str) -> Option<Ipv4Addr> {
    let (addr, bits) = match text.split_once('/') {
        Some((addr, bits)) => (addr, Some(bits)),
        None => (text, None),
    };
    if bits.is_some_and(|b| b != "32") {
        return None;
    }
    addr.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATUS: &str = r#"{
      "Version": "1.104.5",
      "BackendState": "Running",
      "TailscaleIPs": ["100.64.0.1", "fd7a:115c:a1e0::1"],
      "Self": {
        "ID": "nPC1CNTRL", "PublicKey": "nodekey:aa", "HostName": "pc",
        "DNSName": "pc.tail0000.ts.net.", "UserID": 111, "Online": true,
        "TailscaleIPs": ["100.64.0.1", "fd7a:115c:a1e0::1"], "KeyExpiry": "2027-01-01T00:00:00Z"
      },
      "Peer": {
        "nodekey:bb": {
          "ID": "nIPAD1CNTRL", "HostName": "iPad", "DNSName": "ipad.tail0000.ts.net.",
          "UserID": 111, "TailscaleIPs": ["fd7a:115c:a1e0::2", "100.64.0.2"],
          "CurAddr": "203.0.113.5:41641", "Relay": "syd", "Online": true
        },
        "nodekey:cc": {
          "ID": "nTAGGED", "HostName": "server", "DNSName": "server.tail0000.ts.net.",
          "UserID": 222, "Tags": ["tag:server"], "TailscaleIPs": ["100.64.0.3"],
          "Relay": "syd"
        },
        "nodekey:dd": {
          "ID": "nSHAREE", "HostName": "x", "UserID": 333, "ShareeNode": true,
          "TailscaleIPs": ["100.64.0.4"], "PeerRelay": "100.64.0.9:7777"
        },
        "nodekey:ee": {"ID": "nNOV4", "HostName": "v6", "UserID": 111,
          "TailscaleIPs": ["fd7a:115c:a1e0::5"]},
        "nodekey:ff": {"ID": "nBADUSER", "HostName": "neg", "UserID": -1,
          "TailscaleIPs": ["100.64.0.6"]}
      },
      "User": {
        "111": {"ID": 111, "LoginName": "captain@example.com", "DisplayName": "Captain"},
        "222": {"ID": 222, "LoginName": "tagged-devices", "DisplayName": "Tagged Devices"}
      }
    }"#;

    const WHOIS: &str = r#"{
      "Node": {
        "ID": 12345, "StableID": "nIPAD1CNTRL", "Name": "ipad.tail0000.ts.net.",
        "User": 111, "Addresses": ["100.64.0.2/32", "fd7a:115c:a1e0::2/128"],
        "AllowedIPs": ["100.64.0.2/32"], "Online": true, "ComputedName": "ipad"
      },
      "UserProfile": {"ID": 111, "LoginName": "captain@example.com", "DisplayName": "Captain"},
      "CapMap": {}
    }"#;

    #[test]
    fn status_json_gives_the_pc_and_its_usable_peers() {
        let s = status_from_json(STATUS.as_bytes()).unwrap();
        assert!(s.connected);
        assert_eq!(s.self_node.stable_id, "nPC1CNTRL");
        assert_eq!(s.self_node.user_id, 111);
        assert_eq!(s.self_node.addr, Ipv4Addr::new(100, 64, 0, 1));
        assert_eq!(s.self_node.name, "pc.tail0000.ts.net");
        assert_eq!(s.self_node.owner, "captain@example.com");
        // The IPv6-only peer and the one with a negative user id are left out.
        assert_eq!(s.peers.len(), 3);
        let ipad = s
            .peers
            .iter()
            .find(|p| p.stable_id == "nIPAD1CNTRL")
            .unwrap();
        assert_eq!(ipad.addr, Ipv4Addr::new(100, 64, 0, 2));
        assert_eq!(ipad.path, Path::Direct);
        assert!(!ipad.tagged && !ipad.shared_in);
        let tagged = s.peers.iter().find(|p| p.stable_id == "nTAGGED").unwrap();
        assert!(tagged.tagged);
        assert_eq!(tagged.path, Path::Relay);
        let sharee = s.peers.iter().find(|p| p.stable_id == "nSHAREE").unwrap();
        assert!(sharee.shared_in);
        assert_eq!(sharee.path, Path::PeerRelay);
        assert_eq!(sharee.owner, "");
    }

    #[test]
    fn status_json_not_running_or_without_the_pc_gives_no_usable_answer() {
        let stopped = STATUS.replace("\"Running\"", "\"Stopped\"");
        assert!(!status_from_json(stopped.as_bytes()).unwrap().connected);
        let no_self = r#"{"BackendState": "Running", "Peer": {}}"#;
        assert_eq!(status_from_json(no_self.as_bytes()), Err(Error::Json));
        let self_v6 = r#"{"BackendState": "Running",
            "Self": {"ID": "n1", "UserID": 1, "TailscaleIPs": ["fd7a::1"]}}"#;
        assert_eq!(status_from_json(self_v6.as_bytes()), Err(Error::Json));
        assert_eq!(status_from_json(b"[]"), Err(Error::Json));
        assert_eq!(status_from_json(b"{"), Err(Error::Json));
    }

    #[test]
    fn whois_json_gives_the_owner_of_exactly_that_address() {
        let s = status_from_json(STATUS.as_bytes()).unwrap();
        let addr = Ipv4Addr::new(100, 64, 0, 2);
        let peer = whois_from_json(WHOIS.as_bytes(), addr, Some(&s)).unwrap();
        assert_eq!(peer.stable_id, "nIPAD1CNTRL");
        assert_eq!(peer.user_id, 111);
        assert_eq!(peer.addr, addr);
        assert_eq!(peer.name, "ipad.tail0000.ts.net");
        assert_eq!(peer.owner, "captain@example.com");
        assert_eq!(peer.path, Path::Direct);
        assert!(!peer.tagged && !peer.shared_in);
        // Without a status the path is unknown.
        let peer = whois_from_json(WHOIS.as_bytes(), addr, None).unwrap();
        assert_eq!(peer.path, Path::Unknown);
        // Another address than the node's: no answer.
        assert_eq!(
            whois_from_json(WHOIS.as_bytes(), Ipv4Addr::new(100, 64, 0, 9), None),
            Err(Error::Json)
        );
        // The profile is not the node's user: no answer.
        let other = WHOIS.replace(
            r#""UserProfile": {"ID": 111"#,
            r#""UserProfile": {"ID": 112"#,
        );
        assert_eq!(
            whois_from_json(other.as_bytes(), addr, None),
            Err(Error::Json)
        );
        // A tag or a sharer is reported, for the rules to refuse.
        let tagged = WHOIS.replace(
            r#""User": 111,"#,
            r#""User": 111, "Tags": ["tag:x"], "Sharer": 7,"#,
        );
        let peer = whois_from_json(tagged.as_bytes(), addr, None).unwrap();
        assert!(peer.tagged && peer.shared_in);
        // A /24 is not the node's own address.
        let wide = WHOIS.replace("100.64.0.2/32", "100.64.0.2/24");
        assert_eq!(
            whois_from_json(wide.as_bytes(), addr, None),
            Err(Error::Json)
        );
    }

    #[test]
    fn requests_are_fixed_and_carry_only_the_address() {
        assert_eq!(
            status_request(),
            b"GET /localapi/v0/status HTTP/1.1\r\nHost: local-tailscaled.sock\r\n\
              Accept: application/json\r\nConnection: close\r\n\r\n"
                .to_vec()
        );
        let w = String::from_utf8(whois_request(Ipv4Addr::new(100, 64, 0, 2))).unwrap();
        assert!(w.starts_with("GET /localapi/v0/whois?addr=100.64.0.2 HTTP/1.1\r\n"));
    }

    #[test]
    fn responses_are_read_strictly() {
        let ok =
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}";
        assert_eq!(body(ok), Ok(b"{}".to_vec()));
        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\n{\"a\r\n4;x=y\r\n\":1}\r\n0\r\n\r\n";
        assert_eq!(body(chunked), Ok(b"{\"a\":1}".to_vec()));
        let until_close = b"HTTP/1.0 200 OK\r\n\r\n{}";
        assert_eq!(body(until_close), Ok(b"{}".to_vec()));
        assert_eq!(
            body(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n"),
            Err(Error::Status(403))
        );
        // Short, long, cut off, doubled or mixed framing.
        for bad in [
            &b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\n{}"[..],
            b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\n{}",
            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\n{}",
            b"HTTP/1.1 200 OK\r\nContent-Length: +2\r\n\r\n{}",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\n{}\r\n0\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 2\r\n\r\n{}",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\n{}",
            b"HTTP/1.1 200 OK\r\nno colon\r\n\r\n{}",
            b"HTTP/2 200 OK\r\n\r\n{}",
            b"HTTP/1.1 20 OK\r\n\r\n{}",
            b"HTTP/1.1 200 OK\r\n",
            b"",
        ] {
            assert_eq!(
                body(bad),
                Err(Error::Malformed),
                "{:?}",
                String::from_utf8_lossy(bad)
            );
        }
        let mut huge = b"HTTP/1.1 200 OK\r\n\r\n".to_vec();
        huge.resize(MAX_RESPONSE + 1, b' ');
        assert_eq!(body(&huge), Err(Error::TooLarge));
        let mut long_head = b"HTTP/1.1 200 OK\r\nX: ".to_vec();
        long_head.resize(MAX_HEAD + 10, b'a');
        assert_eq!(body(&long_head), Err(Error::TooLarge));
    }
}
