use std::{collections::BTreeMap, fs, path::PathBuf};

const HEADINGS: [&str; 6] = [
    "Shared kernel and container-runtime escape",
    "Restricted Pod Security is the only boundary",
    "Microarchitectural side channels",
    "Node kernel and runtime patch ownership (cluster operator, outside Falcone)",
    "Controls in force",
    "Optional hardening evidence",
];
const LABELS: [&str; 2] = ["hostUsers: false", "AppArmor runtime/default"];

// FIPS 180-4 SHA-256, kept std-only so the publication contract needs no dependency.
fn sha256(input: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h = [
        0x6a09e667u32,
        0xbb67ae85,
        0x3c6ef372,
        0xa54ff53a,
        0x510e527f,
        0x9b05688c,
        0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut bytes = input.to_vec();
    bytes.push(0x80);
    while bytes.len() % 64 != 56 {
        bytes.push(0);
    }
    bytes.extend_from_slice(&((input.len() as u64) * 8).to_be_bytes());
    for chunk in bytes.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let x = w[i - 15];
            let y = w[i - 2];
            w[i] = w[i - 16]
                .wrapping_add(x.rotate_right(7) ^ x.rotate_right(18) ^ (x >> 3))
                .wrapping_add(w[i - 7])
                .wrapping_add(y.rotate_right(17) ^ y.rotate_right(19) ^ (y >> 10));
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let t1 = hh
                .wrapping_add(e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25))
                .wrapping_add((e & f) ^ (!e & g))
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let t2 = (a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22))
                .wrapping_add((a & b) ^ (a & c) ^ (b & c));
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (state, value) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *state = state.wrapping_add(value);
        }
    }
    h.iter().map(|word| format!("{word:08x}")).collect()
}

fn hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn date(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit())
    {
        return false;
    }
    let year: u32 = value[..4].parse().unwrap();
    let month: usize = value[5..7].parse().unwrap();
    let day: u32 = value[8..].parse().unwrap();
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days = [
        0,
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    year > 0 && (1..=12).contains(&month) && day > 0 && day <= days[month]
}

fn validate_document(document: &str) -> Result<(), String> {
    let mut sections = BTreeMap::new();
    let mut current = "";
    for line in document.lines() {
        if let Some(heading) = line.strip_prefix("## ") {
            current = heading;
            if sections.insert(current, String::new()).is_some() {
                return Err("duplicate heading".into());
            }
        } else if let Some(body) = sections.get_mut(current) {
            body.push_str(line);
            body.push('\n');
        }
    }
    for heading in HEADINGS {
        if !sections.contains_key(heading) {
            return Err(format!("missing heading: {heading}"));
        }
    }
    let controls = sections[HEADINGS[4]].to_ascii_lowercase();
    if controls.contains("hostusers") || controls.contains("apparmor") {
        return Err("optional hardening in controls".into());
    }
    let evidence = &sections[HEADINGS[5]];
    for label in LABELS {
        let rows: Vec<_> = evidence
            .lines()
            .filter_map(|line| {
                let fields: Vec<_> = line.split('|').map(str::trim).collect();
                (fields.get(1) == Some(&label)).then_some(fields)
            })
            .collect();
        if rows.len() != 1 {
            return Err(format!("missing or duplicate evidence: {label}"));
        }
        let row = &rows[0];
        if row.len() != 7 || !row[0].is_empty() || !row[6].is_empty() {
            return Err("invalid evidence row".into());
        }
        match row[2] {
            "unverified" if row[3..6] == ["-", "-", "-"] => (),
            "available" | "unavailable"
                if date(row[3])
                    && row[4] != "-"
                    && !row[4].is_empty()
                    && !row[4].contains(char::is_whitespace)
                    && hex(row[5]) => {}
            _ => return Err(format!("invalid evidence: {label}")),
        }
    }
    Ok(())
}

