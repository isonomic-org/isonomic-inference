// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! A loopback port that refuses connections and stays reserved.
//!
//! Binding port 0, reading the number and closing the socket leaves a port
//! that any parallel test may bind next, for example another fake server,
//! which then answers probes meant to fail. [`DeadPort`] keeps the port
//! bound without listening: the kernel refuses every connection to it and
//! hands it to no one else until the guard is dropped.

use std::net::{Ipv4Addr, SocketAddr};

use tokio::net::TcpSocket;

/// A reserved loopback port with nothing listening on it.
pub struct DeadPort {
    socket: TcpSocket,
}

impl DeadPort {
    pub fn new() -> Self {
        let socket = TcpSocket::new_v4().expect("create a socket");
        socket
            .bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .expect("bind a loopback port");
        Self { socket }
    }

    pub fn addr(&self) -> SocketAddr {
        self.socket.local_addr().expect("bound socket address")
    }

    pub fn port(&self) -> u16 {
        self.addr().port()
    }
}

impl Default for DeadPort {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_dead_port_refuses_connections_and_cannot_be_taken() {
        let dead = DeadPort::new();
        assert!(dead.addr().ip().is_loopback());
        assert!(tokio::net::TcpStream::connect(dead.addr()).await.is_err());
        assert!(tokio::net::TcpListener::bind(dead.addr()).await.is_err());
    }
}
