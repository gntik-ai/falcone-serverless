//! Fetches the secret values of one attempt from Falcone (contract host-secret-grant-api v1),
//! before the guest starts.
//!
//! One `POST` per name to the one configured address, with exactly the attempt's signed
//! execution credential, as received, and the name. That token is the authentication: Falcone
//! verifies its signature, expiry, scope and attempt. Only a `200` with `{"value","version"}` grants; every other
//! answer, a redirect included, is the same failure, and no reason is kept or reported. This
//! client is the host's own: it uses neither the guest's HTTPS path nor its host list.

use super::identity::{TimedStream, resolve};
use crate::host::https::{configuration, response_within};
use crate::host::secrets::{Scrubbed, SecretValues, wipe};
use std::io::{BufRead, Read, Write};
use std::net::TcpStream;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The most one request may take.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);
/// The most all requests of an attempt may take together.
const TOTAL_TIMEOUT: Duration = Duration::from_secs(5);
/// The most requests of an attempt that run at once.
const PARALLEL: usize = 4;
/// The most bytes of an answer's body.
const MAX_BODY: usize = 64 * 1024;
/// What an answer may add to its body: status line, headers and chunk framing.
const MAX_HEAD: usize = 16 * 1024;
/// The fewest characters of a value. A shorter one could not be redacted by its windows.
pub(super) const MIN_VALUE_CHARS: usize = 8;

/// The one audience of an execution credential (ctr-execution-credential v1 profile).
const AUDIENCE: &str = "falcone-host-capabilities";
/// The longest an execution credential lives, in seconds (the same profile).
const MAX_LIFETIME: f64 = 300.0;

/// Whether the credential may be sent at all, by its claims: the fixed audience, and
/// `iat <= now < exp` with at most 300 s between them. This authenticates nothing; Falcone
/// does that with the signed form.
fn current(claims: &str, now: f64) -> bool {
    #[derive(serde::Deserialize)]
    struct Claims {
        aud: String,
        iat: f64,
        exp: f64,
    }
    serde_json::from_str::<Claims>(claims).is_ok_and(|claims| {
        claims.aud == AUDIENCE
            && claims.iat <= now
            && now < claims.exp
            && claims.exp - claims.iat <= MAX_LIFETIME
    })
}

/// The grant endpoint: the worker setting `secrets_endpoint`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    tls: bool,
    host: String,
    port: u16,
    path: String,
}

impl Endpoint {
    /// An absolute `http` or `https` URL without user information, query or fragment.
    pub fn parse(url: &str) -> Option<Self> {
        if url.bytes().any(|c| c <= 32 || c >= 127) || url.contains(['?', '#', '@', '\\']) {
            return None;
        }
        let (tls, rest) = match url.strip_prefix("https://") {
            Some(rest) => (true, rest),
            None => (false, url.strip_prefix("http://")?),
        };
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let default = if tls { 443 } else { 80 };
        let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
            let (host, port) = bracketed.split_once(']')?;
            host.parse::<std::net::Ipv6Addr>().ok()?;
            let port = match port {
                "" => default,
                port => port.strip_prefix(':')?.parse().ok()?,
            };
            (host, port)
        } else {
            let (host, port) = match authority.split_once(':') {
                Some((host, port)) => (host, port.parse().ok()?),
                None => (authority, default),
            };
            if !host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
            {
                return None;
            }
            (host, port)
        };
        (!host.is_empty() && port != 0).then(|| Self {
            tls,
            host: host.to_owned(),
            port,
            path: format!("/{path}"),
        })
    }

    /// Whether the signed credential may travel to this address: over TLS, or in the clear
    /// only to a cluster service name.
    pub fn protects_credential(&self) -> bool {
        let host = self.host.to_ascii_lowercase();
        self.tls
            || [".svc", ".svc.cluster.local"].iter().any(|suffix| {
                host.strip_suffix(suffix)
                    .is_some_and(|name| !name.is_empty())
            })
    }

    fn authority(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

/// A buffered reader that overwrites its buffer, which holds parts of an answer, when it goes.
struct Wiped<R> {
    inner: R,
    buffer: [u8; 4096],
    start: usize,
    end: usize,
}
impl<R: Read> Read for Wiped<R> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let available = self.fill_buf()?;
        let count = available.len().min(out.len());
        out[..count].copy_from_slice(&available[..count]);
        self.consume(count);
        Ok(count)
    }
}
impl<R: Read> BufRead for Wiped<R> {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        if self.start == self.end {
            self.end = self.inner.read(&mut self.buffer)?;
            self.start = 0;
        }
        Ok(&self.buffer[self.start..self.end])
    }
    fn consume(&mut self, count: usize) {
        self.start = (self.start + count).min(self.end);
    }
}
impl<R> Drop for Wiped<R> {
    fn drop(&mut self) {
        self.buffer.fill(0);
        std::hint::black_box(&self.buffer);
    }
}

