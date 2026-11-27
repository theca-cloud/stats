//! `theca-stats healthcheck`: the image's HEALTHCHECK. The image has no shell and
//! no curl, so the binary asks itself.

use std::{
    io::{Read, Write},
    net::{IpAddr, SocketAddr, TcpStream},
    time::Duration,
};

use thiserror::Error;

const TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, Error)]
pub enum HealthError {
    #[error("cannot ask {0}: {1}")]
    Io(SocketAddr, std::io::Error),
    #[error("answered {0:?}")]
    Unhealthy(String),
}

/// Asks `GET /health` of the server listening on `addr`; a server bound to every
/// address is asked on the local one.
pub fn healthcheck(mut addr: SocketAddr) -> Result<(), HealthError> {
    if addr.ip().is_unspecified() {
        addr.set_ip(match addr.ip() {
            IpAddr::V4(_) => IpAddr::from([127, 0, 0, 1]),
            IpAddr::V6(_) => IpAddr::from([0, 0, 0, 0, 0, 0, 0, 1]),
        });
    }
    let io = |error| HealthError::Io(addr, error);
    let mut stream = TcpStream::connect_timeout(&addr, TIMEOUT).map_err(io)?;
    stream.set_read_timeout(Some(TIMEOUT)).map_err(io)?;
    stream.set_write_timeout(Some(TIMEOUT)).map_err(io)?;
    stream
        .write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .map_err(io)?;
    let mut answer = String::new();
    // Only the status line matters: a few hundred bytes at most.
    stream.take(1024).read_to_string(&mut answer).map_err(io)?;
    let status_line = answer.lines().next().unwrap_or_default();
    if status_line.split_whitespace().nth(1) == Some("200") {
        Ok(())
    } else {
        Err(HealthError::Unhealthy(status_line.to_owned()))
    }
}
