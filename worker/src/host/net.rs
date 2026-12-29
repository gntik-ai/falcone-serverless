//! Host-layer destination gate while ADR 0005 remains Proposed.
use super::{Bindings, Context, HostError, Pair};
use crate::limits::{Field, Limits};
use std::net::{IpAddr, Ipv4Addr};
use std::{
    net::{SocketAddr, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    time::Instant,
};
use wasmtime::component::{ComponentType, Lift, Lower};

#[derive(Debug)]
pub struct Request {
    pub url: String,
    pub method: String,
    pub headers: Vec<Pair>,
    pub body: Vec<u8>,
}

#[derive(Debug, ComponentType, Lift, Lower)]
#[component(record)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<Pair>,
    pub body: Vec<u8>,
}

/// Created only by this gate, with a numeric peer and one-hop transport contract.
pub struct PinnedRequest {
    // 0: pre-send, 1: possibly sent, 2: sealed by the supervisor.
    sent: Arc<AtomicU8>,
    address: SocketAddr,
    authority: String,
    tls: bool,
    path: String,
    method: String,
    headers: Vec<Pair>,
    body: Vec<u8>,
    deadline: Instant,
    cancelled: Arc<AtomicBool>,
}
impl PinnedRequest {
    pub(crate) fn sent(&self, value: bool) -> Result<(), HostError> {
        self.sent
            .try_update(Ordering::AcqRel, Ordering::Acquire, |state| {
                (state != 2).then_some(u8::from(value))
            })
            .map(|_| ())
            .map_err(|_| HostError::Timeout)
    }
    pub fn address(&self) -> SocketAddr {
        self.address
    }
    pub fn authority(&self) -> &str {
        &self.authority
    }
    pub fn tls(&self) -> bool {
        self.tls
    }
    pub fn path(&self) -> &str {
        &self.path
    }
    pub fn method(&self) -> &str {
        &self.method
    }
    pub fn headers(&self) -> &[Pair] {
        &self.headers
    }
    pub fn body(&self) -> &[u8] {
        &self.body
    }
    pub fn deadline(&self) -> Instant {
        self.deadline
    }
    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
    pub fn connect(&self) -> Result<TcpStream, HostError> {
        check_call(self.deadline, &self.cancelled)?;
        use rustix::{
            event::{PollFd, PollFlags, Timespec, poll},
            net::{self, AddressFamily, SocketFlags, SocketType},
        };
        let family = if self.address.is_ipv4() {
            AddressFamily::INET
        } else {
            AddressFamily::INET6
        };
        let socket = net::socket_with(
            family,
            SocketType::STREAM,
            SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
            None,
        )
        .map_err(|_| HostError::Cancelled)?;
        match net::connect(&socket, &self.address) {
            Ok(()) => {}
            Err(rustix::io::Errno::INPROGRESS | rustix::io::Errno::INTR) => loop {
                check_call(self.deadline, &self.cancelled)?;
                let remaining = self.deadline.saturating_duration_since(Instant::now());
                let timeout =
                    Timespec::try_from(remaining.min(std::time::Duration::from_millis(25)))
                        .map_err(|_| HostError::Cancelled)?;
                let mut descriptors = [PollFd::new(&socket, PollFlags::OUT)];
                match poll(&mut descriptors, Some(&timeout)) {
                    Ok(0) | Err(rustix::io::Errno::INTR) => continue,
                    Ok(_) => {
                        net::sockopt::socket_error(&socket)
                            .map_err(|_| HostError::Cancelled)?
                            .map_err(|_| HostError::Cancelled)?;
                        break;
                    }
                    Err(_) => return Err(HostError::Cancelled),
                }
            },
            Err(_) => return Err(HostError::Cancelled),
        }
        check_call(self.deadline, &self.cancelled)?;
        let stream = TcpStream::from(socket);
        stream
            .set_nonblocking(false)
            .map_err(|_| HostError::Cancelled)?;
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        stream
            .set_read_timeout(Some(remaining))
            .map_err(|_| HostError::Cancelled)?;
        stream
            .set_write_timeout(Some(remaining))
            .map_err(|_| HostError::Cancelled)?;
        Ok(stream)
    }
}

fn check_call(deadline: Instant, cancelled: &AtomicBool) -> Result<(), HostError> {
    if cancelled.load(Ordering::Acquire) {
        Err(HostError::Cancelled)
    } else if Instant::now() >= deadline {
        Err(HostError::Timeout)
    } else {
        Ok(())
    }
}

fn size(headers: &[Pair], body: &[u8], initial: usize, limit: usize) -> Result<(), HostError> {
    let mut total = initial
        .checked_add(8)
        .and_then(|n| n.checked_add(body.len()))
        .ok_or(HostError::LimitExceeded)?;
    if headers.len() > limit / 8 || total > limit {
        return Err(HostError::LimitExceeded);
    }
    for pair in headers {
        total = total
            .checked_add(8)
            .and_then(|n| n.checked_add(pair.name.len()))
            .and_then(|n| n.checked_add(pair.value.len()))
            .filter(|n| *n <= limit)
            .ok_or(HostError::LimitExceeded)?;
    }
    Ok(())
}

