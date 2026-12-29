//! Mandatory platform-service-identity v2 verification. Trust comes only from pool config.
use crate::api::identity_json::parse as json;
use ring::signature;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const TTL: Duration = Duration::from_secs(600);
const REFETCH: Duration = Duration::from_secs(30);
const FETCH_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_JWKS: usize = 256 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Issuer {
    pub issuer: String,
    pub jwks_endpoint: String,
    /// A mounted DER CA certificate for HTTPS, never a private key.
    pub ca_certificate_path: Option<String>,
}

/// All seven audiences must be explicitly configured and pairwise distinct.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub issuers: Vec<Issuer>,
    pub audiences: BTreeMap<String, String>,
    pub dispatcher_client_id: String,
    pub namespace: String,
    pub execution_namespaces: Vec<String>,
    /// Pool scope is trusted configuration, never a service-token tenant claim.
    pub tenant: String,
    pub workspace: String,
}

impl Config {
    pub fn validate(&self) -> Result<(), &'static str> {
        let callees = [
            "worker",
            "compiler",
            "falcone-internal",
            "oci-shim",
            "image-intake",
            "image-assembler",
            "admission",
        ];
        let nonempty = |s: &str| !s.trim().is_empty() && !s.contains('*');
        if self.audiences.len() != callees.len()
            || callees
                .iter()
                .any(|c| self.audiences.get(*c).is_none_or(|v| !nonempty(v)))
            || self.audiences.values().collect::<BTreeSet<_>>().len() != callees.len()
            || [
                &self.dispatcher_client_id,
                &self.namespace,
                &self.tenant,
                &self.workspace,
            ]
            .iter()
            .any(|v| !nonempty(v))
            || self.execution_namespaces.is_empty()
            || self.execution_namespaces.iter().any(|v| !nonempty(v))
            || !self.execution_namespaces.contains(&self.namespace)
            || self.issuers.is_empty()
            || self.issuers.len() > 32
        {
            return Err("invalid service_identity bindings");
        }
        let mut issuers = BTreeSet::new();
        for issuer in &self.issuers {
            if !nonempty(&issuer.issuer)
                || !issuer.issuer.starts_with("https://")
                || !issuers.insert(&issuer.issuer)
                || Endpoint::parse(&issuer.jwks_endpoint).is_none_or(|endpoint| {
                    endpoint.tls
                        && issuer
                            .ca_certificate_path
                            .as_deref()
                            .is_none_or(|path| path.trim().is_empty())
                })
            {
                return Err("invalid service_identity issuer policy");
            }
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct Header {
    alg: String,
    kid: String,
}
#[derive(Deserialize)]
struct Claims {
    iss: String,
    aud: String,
    azp: String,
    iat: u64,
    exp: u64,
}
#[derive(Clone, Deserialize)]
struct Jwk {
    kid: String,
    kty: String,
    alg: Option<String>,
    #[serde(rename = "use")]
    usage: Option<String>,
    key_ops: Option<Vec<String>>,
    n: Option<String>,
    e: Option<String>,
    crv: Option<String>,
    x: Option<String>,
    y: Option<String>,
}
#[derive(Deserialize)]
struct Jwks {
    keys: Vec<Jwk>,
}
#[derive(Default)]
struct Cache {
    keys: Vec<Jwk>,
    fetched: Option<Instant>,
    attempted: Option<Instant>,
}

pub struct Verifier {
    pub(super) config: Config,
    caches: Vec<Mutex<Cache>>,
}
impl Verifier {
    pub fn new(config: Config) -> Result<Self, &'static str> {
        config.validate()?;
        Ok(Self {
            caches: (0..config.issuers.len())
                .map(|_| Mutex::default())
                .collect(),
            config,
        })
    }

    /// Fresh reachability and JWKS validation; never authorizes or changes the token cache.
    pub(super) fn ready(&self) -> bool {
        self.config
            .issuers
            .iter()
            .all(|issuer| fetch(issuer).is_some())
    }

    pub fn verify(&self, authorization: Option<&str>, operation: &str) -> bool {
        if !matches!(operation, "execute" | "cancel") {
            return false;
        }
        self.check(authorization).is_some()
    }

    fn check(&self, authorization: Option<&str>) -> Option<()> {
        let (scheme, token) = authorization?.split_once(' ')?;
        if !scheme.eq_ignore_ascii_case("Bearer") {
            return None;
        }
        if token.len() > 12 * 1024 {
            return None;
        }
        let mut parts = token.split('.');
        let (h, p, s) = (parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some() {
            return None;
        }
        let protected: serde_json::Value = json(&decode(h)?)?;
        // No critical extensions or alternate payload encodings are implemented.
        if protected.get("crit").is_some() || protected.get("b64").is_some() {
            return None;
        }
        let header: Header = serde_json::from_value(protected).ok()?;
        if !matches!(header.alg.as_str(), "RS256" | "ES256") || header.kid.is_empty() {
            return None;
        }
        // Parsing is only for selection of an already allow-listed issuer. Nothing is trusted yet.
        let claims: Claims = json(&decode(p)?)?;
        let index = self
            .config
            .issuers
            .iter()
            .position(|i| i.issuer == claims.iss)?;
        let key = self.key(index, &header.kid)?;
        if key.alg.as_ref().is_some_and(|a| a != &header.alg)
            || key.usage.as_deref().is_some_and(|u| u != "sig")
            || key
                .key_ops
                .as_ref()
                .is_some_and(|ops| ops.as_slice() != ["verify"])
        {
            return None;
        }
        let signed = format!("{h}.{p}");
        let sig = decode(s)?;
        match (header.alg.as_str(), key.kty.as_str()) {
            ("RS256", "RSA") => {
                signature::RsaPublicKeyComponents {
                    n: decode(key.n.as_deref()?)?,
                    e: decode(key.e.as_deref()?)?,
                }
                .verify(
                    &signature::RSA_PKCS1_2048_8192_SHA256,
                    signed.as_bytes(),
                    &sig,
                )
                .ok()?;
            }
            ("ES256", "EC") if key.crv.as_deref() == Some("P-256") => {
                let (x, y) = (decode(key.x.as_deref()?)?, decode(key.y.as_deref()?)?);
                if x.len() != 32 || y.len() != 32 {
                    return None;
                }
                let public = [vec![4], x, y].concat();
                signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_FIXED, public)
                    .verify(signed.as_bytes(), &sig)
                    .ok()?;
            }
            _ => return None,
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        if claims.aud != self.config.audiences["worker"]
            || claims.azp != self.config.dispatcher_client_id
            || claims.exp <= claims.iat
            || claims.exp - claims.iat > 300
            || claims.iat > now.saturating_add(30)
            || claims.exp <= now.saturating_sub(30)
        {
            return None;
        }
        Some(())
    }

    fn key(&self, index: usize, kid: &str) -> Option<Jwk> {
        let mut cache = self.caches[index].lock().ok()?;
        let now = Instant::now();
        let fresh = cache.fetched.is_some_and(|t| now.duration_since(t) < TTL);
        if fresh && let Some(key) = cache.keys.iter().find(|k| k.kid == kid) {
            return Some(key.clone());
        }
        // Rate limit *all* failed/unknown refreshes, including empty-cache outages.
        if cache
            .attempted
            .is_some_and(|t| now.duration_since(t) < REFETCH)
        {
            return None;
        }
        cache.attempted = Some(now);
        // An expired cache never authorizes during an outage.
        let keys = fetch(&self.config.issuers[index])?;
        cache.keys = keys;
        cache.fetched = Some(Instant::now());
        cache.keys.iter().find(|k| k.kid == kid).cloned()
    }
}

/// Strict unpadded base64url; noncanonical trailing bits are refused.
pub fn decode(input: &str) -> Option<Vec<u8>> {
    if input.len() % 4 == 1 {
        return None;
    }
    let (mut value, mut bits) = (0u32, 0u32);
    let mut out = Vec::new();
    for c in input.bytes() {
        let digit = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        };
        value = (value << 6) | u32::from(digit);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((value >> bits) as u8);
        }
        value &= (1 << bits) - 1;
    }
    (value == 0).then_some(out)
}

