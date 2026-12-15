//! `--format ndjson --text` with a line longer than `--mem`: the line is
//! written whole, streamed in pieces, and the heap stays under the limit.

use std::process::Command;

/// A 48 MiB line in B against `--mem 16M`. Heavy: run with `--ignored`.
#[test]
#[ignore = "writes and reads a 48 MiB line"]
fn a_line_longer_than_mem_streams_through() {
    const MEM: u64 = 16 << 20;
    let long = "é".repeat(24 << 20);
    let a = "one\ntwo\nthree\n";
    let b = format!("one\n{long}\nthree\n");
    let dir = tempfile::tempdir().unwrap();
    let (pa, pb) = (dir.path().join("a"), dir.path().join("b"));
    std::fs::write(&pa, a).unwrap();
    std::fs::write(&pb, &b).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args([
            "--format",
            "ndjson",
            "--text",
            "--offsets",
            "--stats",
            "--mem",
            "16M",
        ])
        .args([&pa, &pb])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    let line = stderr.lines().find(|l| l.starts_with("peak heap")).unwrap();
    let peak: u64 = line
        .rsplit('(')
        .next()
        .unwrap()
        .trim_end_matches(" bytes)")
        .parse()
        .unwrap();
    assert!(peak <= MEM, "{line}");
    let hunk = out
        .stdout
        .split(|&c| c == b'\n')
        .map(|l| serde_json::from_slice::<serde_json::Value>(l).unwrap())
        .find(|r| r["t"] == "hunk")
        .unwrap();
    let inserted = hunk["lines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["op"] == "+")
        .unwrap();
    assert_eq!(inserted["text"].as_str().unwrap(), long);
    assert_eq!(inserted["bytes"], long.len());
}
