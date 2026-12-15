//! `--summary`: the segment map and what it cost, without a diff.

use std::io::{self, BufWriter, Write};
use std::process::ExitCode;
use std::time::Instant;

use rift_core::diff::moves_fit;
use rift_core::index::IndexedLines;
use rift_core::moves::Moves;
use rift_core::skeleton::build_pair;
use rift_core::{Budget, Bytes, Half, Reservation, SegmentStatus, Source, alloc};

/// Differing ranges, and moved blocks, listed before the rest are only
/// counted.
const SHOWN_RANGES: usize = 10;
/// Buffer of the `--format ndjson` records, so a stream of many moves is
/// not one write per record.
const RECORDS_BUF: usize = 32 << 10;
/// Read buffer of the two readers that compare moved lines.
const MOVES_SCRATCH: Bytes = Bytes(4 << 10);

/// Builds the map of `a` and `b` under `mem` and prints it. Exit code 0
/// when the files are identical, 1 when they differ.
pub fn run<A: Source, B: Source>(
    a: &A,
    b: &B,
    mem: Bytes,
    find_moves: bool,
    json: Option<&crate::ndjson::Stream<'_>>,
) -> anyhow::Result<ExitCode> {
    let start = Instant::now();
    let budget = crate::budget(mem, true);
    let (scan_a, scan_b, map) = build_pair(a, b, &budget)?;
    let off_chain = map.off_chain();
    let moves = if find_moves && moves_fit(&budget, map.segments().len(), off_chain.pairs().len()) {
        let lines_a = IndexedLines::new(a, scan_a.index(), &budget, Half::Refine, MOVES_SCRATCH)?;
        let lines_b = IndexedLines::new(b, scan_b.index(), &budget, Half::Refine, MOVES_SCRATCH)?;
        let list = Moves::list_bytes(off_chain.pairs().len(), &budget);
        Moves::find(
            off_chain.pairs(),
            map.segments(),
            &lines_a,
            &lines_b,
            MOVES_SCRATCH,
            &budget,
            budget.try_reserve(Half::Refine, list).ok(),
        )?
    } else if find_moves {
        // The full diff would not look either: say so the same way.
        Moves::not_searched()
    } else {
        Moves::off()
    };
    let elapsed = start.elapsed();
    if let Some(stream) = json {
        let (_held, mut out) = records_out(&budget, crate::ndjson::stdout(Some(stream)));
        let lines = [scan_a.index().line_count(), scan_b.index().line_count()];
        let totals = crate::ndjson::Totals::of_map(map.segments());
        return crate::ndjson::write_moves(&mut out, &moves)
            .and_then(|()| crate::ndjson::write_lines_footer(&mut out, lines, &totals, &moves))
            .and_then(|code| out.flush().map(|()| code))
            .map_err(|e| rift_core::Error::Write(e).into());
    }

    let print = |out: &mut io::StdoutLock<'_>| -> io::Result<()> {
        let segments = map.segments();
        writeln!(
            out,
            "a: {} lines, {} bytes",
            scan_a.index().line_count(),
            a.len()
        )?;
        writeln!(
            out,
            "b: {} lines, {} bytes",
            scan_b.index().line_count(),
            b.len()
        )?;
        writeln!(out, "stratum {}, {} anchors", map.level(), map.anchors())?;
        // No approx line: whether a segment comes out approximate is known
        // only once it is refined, and the summary refines nothing.
        for status in [SegmentStatus::Equal, SegmentStatus::Differs] {
            let (count, lines_a, lines_b) = segments
                .iter()
                .filter(|s| s.status == status)
                .fold((0, 0, 0), |(n, a, b), s| {
                    (n + 1, a + s.len_a(), b + s.len_b())
                });
            writeln!(
                out,
                "{:<8} {count} segments, {lines_a} lines in a, {lines_b} in b",
                format!("{status:?}").to_lowercase(),
            )?;
        }
        let mut differing = segments
            .iter()
            .filter(|s| s.status != SegmentStatus::Equal)
            .peekable();
        if differing.peek().is_some() {
            writeln!(out, "first differing ranges (0-based, end exclusive):")?;
        }
        for s in differing.by_ref().take(SHOWN_RANGES) {
            writeln!(
                out,
                "  a {}..{}  b {}..{}",
                s.a.start, s.a.end, s.b.start, s.b.end
            )?;
        }
        let more = differing.count();
        if more > 0 {
            writeln!(out, "  ... and {more} more")?;
        }
        print_moves(out, &moves, off_chain.dropped())?;
        writeln!(out, "{}", peak_heap(mem))?;
        writeln!(out, "time {:.2} s", elapsed.as_secs_f64())?;
        Ok(())
    };
    print(&mut io::stdout().lock()).map_err(rift_core::Error::Write)?;
    Ok(if map.is_identical() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

/// The peak heap line: rounded for people, then exact in bytes, so a
/// check against `--mem` does not depend on rounding.
pub fn peak_heap(mem: Bytes) -> String {
    let peak = alloc::peak();
    format!(
        "peak heap {} of {} ({} bytes)",
        human(peak),
        human(mem),
        peak.0
    )
}

/// A byte count in the largest binary unit that keeps it at least 1.
#[allow(clippy::cast_precision_loss, reason = "display only")]
pub fn human(b: Bytes) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    let Some(unit) = (0..UNITS.len()).rev().find(|&u| b.0 >> (10 * (u + 1)) > 0) else {
        return format!("{} B", b.0);
    };
    let value = b.0 as f64 / (1u64 << (10 * (unit + 1))) as f64;
    format!("{value:.1} {}", UNITS[unit])
}