struct Endpoint {
    host: String,
    port: u16,
    path: String,
    tls: bool,
}
impl Endpoint {
    fn parse(url: &str) -> Option<Self> {
        let (tls, rest) = if let Some(rest) = url.strip_prefix("https://") {
            (true, rest)
        } else {
            (false, url.strip_prefix("http://")?)
        };
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let (host, port) = match authority.split_once(':') {
            Some((h, p)) => (h, p.parse().ok()?),
            None => (authority, if tls { 443 } else { 80 }),
        };
        if host.is_empty() || !host.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c,b'.'|b'-'))
            || path.bytes().any(|c| c <= 32 || c >= 127 || c == b'#')
            // HTTP is restricted to the pod's numeric loopback: a local trusted JWKS agent.
            || (!tls && host != "127.0.0.1")
        {
            return None;
        }
        Some(Self {
            host: host.into(),
            port,
            path: format!("/{path}"),
            tls,
        })
    }
}
trait Io: Read + Write {}
impl<T: Read + Write> Io for T {}

fn fetch(issuer: &Issuer) -> Option<Vec<Jwk>> {
    let endpoint = Endpoint::parse(&issuer.jwks_endpoint)?;
    let deadline = Instant::now() + FETCH_TIMEOUT;
    let address = resolve(&endpoint.host, endpoint.port, deadline)?;
    let stream =
        TcpStream::connect_timeout(&address, deadline.checked_duration_since(Instant::now())?)
            .ok()?;
    stream.set_read_timeout(Some(FETCH_TIMEOUT)).ok()?;
    stream.set_write_timeout(Some(FETCH_TIMEOUT)).ok()?;
    let stream = TimedStream { stream, deadline };
    let mut io: Box<dyn Io> = if endpoint.tls {
        let mut certificate = Vec::new();
        std::fs::File::open(issuer.ca_certificate_path.as_ref()?)
            .ok()?
            .take(65537)
            .read_to_end(&mut certificate)
            .ok()?;
        if certificate.len() > 65536 {
            return None;
        }
        let mut roots = rustls::RootCertStore::empty();
        roots
            .add(rustls::pki_types::CertificateDer::from(certificate))
            .ok()?;
        let config = rustls::ClientConfig::builder_with_provider(std::sync::Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .ok()?
        .with_root_certificates(roots)
        .with_no_client_auth();
        let name = rustls::pki_types::ServerName::try_from(endpoint.host.clone()).ok()?;
        let connection = rustls::ClientConnection::new(std::sync::Arc::new(config), name).ok()?;
        Box::new(rustls::StreamOwned::new(connection, stream))
    } else {
        Box::new(stream)
    };
    // HTTP/1.0 selects a close-delimited response without chunked transfer coding.
    write!(
        io,
        "GET {} HTTP/1.0\r\nHost: {}:{}\r\nConnection: close\r\nAccept: application/json\r\n\r\n",
        endpoint.path, endpoint.host, endpoint.port
    )
    .ok()?;
    io.flush().ok()?;
    let mut bytes = Vec::new();
    let mut buf = [0; 4096];
    loop {
        if Instant::now() >= deadline || bytes.len() > MAX_JWKS + 16384 {
            return None;
        }
        let n = io.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&buf[..n]);
    }
    let at = bytes.windows(4).position(|w| w == b"\r\n\r\n")?;
    if at > 16384 || bytes.len() - at - 4 > MAX_JWKS {
        return None;
    }
    let headers = std::str::from_utf8(&bytes[..at]).ok()?;
    let mut lines = headers.split("\r\n");
    if !matches!(lines.next()?, "HTTP/1.1 200 OK" | "HTTP/1.0 200 OK") {
        return None;
    }
    let mut length = None;
    for line in lines {
        let (name, value) = line.split_once(':')?;
        if name.eq_ignore_ascii_case("transfer-encoding") {
            return None;
        }
        if name.eq_ignore_ascii_case("content-length") {
            if length.is_some() {
                return None;
            }
            length = Some(value.trim().parse::<usize>().ok()?);
        }
    }
    let body = &bytes[at + 4..];
    if length.is_some_and(|n| n != body.len()) {
        return None;
    }
    let jwks: Jwks = json(body)?;
    if jwks.keys.is_empty() || jwks.keys.len() > 64 {
        return None;
    }
    let mut ids = BTreeSet::new();
    if jwks
        .keys
        .iter()
        .any(|key| key.kid.is_empty() || !ids.insert(&key.kid))
    {
        return None;
    }
    Some(jwks.keys)
}

