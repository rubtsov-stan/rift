//! `--format ndjson`: the result as `rift-diff/v1` records, one JSON object
//! per line, written as the run goes. The schemas in `docs/schema/` are
//! the contract.
//!
//! Records are written straight to standard output's buffer, strings
//! escaped on the way, so a record costs no heap of its own: a line of any
//! length streams through in pieces, as in the unified writer.

use std::cell::Cell;
use std::fmt::{self, Write as _};
use std::io::{self, StdoutLock, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::ExitCode;

use rift_core::diff::HunkVisit;
use rift_core::moves::Moves;
use rift_core::script::for_each_piece;
use rift_core::{
    ApproxReason, Bytes, Edit, Error, Hunk, LineAccess, LineBuf, LineNo, Segment, SegmentStatus,
    alloc,
};
use rift_session::code;

/// Output buffer of a diff's records: the size of the unified writer's,
/// which [`rift_core::diff::Diff::new`] reserves in the Refine half and
/// this mode leaves unused.
pub const DIFF_BUF: usize = 1 << 20;

/// Error code of an input that cannot be compared as asked: a duplicate
/// or missing key. The others are the protocol's (`docs/protocol.md`).
const CODE_INPUT: i32 = -32010;

/// What `--text`, `--offsets` and `--context` ask of the hunk records.
#[derive(Debug, Clone, Copy, Default)]
pub struct Show {
    /// The lines of each hunk.
    pub text: bool,
    /// Byte ranges and a byte count per run.
    pub offsets: bool,
    /// Equal lines around a hunk's lines.
    pub context: u64,
}

/// One input as the header names it.
#[derive(Debug)]
pub enum Input<'a> {
    /// A file and its length.
    File(&'a Path, Bytes),
    /// A directory, in directory mode.
    Dir(&'a Path),
}

/// The facts of the header record.
#[derive(Debug)]
pub struct Header<'a> {
    /// `lines`, `key` or `dirs`.
    pub mode: &'static str,
    /// `--summary`.
    pub summary: bool,
    /// The `--key` spec.
    pub key: Option<String>,
    /// `--mem`.
    pub mem: Bytes,
    /// `--context`, in the modes that print hunks.
    pub context: Option<u64>,
    /// The two inputs.
    pub a: Input<'a>,
    /// See `a`.
    pub b: Input<'a>,
}

/// A stream whose header is written once, before its first record.
#[derive(Debug)]
pub struct Stream<'h> {
    head: &'h Header<'h>,
    started: Cell<bool>,
    /// The last byte written through [`stdout`] ended a line, or none was.
    ended: Cell<bool>,
}

/// Standard output for a body, which writes a stream through it when it
/// has one. The header goes out with the first bytes the body writes,
/// after the work that writes nothing: standard output's buffers then take
/// no heap during the scan, and the peak stays the unified diff's. The
/// writer also notes whether those bytes end a line, so an error cutting a
/// record short still gets its record on a line of its own.
pub fn stdout<'s>(stream: Option<&'s Stream<'_>>) -> Ends<'s, StdoutLock<'static>> {
    Ends {
        inner: io::stdout().lock(),
        stream,
    }
}

/// A writer that starts a stream with its header and notes whether what
/// went through it ends a line.
#[derive(Debug)]
pub struct Ends<'s, W> {
    inner: W,
    stream: Option<&'s Stream<'s>>,
}

impl<W: Write> Write for Ends<'_, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let Some(s) = self.stream else {
            return self.inner.write(buf);
        };
        s.start(&mut self.inner)?;
        let n = self.inner.write(buf)?;
        if let Some(&last) = buf[..n].last() {
            s.ended.set(last == b'\n');
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl Stream<'_> {
    fn start(&self, out: &mut impl Write) -> io::Result<()> {
        if !self.started.replace(true) {
            write_header(out, self.head)?;
        }
        Ok(())
    }
}

