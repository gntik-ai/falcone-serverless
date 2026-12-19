//! RS256 interoperability with an independently generated key. Keys stay in memory.
#[path = "support/service_identity.rs"]
pub mod support;
use falcone_serverless_worker::server::identity::{Verifier, decode};
use ring::{
    rand::SystemRandom,
    signature::{KeyPair, RSA_PKCS1_SHA256, RsaKeyPair},
};
use serde_json::json;

fn integer<'a>(input: &mut &'a [u8], tag: u8) -> &'a [u8] {
    assert_eq!(input[0], tag);
    let mut length = usize::from(input[1]);
    let mut offset = 2;
    if length & 128 != 0 {
        let count = length & 127;
        length = 0;
        for byte in &input[offset..offset + count] {
            length = (length << 8) | usize::from(*byte);
        }
        offset += count;
    }
    let value = &input[offset..offset + length];
    *input = &input[offset + length..];
    value
}

#[test]
fn rs256_dispatcher_tokens_use_the_same_mandatory_policy() {
    let output = match std::process::Command::new("openssl")
        .args(["genrsa", "-traditional", "2048"])
        .output()
    {
        Ok(output) => output,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!(
                "SKIPPED: independent RS256 key generation needs openssl; ES256 hermetic suite is mandatory"
            );
            return;
        }
        Err(_) => panic!("RS256 key generation could not start"),
    };
    assert!(output.status.success(), "RS256 key generation failed");
    let pem = std::str::from_utf8(&output.stdout).unwrap();
    let encoded = pem
        .lines()
        .filter(|line| !line.starts_with('-'))
        .collect::<String>()
        .replace('+', "-")
        .replace('/', "_");
    let der = decode(encoded.trim_end_matches('=')).unwrap();
    let key = RsaKeyPair::from_der(&der).unwrap();
    let mut public = key.public_key().as_ref();
    let mut sequence = integer(&mut public, 0x30);
    let n = integer(&mut sequence, 0x02);
    let n = n.strip_prefix(&[0]).unwrap_or(n);
    let e = integer(&mut sequence, 0x02);
    let jwks = support::JwksServer::new(
        vec![
            json!({"kid":"rsa", "kty":"RSA", "alg":"RS256", "use":"sig", "key_ops":["verify"], "n":support::encode(n),"e":support::encode(e)}),
        ],
        false,
    );
    let verifier = Verifier::new(support::policy(&jwks.endpoint)).unwrap();
    let signed = format!(
        "{}.{}",
        support::encode(br#"{"alg":"RS256","kid":"rsa"}"#),
        support::encode(support::claims().to_string().as_bytes())
    );
    let mut signature = vec![0; key.public().modulus_len()];
    key.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        signed.as_bytes(),
        &mut signature,
    )
    .unwrap();
    let bearer = format!("Bearer {signed}.{}", support::encode(&signature));
    assert!(verifier.verify(Some(&bearer), "execute"));
    assert!(verifier.verify(Some(&bearer), "cancel"));
    assert!(!verifier.verify(Some(&bearer), "update"));
    signature[0] ^= 1;
    let invalid = format!("Bearer {signed}.{}", support::encode(&signature));
    assert!(!verifier.verify(Some(&invalid), "execute"));
}