/// A granted value, overwritten wherever its answer is discarded, a refused one included.
#[derive(serde::Deserialize)]
#[serde(transparent)]
struct Plain(String);
impl Drop for Plain {
    fn drop(&mut self) {
        wipe(std::mem::take(&mut self.0));
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    value: Plain,
    version: serde_json::Value,
}

fn exchange<S: Read + Write>(mut stream: S, endpoint: &Endpoint, body: &str) -> Option<Grant> {
    // One write: a request in pieces waits for the peer's delayed acknowledgement.
    let request = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nAccept: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        endpoint.path,
        endpoint.authority(),
        body.len()
    );
    stream.write_all(request.as_bytes()).ok()?;
    stream.flush().ok()?;
    let mut reader = Wiped {
        inner: stream,
        buffer: [0; 4096],
        start: 0,
        end: 0,
    };
    let response = response_within(&mut reader, "POST", MAX_BODY + MAX_HEAD).ok()?;
    let body = Scrubbed(response.body);
    (response.status == 200 && body.len() <= MAX_BODY)
        .then(|| serde_json::from_slice(&body).ok())
        .flatten()
}

fn request(endpoint: &Endpoint, body: &str, deadline: Instant) -> Option<Grant> {
    let address = resolve(&endpoint.host, endpoint.port, deadline)?;
    let remaining = deadline.checked_duration_since(Instant::now())?;
    let stream = TcpStream::connect_timeout(&address, remaining).ok()?;
    // The handshake's last flight and the request are two small writes.
    stream.set_nodelay(true).ok()?;
    let stream = TimedStream { stream, deadline };
    if endpoint.tls {
        let name = rustls::pki_types::ServerName::try_from(endpoint.host.clone()).ok()?;
        let connection = rustls::ClientConnection::new(configuration().ok()?, name).ok()?;
        exchange(rustls::StreamOwned::new(connection, stream), endpoint, body)
    } else {
        exchange(stream, endpoint, body)
    }
}