fn validate(index: &str, files: &BTreeMap<String, String>) -> Result<(), String> {
    let mut previous = 0;
    for line in index.lines().filter(|line| !line.trim().is_empty()) {
        let fields: Vec<_> = line.split_ascii_whitespace().collect();
        if fields.len() != 4 {
            return Err("invalid index fields".into());
        }
        let version: u32 = fields[0].parse().map_err(|_| "invalid version")?;
        if version <= previous || fields[0] != version.to_string() {
            return Err("versions must be unique and increasing".into());
        }
        previous = version;
        if fields[1] != format!("v{version}.md")
            || !hex(fields[2])
            || fields[2].bytes().any(|b| b.is_ascii_uppercase())
            || !date(fields[3])
        {
            return Err("invalid index metadata".into());
        }
        let document = files.get(fields[1]).ok_or("missing file")?;
        if sha256(document.as_bytes()) != fields[2] {
            return Err("hash-mismatch".into());
        }
        validate_document(document)?;
    }
    if !files.contains_key("v1.md")
        || !index
            .lines()
            .any(|line| line.split_ascii_whitespace().next() == Some("1"))
    {
        return Err("missing version 1".into());
    }
    Ok(())
}

fn fixture(document: &str) -> (String, BTreeMap<String, String>) {
    (
        format!("1 v1.md {} 2026-12-12\n", sha256(document.as_bytes())),
        BTreeMap::from([("v1.md".into(), document.into())]),
    )
}

#[test]
fn known_sha256_vectors() {
    for (input, expected) in [
        (
            "",
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        ),
        (
            "abc",
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        ),
        (
            "abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
        ),
    ] {
        assert_eq!(sha256(input.as_bytes()), expected);
    }
}

#[test]
fn published_register_and_rejected_mutations() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../docs/oci-residual-risk");
    let index = fs::read_to_string(root.join("index.txt")).unwrap();
    let files: BTreeMap<String, String> = index
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let name = line.split_ascii_whitespace().nth(1).unwrap();
            (name.into(), fs::read_to_string(root.join(name)).unwrap())
        })
        .collect();
    validate(&index, &files).unwrap();
    let document = &files["v1.md"];
    for heading in HEADINGS {
        let changed = document.replace(&format!("## {heading}"), "## Removed");
        let (index, files) = fixture(&changed);
        assert!(
            validate(&index, &files)
                .unwrap_err()
                .contains("missing heading")
        );
    }
    let (index, mut files) = fixture(document);
    files.get_mut("v1.md").unwrap().push_str("edited\n");
    assert_eq!(validate(&index, &files).unwrap_err(), "hash-mismatch");
    let (index, files) = fixture(document);
    assert!(validate(&(index.clone() + &index), &files).is_err());
    assert!(validate(&index, &BTreeMap::new()).is_err());
    assert!(validate(&index.replace("v1.md", "other.md"), &files).is_err());
    let second = format!("2 v2.md {} 2026-12-12\n", sha256(document.as_bytes()));
    let mut two = files.clone();
    two.insert("v2.md".into(), document.clone());
    validate(&(index.clone() + &second), &two).unwrap();
    assert!(validate(&(second + &index), &two).is_err());
    for label in LABELS {
        for status in ["available", "unavailable"] {
            let old = format!("| {label} | unverified | - | - | - |");
            let hash = sha256(b"probe artifact");
            let valid = format!("| {label} | {status} | 2026-12-12 | probe-1 | {hash} |");
            let changed = document.replace(&old, &valid);
            let (index, files) = fixture(&changed);
            validate(&index, &files).unwrap();
            for broken in [
                valid.replace("2026-12-12", "-"),
                valid.replace("probe-1", "-"),
                valid.replace(&hash, "abcd"),
                valid.replace("2026-12-12", "2026-02-30"),
            ] {
                let (index, files) = fixture(&document.replace(&old, &broken));
                assert!(
                    validate(&index, &files)
                        .unwrap_err()
                        .contains("invalid evidence")
                );
            }
        }
        let (index, files) = fixture(&document.replace(
            "## Controls in force",
            &format!("## Controls in force\n{label}"),
        ));
        assert_eq!(
            validate(&index, &files).unwrap_err(),
            "optional hardening in controls"
        );
        let (index, files) = fixture(&document.replace(
            &format!("| {label} | unverified"),
            &format!("| {label} | assumed"),
        ));
        assert!(validate(&index, &files).is_err());
    }
}
