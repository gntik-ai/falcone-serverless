//! Component-level tests through the real host gate and a loopback TLS fixture.
use falcone_serverless_worker::{
    cache,
    host::{self, Bindings, Context, Host, HostError},
};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{IpAddr, TcpListener},
    process::{Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};

struct Fixture;
impl Bindings for Fixture {
    fn call(&self, _: &Context, operation: host::Operation) -> Result<host::Reply, HostError> {
        assert!(matches!(operation, host::Operation::Log { .. }));
        Ok(host::Reply::Empty)
    }
    fn resolve(&self, name: &str) -> Result<Vec<IpAddr>, HostError> {
        assert_eq!(name, "allowed.test");
        Ok(vec!["8.8.8.8".parse().unwrap()])
    }
    fn http(
        &self,
        _: &Context,
        request: &host::net::PinnedRequest,
    ) -> Result<host::net::Response, HostError> {
        if request.path() == "/limit" {
            return Ok(host::net::Response {
                status: 204,
                headers: vec![],
                body: vec![],
            });
        }
        assert!(matches!(
            request.path(),
            "/text"
                | "/binary"
                | "/timeout"
                | "/failed"
                | "/large-text"
                | "/large-binary"
                | "/large-binary-max"
        ));
        assert_eq!(request.method(), "POST");
        let large = request.path().starts_with("/large-");
        let expected_body: Vec<u8> = if large {
            (0..65536)
                .map(|i| {
                    if request.path() == "/large-text" {
                        if i % 2 == 0 { 195 } else { 169 }
                    } else {
                        (i % 256) as u8
                    }
                })
                .collect()
        } else {
            vec![0, 255, 195, 169]
        };
        assert_eq!(request.body(), expected_body);
        assert!(
            request
                .headers()
                .iter()
                .any(|header| header.name == "x-function" && header.value == "café")
        );
        let (server, mut client) = configs();
        let timeout = request.path() == "/timeout";
        let failed = request.path() == "/failed";
        if failed {
            client = Arc::new(
                rustls::ClientConfig::builder_with_provider(Arc::new(
                    rustls::crypto::ring::default_provider(),
                ))
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_root_certificates(rustls::RootCertStore::empty())
                .with_no_client_auth(),
            );
        }
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let peer = listener.local_addr().unwrap();
        let text = request.path() == "/text";
        let maximum = request.path() == "/large-binary-max";
        let thread = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            if timeout {
                let mut hello = [0; 1];
                stream.read_exact(&mut hello).unwrap();
                std::thread::sleep(Duration::from_millis(1500));
                return;
            }
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            stream
                .set_write_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let session = rustls::ServerConnection::new(server).unwrap();
            let mut stream = BufReader::new(rustls::StreamOwned::new(session, stream));
            let mut line = Vec::new();
            loop {
                line.clear();
                let read = stream.read_until(b'\n', &mut line);
                if failed {
                    assert!(read.is_err() || read.unwrap() == 0);
                    return;
                }
                read.unwrap();
                assert!(!line.is_empty());
                if line == b"\r\n" {
                    break;
                }
            }
            let mut body = vec![0; expected_body.len()];
            stream.read_exact(&mut body).unwrap();
            assert_eq!(body, expected_body);
            let body = if maximum {
                (0..1_047_000).map(|i| (i % 256) as u8).collect()
            } else {
                body
            };
            let extra_headers: String = if large {
                (0..30)
                    .map(|i| format!("x-normal-{i}: value-{i}\r\n"))
                    .collect()
            } else {
                String::new()
            };
            let (status, extra, body): (&str, &str, &[u8]) = if large {
                ("200 OK", &extra_headers, &body)
            } else if text {
                (
                    "302 Found",
                    "location: https://ungranted.test/\r\n",
                    "café".as_bytes(),
                )
            } else {
                ("200 OK", "", &[0, 255, 195, 169])
            };
            write!(
                stream.get_mut(),
                "HTTP/1.1 {status}\r\nx-test: yes\r\n{extra}content-length: {}\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.get_mut().write_all(body).unwrap();
            stream.get_mut().flush().unwrap();
        });
        let result = host::https::qualification_request(request, client, peer);
        thread.join().unwrap();
        result
    }
}

fn configs() -> (Arc<rustls::ServerConfig>, Arc<rustls::ClientConfig>) {
    // Synthetic signing material stays in memory; no key is written to disk.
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
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert.stdout.clone().into()).unwrap();
    let server = rustls::ServerConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.stdout.into()],
            rustls::pki_types::PrivatePkcs8KeyDer::from(key.stdout).into(),
        )
        .unwrap();
    let client = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    (Arc::new(server), Arc::new(client))
}

pub fn execute(imports: &[String], loaded: &cache::Loaded, case: &serde_json::Value) {
    assert_eq!(
        imports
            .iter()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>(),
        super::source_case_imports(case)
    );
    let context = Context {
        grants: host::Grants {
            hosts: vec!["allowed.test".into()],
            ..Default::default()
        },
        ..Default::default()
    };
    let mut host = Host::new(context, Arc::new(Fixture));
    let mut secrets = host::secrets::SecretValues::default();
    secrets.insert("GREETING".into(), "café".into());
    host.set_secrets(secrets);
    host.set_call_timeout(Duration::from_secs(1));
    host.set_max_host_calls(1060);
    host.set_fuel(case["fuel"].as_u64().unwrap());
    host.set_until(Instant::now() + Duration::from_secs(30));
    let outcome = host::execute(loaded, host, &serde_json::to_vec(&case["input"]).unwrap());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(
            &outcome.result.unwrap_or_else(|error| panic!(
                "{} {:?}: {error:?}",
                case["language"], case["input"]
            ))
        )
        .unwrap(),
        case["expected"]
    );
}