/// One name's value, when Falcone grants it in the pinned version and it can be redacted.
fn one(
    endpoint: &Endpoint,
    token: &str,
    name: &str,
    version: Option<&str>,
    deadline: Instant,
) -> Option<String> {
    let name = serde_json::to_string(name).ok()?;
    let token = serde_json::to_string(token).ok()?;
    let body = format!(r#"{{"credential":{token},"secret_ref":{name}}}"#);
    let mut grant = request(
        endpoint,
        &body,
        deadline.min(Instant::now() + REQUEST_TIMEOUT),
    )?;
    let granted = match &grant.version {
        serde_json::Value::String(granted) => Some(granted.clone()),
        serde_json::Value::Number(granted) => Some(granted.to_string()),
        _ => None,
    };
    if granted.is_none()
        || version.is_some_and(|pinned| granted.as_deref() != Some(pinned))
        || grant.value.0.chars().count() < MIN_VALUE_CHARS
    {
        return None;
    }
    Some(std::mem::take(&mut grant.value.0))
}

/// Every named value, or nothing: one failure ends the fetch and drops what was already read.
pub(super) fn fetch(
    endpoint: &Endpoint,
    claims: &str,
    token: &str,
    refs: &[(String, Option<String>)],
    until: Instant,
    cancelled: &AtomicBool,
) -> Option<SecretValues> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    if !current(claims, now.as_secs_f64()) {
        return None;
    }
    let deadline = until.min(Instant::now() + TOTAL_TIMEOUT);
    let values = Mutex::new(SecretValues::default());
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let work = || {
        while !failed.load(Ordering::Acquire) && !cancelled.load(Ordering::Acquire) {
            let Some((name, version)) = refs.get(next.fetch_add(1, Ordering::AcqRel)) else {
                return;
            };
            match one(endpoint, token, name, version.as_deref(), deadline) {
                Some(value) => values
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(name.clone(), value),
                None => failed.store(true, Ordering::Release),
            }
        }
    };
    std::thread::scope(|scope| {
        for _ in 0..PARALLEL.min(refs.len()) {
            // A thread that cannot start leaves names unread, which is a failure.
            if std::thread::Builder::new()
                .name("secret-fetch".into())
                .spawn_scoped(scope, work)
                .is_err()
            {
                failed.store(true, Ordering::Release);
            }
        }
    });
    if failed.load(Ordering::Acquire) || cancelled.load(Ordering::Acquire) {
        return None;
    }
    Some(
        values
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_current_claims_of_the_fixed_audience_are_sent() {
        let claims = |aud: &str, iat: u64, exp: u64| {
            format!(r#"{{"aud":"{aud}","iat":{iat},"exp":{exp},"tenant":"t"}}"#)
        };
        assert!(current(&claims(AUDIENCE, 1000, 1300), 1000.0));
        for (refused, now) in [
            (claims("falcone-internal", 1000, 1300), 1000.0),
            (claims(AUDIENCE, 1000, 1300), 1300.0),
            (claims(AUDIENCE, 1000, 1300), 999.0),
            (claims(AUDIENCE, 1000, 1301), 1000.0),
            ("{}".to_owned(), 1000.0),
        ] {
            assert!(!current(&refused, now), "{refused} at {now}");
        }
    }

    #[test]
    fn the_credential_travels_in_the_clear_only_to_a_cluster_service() {
        for (url, allowed) in [
            ("https://falcone.example/g", true),
            ("https://127.0.0.1/g", true),
            ("http://falcone.ns.svc:8080/g", true),
            ("http://falcone.ns.svc.cluster.local/g", true),
            ("http://Falcone.NS.SVC/g", true),
            ("http://falcone/g", false),
            ("http://127.0.0.1/g", false),
            ("http://[::1]/g", false),
            ("http://.svc/g", false),
            ("http://falcone.svc.example/g", false),
            ("http://falconesvc/g", false),
            ("http://falcone.cluster.local/g", false),
        ] {
            let endpoint = Endpoint::parse(url).unwrap();
            assert_eq!(endpoint.protects_credential(), allowed, "{url}");
        }
    }

    #[test]
    fn only_a_plain_http_or_https_address_is_an_endpoint() {
        let parsed = Endpoint::parse("http://falcone.internal.svc:8080/v1/grant").unwrap();
        assert_eq!(parsed.authority(), "falcone.internal.svc:8080");
        assert_eq!(parsed.path, "/v1/grant");
        assert_eq!(
            Endpoint::parse("https://[::1]/g").unwrap().authority(),
            "[::1]:443"
        );
        for refused in [
            "",
            "falcone:80",
            "ftp://falcone/",
            "http://",
            "http://user@falcone/",
            "http://falcone/?a=1",
            "http://falcone/#a",
            "http://falcone:0/",
            "http://falcone:port/",
            "http://fal cone/",
            "http://[nope]/",
        ] {
            assert!(Endpoint::parse(refused).is_none(), "{refused}");
        }
    }
}
