//! The command line against Unix conventions: exit codes of `diff`,
//! operand syntax, which stream carries what, colour and stored state.
//! Output that `patch` and `git apply` accept is tested in full.rs.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_rift");

fn rift(args: &[&str]) -> Output {
    rift_in(Path::new("."), args)
}

fn rift_in(dir: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn write(dir: &Path, name: &str, body: &[u8]) -> String {
    let path = dir.join(name);
    fs::write(&path, body).unwrap();
    path.to_str().unwrap().to_owned()
}

#[test]
fn exit_codes_hold_on_every_path() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let same1 = write(d, "s1", b"one\ntwo\n");
    let same2 = write(d, "s2", b"one\ntwo\n");
    let other = write(d, "o", b"one\n2\n");
    let missing = d.join("missing").to_str().unwrap().to_owned();
    for (mode, flags) in [
        ("plain", &[][..]),
        ("--summary", &["--summary"]),
        ("--key", &["--key", "csv:1"]),
    ] {
        let run = |a: &str, b: &str| rift(&[flags, &[a, b]].concat()).status.code();
        assert_eq!(run(&same1, &same2), Some(0), "{mode} identical");
        assert_eq!(run(&same1, &other), Some(1), "{mode} differ");
        assert_eq!(run(&same1, &missing), Some(2), "{mode} trouble");
    }

    for (name, a, b) in [("same", "x", "x"), ("differ", "x", "y")] {
        let (da, db) = (d.join(format!("da-{name}")), d.join(format!("db-{name}")));
        for (dd, body) in [(&da, a), (&db, b)] {
            fs::create_dir(dd).unwrap();
            fs::write(dd.join("f"), body).unwrap();
        }
        for flags in [&[][..], &["--summary"]] {
            let args = [flags, &[da.to_str().unwrap(), db.to_str().unwrap()]].concat();
            let want = i32::from(name == "differ");
            assert_eq!(
                rift(&args).status.code(),
                Some(want),
                "dir {name} {flags:?}"
            );
        }
    }
}

#[test]
fn usage_errors_exit_two_on_stderr() {
    let dir = tempfile::tempdir().unwrap();
    let f = write(dir.path(), "f", b"x\n");
    for args in [
        &[][..],
        &["--no-such-flag", &f, &f],
        &[&f],
        &["--mem", "lots", &f, &f],
        &["--summary", "-i", &f, &f],
        &["--color=always", &f, &f],
    ] {
        let out = rift(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert_eq!(out.stdout, b"", "{args:?}");
        assert!(text(&out.stderr).contains("error:"), "{args:?}");
    }
}

#[test]
fn help_and_version_go_to_stdout_and_exit_zero() {
    for flag in ["--help", "-h", "--version", "-V"] {
        let out = rift(&[flag]);
        assert_eq!(out.status.code(), Some(0), "{flag}");
        assert_eq!(out.stderr, b"", "{flag}");
        assert!(text(&out.stdout).contains("rift"), "{flag}");
    }
    for sub in ["serve", "git-diff"] {
        let out = rift(&[sub, "--help"]);
        assert_eq!(out.status.code(), Some(0), "{sub}");
        assert_eq!(out.stderr, b"", "{sub}");
    }
}

#[test]
fn double_dash_ends_options_and_short_flags_parse() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "--summary", b"one\n");
    write(dir.path(), "-x", b"two\n");
    let out = rift_in(dir.path(), &["--", "--summary", "-x"]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    let diff = text(&out.stdout);
    assert!(diff.starts_with("--- --summary"), "{diff}");
    // -i is Rift's only short flag besides -h and -V; it still parses
    // when its operands follow it, and then fails for want of a terminal,
    // or of the TUI in a build without it.
    let out = rift_in(dir.path(), &["-i", "--", "--summary", "-x"]);
    assert_eq!(out.status.code(), Some(2));
    let want = if cfg!(feature = "tui") {
        "-i needs a terminal"
    } else {
        "built without TUI support"
    };
    assert!(text(&out.stderr).contains(want), "{}", text(&out.stderr));
}

