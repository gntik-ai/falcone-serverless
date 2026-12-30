//! Verified, single-hop HTTPS transport for the capability gate.
use super::{
    HostError, Pair,
    net::{PinnedRequest, Response},
    secrets::Scrubbed,
};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::ToSocketAddrs,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

pub fn resolve(host: &str) -> Result<Vec<std::net::IpAddr>, HostError> {
    (host, 443)
        .to_socket_addrs()
        .map(|addresses| addresses.map(|a| a.ip()).collect())
        .map_err(|_| HostError::Cancelled)
}

pub(crate) fn configuration() -> Result<Arc<rustls::ClientConfig>, HostError> {
    static CONFIG: OnceLock<Option<Arc<rustls::ClientConfig>>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let mut roots = rustls::RootCertStore::empty();
            for certificate in rustls_native_certs::load_native_certs().certs {
                let _ = roots.add(certificate);
            }
            if roots.is_empty() {
                return None;
            }
            Some(Arc::new(
                rustls::ClientConfig::builder_with_provider(Arc::new(
                    rustls::crypto::ring::default_provider(),
                ))
                .with_safe_default_protocol_versions()
                .ok()?
                .with_root_certificates(roots)
                .with_no_client_auth(),
            ))
        })
        .clone()
        .ok_or(HostError::Cancelled)
}

/// Local-TLS transport for component qualification only; absent from production builds.
#[cfg(any(test, feature = "qualification-hooks"))]
pub fn qualification_request(
    request: &PinnedRequest,
    config: Arc<rustls::ClientConfig>,
    peer: std::net::SocketAddr,
) -> Result<Response, HostError> {
    std::hint::black_box("FALCONE_566_LOCAL_TLS_TEST_ONLY");
    assert!(peer.ip().is_loopback());
    let result = exchange_with(request, config, || {
        std::net::TcpStream::connect(peer).map_err(|_| HostError::Cancelled)
    });
    if request.cancelled() {
        Err(HostError::Cancelled)
    } else if Instant::now() >= request.deadline() {
        Err(HostError::Timeout)
    } else {
        result
    }
}

struct Socket<'a> {
    stream: std::net::TcpStream,
    request: &'a PinnedRequest,
}
impl Socket<'_> {
    fn ready(&self) -> io::Result<()> {
        if self.request.cancelled() {
            return Err(io::Error::from(io::ErrorKind::ConnectionAborted));
        }
        if Instant::now() >= self.request.deadline() {
            return Err(io::Error::from(io::ErrorKind::TimedOut));
        }
        Ok(())
    }
}
impl Read for Socket<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        loop {
            self.ready()?;
            match self.stream.read(bytes) {
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    continue;
                }
                result => return result,
            }
        }
    }
}
impl Write for Socket<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        loop {
            self.ready()?;
            match self.stream.write(bytes) {
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    continue;
                }
                result => return result,
            }
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        self.ready()?;
        self.stream.flush()
    }
}

pub fn request(request: &PinnedRequest) -> Result<Response, HostError> {
    request.sent(false)?;
    let result = exchange(request);
    if request.cancelled() {
        Err(HostError::Cancelled)
    } else if Instant::now() >= request.deadline() {
        Err(HostError::Timeout)
    } else {
        result
    }
}

fn exchange(request: &PinnedRequest) -> Result<Response, HostError> {
    exchange_with(request, configuration()?, || request.connect())
}

fn exchange_with(
    request: &PinnedRequest,
    config: Arc<rustls::ClientConfig>,
    connect: impl FnOnce() -> Result<std::net::TcpStream, HostError>,
) -> Result<Response, HostError> {
    request.sent(false)?;
    let name = rustls::pki_types::ServerName::try_from(request.authority().to_owned())
        .map_err(|_| HostError::Cancelled)?;
    let connection =
        rustls::ClientConnection::new(config, name).map_err(|_| HostError::Cancelled)?;
    let stream = connect()?;
    stream
        .set_read_timeout(Some(Duration::from_millis(25)))
        .map_err(|_| HostError::Cancelled)?;
    stream
        .set_write_timeout(Some(Duration::from_millis(25)))
        .map_err(|_| HostError::Cancelled)?;
    let mut tls = rustls::StreamOwned::new(connection, Socket { stream, request });
    // Authenticate before writing application bytes. Handshake failures cannot
    // have changed application state at the destination.
    tls.conn
        .complete_io(&mut tls.sock)
        .map_err(|_| HostError::Cancelled)?;
    request.sent(true)?;
    let mut head = format!(
        "{} {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Length: {}\r\n",
        request.method(),
        request.path(),
        request.authority(),
        request.body().len()
    );
    for header in request.headers() {
        head.push_str(&format!("{}: {}\r\n", header.name, header.value));
    }
    head.push_str("\r\n");
    tls.write_all(head.as_bytes())
        .and_then(|_| tls.write_all(request.body()))
        .and_then(|_| tls.flush())
        .map_err(|_| HostError::Cancelled)?;
    response(&mut BufReader::new(tls), request.method())
}