/// Prints the moved blocks, the first few by range, as `--summary` and
/// `--stats` show them; candidates the skeleton had no room for are
/// counted, since some moves may be missing because of them.
pub fn print_moves(out: &mut impl Write, moves: &Moves, dropped: u64) -> io::Result<()> {
    if moves.disabled() {
        return writeln!(out, "moved    not searched, --no-moves");
    }
    if moves.skipped() {
        return writeln!(out, "moved    not searched, the budget is too small");
    }
    let blocks = moves.blocks();
    let lines: u64 = blocks.iter().map(|m| m.a.end - m.a.start).sum();
    write!(out, "moved    {} blocks, {lines} lines", blocks.len())?;
    if moves.full() {
        write!(
            out,
            "; the list is full at this --mem, later moves are not listed"
        )?;
    }
    if dropped > 0 {
        write!(
            out,
            "; {dropped} candidates dropped, some moves may be missing"
        )?;
    }
    writeln!(out)?;
    for m in blocks.iter().take(SHOWN_RANGES) {
        writeln!(
            out,
            "  a {}..{}  b {}..{}",
            m.a.start, m.a.end, m.b.start, m.b.end
        )?;
    }
    if blocks.len() > SHOWN_RANGES {
        writeln!(out, "  ... and {} more", blocks.len() - SHOWN_RANGES)?;
    }
    Ok(())
}

/// The buffered writer of the records, its buffer taken from the Refine
/// half, which the move search has released by now. Unbuffered when the
/// half has no room for it, rather than refusing a run that fits.
fn records_out<W: Write>(budget: &Budget, inner: W) -> (Option<Reservation>, BufWriter<W>) {
    let held = budget
        .try_reserve(Half::Refine, Bytes(RECORDS_BUF as u64))
        .ok();
    let cap = if held.is_some() { RECORDS_BUF } else { 0 };
    (held, BufWriter::with_capacity(cap, inner))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Counts the writes that reach it.
    struct Writes(usize);

    impl Write for Writes {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0 += 1;
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn the_records_reach_the_output_in_one_write() {
        let budget = crate::budget(Bytes(16 << 20), true);
        let (held, mut out) = records_out(&budget, Writes(0));
        assert!(held.is_some());
        let totals = crate::ndjson::Totals::default();
        crate::ndjson::write_lines_footer(&mut out, [1, 1], &totals, &Moves::off()).unwrap();
        out.flush().unwrap();
        assert_eq!(out.get_ref().0, 1);
    }

    #[test]
    fn a_half_without_room_writes_unbuffered() {
        let budget = crate::budget(Bytes(16 << 20), true);
        let all = budget.capacity(Half::Refine).0 - budget.used(Half::Refine).0;
        let _rest = budget.try_reserve(Half::Refine, Bytes(all)).unwrap();
        let (held, out) = records_out(&budget, Writes(0));
        assert!(held.is_none());
        assert_eq!(out.capacity(), 0);
    }
}