#[test]
fn dash_is_a_file_name_and_stdin_is_not_read() {
    let dir = tempfile::tempdir().unwrap();
    let f = write(dir.path(), "f", b"one\n");
    // A file called "-" is diffed as any file.
    write(dir.path(), "-", b"two\n");
    let out = rift_in(dir.path(), &[&f, "-"]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    // Without one, standard input is not used: Rift reads at offsets and a
    // pipe has none (DESIGN.md: pread into fixed buffers, no mmap).
    let empty = tempfile::tempdir().unwrap();
    let mut child = Command::new(BIN)
        .args([&f, "-"])
        .current_dir(empty.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdin.take());
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(out.stdout, b"");
    let err = text(&out.stderr);
    assert!(err.contains("standard input is not read"), "{err}");
    // A `-` that exists but cannot be opened says so, not "stdin".
    let locked = tempfile::tempdir().unwrap();
    let dash = locked.path().join("-");
    fs::write(&dash, b"x\n").unwrap();
    fs::set_permissions(&dash, fs::Permissions::from_mode(0o000)).unwrap();
    let out = rift_in(locked.path(), &[&f, "-"]);
    assert_eq!(out.status.code(), Some(2));
    let err = text(&out.stderr);
    assert!(!err.contains("standard input"), "{err}");
    assert!(err.contains("open -"), "{err}");
}

#[test]
fn stdout_is_data_and_diagnostics_stay_on_stderr() {
    let dir = tempfile::tempdir().unwrap();
    let a = write(dir.path(), "a", b"one\ntwo\n");
    let b = write(dir.path(), "b", b"one\n2\n");
    let plain = rift(&[&a, &b]);
    let stats = rift(&["--stats", &a, &b]);
    assert_eq!(plain.stdout, stats.stdout, "--stats adds nothing to stdout");
    assert!(
        text(&stats.stderr).contains("peak"),
        "{}",
        text(&stats.stderr)
    );
    assert_eq!(plain.stderr, b"");
    let missing = dir.path().join("nope");
    let out = rift(&[&a, missing.to_str().unwrap()]);
    assert_eq!(out.stdout, b"");
    assert!(text(&out.stderr).starts_with("rift: "));
}

#[test]
fn there_is_no_colour_and_no_colour_flag() {
    let dir = tempfile::tempdir().unwrap();
    let a = write(dir.path(), "a", b"one\ntwo\n");
    let b = write(dir.path(), "b", b"one\n2\n");
    for env in [
        ("NO_COLOR", "1"),
        ("CLICOLOR_FORCE", "1"),
        ("TERM", "xterm"),
    ] {
        let out = Command::new(BIN)
            .args([&a, &b])
            .env(env.0, env.1)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{env:?}");
        assert!(!out.stdout.is_empty(), "{env:?}");
        assert!(!out.stdout.contains(&0x1b), "{env:?}");
        assert!(!out.stderr.contains(&0x1b), "{env:?}");
    }
}

#[test]
fn nothing_is_stored_in_home_or_xdg_directories() {
    let dir = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let a = write(dir.path(), "a", b"one\ntwo\n");
    let b = write(dir.path(), "b", b"one\n2\n");
    let out = Command::new(BIN)
        .args(["--stats", &a, &b])
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join("c"))
        .env("XDG_CACHE_HOME", home.path().join("k"))
        .env("XDG_STATE_HOME", home.path().join("s"))
        .env("XDG_DATA_HOME", home.path().join("d"))
        .env("TMPDIR", scratch.path())
        .current_dir(scratch.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(fs::read_dir(home.path()).unwrap().count(), 0);
    assert_eq!(fs::read_dir(scratch.path()).unwrap().count(), 0);
}