const LIMIT: usize = 1024 * 1024;
/// One CRLF line without its end. A misframed response can put body bytes where a line is
/// expected, so it is read into storage that is overwritten.
fn line(reader: &mut impl BufRead, remaining: &mut usize) -> Result<Scrubbed<u8>, HostError> {
    let mut bytes = Scrubbed(Vec::new());
    while !bytes.ends_with(b"\n") && bytes.len() <= *remaining {
        let available = match reader.fill_buf() {
            Ok(available) => available,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(HostError::Cancelled),
        };
        if available.is_empty() {
            break;
        }
        let count = available
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(available.len(), |at| at + 1)
            .min(*remaining + 1 - bytes.len());
        bytes.append(&available[..count]);
        reader.consume(count);
    }
    *remaining = remaining
        .checked_sub(bytes.len())
        .ok_or(HostError::LimitExceeded)?;
    if !bytes.ends_with(b"\r\n") {
        return Err(HostError::Cancelled);
    }
    let length = bytes.len() - 2;
    bytes.truncate(length);
    Ok(bytes)
}
fn response(reader: &mut impl BufRead, method: &str) -> Result<Response, HostError> {
    response_within(reader, method, LIMIT)
}

/// One response of at most `limit` bytes, interim responses, headers and framing included.
pub(crate) fn response_within(
    reader: &mut impl BufRead,
    method: &str,
    limit: usize,
) -> Result<Response, HostError> {
    let mut remaining = limit;
    let mut interim = 0;
    loop {
        let status_line = line(reader, &mut remaining)?;
        let status_line = String::from_utf8_lossy(&status_line);
        let mut words = status_line.splitn(3, ' ');
        if !matches!(words.next(), Some("HTTP/1.1" | "HTTP/1.0")) {
            return Err(HostError::Cancelled);
        }
        let status = words
            .next()
            .and_then(|s| s.parse::<u16>().ok())
            .filter(|s| (100..600).contains(s) && *s != 101)
            .ok_or(HostError::Cancelled)?;
        let mut headers = Vec::new();
        let mut length = None;
        let mut chunked = false;
        loop {
            let text = line(reader, &mut remaining)?;
            if text.is_empty() {
                break;
            }
            let text = String::from_utf8_lossy(&text);
            let (name, value) = text.split_once(':').ok_or(HostError::Cancelled)?;
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
            {
                return Err(HostError::Cancelled);
            }
            let value = value.trim();
            if name.eq_ignore_ascii_case("content-length") {
                if length.is_some() {
                    return Err(HostError::Cancelled);
                }
                length = Some(value.parse::<usize>().map_err(|_| HostError::Cancelled)?);
            }
            if name.eq_ignore_ascii_case("transfer-encoding") {
                if chunked || !value.eq_ignore_ascii_case("chunked") {
                    return Err(HostError::Cancelled);
                }
                chunked = true;
            }
            headers.push(Pair {
                name: name.into(),
                value: value.into(),
            });
        }
        if chunked && length.is_some() {
            return Err(HostError::Cancelled);
        }
        if status < 200 {
            interim += 1;
            if interim > 16 || length.is_some() || chunked {
                return Err(HostError::Cancelled);
            }
            continue;
        }
        // Overwritten on every path but the one that hands it to the caller.
        let mut body = Scrubbed(Vec::new());
        if method != "HEAD" && status != 204 && status != 304 {
            if chunked {
                loop {
                    let size = line(reader, &mut remaining)?;
                    let size = size.split(|byte| *byte == b';').next().unwrap_or_default();
                    let size = std::str::from_utf8(size)
                        .ok()
                        .and_then(|size| usize::from_str_radix(size, 16).ok())
                        .ok_or(HostError::Cancelled)?;
                    if size == 0 {
                        while !line(reader, &mut remaining)?.is_empty() {}
                        break;
                    }
                    read_exact(reader, &mut body, size, &mut remaining)?;
                    if !line(reader, &mut remaining)?.is_empty() {
                        return Err(HostError::Cancelled);
                    }
                }
            } else if let Some(size) = length {
                read_exact(reader, &mut body, size, &mut remaining)?;
            } else {
                read_to_close(reader, &mut body, remaining)?;
            }
        }
        return Ok(Response {
            status,
            headers,
            body: std::mem::take(&mut body.0),
        });
    }
}
fn read_to_close(
    reader: &mut impl Read,
    body: &mut Scrubbed<u8>,
    limit: usize,
) -> Result<(), HostError> {
    let mut chunk = Scrubbed(vec![0; 4096]);
    loop {
        // One byte past the limit tells a body that is too long.
        let wanted = chunk.len().min(limit + 1 - body.len());
        match reader.read(&mut chunk[..wanted]) {
            Ok(0) => return Ok(()),
            Ok(count) => body.append(&chunk[..count]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return Err(HostError::Cancelled),
        }
        if body.len() > limit {
            return Err(HostError::LimitExceeded);
        }
    }
}
fn read_exact(
    reader: &mut impl Read,
    body: &mut Scrubbed<u8>,
    size: usize,
    remaining: &mut usize,
) -> Result<(), HostError> {
    *remaining = remaining
        .checked_sub(size)
        .ok_or(HostError::LimitExceeded)?;
    let start = body.len();
    body.reserve(size);
    body.resize(start + size, 0);
    reader
        .read_exact(&mut body[start..])
        .map_err(|_| HostError::Cancelled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        host::{Bindings, Context, Grants, Operation, Reply, net},
        limits::Limits,
    };
    use std::{
        net::{IpAddr, TcpListener, TcpStream},
        process::{Command, Stdio},
        sync::atomic::{AtomicBool, Ordering},
    };

    /// Gives `bytes`, then fails as a read that timed out does.
    struct TimesOut(io::Cursor<Vec<u8>>);
    impl Read for TimesOut {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            match self.0.read(out)? {
                0 => Err(io::ErrorKind::TimedOut.into()),
                count => Ok(count),
            }
        }
    }

    #[test]
    fn what_a_failed_response_had_read_is_overwritten() {
        use crate::host::secrets::observed;
        const MARKER: &str = "partial-secret-marker";
        let filler = "x".repeat(9000);
        let head = "HTTP/1.1 200 OK\r\n";
        let chunked = format!("{head}Transfer-Encoding: chunked\r\n\r\n");
        let first = format!("{chunked}15\r\n{MARKER}\r\n");
        for (case, bytes, timed_out) in [
            (
                "length, truncated",
                format!("{head}Content-Length: 99\r\n\r\n{MARKER}"),
                false,
            ),
            (
                "length, timeout",
                format!("{head}Content-Length: 99\r\n\r\n{MARKER}"),
                true,
            ),
            (
                "close, timeout",
                format!("{head}\r\n{MARKER}{filler}"),
                true,
            ),
            ("chunked, truncated", first.clone(), false),
            (
                "chunked, grown",
                format!("{first}2328\r\n{filler}\r\n"),
                true,
            ),
            (
                "chunk too short",
                format!("{chunked}1\r\nx{MARKER}\r\n"),
                false,
            ),
            ("unfinished line", format!("{chunked}{MARKER}"), true),
        ] {
            observed::take();
            let cursor = io::Cursor::new(bytes.into_bytes());
            let failed = if timed_out {
                response(&mut BufReader::new(TimesOut(cursor)), "GET").is_err()
            } else {
                response(&mut BufReader::new(cursor), "GET").is_err()
            };
            assert!(failed, "{case}");
            let dropped = observed::take();
            assert!(
                dropped
                    .iter()
                    .any(|buffer| buffer.windows(MARKER.len()).any(|w| w == MARKER.as_bytes())),
                "{case}"
            );
        }
    }

    #[test]
    fn bounded_interim_responses() {
        let final_response = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
        let interim = "HTTP/1.1 103 Early Hints\r\nLink: ignored\r\n\r\n";
        let bytes = format!("{}{}", interim.repeat(16), final_response);
        let result = response(&mut std::io::Cursor::new(bytes), "GET").unwrap();
        assert_eq!(result.status, 200);
        assert_eq!(result.body, b"ok");
        assert_eq!(result.headers.len(), 1);
        for bytes in [
            format!("{}{}", interim.repeat(17), final_response),
            "HTTP/1.1 101 Switching Protocols\r\n\r\n".into(),
            "HTTP/1.1 100 Continue\r\nContent-Length: 1\r\n\r\nx".into(),
        ] {
            assert!(response(&mut std::io::Cursor::new(bytes), "GET").is_err());
        }
    }

    // Both the resolver and connector belong to this test. Production always
    // resolves with the pod resolver and connects using PinnedRequest::connect.
    struct Fixture {
        peer: std::net::SocketAddr,
        config: Arc<rustls::ClientConfig>,
    }
    impl Bindings for Fixture {
        fn call(&self, _: &Context, _: Operation) -> Result<Reply, HostError> {
            unreachable!()
        }
        fn resolve(&self, _: &str) -> Result<Vec<IpAddr>, HostError> {
            Ok(vec!["8.8.8.8".parse().unwrap()])
        }
        fn http(&self, _: &Context, request: &PinnedRequest) -> Result<Response, HostError> {
            assert_eq!(request.address().ip(), "8.8.8.8".parse::<IpAddr>().unwrap());
            let result = exchange_with(request, self.config.clone(), || {
                TcpStream::connect(self.peer).map_err(|_| HostError::Cancelled)
            });
            if request.cancelled() {
                Err(HostError::Cancelled)
            } else if Instant::now() >= request.deadline() {
                Err(HostError::Timeout)
            } else {
                result
            }
        }
    }
    fn certificate() -> (Vec<u8>, Vec<u8>) {
        // Test keys stay in memory, including across the independent signer.
        let key = Command::new("openssl")
            .args(["genpkey", "-algorithm", "ED25519", "-outform", "DER"])
            .output()
            .unwrap();
        assert!(key.status.success());
        let mut signer = Command::new("openssl")
            .args([
                "req",
                "-new",
                "-x509",
                "-keyform",
                "DER",
                "-key",
                "/dev/stdin",
                "-subj",
                "/CN=allowed.test",
                "-addext",
                "subjectAltName=DNS:allowed.test",
                "-addext",
                "basicConstraints=critical,CA:FALSE",
                "-days",
                "1",
                "-outform",
                "DER",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        signer.stdin.take().unwrap().write_all(&key.stdout).unwrap();
        let cert = signer.wait_with_output().unwrap();
        assert!(cert.status.success());
        (cert.stdout, key.stdout)
    }
    fn configs() -> (Arc<rustls::ServerConfig>, Arc<rustls::ClientConfig>) {
        let (cert, key) = certificate();
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut roots = rustls::RootCertStore::empty();
        roots
            .add(rustls::pki_types::CertificateDer::from(cert.clone()))
            .unwrap();
        let server = rustls::ServerConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![cert.into()],
                rustls::pki_types::PrivatePkcs8KeyDer::from(key).into(),
            )
            .unwrap();
        let client = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        (Arc::new(server), Arc::new(client))
    }
    fn guest(
        binding: &Fixture,
        deadline: Instant,
        cancelled: Arc<AtomicBool>,
    ) -> Result<Response, HostError> {
        net::request(
            binding,
            &Context {
                grants: Grants {
                    hosts: vec!["allowed.test".into()],
                    ..Default::default()
                },
                ..Default::default()
            },
            net::Request {
                method: "POST".into(),
                url: "https://allowed.test/private?never-log=this".into(),
                headers: vec![],
                body: b"hello".to_vec(),
            },
            deadline,
            cancelled,
            Limits::compatibility(),
        )
    }
    fn read_request(reader: &mut impl Read) {
        let mut reader = BufReader::new(reader);
        loop {
            let mut text = String::new();
            reader.read_line(&mut text).unwrap();
            if text == "\r\n" {
                break;
            }
            assert!(!text.is_empty());
        }
        let mut body = [0; 5];
        reader.read_exact(&mut body).unwrap();
        assert_eq!(&body, b"hello");
    }
    #[test]
    fn verified_tls_returns_redirect_without_following_it() {
        let (server_config, config) = configs();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let peer = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            let mut tls = rustls::StreamOwned::new(
                rustls::ServerConnection::new(server_config).unwrap(),
                socket,
            );
            read_request(&mut tls);
            tls.write_all(b"HTTP/1.1 302 Found\r\nLocation: https://refused.test/\r\nContent-Length: 2\r\n\r\nok").unwrap();
            tls.flush().unwrap();
            listener.set_nonblocking(true).unwrap();
            assert_eq!(
                listener.accept().unwrap_err().kind(),
                io::ErrorKind::WouldBlock
            );
        });
        let result = guest(
            &Fixture { peer, config },
            Instant::now() + Duration::from_secs(2),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        assert_eq!(result.status, 302);
        assert_eq!(result.body, b"ok");
        server.join().unwrap();
    }
    #[test]
    fn deadline_and_cancellation_close_a_stalled_tls_connection() {
        for cancel in [false, true] {
            let (server_config, config) = configs();
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let peer = listener.local_addr().unwrap();
            let flag = Arc::new(AtomicBool::new(false));
            let signal = flag.clone();
            let server = std::thread::spawn(move || {
                let (socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut tls = rustls::StreamOwned::new(
                    rustls::ServerConnection::new(server_config).unwrap(),
                    socket,
                );
                read_request(&mut tls);
                let mut bytes = [0; 4096];
                if cancel {
                    signal.store(true, Ordering::Release);
                }
                // No response: the client must close, even while blocked in TLS read.
                let closed = tls.read(&mut bytes);
                match closed {
                    Ok(0) => {}
                    Err(error) => assert!(
                        !matches!(
                            error.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                        ),
                        "the peer must close, not merely stop sending"
                    ),
                    Ok(_) => panic!("unexpected data after the request body"),
                }
            });
            let start = Instant::now();
            let result = guest(
                &Fixture { peer, config },
                start + Duration::from_millis(150),
                flag,
            );
            assert!(
                matches!(result, Err(error) if error == if cancel { HostError::Cancelled } else { HostError::Timeout })
            );
            assert!(start.elapsed() < Duration::from_secs(1));
            server.join().unwrap();
        }
    }

    #[test]
    fn untrusted_certificates_and_wrong_host_names_are_refused() {
        for wrong_name in [false, true] {
            let (server_config, trusted) = configs();
            let config = if wrong_name {
                trusted
            } else {
                Arc::new(
                    rustls::ClientConfig::builder_with_provider(Arc::new(
                        rustls::crypto::ring::default_provider(),
                    ))
                    .with_safe_default_protocol_versions()
                    .unwrap()
                    .with_root_certificates(rustls::RootCertStore::empty())
                    .with_no_client_auth(),
                )
            };
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let peer = listener.local_addr().unwrap();
            let server = std::thread::spawn(move || {
                let (socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut tls = rustls::StreamOwned::new(
                    rustls::ServerConnection::new(server_config).unwrap(),
                    socket,
                );
                assert!(tls.read(&mut [0; 1]).is_err());
            });
            let host = if wrong_name {
                "other.test"
            } else {
                "allowed.test"
            };
            let sent = Arc::new(std::sync::atomic::AtomicU8::new(0));
            let result = net::request_tracked(
                &Fixture { peer, config },
                &Context {
                    grants: Grants {
                        hosts: vec![host.into()],
                        ..Default::default()
                    },
                    ..Default::default()
                },
                net::Request {
                    url: format!("https://{host}/"),
                    method: "GET".into(),
                    headers: vec![],
                    body: vec![],
                },
                Instant::now() + Duration::from_secs(2),
                Arc::new(AtomicBool::new(false)),
                Limits::compatibility(),
                sent.clone(),
            );
            assert!(matches!(result, Err(HostError::Cancelled)));
            assert!(
                sent.load(Ordering::Acquire) == 0,
                "TLS authentication failed before application bytes"
            );
            server.join().unwrap();
        }
    }
    #[test]
    fn response_headers_accept_all_tokens_and_non_utf8_values() {
        let response = response(&mut &b"HTTP/1.1 200 OK\r\nX_Request_Id: 1\r\n!#$%&'*+-.^_`|~: \xff\r\nContent-Length: 2\r\n\r\nok"[..], "GET").unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.headers[0].name, "X_Request_Id");
        assert_eq!(response.headers[1].value, "\u{fffd}");
        assert_eq!(response.body, b"ok");
    }

    #[test]
    fn framing_and_sizes_are_bounded() {
        let response = response(
            &mut &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nok\r\n0\r\n\r\n"[..],
            "GET",
        )
        .unwrap();
        assert_eq!(response.body, b"ok");
        for mut bytes in [
            &b"HTTP/1.1 200 OK\r\nContent-Length: 1048577\r\n\r\n"[..],
            &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n100001\r\n"[..],
        ] {
            assert!(matches!(
                super::response(&mut bytes, "GET"),
                Err(HostError::LimitExceeded)
            ));
        }
    }
}