struct Url {
    host: String,
    port: u16,
    path: String,
    tls: bool,
}
fn parse_url(url: &str) -> Result<Url, HostError> {
    if url
        .bytes()
        .any(|byte| byte <= 32 || byte >= 127 || byte == b'\\')
    {
        return Err(HostError::Denied);
    }
    let (scheme, rest) = url.split_once("://").ok_or(HostError::Denied)?;
    let tls = match scheme {
        "http" => false,
        "https" => true,
        _ => return Err(HostError::Denied),
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    if authority.contains(['@', '%']) || authority.is_empty() {
        return Err(HostError::Denied);
    }
    let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        let (host, suffix) = bracketed.split_once(']').ok_or(HostError::Denied)?;
        if !matches!(host.parse::<IpAddr>(), Ok(IpAddr::V6(_))) {
            return Err(HostError::Denied);
        }
        (host, suffix)
    } else {
        let (host, port) = authority
            .split_once(':')
            .map_or((authority, ""), |(host, port)| {
                (host, &authority[host.len()..host.len() + port.len() + 1])
            });
        if host.is_empty()
            || host.len() > 253
            || host.split('.').any(|label| {
                label.is_empty()
                    || label.len() > 63
                    || label.starts_with('-')
                    || label.ends_with('-')
                    || !label
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            })
        {
            return Err(HostError::Denied);
        }
        (host, port)
    };
    let port = if port.is_empty() {
        if tls { 443 } else { 80 }
    } else {
        port.strip_prefix(':')
            .and_then(|value| value.parse::<u16>().ok())
            .filter(|port| *port != 0)
            .ok_or(HostError::Denied)?
    };
    let path = rest[end..].split('#').next().unwrap_or("");
    let path = if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    };
    Ok(Url {
        host: host.to_ascii_lowercase(),
        port,
        path,
        tls,
    })
}

#[cfg(test)]
pub(crate) fn request(
    binding: &dyn Bindings,
    context: &Context,
    request: Request,
    deadline: Instant,
    cancelled: Arc<AtomicBool>,
    contract: Limits,
) -> Result<Response, HostError> {
    request_tracked(
        binding,
        context,
        request,
        deadline,
        cancelled,
        contract,
        Arc::new(AtomicU8::new(0)),
    )
}

pub(super) fn request_tracked(
    binding: &dyn Bindings,
    context: &Context,
    request: Request,
    deadline: Instant,
    cancelled: Arc<AtomicBool>,
    contract: Limits,
    sent: Arc<AtomicU8>,
) -> Result<Response, HostError> {
    if request.method.is_empty() || !request.method.bytes().all(|byte| byte.is_ascii_uppercase()) {
        return Err(HostError::Denied);
    }
    for header in &request.headers {
        if header.name.is_empty()
            || !header
                .name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            || header.value.bytes().any(|byte| byte < 32 || byte == 127)
            || header.name.to_ascii_lowercase().starts_with("proxy-")
            || [
                "host",
                "connection",
                "content-length",
                "transfer-encoding",
                "proxy-authorization",
            ]
            .iter()
            .any(|name| header.name.eq_ignore_ascii_case(name))
        {
            return Err(HostError::Denied);
        }
    }
    {
        check_call(deadline, &cancelled)?;
        size(
            &request.headers,
            &request.body,
            request
                .url
                .len()
                .checked_add(request.method.len())
                .and_then(|n| n.checked_add(8))
                .ok_or(HostError::LimitExceeded)?,
            contract.value(Field::GuestToHostBytes) as usize,
        )?;
        let url = parse_url(&request.url)?;
        if !url.tls || url.port != 443 || url.host.parse::<IpAddr>().is_ok() {
            return Err(HostError::Denied);
        }
        if !context
            .grants
            .hosts
            .iter()
            .any(|host| !host.contains('*') && host.eq_ignore_ascii_case(&url.host))
        {
            return Err(HostError::Denied);
        }
        let addresses = match url.host.parse::<IpAddr>() {
            Ok(ip) => vec![ip],
            Err(_) => binding.resolve(&url.host)?,
        };
        if addresses.is_empty() || addresses.iter().any(|address| !public_address(*address)) {
            return Err(HostError::Denied);
        }
        check_call(deadline, &cancelled)?;
        let pinned = PinnedRequest {
            sent: sent.clone(),
            address: SocketAddr::new(addresses[0], url.port),
            authority: url.host.clone(),
            tls: url.tls,
            path: url.path.clone(),
            method: request.method.clone(),
            headers: request.headers.clone(),
            body: request.body.clone(),
            deadline,
            cancelled: cancelled.clone(),
        };
        // Custom bindings are conservatively assumed to send; the trusted TLS
        // transport refines this before any fallible operation.
        pinned.sent(true)?;
        let response = binding.http(context, &pinned)?;
        check_call(deadline, &cancelled)?;
        size(
            &response.headers,
            &response.body,
            2,
            contract.value(Field::HostToGuestBytes) as usize,
        )?;
        Ok(response)
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_multicast()
        || a == 0
        || a >= 240
        || (a == 100 && (64..128).contains(&b))
        || (a == 192 && b == 0 && (c == 0 || c == 2))
        || (a == 192 && b == 88 && c == 99)
        || (a == 198 && (b == 18 || b == 19 || (b == 51 && c == 100)))
        || (a == 203 && b == 0 && c == 113))
}

