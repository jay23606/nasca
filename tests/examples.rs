//! The downloadable examples under `docs/examples/`.
//!
//! Every committed artifact must parse, and each example's `provenance.json`
//! must describe the files beside it with matching SHA-256 digests. The
//! digests are refreshed deliberately with
//! `python3 scripts/examples/record-provenance.py` after regenerating an
//! example, so an accidental edit or an unrecorded file fails here.
//!
//! `demo_matches_a_fresh_run` is `#[ignore]`d in normal runs because it starts
//! the demo's loopback fixture server; run it with
//! `cargo test --test examples -- --ignored` to re-run the in-repo fixture and
//! compare the assembled contract and evidence elements.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

fn examples_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/examples")
}

fn example_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(examples_root())
        .expect("read docs/examples")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    dirs.sort();
    dirs
}

fn sha256_hex(data: &[u8]) -> String {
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
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut message = data.to_vec();
    let bit_len = (data.len() as u64) * 8;
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in message.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (index, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[index] = u32::from_be_bytes(*word);
        }
        for index in 16..64 {
            let s0 = w[index - 15].rotate_right(7)
                ^ w[index - 15].rotate_right(18)
                ^ (w[index - 15] >> 3);
            let s1 = w[index - 2].rotate_right(17)
                ^ w[index - 2].rotate_right(19)
                ^ (w[index - 2] >> 10);
            w[index] = w[index - 16]
                .wrapping_add(s0)
                .wrapping_add(w[index - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[index])
                .wrapping_add(w[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (slot, value) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(value);
        }
    }
    h.iter().map(|word| format!("{word:08x}")).collect()
}

fn non_empty_str<'a>(value: &'a Value, key: &str, context: &str) -> &'a str {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| panic!("{context}: missing non-empty string field {key:?}"))
}

