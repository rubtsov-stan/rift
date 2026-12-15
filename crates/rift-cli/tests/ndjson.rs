//! `--format ndjson`: every stream is checked against `docs/schema` by
//! `scripts/check-output-schema.js`, and its records against the files.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use rift_gen::{Config, Profile};
use serde_json::Value;

/// Runs `rift ARGS`, checks its standard output as a rift-diff/v1 stream
/// and its exit status against the footer, and returns the records.
fn stream(args: &[&Path]) -> (Output, Vec<Value>) {
    let out = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(args)
        .output()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.ndjson");
    std::fs::write(&path, &out.stdout).unwrap();
    let script = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/check-output-schema.js"
    );
    let check = Command::new("node")
        .arg(script)
        .arg(&path)
        .output()
        .expect("node runs the schema check");
    assert!(
        check.status.success(),
        "schema check failed:\n{}{}\nstderr of rift: {}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr),
        String::from_utf8_lossy(&out.stderr)
    );
    let records: Vec<Value> = out
        .stdout
        .split(|&b| b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_slice(l).unwrap())
        .collect();
    let exit = records.last().unwrap()["exit"].as_i64().unwrap();
    assert_eq!(out.status.code(), Some(i32::try_from(exit).unwrap()));
    (out, records)
}

fn args<'a>(flags: &'a [&'a str], paths: &'a [&'a Path]) -> Vec<&'a Path> {
    flags
        .iter()
        .map(Path::new)
        .chain(paths.iter().copied())
        .collect()
}

struct Pair {
    dir: tempfile::TempDir,
    a: PathBuf,
    b: PathBuf,
}

fn pair(a: &[u8], b: &[u8]) -> Pair {
    let dir = tempfile::tempdir().unwrap();
    let (pa, pb) = (dir.path().join("a"), dir.path().join("b"));
    std::fs::write(&pa, a).unwrap();
    std::fs::write(&pb, b).unwrap();
    Pair { dir, a: pa, b: pb }
}

fn generated(seed: u64, size: u64, profile: Profile) -> Pair {
    let config = Config::new(seed, size, profile);
    let (mut a, mut b, mut m) = (Vec::new(), Vec::new(), Vec::new());
    rift_gen::generate(&config, &mut a, &mut b, &mut m).unwrap();
    pair(&a, &b)
}

/// The lines of `file`, each with its terminator.
fn lines(file: &[u8]) -> Vec<&[u8]> {
    file.split_inclusive(|&b| b == b'\n').collect()
}

fn of(records: &[Value], t: &str) -> Vec<Value> {
    records.iter().filter(|r| r["t"] == t).cloned().collect()
}

fn n(v: &Value) -> usize {
    usize::try_from(v.as_u64().unwrap()).unwrap()
}

/// A line as its text object gives it back, terminator included.
fn line_of(l: &Value) -> Vec<u8> {
    let mut s = l["text"].as_str().unwrap().as_bytes().to_vec();
    s.extend_from_slice(match l["eol"].as_str().unwrap() {
        "lf" => b"\n",
        "crlf" => b"\r\n",
        _ => b"",
    });
    s
}

/// B rebuilt from A and the hunks alone: A's lines outside the hunks, and
/// inside each its edit runs, the inserted lines from `--text`. The byte
/// ranges of `--offsets` hold exactly the hunk's lines.
fn rebuild(a: &[u8], b: &[u8], records: &[Value]) -> Vec<u8> {
    let la = lines(a);
    let mut out = Vec::new();
    let mut next = 0;
    for h in of(records, "hunk") {
        let start = n(&h["a"]["start"]) - 1;
        out.extend(la[next..start].concat());
        let inserted: Vec<Vec<u8>> = h["lines"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|l| l["op"] == "+")
            .map(line_of)
            .collect();
        let (mut at, mut ins) = (start, inserted.iter());
        for e in h["edits"].as_array().unwrap() {
            let len = n(&e[1]);
            match e[0].as_str().unwrap() {
                "=" => out.extend(la[at..at + len].concat()),
                "+" => (0..len).for_each(|_| out.extend(ins.next().unwrap())),
                _ => {}
            }
            if e[0] != "+" {
                at += len;
            }
        }
        assert_eq!(at, start + n(&h["a"]["count"]));
        next = at;
        for (side, file) in [("a", a), ("b", b)] {
            let r = &h[format!("{side}_bytes")];
            let bytes = &file[n(&r["start"])..n(&r["start"]) + n(&r["count"])];
            let first = n(&h[side]["start"]) - 1;
            let want = lines(file)[first..first + n(&h[side]["count"])].concat();
            assert_eq!(bytes, want, "{side} bytes of {h}");
        }
    }
    out.extend(la[next..].concat());
    out
}

#[test]
fn a_generated_pair_streams_a_script_that_rebuilds_b() {
    for profile in [Profile::Sql, Profile::Csv, Profile::Shuffled] {
        let p = generated(7, 4 << 20, profile);
        let flags = [
            "--format",
            "ndjson",
            "--text",
            "--offsets",
            "--context",
            "2",
        ];
        let (out, records) = stream(&args(&flags, &[&p.a, &p.b]));
        assert_eq!(out.status.code(), Some(1));
        let (a, b) = (std::fs::read(&p.a).unwrap(), std::fs::read(&p.b).unwrap());
        assert!(of(&records, "hunk").len() > 10, "{profile:?}");
        assert!(
            rebuild(&a, &b, &records) == b,
            "{profile:?}: the records do not rebuild B"
        );
    }
}

/// The peak heap `--stats` prints for `rift FLAGS a b`.
fn peak(flags: &[&str], p: &Pair) -> u64 {
    let out = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(flags)
        .args(["--stats", "--mem", "64M"])
        .args([&p.a, &p.b])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    let line = stderr.lines().find(|l| l.starts_with("peak heap")).unwrap();
    let bytes = line.rsplit('(').next().unwrap().trim_end_matches(" bytes)");
    bytes.parse().unwrap()
}

/// How far a peak may sit above the unified diff's: the runner's spread.
/// On the macOS runner (3 CPUs) every mode, unified included, peaks at
/// 9876656 or 9876992 bytes depending on thread timing, 336 apart; on an
/// M1 the peak never moves (#172). A gap above this is a regression.
const PEAK_SPREAD: u64 = 336;

/// The records take the unified writer's buffers, and the header waits
/// for the scan, so the peak is never above the unified diff's.
#[test]
fn the_peak_heap_is_not_above_the_unified_diffs() {
    let p = generated(11, 8 << 20, Profile::Sql);
    let unified = peak(&[], &p);
    eprintln!("unified: {unified}");
    for flags in [
        &["--format", "ndjson"][..],
        &["--format", "ndjson", "--text"],
    ] {
        let got = peak(flags, &p);
        eprintln!("{flags:?}: {got}");
        assert!(
            got <= unified + PEAK_SPREAD,
            "{flags:?}: {got} > {unified} + {PEAK_SPREAD}"
        );
    }
}

#[test]
fn moved_blocks_come_before_the_hunks() {
    let p = generated(3, 4 << 20, Profile::Shuffled);
    let (_, records) = stream(&args(&["--format", "ndjson"], &[&p.a, &p.b]));
    let moves = of(&records, "move");
    assert_ne!(moves.len(), 0);
    assert_eq!(records[1]["t"], "move");
    let (a, b) = (std::fs::read(&p.a).unwrap(), std::fs::read(&p.b).unwrap());
    let (la, lb) = (lines(&a), lines(&b));
    for m in &moves {
        let (sa, sb, len) = (
            n(&m["a"]["start"]) - 1,
            n(&m["b"]["start"]) - 1,
            n(&m["a"]["count"]),
        );
        assert_eq!(la[sa..sa + len], lb[sb..sb + len], "{m}");
    }
    let (_, off) = stream(&args(&["--format", "ndjson", "--no-moves"], &[&p.a, &p.b]));
    assert_eq!(of(&off, "move"), Vec::<Value>::new());
    assert_eq!(off.last().unwrap()["moves"]["state"], "off");
    // The moves annotate; the hunks are the same.
    assert_eq!(of(&off, "hunk"), of(&records, "hunk"));
}

#[test]
fn text_lines_keep_their_bytes_and_ends() {
    let mut long = "€".repeat(70_000).into_bytes();
    long.extend_from_slice(b"\xff\r\n");
    let a = b"keep\nold\r\nkeep 2\nlast".to_vec();
    let b = [
        &b"keep\nnew \"q\"\t\x01\r\n"[..],
        &long,
        b"keep 2\nlast without end",
    ]
    .concat();
    let p = pair(&a, &b);
    let flags = ["--format", "ndjson", "--text", "--offsets"];
    let (_, records) = stream(&args(&flags, &[&p.a, &p.b]));
    let text: Vec<Value> = of(&records, "hunk")
        .iter()
        .flat_map(|h| h["lines"].as_array().unwrap().clone())
        .collect();
    let want: Vec<(&str, &[u8])> = vec![
        ("-", b"old\r\n"),
        ("+", b"new \"q\"\t\x01\r\n"),
        ("+", &long),
        ("-", b"last"),
        ("+", b"last without end"),
    ];
    let got: Vec<&Value> = text.iter().filter(|l| l["op"] != "=").collect();
    assert_eq!(got.len(), want.len(), "{text:?}");
    for (l, (op, bytes)) in got.iter().zip(want) {
        assert_eq!(l["op"], op);
        let body = bytes.strip_suffix(b"\n").unwrap_or(bytes);
        let body = body.strip_suffix(b"\r").unwrap_or(body);
        assert_eq!(n(&l["bytes"]), body.len());
        assert_eq!(l["text"].as_str().unwrap(), String::from_utf8_lossy(body));
        assert_eq!(l.get("lossy").is_some(), std::str::from_utf8(body).is_err());
        let eol = match bytes {
            [.., b'\r', b'\n'] => "crlf",
            [.., b'\n'] => "lf",
            _ => "none",
        };
        assert_eq!(l["eol"], eol);
    }
    // The runs' byte counts are the lines' bytes and terminators.
    for h in of(&records, "hunk") {
        for op in ["-", "+"] {
            let runs: usize = h["edits"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|e| e[0] == op)
                .map(|e| n(&e[2]))
                .sum();
            let eol = |l: &Value| match l["eol"].as_str().unwrap() {
                "crlf" => 2,
                "lf" => 1,
                _ => 0,
            };
            let lines: usize = h["lines"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|l| l["op"] == op)
                .map(|l| n(&l["bytes"]) + eol(l))
                .sum();
            assert_eq!(runs, lines, "{op} of {}", h["seg"]);
        }
    }
}

#[test]
fn identical_files_have_a_header_and_a_footer_only() {
    let p = pair(b"x\ny\n", b"x\ny\n");
    let (out, records) = stream(&args(&["--format", "ndjson"], &[&p.a, &p.b]));
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(records.len(), 2);
    let h = &records[0];
    assert_eq!(h["mode"], "lines");
    assert_eq!(h["a"]["path"], p.a.to_str().unwrap());
    assert_eq!(h["a"]["bytes"], 4);
    assert_eq!(h["context"], 3);
}

#[test]
fn summary_has_the_maps_totals_and_no_hunks() {
    let p = generated(5, 2 << 20, Profile::Sql);
    let (out, records) = stream(&args(&["--format", "ndjson", "--summary"], &[&p.a, &p.b]));
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(records[0]["summary"], true);
    assert_eq!(of(&records, "hunk"), Vec::<Value>::new());
    let (_, full) = stream(&args(&["--format", "ndjson"], &[&p.a, &p.b]));
    let (s, f) = (records.last().unwrap(), full.last().unwrap());
    for k in ["a", "b", "equal", "moves"] {
        assert_eq!(s[k], f[k], "{k}");
    }
}

/// A region with no unique line, too large to align at 16 MiB: one
/// approximate replacement, with its reason.
#[test]
fn an_approximate_region_names_its_reason() {
    let a = b"same line\n".repeat(300_000);
    let mut b = a.clone();
    b[10 * 150_000] = b'S';
    let p = pair(&a, &b);
    let (_, records) = stream(&args(
        &["--format", "ndjson", "--mem", "16M"],
        &[&p.a, &p.b],
    ));
    let hunks = of(&records, "hunk");
    assert_eq!(hunks.len(), 1);
    assert_eq!(hunks[0]["status"], "approx");
    assert_eq!(hunks[0]["reason"], "budget");
    assert_eq!(records.last().unwrap()["approx"]["by_reason"]["budget"], 1);
}

/// Rows that share only a repeated blank line: the search passes its
/// cutoff. The hunk is approximate as a whole, and its runs are the
/// script the unified diff prints, equal lines included; they still
/// rebuild B.
#[test]
fn a_cutoff_hunk_keeps_its_exact_runs() {
    let rows = |tag: &str| -> Vec<u8> {
        (0..4_000)
            .flat_map(|i| {
                if i % 100 == 0 {
                    "\n".to_owned()
                } else {
                    format!("{tag} row {i}\n")
                }
                .into_bytes()
            })
            .collect()
    };
    let (a, b) = (rows("left"), rows("right"));
    let p = pair(&a, &b);
    let flags = ["--format", "ndjson", "--text", "--offsets"];
    let (_, records) = stream(&args(&flags, &[&p.a, &p.b]));
    let cutoff: Vec<Value> = of(&records, "hunk")
        .into_iter()
        .filter(|h| h["reason"] == "cutoff")
        .collect();
    assert_ne!(cutoff.len(), 0);
    assert!(
        cutoff
            .iter()
            .any(|h| h["edits"].as_array().unwrap().len() > 2)
    );
    assert!(
        rebuild(&a, &b, &records) == b,
        "the records do not rebuild B"
    );
}

#[test]
fn a_failure_after_the_header_ends_with_an_error_and_exit_2() {
    let p = pair(b"a\n", b"b\n");
    let (out, records) = stream(&args(
        &["--format", "ndjson", "--mem", "64K"],
        &[&p.a, &p.b],
    ));
    assert_eq!(out.status.code(), Some(2));
    let t: Vec<&str> = records.iter().map(|r| r["t"].as_str().unwrap()).collect();
    assert_eq!(t, ["header", "error", "footer"]);
    assert_eq!(records[1]["code"], -32003);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let message = records[1]["message"].as_str().unwrap();
    assert!(message.contains("rerun with --mem"), "{message}");
    assert!(stderr.contains(message), "{stderr}");
}

#[test]
fn key_records_name_their_lines_fields_and_records() {
    let p = pair(
        b"id,name,price\n1,a,10\n2,b,20\n4,\"x\ny\",5\n",
        b"id,name,price\n2,b,20\n1,a,12\n5,e,1\n",
    );
    let flags = [
        "--format",
        "ndjson",
        "--key",
        "csv:id",
        "--show-fields",
        "--show-records",
    ];
    let (_, records) = stream(&args(&flags, &[&p.a, &p.b]));
    assert_eq!(records[0]["key"], "csv:id");
    let keys = of(&records, "key");
    assert_eq!(keys.len(), 3);
    let changed = keys.iter().find(|k| k["op"] == "~").unwrap();
    assert_eq!(
        (&changed["key"], &changed["a_line"], &changed["b_line"]),
        (&"1".into(), &2.into(), &3.into())
    );
    assert_eq!(
        changed["fields"],
        serde_json::json!([{"name": "price", "a": "10", "b": "12"}])
    );
    let removed = keys.iter().find(|k| k["op"] == "-").unwrap();
    assert_eq!(removed["a_record"], "4,\"x\ny\",5");
    assert_eq!(removed["b_line"], Value::Null);
    // Records alone stream through the record reader.
    let flags = ["--format", "ndjson", "--key", "csv:id", "--show-records"];
    let (_, alone) = stream(&args(&flags, &[&p.a, &p.b]));
    let removed = of(&alone, "key")
        .into_iter()
        .find(|k| k["op"] == "-")
        .unwrap();
    assert_eq!(removed["a_record"], "4,\"x\ny\",5");
    // A duplicate key or a missing column fails after the header, as an
    // input that cannot be compared.
    let d = pair(b"id\n1\n1\n", b"id\n1\n");
    for spec in ["csv:id", "csv:nope"] {
        let flags = ["--format", "ndjson", "--key", spec];
        let (out, records) = stream(&args(&flags, &[&d.a, &d.b]));
        assert_eq!(out.status.code(), Some(2));
        let error = &records[records.len() - 2];
        assert_eq!(error["t"], "error");
        assert_eq!(error["code"], -32010, "{spec}");
    }
}

#[test]
fn directory_records_list_paths_then_a_changed_files_hunks() {
    let p = pair(b"", b"");
    let (ra, rb) = (p.dir.path().join("tree-a"), p.dir.path().join("tree-b"));
    for d in [ra.join("sub"), rb.join("sub"), ra.join("fd")] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(ra.join("sub/c.txt"), "x\ny\n").unwrap();
    std::fs::write(rb.join("sub/c.txt"), "x\nz\n").unwrap();
    std::fs::write(ra.join("same"), "s\n").unwrap();
    std::fs::write(rb.join("same"), "s\n").unwrap();
    std::fs::write(rb.join("fd"), "f\n").unwrap();
    std::fs::write(rb.join("added"), "n\n").unwrap();
    let (out, records) = stream(&args(&["--format", "ndjson"], &[&ra, &rb]));
    assert_eq!(out.status.code(), Some(1));
    let files: Vec<(String, String)> = of(&records, "file")
        .iter()
        .map(|f| {
            (
                f["path"].as_str().unwrap().into(),
                f["status"].as_str().unwrap().into(),
            )
        })
        .collect();
    let want = [
        ("added", "only_b"),
        ("fd", "type"),
        ("sub/c.txt", "changed"),
    ];
    assert_eq!(files, want.map(|(a, b)| (a.to_owned(), b.to_owned())));
    assert_eq!(of(&records, "hunk")[0]["file"], "sub/c.txt");
    assert_eq!(records.last().unwrap()["files"]["same"], 1);
    let (_, summary) = stream(&args(&["--format", "ndjson", "--summary"], &[&ra, &rb]));
    assert_eq!(of(&summary, "hunk"), Vec::<Value>::new());
    assert_eq!(of(&summary, "file").len(), 3);
}

/// A path that cannot be compared, a FIFO on both sides: the walk goes on,
/// and the stream ends with an error record and the counts, exit 2.
#[test]
fn a_path_that_cannot_be_compared_keeps_the_counts() {
    let p = pair(b"", b"");
    let (ra, rb) = (p.dir.path().join("tree-a"), p.dir.path().join("tree-b"));
    for r in [&ra, &rb] {
        std::fs::create_dir_all(r).unwrap();
        assert!(
            Command::new("mkfifo")
                .arg(r.join("p"))
                .status()
                .unwrap()
                .success()
        );
    }
    std::fs::write(rb.join("added"), "n\n").unwrap();
    let (out, records) = stream(&args(&["--format", "ndjson"], &[&ra, &rb]));
    assert_eq!(out.status.code(), Some(2));
    let error = &records[records.len() - 2];
    assert_eq!(error["t"], "error");
    assert_eq!(error["code"], -32007);
    assert_eq!(records.last().unwrap()["files"]["only_b"], 1);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("not compared: fifo"), "{stderr}");
}

#[test]
fn text_and_offsets_need_a_line_diff_in_ndjson() {
    let p = pair(b"id\n1\n", b"id\n2\n");
    let refused: [&[&str]; 4] = [
        &["--text"],
        &["--offsets"],
        &["--format", "ndjson", "--key", "csv:id", "--text"],
        &["--format", "ndjson", "--summary", "--offsets"],
    ];
    for flags in refused {
        let out = Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(flags)
            .args([&p.a, &p.b])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{flags:?}");
        assert_eq!(out.stdout, b"");
    }
}