pub fn public_address(ip: IpAddr) -> bool {
    let IpAddr::V6(ip) = ip else {
        return public_v4(match ip {
            IpAddr::V4(ip) => ip,
            _ => unreachable!(),
        });
    };
    if ip.to_ipv4_mapped().is_some() {
        return false;
    }
    let segments = ip.segments();
    // RFC 8215 local-use /48: the translator may reach any private network.
    if segments[..3] == [0x64, 0xff9b, 1] {
        return false;
    }
    // RFC 6052 well-known /96: classify the embedded IPv4 destination.
    if segments[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
        let bytes = ip.octets();
        return public_v4(Ipv4Addr::new(bytes[12], bytes[13], bytes[14], bytes[15]));
    }
    // Accept global unicast only, excluding documentation, transition and
    // protocol-assignment space. This also denies ULA, loopback and link-local.
    segments[0] & 0xe000 == 0x2000
        && segments[0] != 0x2002
        && !(segments[0] == 0x2001 && (segments[1] < 0x200 || segments[1] == 0xdb8))
        && !(segments[0] == 0x3fff && segments[1] & 0xf000 == 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{net::TcpListener, time::Duration};

    #[test]
    fn pinned_connect_uses_only_the_numeric_peer_and_checks_deadline_and_cancellation() {
        let allowed = match TcpListener::bind("127.0.0.1:0") {
            Ok(listener) => listener,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                println!("NOT RUN: EPERM (sandbox), PR CI runs them");
                return;
            }
            Err(error) => panic!("listener: {error}"),
        };
        let forbidden = TcpListener::bind("127.0.0.1:0").unwrap();
        forbidden.set_nonblocking(true).unwrap();
        // Transport-only fixture: the gate normally constructs this after its
        // public-address check. No DNS or TLS connection is needed here.
        let mut request = PinnedRequest {
            sent: Arc::new(AtomicU8::new(0)),
            address: allowed.local_addr().unwrap(),
            authority: "does-not-resolve.invalid".into(),
            tls: false,
            path: "/".into(),
            method: "GET".into(),
            headers: Vec::new(),
            body: Vec::new(),
            deadline: Instant::now() + Duration::from_secs(1),
            cancelled: Arc::new(AtomicBool::new(false)),
        };
        let stream = request.connect().unwrap();
        assert_eq!(stream.peer_addr().unwrap(), allowed.local_addr().unwrap());
        let _ = allowed.accept().unwrap();
        assert_eq!(
            forbidden.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        allowed.set_nonblocking(true).unwrap();
        request.cancelled.store(true, Ordering::Release);
        assert_eq!(request.connect().unwrap_err(), HostError::Cancelled);
        request.cancelled.store(false, Ordering::Release);
        request.deadline = Instant::now();
        assert_eq!(request.connect().unwrap_err(), HostError::Timeout);
        assert_eq!(
            allowed.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}

#[cfg(test)]
mod policy_tests {
    use super::*;
    struct Binding;
    impl Bindings for Binding {
        fn call(
            &self,
            _: &Context,
            _: super::super::Operation,
        ) -> Result<super::super::Reply, HostError> {
            unreachable!()
        }
        fn resolve(&self, _: &str) -> Result<Vec<IpAddr>, HostError> {
            panic!("denied before resolution")
        }
    }
    #[test]
    fn scheme_port_numeric_hosts_and_reserved_headers_are_denied_before_dns() {
        let context = Context {
            grants: super::super::Grants {
                hosts: vec!["allowed.test".into(), "8.8.8.8".into(), "::1".into()],
                ..Default::default()
            },
            ..Default::default()
        };
        for (url, headers) in [
            ("http://allowed.test/", vec![]),
            ("https://allowed.test:444/", vec![]),
            ("https://8.8.8.8/", vec![]),
            ("https://[::1]/", vec![]),
            ("https://ungranted.test/", vec![]),
            ("https://allowed.test/", vec!["Host"]),
            ("https://allowed.test/", vec!["Connection"]),
            ("https://allowed.test/", vec!["Transfer-Encoding"]),
            ("https://allowed.test/", vec!["pRoXy-Anything"]),
        ] {
            assert!(
                matches!(
                    request(
                        &Binding,
                        &context,
                        Request {
                            url: url.into(),
                            method: "GET".into(),
                            headers: headers
                                .into_iter()
                                .map(|name| Pair {
                                    name: name.into(),
                                    value: "x".into()
                                })
                                .collect(),
                            body: vec![]
                        },
                        Instant::now() + std::time::Duration::from_secs(1),
                        Arc::new(AtomicBool::new(false)),
                        Limits::compatibility()
                    ),
                    Err(HostError::Denied)
                ),
                "{url}"
            );
        }
    }
}