#[test]
fn sha256_matches_known_vectors() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn examples_parse_and_provenance_matches() {
    let dirs = example_dirs();
    assert!(!dirs.is_empty(), "no examples under docs/examples");

    for dir in dirs {
        let name = dir.file_name().expect("example name").to_string_lossy();
        let provenance: Value = serde_json::from_str(
            &fs::read_to_string(dir.join("provenance.json"))
                .unwrap_or_else(|error| panic!("{name}: read provenance.json: {error}")),
        )
        .unwrap_or_else(|error| panic!("{name}: provenance.json is not JSON: {error}"));

        assert_eq!(
            provenance.get("example").and_then(Value::as_str),
            Some(name.as_ref()),
            "{name}: provenance example name does not match its directory"
        );
        non_empty_str(&provenance, "title", &name);
        let generated_at = non_empty_str(&provenance, "generated_at", &name);
        assert_valid_utc_timestamp(&name, generated_at);
        let nasca = provenance
            .get("nasca")
            .unwrap_or_else(|| panic!("{name}: missing nasca object"));
        non_empty_str(nasca, "version", &name);
        let commit = non_empty_str(nasca, "repo_commit", &name);
        assert!(
            commit.len() == 40 && commit.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "{name}: repo_commit {commit:?} is not a 40-character hex SHA"
        );
        let commands = provenance
            .get("commands")
            .and_then(Value::as_array)
            .filter(|commands| !commands.is_empty())
            .unwrap_or_else(|| panic!("{name}: missing non-empty commands array"));
        for command in commands {
            assert!(
                command.as_str().is_some_and(|text| !text.is_empty()),
                "{name}: command is not a non-empty string: {command}"
            );
        }

        let recorded: BTreeMap<String, String> = provenance
            .get("files")
            .and_then(Value::as_object)
            .unwrap_or_else(|| panic!("{name}: missing files object"))
            .iter()
            .map(|(path, digest)| {
                (
                    path.clone(),
                    digest
                        .as_str()
                        .unwrap_or_else(|| panic!("{name}: digest for {path} is not a string"))
                        .to_owned(),
                )
            })
            .collect();
        assert!(!recorded.is_empty(), "{name}: files object is empty");

        let mut on_disk = BTreeMap::new();
        for path in walk(&dir) {
            let relative = path
                .strip_prefix(&dir)
                .expect("file under example")
                .to_string_lossy()
                .replace('\\', "/");
            if relative == "README.md" || relative == "provenance.json" {
                continue;
            }
            let bytes =
                fs::read(&path).unwrap_or_else(|error| panic!("{name}: read {relative}: {error}"));
            match path.extension().and_then(|extension| extension.to_str()) {
                Some("json") => {
                    serde_json::from_slice::<Value>(&bytes)
                        .unwrap_or_else(|error| panic!("{name}: {relative} is not JSON: {error}"));
                }
                Some("yaml") | Some("yml") => {
                    serde_yaml_ng::from_slice::<serde_yaml_ng::Value>(&bytes)
                        .unwrap_or_else(|error| panic!("{name}: {relative} is not YAML: {error}"));
                }
                Some("toml") => {
                    let text = std::str::from_utf8(&bytes)
                        .unwrap_or_else(|error| panic!("{name}: {relative} is not UTF-8: {error}"));
                    toml::from_str::<toml::Value>(text)
                        .unwrap_or_else(|error| panic!("{name}: {relative} is not TOML: {error}"));
                }
                Some("md") | Some("txt") => {}
                Some("html") => {
                    let text = std::str::from_utf8(&bytes)
                        .unwrap_or_else(|error| panic!("{name}: {relative} is not UTF-8: {error}"));
                    assert!(
                        text.starts_with("<!DOCTYPE html>"),
                        "{name}: {relative} is not an HTML document"
                    );
                    for forbidden in ["<script src", "<link ", "@import", "url(http"] {
                        assert!(
                            !text.contains(forbidden),
                            "{name}: {relative} is not self-contained ({forbidden:?})"
                        );
                    }
                }
                other => panic!("{name}: unclassified artifact {relative} ({other:?})"),
            }
            on_disk.insert(relative, sha256_hex(&bytes));
        }

        assert_eq!(
            recorded.keys().collect::<Vec<_>>(),
            on_disk.keys().collect::<Vec<_>>(),
            "{name}: provenance files do not match the files on disk"
        );
        for (path, digest) in &on_disk {
            assert_eq!(
                recorded.get(path),
                Some(digest),
                "{name}: {path} changed; rerun scripts/examples/record-provenance.py if intended"
            );
        }
    }
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        for entry in fs::read_dir(&current).expect("read example dir").flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

#[test]
#[ignore = "runs nasca demo (starts its loopback fixture server); run with --ignored"]
fn demo_matches_a_fresh_run() {
    let output = Command::new(env!("CARGO_BIN_EXE_nasca"))
        .args(["demo", "--keep", "--json"])
        .output()
        .expect("spawn nasca demo");
    assert!(
        output.status.success(),
        "nasca demo failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).expect("demo --json output");
    let workspace = report
        .get("workspace")
        .and_then(Value::as_str)
        .expect("kept workspace path");
    let repo = Path::new(workspace).join("repo");
    let committed = examples_root().join("demo");

    let fresh_openapi = fs::read_to_string(repo.join("openapi.yaml")).expect("fresh openapi.yaml");
    let committed_openapi =
        fs::read_to_string(committed.join("openapi.yaml")).expect("committed openapi.yaml");
    assert_eq!(
        fresh_openapi, committed_openapi,
        "demo openapi.yaml drifted"
    );

    let fresh: Value = serde_json::from_str(
        &fs::read_to_string(repo.join("evidence.json")).expect("fresh evidence"),
    )
    .expect("fresh evidence JSON");
    let stored: Value = serde_json::from_str(
        &fs::read_to_string(committed.join("evidence.json")).expect("committed evidence"),
    )
    .expect("committed evidence JSON");
    assert_eq!(
        fresh.get("elements"),
        stored.get("elements"),
        "demo evidence elements drifted"
    );
    assert_eq!(fresh.get("format_version"), stored.get("format_version"));
    assert_eq!(fresh.get("openapi"), stored.get("openapi"));

    fs::remove_dir_all(workspace).expect("remove demo workspace");
}

/// Parse and range-check a fixed-width UTC timestamp
/// (`YYYY-MM-DDTHH:MM:SSZ`).
fn assert_valid_utc_timestamp(name: &str, value: &str) {
    let bytes = value.as_bytes();
    assert!(
        value.len() == 20
            && value.ends_with('Z')
            && bytes[4] == b'-'
            && bytes[7] == b'-'
            && bytes[10] == b'T'
            && bytes[13] == b':'
            && bytes[16] == b':'
            && value
                .bytes()
                .enumerate()
                .all(|(index, byte)| matches!(index, 4 | 7 | 10 | 13 | 16 | 19)
                    || byte.is_ascii_digit()),
        "{name}: generated_at {value:?} is not a UTC timestamp"
    );
    let field = |range: std::ops::Range<usize>| value[range].parse::<u32>().expect("digits");
    let (year, month, day) = (field(0..4), field(5..7), field(8..10));
    let (hour, minute, second) = (field(11..13), field(14..16), field(17..19));
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => 0,
    };
    assert!(
        (1970..=9999).contains(&year)
            && (1..=12).contains(&month)
            && (1..=days_in_month).contains(&day)
            && hour <= 23
            && minute <= 59
            && second <= 59,
        "{name}: generated_at {value:?} is out of range"
    );
}
