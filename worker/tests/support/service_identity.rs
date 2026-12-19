//! In-memory signing keys and hermetic JWKS. No bearer or key is written to disk.
use falcone_serverless_worker::server::identity::{Config, Issuer};
use ring::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair},
};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex, OnceLock};

pub fn encode(bytes: &[u8]) -> String {
    const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    let (mut value, mut bits) = (0u32, 0u32);
    for &byte in bytes {
        value = (value << 8) | u32::from(byte);
        bits += 8;
        while bits >= 6 {
            bits -= 6;
            out.push(ABC[((value >> bits) & 63) as usize] as char);
        }
        value &= (1 << bits) - 1;
    }
    if bits > 0 {
        out.push(ABC[(value << (6 - bits)) as usize] as char);
    }
    out
}

pub struct Signing {
    key: EcdsaKeyPair,
}
impl Default for Signing {
    fn default() -> Self {
        Self::new()
    }
}
impl Signing {
    pub fn new() -> Self {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        Self {
            key: EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng)
                .unwrap(),
        }
    }
    pub fn jwk(&self, kid: &str) -> Value {
        let public = self.key.public_key().as_ref();
        json!({"kid":kid,"alg":"ES256","kty":"EC","crv":"P-256","use":"sig", "x":encode(&public[1..33]),"y":encode(&public[33..])})
    }
    pub fn token(&self, kid: &str, claims: &Value) -> String {
        self.sign(
            &json!({"alg":"ES256", "kid":kid}).to_string(),
            &claims.to_string(),
        )
    }
    pub fn sign(&self, header: &str, claims: &str) -> String {
        let signed = format!(
            "{}.{}",
            encode(header.as_bytes()),
            encode(claims.as_bytes())
        );
        let signature = self
            .key
            .sign(&SystemRandom::new(), signed.as_bytes())
            .unwrap();
        format!("{signed}.{}", encode(signature.as_ref()))
    }
}

pub struct JwksServer {
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    pub endpoint: String,
    pub body: Arc<Mutex<Value>>,
    pub calls: Arc<std::sync::atomic::AtomicUsize>,
}
impl JwksServer {
    pub fn new(keys: Vec<Value>, fixed: bool) -> Self {
        let listener = TcpListener::bind(if fixed {
            "127.0.0.1:18084"
        } else {
            "127.0.0.1:0"
        })
        .unwrap();
        let endpoint = format!("http://{}/jwks", listener.local_addr().unwrap());
        let body = Arc::new(Mutex::new(json!({"keys":keys})));
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (response, count) = (body.clone(), calls.clone());
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopped = stop.clone();
        let thread = std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                if stopped.load(std::sync::atomic::Ordering::Acquire) {
                    break;
                }
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(2)))
                    .unwrap();
                let mut buf = [0; 4096];
                let mut head = Vec::new();
                while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < 16384 {
                    let Ok(n) = stream.read(&mut buf) else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    head.extend_from_slice(&buf[..n]);
                }
                count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let data = response.lock().unwrap().to_string();
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    data.len(),
                    data
                );
            }
        });
        Self {
            stop,
            thread: Some(thread),
            endpoint,
            body,
            calls,
        }
    }
}

impl Drop for JwksServer {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        if let Some(address) = self
            .endpoint
            .strip_prefix("http://")
            .and_then(|v| v.split('/').next())
        {
            let _ = std::net::TcpStream::connect(address);
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub fn claims() -> Value {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    json!({"iss":"https://realm.invalid/realms/test", "aud":"test-worker", "azp":"test-dispatcher", "iat":now,"exp":now+300})
}
pub fn policy(endpoint: &str) -> Config {
    Config {
        issuers: vec![Issuer {
            issuer: "https://realm.invalid/realms/test".into(),
            jwks_endpoint: endpoint.into(),
            ca_certificate_path: None,
        }],
        audiences: [
            "worker",
            "compiler",
            "falcone-internal",
            "oci-shim",
            "image-intake",
            "image-assembler",
            "admission",
        ]
        .into_iter()
        .map(|n| (n.into(), format!("test-{n}")))
        .collect(),
        dispatcher_client_id: "test-dispatcher".into(),
        namespace: "test-execution".into(),
        execution_namespaces: vec!["test-execution".into()],
        tenant: "tenant-credential-canary".into(),
        workspace: "workspace-credential-canary".into(),
    }
}
pub fn policy_toml(endpoint: &str) -> String {
    // All values here are public configuration; no signing material or bearer is serialized.
    let audiences = [
        "worker",
        "compiler",
        "falcone-internal",
        "oci-shim",
        "image-intake",
        "image-assembler",
        "admission",
    ]
    .into_iter()
    .map(|n| format!("'{n}' = 'test-{n}'\n"))
    .collect::<String>();
    format!(
        "\n[service_identity]\ndispatcher_client_id = 'test-dispatcher'\nnamespace = 'test-execution'\nexecution_namespaces = ['test-execution']\ntenant = 'tenant-credential-canary'\nworkspace = 'workspace-credential-canary'\n[service_identity.audiences]\n{audiences}\n[[service_identity.issuers]]\nissuer = 'https://realm.invalid/realms/test'\njwks_endpoint = '{endpoint}'\n"
    )
}
static LOCAL: OnceLock<(Signing, JwksServer)> = OnceLock::new();
fn local() -> &'static (Signing, JwksServer) {
    LOCAL.get_or_init(|| {
        let signing = Signing::new();
        let server = JwksServer::new(
            vec![signing.jwk("current")],
            std::env::var_os("EXECUTE_API_TARGET").is_some(),
        );
        (signing, server)
    })
}
pub fn local_policy() -> Config {
    policy(&local().1.endpoint)
}
pub fn local_policy_toml() -> String {
    policy_toml(&local().1.endpoint)
}
pub fn authorization() -> String {
    authorization_for(&claims())
}

pub fn authorization_for(claims: &Value) -> String {
    format!("Bearer {}", local().0.token("current", claims))
}
