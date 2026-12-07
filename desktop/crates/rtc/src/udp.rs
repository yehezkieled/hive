//! Driving an [`Endpoint`] over a real UDP socket, on one thread.

use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use crate::{Endpoint, MAX_DATAGRAM};

/// One bound UDP socket and a receive buffer.
pub struct Pump {
    socket: UdpSocket,
    local: SocketAddr,
    buf: Vec<u8>,
}

impl Pump {
    /// Binds `local`. Bind the tailnet address itself, never the wildcard: the agent must
    /// not be reachable on any other interface (protocol.md section 10.1).
    pub fn bind(local: SocketAddr) -> io::Result<Pump> {
        let socket = UdpSocket::bind(local)?;
        let local = socket.local_addr()?;
        // One byte more than allowed, so an oversize datagram is seen and dropped rather
        // than cut to size.
        Ok(Pump {
            socket,
            local,
            buf: vec![0; MAX_DATAGRAM + 1],
        })
    }

    /// The bound address (with the port the system chose, if it was 0).
    pub fn local_addr(&self) -> SocketAddr {
        self.local
    }

    /// Sends what the endpoint has queued, then waits for one datagram until the
    /// endpoint's own timeout or `until`, whichever is sooner, and hands over what came.
    pub fn pump<E: Endpoint>(&mut self, endpoint: &mut E, until: Instant) -> io::Result<()> {
        self.send_all(endpoint)?;
        let now = Instant::now();
        let deadline = endpoint.poll_timeout().map_or(until, |t| t.min(until));
        let wait = deadline
            .saturating_duration_since(now)
            .max(Duration::from_millis(1));
        self.socket.set_read_timeout(Some(wait))?;
        match self.socket.recv_from(&mut self.buf) {
            Ok((n, source)) => {
                endpoint.receive(Instant::now(), source, self.local, &self.buf[..n]);
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) => {}
            // A previous send's ICMP "port unreachable" surfaces here on some systems.
            Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {}
            Err(e) => return Err(e),
        }
        endpoint.handle_timeout(Instant::now());
        self.send_all(endpoint)
    }

    fn send_all<E: Endpoint>(&mut self, endpoint: &mut E) -> io::Result<()> {
        while let Some(d) = endpoint.poll_transmit() {
            match self.socket.send_to(&d.contents, d.destination) {
                Ok(_) => {}
                // An unreachable peer is the connection's problem, not the socket's.
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::ConnectionRefused | io::ErrorKind::ConnectionReset
                    ) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}