/// One resolver thread and a bounded queue. A stuck OS resolver cannot accumulate threads
/// or hold connection handlers beyond the fetch deadline.
pub(super) fn resolve(host: &str, port: u16, deadline: Instant) -> Option<std::net::SocketAddr> {
    type Query = (
        String,
        u16,
        std::sync::mpsc::SyncSender<Option<std::net::SocketAddr>>,
    );
    static RESOLVER: std::sync::OnceLock<std::sync::mpsc::SyncSender<Query>> =
        std::sync::OnceLock::new();
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return Some((ip, port).into());
    }
    let resolver = RESOLVER.get_or_init(|| {
        let (sender, receiver) = std::sync::mpsc::sync_channel::<Query>(32);
        std::thread::spawn(move || {
            for (host, port, result) in receiver {
                let address = (host.as_str(), port)
                    .to_socket_addrs()
                    .ok()
                    .and_then(|mut a| a.next());
                let _ = result.try_send(address);
            }
        });
        sender
    });
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    resolver.try_send((host.to_owned(), port, sender)).ok()?;
    receiver
        .recv_timeout(deadline.checked_duration_since(Instant::now())?)
        .ok()?
}

pub(super) struct TimedStream {
    pub(super) stream: TcpStream,
    pub(super) deadline: Instant,
}
impl TimedStream {
    fn remaining(&self) -> std::io::Result<Duration> {
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| std::io::ErrorKind::TimedOut.into())
    }
}
impl Read for TimedStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.stream.set_read_timeout(Some(self.remaining()?))?;
        self.stream.read(buf)
    }
}
impl Write for TimedStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.stream.set_write_timeout(Some(self.remaining()?))?;
        self.stream.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.stream.flush()
    }
}