/// Runs `body`, which writes the stream through [`stdout`] up to and
/// including the footer. A body that fails gets the header if it had not
/// written it, an `error` record and a footer with exit 2 after what it
/// wrote, and its error is returned for standard error as usual. A closed
/// output gets nothing more.
///
/// # Errors
///
/// The body's error.
pub fn stream(
    head: &Header<'_>,
    message: impl Fn(&anyhow::Error) -> String,
    body: impl FnOnce(&Stream<'_>) -> anyhow::Result<ExitCode>,
) -> anyhow::Result<ExitCode> {
    let s = Stream {
        head,
        started: Cell::new(false),
        ended: Cell::new(true),
    };
    let err = match body(&s) {
        Ok(code) => return Ok(code),
        Err(e) if crate::broken_pipe(&e) => return Err(e),
        Err(e) => e,
    };
    // The error goes to standard error whether or not the record made it.
    let _ = write_error(&mut io::stdout().lock(), &s, &err, &message(&err));
    Err(err)
}

/// The header if it is not out yet, then the `error` record and a footer
/// with exit 2, on a line of their own: a read that fails inside a record
/// leaves that record cut short on the line before.
fn write_error(
    out: &mut impl Write,
    s: &Stream<'_>,
    err: &anyhow::Error,
    message: &str,
) -> io::Result<()> {
    if !s.ended.get() {
        out.write_all(b"\n")?;
    }
    s.start(out)?;
    let refusal = budget_refusal(err).map(|b| (s.head.mem, b));
    write_error_record(out, code(err, s.head.mode), message, refusal)?;
    out.write_all(b"{\"t\":\"footer\",\"exit\":2}\n")?;
    out.flush()
}

/// An `error` record, with the figures of a budget refusal under `--mem`
/// when there is one.
///
/// # Errors
///
/// From `out`.
pub fn write_error_record(
    out: &mut impl Write,
    code: i32,
    message: &str,
    refusal: Option<(Bytes, rift_core::BudgetExceeded)>,
) -> io::Result<()> {
    write!(out, r#"{{"t":"error","code":{code}"#)?;
    write!(out, r#","message":{}"#, Js(message.as_bytes()))?;
    if let Some((mem, b)) = refusal {
        write!(
            out,
            r#","data":{{"mem_bytes":{},"half":"{}","requested_bytes":{},"available_bytes":{}}}"#,
            mem.0,
            format!("{:?}", b.half).to_lowercase(),
            b.requested.0,
            b.available.0
        )?;
    }
    out.write_all(b"}\n")
}

/// The budget refusal in `err`'s chain, if it is one.
pub fn budget_refusal(err: &anyhow::Error) -> Option<rift_core::BudgetExceeded> {
    err.chain().find_map(|e| match e.downcast_ref() {
        Some(Error::Budget(b)) => Some(*b),
        _ => e.downcast_ref::<rift_core::BudgetExceeded>().copied(),
    })
}

/// The error's code. In key mode what is neither the budget nor a read is
/// the input: a duplicate or missing key, a missing column, a record too
/// long, some of which the CLI rewords with the file's name.
fn code(err: &anyhow::Error, mode: &str) -> i32 {
    if budget_refusal(err).is_some() {
        return code::BUDGET_EXCEEDED;
    }
    let io = err.chain().any(|e| {
        matches!(e.downcast_ref(), Some(Error::Io(_) | Error::Write(_)))
            || e.downcast_ref::<io::Error>().is_some()
    });
    match (io, mode) {
        (true, _) => code::IO,
        (false, "key") => CODE_INPUT,
        _ => code::INTERNAL_ERROR,
    }
}

fn write_header(out: &mut impl Write, h: &Header<'_>) -> io::Result<()> {
    write!(
        out,
        r#"{{"t":"header","schema":"rift-diff/v1","rift":"{}","mem_bytes":{},"mode":"{}""#,
        env!("CARGO_PKG_VERSION"),
        h.mem.0,
        h.mode
    )?;
    if h.summary {
        out.write_all(br#","summary":true"#)?;
    }
    if let Some(key) = &h.key {
        write!(out, r#","key":{}"#, Js(key.as_bytes()))?;
    }
    out.write_all(br#","args":["#)?;
    for (i, arg) in std::env::args_os().skip(1).enumerate() {
        if i > 0 {
            out.write_all(b",")?;
        }
        write!(out, "{}", Js(arg.as_bytes()))?;
    }
    out.write_all(b"]")?;
    if let Some(n) = h.context {
        write!(out, r#","context":{n}"#)?;
    }
    for (name, input) in [("a", &h.a), ("b", &h.b)] {
        match input {
            Input::Dir(path) => {
                write!(
                    out,
                    r#","{name}":{{"path":{}}}"#,
                    Js(path.as_os_str().as_bytes())
                )?;
            }
            Input::File(path, len) => {
                let (secs, nanos) = crate::full::mtime(path).map_err(io::Error::other)?;
                write!(
                    out,
                    r#","{name}":{{"path":{},"bytes":{},"mtime_s":{secs},"mtime_nsec":{nanos}}}"#,
                    Js(path.as_os_str().as_bytes()),
                    len.0
                )?;
            }
        }
    }
    out.write_all(b"}\n")
}

/// Segments and lines of A and of B.
#[derive(Debug, Clone, Copy, Default)]
pub struct Tally {
    segments: u64,
    a_lines: u64,
    b_lines: u64,
}

impl Tally {
    fn add(&mut self, s: &Segment) {
        self.segments += 1;
        self.a_lines += s.len_a();
        self.b_lines += s.len_b();
    }
}

impl fmt::Display for Tally {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            r#"{{"segments":{},"a_lines":{},"b_lines":{}}}"#,
            self.segments, self.a_lines, self.b_lines
        )
    }
}

/// The totals of a lines stream, for its footer.
#[derive(Debug, Default)]
pub struct Totals {
    equal: Tally,
    differs: Tally,
    approx: Tally,
    by_reason: [u64; ApproxReason::ALL.len()],
}

impl Totals {
    /// Totals of a map whose differing segments are not refined.
    pub fn of_map(segments: &[Segment]) -> Self {
        let mut t = Self::default();
        for s in segments.iter().filter(|s| s.status != SegmentStatus::Equal) {
            t.differs.add(s);
        }
        t.add_equal(segments);
        t
    }

    /// Counts a differing segment, approximate for `approx`.
    pub fn add_hunk(&mut self, seg: &Segment, approx: Option<ApproxReason>) {
        match approx {
            Some(r) => {
                self.approx.add(seg);
                self.by_reason[r as usize] += 1;
            }
            None => self.differs.add(seg),
        }
    }

    /// Counts the equal segments of `segments`, after the hunks.
    pub fn add_equal(&mut self, segments: &[Segment]) {
        for s in segments.iter().filter(|s| s.status == SegmentStatus::Equal) {
            self.equal.add(s);
        }
    }

    /// Whether any segment differs.
    pub fn differ(&self) -> bool {
        self.differs.segments + self.approx.segments > 0
    }
}

/// The move records, in A order.
pub fn write_moves(out: &mut impl Write, moves: &Moves) -> io::Result<()> {
    for m in moves.blocks() {
        writeln!(
            out,
            r#"{{"t":"move","a":{},"b":{}}}"#,
            Range(m.a.start, m.a.end - m.a.start),
            Range(m.b.start, m.b.end - m.b.start)
        )?;
    }
    Ok(())
}

/// The footer of a lines stream, and the exit code it names.
pub fn write_lines_footer(
    out: &mut impl Write,
    lines: [u64; 2],
    t: &Totals,
    moves: &Moves,
) -> io::Result<ExitCode> {
    let exit = u8::from(t.differ());
    write!(
        out,
        r#"{{"t":"footer","exit":{exit},"a":{{"lines":{}}},"b":{{"lines":{}}},"equal":{},"differs":{}"#,
        lines[0], lines[1], t.equal, t.differs
    )?;
    write!(
        out,
        r#","approx":{{"segments":{},"a_lines":{},"b_lines":{},"by_reason":{{"#,
        t.approx.segments, t.approx.a_lines, t.approx.b_lines
    )?;
    let mut first = true;
    for (reason, n) in ApproxReason::ALL.iter().zip(t.by_reason) {
        if n > 0 {
            let sep = if first { "" } else { "," };
            write!(out, r#"{sep}"{}":{n}"#, reason_name(*reason))?;
            first = false;
        }
    }
    let state = if moves.disabled() {
        "off"
    } else if moves.skipped() {
        "skipped"
    } else if moves.full() {
        "partial"
    } else {
        "found"
    };
    let blocks = moves.blocks();
    let moved_lines: u64 = blocks.iter().map(|m| m.a.end - m.a.start).sum();
    writeln!(
        out,
        r#"}}}},"moves":{{"state":"{state}","blocks":{},"lines":{moved_lines}}},"peak_heap_bytes":{}}}"#,
        blocks.len(),
        alloc::peak().0
    )?;
    Ok(ExitCode::from(exit))
}

/// The footer of a stream that ends with a group of counts, `keys` or
/// `files`.
pub fn write_counts_footer(
    out: &mut impl Write,
    exit: u8,
    group: &str,
    counts: impl IntoIterator<Item = (&'static str, u64)>,
) -> io::Result<ExitCode> {
    write!(out, r#"{{"t":"footer","exit":{exit},"{group}":{{"#)?;
    for (i, (name, n)) in counts.into_iter().enumerate() {
        let sep = if i == 0 { "" } else { "," };
        write!(out, r#"{sep}"{name}":{n}"#)?;
    }
    writeln!(out, r#"}},"peak_heap_bytes":{}}}"#, alloc::peak().0)?;
    Ok(ExitCode::from(exit))
}

fn reason_name(r: ApproxReason) -> &'static str {
    match r {
        ApproxReason::Cutoff => "cutoff",
        ApproxReason::NoAnchor => "no_anchor",
        ApproxReason::Budget => "budget",
    }
}

/// Writes the hunk record of a visited segment, counting it in `totals`.
/// `file` is the path in directory mode. `buf` reads the lines for
/// `--text` and `--offsets`: the unified writer's line buffer, which this
/// mode leaves unused.
///
/// # Errors
///
/// `Write` from `out`, `Io` from the files.
pub fn write_hunk(
    out: &mut impl Write,
    v: &HunkVisit<'_>,
    segs: &[Segment],
    show: Show,
    file: Option<&[u8]>,
    buf: &mut LineBuf,
) -> rift_core::Result<()> {
    let seg = &segs[v.index];
    let w = |r: io::Result<()>| r.map_err(Error::Write);
    w(out.write_all(br#"{"t":"hunk""#))?;
    if let Some(f) = file {
        w(write!(out, r#","file":{}"#, Js(f)))?;
    }
    w(write!(out, r#","seg":{},"status":"#, v.index))?;
    w(match v.hunk.approx {
        Some(r) => write!(out, r#""approx","reason":"{}""#, reason_name(r)),
        None => out.write_all(br#""differs""#),
    })?;
    w(write!(
        out,
        r#","a":{},"b":{}"#,
        Range(seg.a.start, seg.len_a()),
        Range(seg.b.start, seg.len_b())
    ))?;
    let [ba, bb] = &v.bytes;
    if show.offsets {
        w(write!(
            out,
            r#","a_bytes":{{"start":{},"count":{}}},"b_bytes":{{"start":{},"count":{}}}"#,
            ba.start.0,
            ba.end.0 - ba.start.0,
            bb.start.0,
            bb.end.0 - bb.start.0
        ))?;
    }
    w(out.write_all(br#","edits":["#))?;
    for (i, run) in runs(v.hunk).enumerate() {
        w(write!(
            out,
            r#"{}["{}",{}"#,
            if i == 0 { "" } else { "," },
            char::from(run.op),
            run.len
        ))?;
        if show.offsets {
            // A side held whole by one run needs no read.
            let (src, all, total) = match run.op {
                b'+' => (v.lines_b, seg.len_b(), bb.end.0 - bb.start.0),
                _ => (v.lines_a, seg.len_a(), ba.end.0 - ba.start.0),
            };
            let bytes = if run.len == all {
                total
            } else {
                let mut n = 0;
                for_each_piece(src, run.start..run.start + run.len, buf, |p, _, _| {
                    n += p.len() as u64;
                    Ok(())
                })?;
                n
            };
            w(write!(out, ",{bytes}"))?;
        }
        w(out.write_all(b"]"))?;
    }
    w(out.write_all(b"]"))?;
    if show.text {
        w(out.write_all(br#","lines":["#))?;
        let mut first = true;
        let before = match v.index.checked_sub(1).map(|i| &segs[i]) {
            Some(s) if s.status == SegmentStatus::Equal => show.context.min(s.len_a()),
            _ => 0,
        };
        let after = match segs.get(v.index + 1) {
            Some(s) if s.status == SegmentStatus::Equal => show.context.min(s.len_a()),
            _ => 0,
        };
        let start = seg.a.start;
        write_lines(
            out,
            v.lines_a,
            b'=',
            LineNo(start.0 - before)..start,
            buf,
            &mut first,
        )?;
        for run in runs(v.hunk) {
            let src = if run.op == b'+' { v.lines_b } else { v.lines_a };
            let range = run.start..run.start + run.len;
            write_lines(out, src, run.op, range, buf, &mut first)?;
        }
        let end = seg.a.end;
        write_lines(out, v.lines_a, b'=', end..end + after, buf, &mut first)?;
        w(out.write_all(b"]"))?;
    }
    w(out.write_all(b"}\n"))
}

/// A run of the edit script: `=`, `-` or `+`, from `start` in A (`=`,
/// `-`) or B (`+`).
struct Run {
    op: u8,
    start: LineNo,
    len: u64,
}

/// The hunk's edits with neighbours of the same op joined: the script is
/// contiguous, so they are one run.
fn runs(h: &Hunk) -> impl Iterator<Item = Run> + '_ {
    let mut edits = h
        .edits
        .iter()
        .map(|e| match *e {
            Edit::Equal { a, len, .. } => Run {
                op: b'=',
                start: a,
                len,
            },
            Edit::Delete { a, len } => Run {
                op: b'-',
                start: a,
                len,
            },
            Edit::Insert { b, len } => Run {
                op: b'+',
                start: b,
                len,
            },
        })
        // An empty edit would split a run in two.
        .filter(|r| r.len > 0);
    let mut held = edits.next();
    std::iter::from_fn(move || {
        let mut run = held.take()?;
        for next in edits.by_ref() {
            if next.op == run.op {
                run.len += next.len;
            } else {
                held = Some(next);
                break;
            }
        }
        Some(run)
    })
}

/// Writes lines `range` of `src` as `--text` line objects with `op`, a
/// comma before each but the first of the hunk.
fn write_lines(
    out: &mut impl Write,
    src: &dyn LineAccess,
    op: u8,
    range: std::ops::Range<LineNo>,
    buf: &mut LineBuf,
    first: &mut bool,
) -> rift_core::Result<()> {
    let mut text = Text::default();
    // A `\r` that ends a piece: part of the text, or of a CRLF the next
    // piece ends.
    let mut cr = false;
    for_each_piece(src, range, buf, |piece, start, last| {
        let mut body = piece;
        let w = |r: io::Result<()>| r.map_err(Error::Write);
        if start {
            if !*first {
                w(out.write_all(b","))?;
            }
            *first = false;
            w(out.write_all(match op {
                b'=' => br#"{"op":"=","text":""#,
                b'-' => br#"{"op":"-","text":""#,
                _ => br#"{"op":"+","text":""#,
            }))?;
            text = Text::default();
            cr = false;
        }
        let mut eol: &[u8] = br#","eol":"none""#;
        if last && let Some(b) = body.strip_suffix(b"\n") {
            body = b;
            eol = br#","eol":"lf""#;
            if let Some(b) = body.strip_suffix(b"\r") {
                body = b;
                eol = br#","eol":"crlf""#;
            } else if body.is_empty() && cr {
                cr = false;
                eol = br#","eol":"crlf""#;
            }
        }
        if cr {
            w(text.push(out, b"\r", false))?;
            cr = false;
        }
        if !last && let Some(b) = body.strip_suffix(b"\r") {
            body = b;
            cr = true;
        }
        w(text.push(out, body, last))?;
        if last {
            w(out.write_all(br#"","bytes":"#))?;
            w(out.write_all(itoa::Buffer::new().format(text.bytes).as_bytes()))?;
            w(out.write_all(eol))?;
            if text.lossy {
                w(out.write_all(br#","lossy":true"#))?;
            }
            w(out.write_all(b"}"))?;
        }
        Ok(())
    })
}

/// The inside of a JSON string written in pieces: the bytes as UTF-8, each
/// invalid sequence as U+FFFD. A character cut between two pieces is held
/// until the next.
#[derive(Debug, Default)]
pub(crate) struct Text {
    held: [u8; 4],
    n: usize,
    /// Bytes pushed.
    bytes: u64,
    /// An invalid sequence was replaced.
    lossy: bool,
}

impl Text {
    pub(crate) fn push(
        &mut self,
        out: &mut impl Write,
        mut piece: &[u8],
        last: bool,
    ) -> io::Result<()> {
        self.bytes += piece.len() as u64;
        if self.n > 0 {
            let need = utf8_len(self.held[0]);
            while self.n < need && piece.first().is_some_and(|&c| c & 0xC0 == 0x80) {
                self.held[self.n] = piece[0];
                self.n += 1;
                piece = &piece[1..];
            }
            if self.n < need && piece.is_empty() && !last {
                return Ok(());
            }
            let held = self.held;
            let n = std::mem::take(&mut self.n);
            self.write(out, &held[..n])?;
        }
        let cut = if last { piece.len() } else { complete(piece) };
        self.write(out, &piece[..cut])?;
        let tail = &piece[cut..];
        self.held[..tail.len()].copy_from_slice(tail);
        self.n = tail.len();
        Ok(())
    }

    fn write(&mut self, out: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
        if std::str::from_utf8(bytes).is_ok() {
            return escape(out, bytes);
        }
        for c in bytes.utf8_chunks() {
            escape(out, c.valid().as_bytes())?;
            if !c.invalid().is_empty() {
                self.lossy = true;
                out.write_all("\u{FFFD}".as_bytes())?;
            }
        }
        Ok(())
    }
}

/// What JSON writes for each byte of a string: nothing for a byte written
/// as it is, else its escape's second byte, `u` for `\u00XX`.
const ESCAPES: [u8; 256] = {
    let mut t = [0u8; 256];
    let mut b = 0;
    while b < 0x20 {
        t[b] = b'u';
        b += 1;
    }
    t[b'\n' as usize] = b'n';
    t[b'\r' as usize] = b'r';
    t[b'\t' as usize] = b't';
    t[b'"' as usize] = b'"';
    t[b'\\' as usize] = b'\\';
    t
};

/// Writes the bytes of a UTF-8 string with what JSON escapes escaped:
/// the runs between escapes go out whole.
fn escape(out: &mut impl Write, s: &[u8]) -> io::Result<()> {
    let mut from = 0;
    for (i, &c) in s.iter().enumerate() {
        let e = ESCAPES[c as usize];
        if e == 0 {
            continue;
        }
        out.write_all(&s[from..i])?;
        if e == b'u' {
            const HEX: &[u8; 16] = b"0123456789abcdef";
            out.write_all(&[
                b'\\',
                b'u',
                b'0',
                b'0',
                HEX[usize::from(c >> 4)],
                HEX[usize::from(c & 15)],
            ])?;
        } else {
            out.write_all(&[b'\\', e])?;
        }
        from = i + 1;
    }
    out.write_all(&s[from..])
}

/// Bytes a UTF-8 sequence takes by its first byte; 1 for a byte that
/// starts none.
fn utf8_len(b: u8) -> usize {
    match b {
        0xC2..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF4 => 4,
        _ => 1,
    }
}

/// Where the cut-off start of a character at the end of `s` begins, or
/// `s.len()` when it ends on a whole one.
fn complete(s: &[u8]) -> usize {
    for back in 1..=3.min(s.len()) {
        let i = s.len() - back;
        if s[i] & 0xC0 != 0x80 {
            return if utf8_len(s[i]) > back { i } else { s.len() };
        }
    }
    s.len()
}

/// A 1-based range from a 0-based start.
struct Range(LineNo, u64);

impl fmt::Display for Range {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, r#"{{"start":{},"count":{}}}"#, self.0.0 + 1, self.1)
    }
}

/// Bytes as a JSON string, quotes included: UTF-8, each invalid sequence
/// as U+FFFD.
pub struct Js<'a>(pub &'a [u8]);

impl fmt::Display for Js<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_char('"')?;
        for c in self.0.utf8_chunks() {
            Esc(c.valid()).fmt(f)?;
            if !c.invalid().is_empty() {
                f.write_char('\u{FFFD}')?;
            }
        }
        f.write_char('"')
    }
}

/// A string with what JSON escapes escaped, without quotes.
struct Esc<'a>(&'a str);

impl fmt::Display for Esc<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The same escapes as [`escape`], from the same table.
        let s = self.0;
        let mut from = 0;
        for (i, c) in s.bytes().enumerate() {
            match ESCAPES[c as usize] {
                0 => continue,
                b'u' => {
                    f.write_str(&s[from..i])?;
                    write!(f, "\\u{c:04x}")?;
                }
                e => {
                    f.write_str(&s[from..i])?;
                    f.write_char('\\')?;
                    f.write_char(char::from(e))?;
                }
            }
            from = i + 1;
        }
        f.write_str(&s[from..])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pieces of `bytes` cut at every pair of points, written through
    /// `Text`, read back as the JSON string's value.
    fn through_pieces(bytes: &[u8]) {
        let whole = {
            let mut out = b"\"".to_vec();
            let mut t = Text::default();
            t.push(&mut out, bytes, true).unwrap();
            out.push(b'"');
            (serde_json::from_slice::<String>(&out).unwrap(), t.lossy)
        };
        assert_eq!(whole.0, String::from_utf8_lossy(bytes), "{bytes:?}");
        for i in 0..=bytes.len() {
            for j in i..=bytes.len() {
                let mut out = b"\"".to_vec();
                let mut t = Text::default();
                t.push(&mut out, &bytes[..i], false).unwrap();
                t.push(&mut out, &bytes[i..j], false).unwrap();
                t.push(&mut out, &bytes[j..], true).unwrap();
                out.push(b'"');
                let got: String = serde_json::from_slice(&out).unwrap();
                assert_eq!((got, t.lossy), whole, "{bytes:?} cut at {i} and {j}");
                assert_eq!(t.bytes, bytes.len() as u64);
            }
        }
    }

    #[test]
    fn text_cut_anywhere_reads_back_as_the_whole() {
        through_pieces("añ€😀\"\\\t\u{1}x".as_bytes());
        through_pieces(b"a\xffb\xe2\x82");
        through_pieces(b"\xe2\x82(\xf0\x9f\x98");
    }

    #[test]
    fn runs_join_neighbours_of_one_op() {
        let h = Hunk {
            edits: vec![
                Edit::Equal {
                    a: LineNo(0),
                    b: LineNo(0),
                    len: 1,
                },
                Edit::Equal {
                    a: LineNo(1),
                    b: LineNo(1),
                    len: 2,
                },
                Edit::Delete {
                    a: LineNo(3),
                    len: 1,
                },
                Edit::Insert {
                    b: LineNo(3),
                    len: 2,
                },
                Edit::Insert {
                    b: LineNo(5),
                    len: 1,
                },
                Edit::Delete {
                    a: LineNo(4),
                    len: 0,
                },
                Edit::Insert {
                    b: LineNo(6),
                    len: 1,
                },
            ],
            approx: None,
        };
        let got: Vec<_> = runs(&h).map(|r| (r.op, r.start.0, r.len)).collect();
        assert_eq!(got, [(b'=', 0, 3), (b'-', 3, 1), (b'+', 3, 4)]);
    }

    /// A record cut short by an error: the error record starts a line of
    /// its own, and no blank line comes before one that follows whole
    /// records.
    #[test]
    fn an_error_record_starts_its_own_line() {
        let dir = Path::new("d");
        let head = Header {
            mode: "dirs",
            summary: false,
            key: None,
            mem: Bytes(1 << 20),
            context: None,
            a: Input::Dir(dir),
            b: Input::Dir(dir),
        };
        let err = anyhow::anyhow!("read failed");
        for (written, want) in [
            (&b"{\"t\":\"hunk\",\"seg\""[..], "\n{\"t\":\"error\""),
            (b"{}\n", "{\"t\":\"error\""),
        ] {
            let s = Stream {
                head: &head,
                started: Cell::new(false),
                ended: Cell::new(true),
            };
            let mut out = Vec::new();
            Ends {
                inner: &mut out,
                stream: Some(&s),
            }
            .write_all(written)
            .unwrap();
            // The header went out with the first bytes.
            assert!(out.starts_with(br#"{"t":"header""#));
            let at = out.len();
            write_error(&mut out, &s, &err, "read failed").unwrap();
            let tail = String::from_utf8(out[at..].to_vec()).unwrap();
            assert!(tail.starts_with(want), "{tail:?}");
        }
        // A body that wrote nothing gets the header from the error.
        let s = Stream {
            head: &head,
            started: Cell::new(false),
            ended: Cell::new(true),
        };
        let mut out = Vec::new();
        write_error(&mut out, &s, &err, "read failed").unwrap();
        let lines: Vec<&[u8]> = out.split(|&c| c == b'\n').collect();
        assert!(lines[0].starts_with(br#"{"t":"header""#));
        assert!(lines[1].starts_with(br#"{"t":"error""#));
    }
}
