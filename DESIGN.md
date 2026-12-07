# Rift design

Rift compares large text files under a hard, user-set heap limit
(`--mem`, default 256 MiB), with instant navigation through the
differences in a terminal interface. The largest pair measured so far is
10 GiB. This document is the
reference for the algorithm, the memory invariant and the guarantees.
If code and this document disagree, the document wins until it is amended.

## Problem

Classic diff holds both files in memory. GNU diff did not run on a 10 GiB
pair on a machine with 16 GB of RAM, so a laptop or a CI runner cannot
run it.
Existing workarounds either split the files into fixed chunks and diff each
chunk, which breaks as soon as an insertion shifts a chunk boundary, or
compare files as sets of lines, which loses order and repeats and is no
longer a diff.

Target users compare database dumps before and after a migration, CSV or
NDJSON exports, generated fixtures, large golden test files and
configuration snapshots.

## Core idea

Split the diff into a cheap global skeleton and expensive local refinements,
and let neither exceed its share of the memory budget.

### Strata

Every line gets a 64-bit hash `h` (xxh3). A line belongs to stratum `L` when
the low `L` bits of `h` are zero. Sampling depends only on line content, so
both files sample the same lines, and insertions or deletions elsewhere do
not change which lines are sampled. This is the same principle as
content-defined chunking.

Strata are nested: stratum `L+1` is a subset of stratum `L` and on average
half its size. When a sample does not fit the budget, it is thinned in place
by raising `L`, without rereading the file. To refine a large region, only
that region is reread at a lower stratum.

### Anchors and skeleton

An anchor is a sampled line that occurs exactly once in each file, as in
patience diff. Candidate anchors are confirmed by comparing the two lines
byte by byte; a hash match alone is never trusted. The longest increasing
subsequence over anchor pairs gives the skeleton of the match. The gaps
between consecutive anchors are independent subproblems.

Anchors are verified lazily, during the gap comparison. Each anchor opens
the gap that runs to the next one, so its line is the first line of that
gap. When the gap is compared and found equal, the anchor's bytes were
part of the comparison. When the gap differs, the anchor's two lines are
read on their own by the comparison task that owns the gap: one cold
read per file, since a differing gap is not streamed. An anchor whose
lines differ is demoted: the gap it closes and the gap it opens merge
into one `Differs` segment. A false anchor can
therefore only coarsen the map; no line is ever marked `Equal` without
a byte comparison. Confirming every candidate before the subsequence is
built costs one random read per candidate and file, which on a pair
larger than the page cache amounts to a third pass over the disk. On the
1 GiB generated pair (seed 7, Apple M1, warm cache) it took 1.6 s of a
2.3 s run, even on eight threads. Reading only the anchors of differing
gaps, but after the comparison had finished, took the 10 GiB pair from
13 s to between 23 and 27 s with a cold cache, because those reads ran
one after another on a single thread instead of inside the parallel
comparison tasks.

### Memory invariant

With `B` the budget, at every moment:

```
skeleton + index                              <= B / 2
sum(active refinement work) + hunk cache      <= B / 2
```

The skeleton keeps to its half by choosing the stratum adaptively. Refinements
take memory through a semaphore counted in bytes. A region whose estimated
working set does not fit is split at a lower stratum, or marked approximate.

The output is identical on any machine for the same `--mem` and input,
so nothing that sizes memory may follow the machine. A run may use one
thread per MiB of `--mem`, from 1 to `MAX_THREADS` = 8 (`budget::threads`
in `rift-core`). That count sizes the reserve below and rayon's global
pool. Every split of work and every memory share is logical and sized
from `--mem`: the scan cuts its pool into `MAX_THREADS` shares and
reserves buffers for as many workers as fit, the skeleton's comparison
lanes and the anchor table's parts number at most `MAX_THREADS`, and the
refine workers' allowance is capped at it. The cores (`budget::cores`)
cap how many scan threads, refine workers and pool threads start, and
`RAYON_NUM_THREADS` caps the pool too; `RIFT_CORES`
stands in for the cores, so tests run as a 4- or 1-core machine would.
One per MiB keeps the reserve's part
per thread under 1.2% of `--mem`. The cap of 8 keeps the allowance of
refine workers a machine does not start, 2 MiB each, at what eight cores
took before at the default budget.

`B` is `--mem` less a process reserve `R`: 48 KiB plus 12 KiB per thread
that `--mem` allows (`RESERVE` and `reserve` in `rift-cli`'s `main.rs`).
It pays for the heap that no
reservation covers: parsing the command line, standard output's buffers,
error and advice messages, thread records, and rayon's global pool, the
one part that grows with the thread count. A trace of every allocation
at small budgets in every mode, refusals and error exits included, found
at most 30 KiB outside the pool and 7.5 KiB per pool thread (macOS, 1 to
32 threads); `R` is 1.5 times that, rounded up. The CLI starts the pool
with no more threads than `R` pays for. `--mem` is at least 64K,
since parsing the command line takes about 28 KiB before any budget
exists. The advice `rerun with --mem N` adds `R` to what the halves
need and is at least twice the `--mem` refused, so a chain of reruns
reaches the need in about log2 steps; the last step can overshoot it by
up to about a factor of two. The advice for a full diff is never below
the least `--mem` a full diff runs under. That is about 10.3 MiB whatever
the files hold: the refine half must hold the comparison buffers of one
worker, about 5 MiB (`--mem 10475K`). It is not always enough: the
scheduler's row table adds 24 bytes per segment, and the segment map is
bounded only by the skeleton half, so a pair with many changed regions
is refused at `10475K` and needs up to about twice that (measured on
generated pairs; no tighter bound is proven). `--summary` and key mode do not
refine. Key mode keeps only the 48 KiB: it never starts rayon's global
pool and holds its own pool's heap in the refine half, until the pool's
threads have exited. `rift serve`
keeps its own 8 MiB for the protocol out of
`--max-total-mem` and takes no further reserve per session.

At a stratum low enough to sample every line, the samples and the anchor
table take about 45 bytes per line of A plus B: 24 bytes per `Sample`, about
16 bytes of anchor table, and overhead (45.0 to 45.9 measured). Only the
skeleton half caps this, so files of very short lines peak far above their
size: a 1 MiB pair of empty lines takes 94 MB at `--mem 256M`, against 3.9 MB
at `--mem 16M`, where the stratum rises. A test in `rift-gen` bounds small
pairs by 4 MiB plus 48 bytes per line. Numbers per profile follow with the
low-entropy measurements.

The budget covers the heap. Files are read through `pread` into fixed-size
buffers, never through `mmap`, so resident memory does not grow with file
pages. A counting global allocator tracks current and peak heap, and tests
assert the peak of the whole process against `--mem`. The key mode heap
tests also check, on every allocation, that the heap holds no more than
the budget has reserved, so an allocation no reservation pays for fails
however much of `--mem` is spare.

## Architecture

Two zones, each owning half the budget.

The upper zone is built in two passes over the disk and produces the map
for the first screen: scan, strata, sparse line index, anchor selection,
skeleton, streaming equality check of segments.

The lower zone works lazily. The terminal interface requests the visible
region; the unified diff writer walks segments in order through the same
scheduler. Refinement of a segment runs recursive patience diff, then Myers
with linear memory and a cost cutoff; pieces of 12 lines or fewer go to a
quadratic DP table instead.

The core (everything except the terminal interface and output) lives in
`rift-core` and knows nothing about the terminal or the file system. Data
comes through a source trait; tests run on in-memory data.

## Algorithms and data structures

| Stage | Algorithm | Data | Cost |
|---|---|---|---|
| Scan | line ends via SIMD `memchr`, xxh3 per line, parallel over chunks, line numbers by prefix sum | sample records `(hash, line, offset)`, 24 bytes each | O(n) in bytes |
| Position index | one checkpoint per block of `C` bytes: the first line start in the block; `C` is the least for which they fit half the index share, and scan chunks hold whole blocks, so the chunk size, read buffers and thread count do not change the index | sparse `(line, offset)` array | line access scans fewer than `C` bytes |
| Anchor selection | occurrence counts, uniqueness in both files, byte comparison against hash collisions | open-addressing hash table preallocated from the budget | O(n / 2^L) |
| Skeleton | longest increasing subsequence (patience sorting) | vector of segments with status Equal / Differs / Approx | O(m log m) in anchors |
| Equality check | streaming comparison of the segment's byte ranges | two fixed buffers | O(n) |
| Segment refinement | recursive patience, then linear-memory Myers (middle snake) with a cost cutoff; a piece of 12 lines or fewer (A plus B, after its common prefix and suffix) goes to a quadratic DP table | local arrays of line hashes | O((N+M)·D) time, O(N+M) memory |
| Oversized segment | resample inside the segment only, at the lowest stratum below the parent's whose samples fit, with unique-line and shingle anchors | same structures, within the refinement budget | recursion over strata |
| Laziness | scheduler in a fixed order: visible segments, then the 4 after and the 4 before them (nearest first), then segments a front end asked for by number, lowest first, then the rest in file order from a cursor; `Diff::write_unified` turns that last stage off | one row per segment, linked into an LRU list of finished hunks, with a flag for a requested segment, and one summary bit per 64 rows so the search for the next request skips empty stretches; both are charged to the Refine half with the row table | evicted hunks are recomputed deterministically, on request |

The first screen costs two linear passes over the disk and O(m log m) in the
number of anchors `m`. Refinement starts where the user looks; the rest
runs in the background.

## Guarantees

- The output is always a correct edit script: applied to A, it yields
  exactly B.
- Equal segments and anchors are confirmed byte by byte. A hash match is
  never treated as equality.
- Peak heap stays under `--mem`. CI checks it on macOS and Linux with
  `bench/ci-mem.sh`, which asserts the counting allocator's peak heap
  against `--mem` for `--summary`, the full diff, `rift git-diff`, the
  directory diff and key mode, on a 1 GiB pair at 256M and on 16 MiB pairs at 64K, 1M and 4M,
  where a budget refusal still has its peak checked. The script prints
  peak RSS but does not assert it.
- Approximate regions are marked explicitly in every output: terminal
  interface, unified diff and summary statistics. The unified diff,
  `--stats`, the terminal status line and `rift-mcp`'s hunk text also
  give the reason in plain words.
- Exit codes follow `diff`: 0 identical, 1 different, 2 error. For two
  directories, as `diff -r`: 2 when an entry could not be compared, with
  the rest of the output complete.

## Non-guarantees

- The diff is not minimal, as with patience diff in git.
- Whole-file row reordering (a dump with a different row order) is outside a
  line-based diff. Key mode (0.2) compares such files by record; the line
  diff still shows a moved block as a deletion and an insertion.
- Windows is out of scope. The only system call required is `pread`;
  sequential-read hints (`posix_fadvise` on Linux, `F_RDAHEAD` on macOS)
  and the hint for the byte range a refinement reads next
  (`POSIX_FADV_WILLNEED` on Linux, `F_RDADVISE` on macOS) are optional.

## Blind spots

- Regions without unique lines (identical lines, repeated CSV values). In
  0.1 these fell back to Myers with a cutoff and an Approx mark. Since 0.2,
  `anchors::select` adds shingle anchors, hashes of a window of `w`
  samples, in the gaps unique lines leave (see "Shingle anchors"). A
  segment too large to refine in one job is resampled inside itself at a
  lower stratum and cut at the anchors found there, recursively. A piece
  whose two sides share no line hash is replaced whole and is not
  Approx: different hashes prove different lines, so the longest common
  subsequence is empty and the replacement is minimal. The refiner sees
  this in the sort it already runs for unique lines. A piece too large
  for one job is checked in the read that samples it: the shorter side
  goes first, its hashes are kept and set two bits each in a filter of
  16 bits per hash, and a line of the other side whose bits are all set
  is kept as a candidate. After the read, every first-side hash is
  looked up among the sorted candidates; none found proves the sides
  disjoint. The hashes, the filter and room for candidates, 1 in 32 lines
  of the longer side, take about 10 bytes per line from the skeleton
  half of the job's own budget, and are released before the anchor
  search, so the search sees the budget it would without them. A shared
  hash, or more candidates than the room, keeps the piece on the anchor
  path. A piece becomes Approx, and its hunk
  keeps the reason, when Myers on a piece that fits passes its cost
  cutoff (`Cutoff`), when no anchor turns up among its samples and the
  sides share a hash (`NoAnchor`), or when the job's own budget runs
  out: for the hashes of the check, for the samples, for the edits,
  which turns the rest of the segment into one replacement, or for
  anything at all (`Budget`). A hunk with several keeps the last of
  these, the one a larger `--mem` can fix.
- Lines longer than the read buffer are hashed in streaming mode. The
  unified diff writes them whole, in pieces of 64 KiB; only the terminal
  view and the excerpts of `rift-mcp` and `rift serve` cut them for
  display.
- Hash collisions cause a false match only if the byte check is skipped;
  it never is.

## Hypotheses

The first two decide whether the design holds and are tested by a spike
before the main work.

| Hypothesis | Test | If it fails |
|---|---|---|
| H1. On realistic data (dumps, CSV) at least 99% of lines land in segments that fit the refinement budget | share of unique lines and the distribution of segment sizes on public datasets | bring shingle anchors forward |
| H2. Scanning is bound by the disk, not the CPU | scanner throughput against `cat file > /dev/null` on the same machine | profile, batch the hashing |
| H3. Lazy refinement of the visible hunk fits in 100 ms | key-to-frame latency in the terminal interface | show a coarse hunk first, then refine |

## MVP criteria (0.1)

The MVP is done when every item below is confirmed reproducibly by a
script in the repository. The numbers are targets; they were set before the
spike and may be revised against its results.

- **Memory.** Two synthetic 50 GB files with 0.1% of lines changed: peak
  heap stays at or below `--mem` (default 256 MiB), confirmed by the
  allocator counter and by peak RSS. The largest pair run so far is
  10 GiB; no 50 GB pair has been run.
- **Correctness.** At least 10 000 proptest cases in which the edit script
  applied to A yields exactly B, plus differential tests against
  `git diff --no-index --patience` on a corpus of small files.
- **Compatibility.** The unified diff output applies with `patch` without
  errors, Approx regions included. Exit codes follow `diff`: 0, 1, 2.
- **Interactivity.** The difference map appears after two passes over the
  disk. The visible hunk is ready within 100 ms of a jump when its segment
  fits the budget.
- **Performance.** `--summary` takes at most 2.2x the time of sequentially
  reading both files on the same machine. Equal segments are byte-verified,
  so the design reads both files twice: once to scan, once to compare the
  stretches between anchors. 2x is its floor, not a reachable target.
  Met: on a 10 GiB pair (Apple M1, seed 7) `--summary` takes 2.03x to
  2.13x the time of `cat a b` over three alternating rounds.
- **Honesty.** Approximate regions are marked in the terminal interface and
  in the final statistics.
- **Packaging.** One binary for macOS and Linux, installed with one command;
  a README with the design, the invariants and reproducible benchmarks.

## Crates

The core (scanner, strata, skeleton, Myers, budget) is written in this
repository; that is the engineering value of the project. Everything around
it uses established crates: `memchr`, `xxhash-rust`, `rayon`, `clap`,
`thiserror`, `anyhow`, `libc`; `ratatui` and `crossterm` for the terminal
interface; `proptest`, `imara-diff`, `divan` and `tempfile` for tests and
benchmarks.

`unsafe` is allowed only where a profile proves the gain or std has no safe
call, with a `// SAFETY:` comment. SECURITY.md lists every block.

## Module contracts

Shared types live in `rift-core` and are frozen before parallel work starts.
Every module below meets the others only through these types.

**`LineNo`, `ByteOffset`, `Bytes`** (`types`). Zero-based line number,
byte position and byte count, each a `u64` newtype so the compiler catches
a mix-up. `LineHash` is the 64-bit xxh3 of a full line, terminator included:
`a\n`, `a\r\n` and an unterminated `a` are three different lines, as in
GNU diff.

**`Source`** (`source`). Positional reads with a known length, modelled on
`pread`: `read_at(buf, ByteOffset)` may return short, zero means end. The
only way the core sees bytes. Implemented for `[u8]` in the core and for
`File` in `rift-cli`.

**`LineAccess`, `LineBuf`, `MemLines`** (`lines`). `read_lines(range, buf)`
fills a caller-owned `LineBuf` with the bytes of consecutive lines,
terminators included, reusing its two vectors, so a loop over lines
allocates nothing after the first call. `read_line_part(line, from, max,
buf)` returns `max` bytes of a line from byte `from`, so a line longer than
any buffer can be written or compared in pieces. `MemLines` indexes a byte
slice for tests. A trailing unterminated line counts as a line; an empty input has
none.

**`Budget`, `Half`, `Reservation`** (`budget`). The memory invariant as a
type. `Budget::new(total)` gives each half `total / 2`. `try_reserve(half,
bytes)` either returns a `Reservation` or `BudgetExceeded` with the bytes
still available, and the counter never reads above the capacity, not even
transiently. A reservation can `grow` and `shrink` and gives everything
back on drop. Allocation on the data path happens only after a reservation.

**`Sample`** (`sample`). `(hash, line, offset)`, 24 bytes, pinned by a
const assertion. A 128 MiB half holds 5.6 million.

**`Segment`, `SegmentStatus`** (`segment`). A pair of line ranges with the
same meaning in both files. Consecutive segments tile both files without
gaps or overlap; either range may be empty, never both. `Equal` means
confirmed byte by byte, `Differs` means an exact local diff is possible,
`Approx` means the local diff was cut short.

**`Edit`, `Hunk`** (`edit`). `Equal { a, b, len }`, `Delete { a, len }`,
`Insert { b, len }` in absolute line numbers. A hunk's edits are ordered
and contiguous: walking them visits every A line of the segment once
through `Equal` and `Delete`, every B line once through `Equal` and
`Insert`, both in increasing order. Replaying them against A yields B. An
`approx` hunk is still exact in that sense, only not minimal, and names
its `ApproxReason`.

**`DiffView`, `HunkState`, `Progress`** (`view`). What a front end sees:
line counts, the segment list, `hunk(i)` returning `Ready`, `Pending` or
`Approx` without blocking, a `done / total` progress, `approx_refined`
with the segments among those done whose hunk came out approximate, and
`set_visible` with the A lines on screen so the scheduler can
prioritize.

**`Error`** (`error`). One enum for the crate: I/O, budget exceeded, line
too long for its buffer, line out of range, invalid edit script, `Keyed`
when key mode cannot compare the files (it wraps a `KeyError`), and
`Cancelled` when a scan was stopped through its `Watch`.

**Counting allocator** (`alloc`, feature `counting-alloc`). A wrapper over
the system allocator with current and peak counters. `rift-cli` installs it
as the global allocator; tests and `--summary` read the peak.

### Sizing notes from the spike

- The starting stratum `L` is chosen from file size with a pessimistic
  bytes-per-line guess, and the scanner relies on in-place thinning when the
  guess is wrong. At 82 bytes per line a 10 GiB pair already needs `L = 6`
  for samples alone and `L = 7` once the anchor table and index share the
  half.
- Thread count is sized by per-line hashing cost, about 70 ns per short
  line on one thread, not by disk bandwidth.

## Spike results

Measured on 2026-11-03. Hardware: Apple M1 (4 performance + 4 efficiency
cores), 16 GiB RAM, internal SSD, macOS 27.0.1, rustc 1.97.1, release
profile from the workspace, no `target-cpu=native`. The spike code is
`crates/rift-core/examples/spike.rs`; data sets and derived files live
outside the repository.

### Data sets

| Pair | Source | Lines | Bytes | B derived by |
|---|---|---|---|---|
| pagila | Pagila `pagila-data.sql` + `pagila-insert-data.sql` (pg_dump) | 245 628 | 32.6 MB | `spike mutate` seed 1, ratio 0.001 |
| tlc | NYC TLC yellow taxi 2015-01, parquet converted to CSV with pyarrow | 12 741 036 | 1.32 GB | same |
| gh | GH Archive 2024-01-15 hours 10 to 13, NDJSON | 1 054 597 | 3.74 GB | same |
| gen-csv | `rift-gen --seed 1 --size 1G --profile csv` | 13 101 706 | 1.07 GB | generator manifest |
| gen-sql | `rift-gen --seed 2 --size 1G --profile sql` | 13 287 347 | 1.07 GB | generator manifest |

`spike mutate` applies insert, delete and modify in rotation at a given
per-line probability, so the real pairs have 0.1% changed lines.

### H1: anchor coverage

Command: `spike anchors a b`. Stratum `L` keeps hashes whose low `L` bits
are zero. A gap is the region between consecutive anchors after the longest
increasing subsequence; its refinement is assumed to need 32 bytes per line
of A plus B.

Share of lines unique within one file, and unique in both:

| Pair | unique in A | unique in both |
|---|---|---|
| pagila | 0.9954 | 0.9948 |
| tlc | 1.0000 | 0.9993 |
| gh | 1.0000 | 0.9994 |
| gen-csv | 0.9936 | 0.9865 |
| gen-sql | 0.9931 | 0.9859 |

Anchors and gap sizes at the stratum a 256 MiB budget would force on a
10 GiB pair (`L = 6`, see below), and at a far coarser one:

| Pair | L | sample size (both files) | anchors in LIS | gap lines p50 / p99 / max | largest gap bytes |
|---|---|---|---|---|---|
| pagila | 6 | 0.2 MiB | 3 801 | 86 / 577 / 964 | 0.2 MiB |
| tlc | 6 | 9.1 MiB | 198 584 | 86 / 591 / 1 536 | 0.1 MiB |
| gh | 6 | 0.8 MiB | 16 498 | 88 / 578 / 1 206 | 2.6 MiB |
| gen-csv | 6 | 9.3 MiB | 201 085 | 88 / 612 / 1 703 | 2.0 MiB |
| gen-sql | 6 | 9.8 MiB | 204 968 | 88 / 608 / 1 720 | 1.9 MiB |
| tlc | 14 | 0.04 MiB | 761 | 26 817 / 145 313 / 246 841 | 12.4 MiB |
| gh | 14 | 0.00 MiB | 68 | 20 482 / 130 102 / 136 317 | 238.9 MiB |

On every pair and every `L` from 0 to 14, 100% of lines fall in gaps whose
refinement fits 16 MiB, let alone the 128 MiB half budget. The largest gap
at `L = 14` is 246 841 lines, about 7.5 MiB of refinement memory. The
generated pairs have 1 000-line gaps already at `L = 0`: those are the
duplicated and low-uniqueness runs the generator plants on purpose.

Budget check for the milestone target. The 10 GiB generated SQL pair has
131.6 million lines per file. With 24-byte samples, `L = 6` gives
4.1 million samples for both files, 99 MiB, under the 128 MiB skeleton half
with room for the line index. `L = 7` gives 49 MiB.

H1 holds on these data sets. The caveat: every set has a unique id per row,
so this says nothing about dumps without one. The blind spot stays as
described above; shingle anchors, added in 0.2, address it.

### H2: scan throughput

Command: `spike scan file`. Each line is found with `memchr` and hashed with
xxh3-64. The parallel variant splits the file into 8 MiB chunks aligned to
line ends. Baseline is `cat file > /dev/null` timed with `/usr/bin/time -p`.

`purge` needs root, so the cold-cache run used eviction instead: the 10 GiB
file was read after reading the other 10 GiB file of the pair twice, on a
machine with 16 GiB of RAM. The two `cat` runs agree, which is consistent
with both being cold.

Cold page cache, 10 GiB generated SQL, 131.6 million lines of 82 bytes:

| Run | Time | Throughput |
|---|---|---|
| cat | 3.30 s, 3.54 s | 3.25, 3.03 GB/s |
| scan, 1 thread | 9.24 s | 1.16 GB/s |
| scan, 2 threads | 5.67 s | 1.89 GB/s |
| scan, 4 threads | 3.24 s | 3.32 GB/s |
| scan, 8 threads | 3.13 s | 3.43 GB/s |

Warm page cache:

| File | cat | 1 thread | 8 threads |
|---|---|---|---|
| tlc, 104 bytes per line, 1.32 GB | 6.31 GB/s | 2.64 GB/s | 6.91, 8.23 GB/s |
| gh, 3.5 KB per line, 3.74 GB | 5.59 GB/s | 5.17 GB/s | 7.64, 6.90 GB/s |

H2 holds for the parallel scanner: with four or more threads it reads at
disk speed. A single thread is CPU-bound on short lines at about 70 ns per
line, 14 million lines per second, so the scanner must be parallel, as
planned.

## 0.2

0.2 added four features to the MVP: shingle anchors, key mode, moved blocks
and an MCP server. The contracts they share went in first, so each feature
stays inside its own module and none of them edits a shared file. A
performance pass over the skeleton followed shingle anchors. The
persistent index was left out of 0.2: it writes files next to user data
and needs its own design for safety and invalidation.

### Contracts

**`CandidateSource`, `UniqueLines`** (`anchors`). A source gets the
samples of both files and the budget, and returns `Anchors`: pairs of
sample indices, strictly increasing in A, with no B index used twice, and a
skeleton-half reservation that covers them. Candidates are hash matches;
the skeleton confirms the ones it keeps. `anchors::select` alone decides
which sources run, and both the skeleton and the resampler call it. It
runs `UniqueLines`, then adds shingle anchors in the gaps they leave.

**`OffChain`** (`skeleton`). The candidates the chain search leaves out,
as `[line in A, line in B]` pairs in A order, from `Skeleton::off_chain`,
`Skeleton::into_parts` and `Diff::off_chain`. Nothing has read their
bytes, so a reader compares the two lines before it relies on a pair. The
list costs 16 bytes per pair from the skeleton half and grows as pairs
arrive. It stops at 1/8 of what that half has free when the search starts,
which leaves room for the segment list and the comparison buffers, and
counts the pairs it could not keep in `dropped`.

**`KeySpec`, `CsvColumn`, `KeyedChange`, `ChangeKind`, `KeyError`**
(`keyed`). A key is a CSV column by position or header name, an NDJSON
field path, or a column of a `pg_dump` COPY block by name. `--key` parses
`csv:N` (counted from 1), `csv:NAME`, `json:a.b` and `copy:NAME`. A
`KeyedChange` holds the key's bytes as the file has them, `Added`,
`Removed` or `Changed`, the record's first line in A and in B, and for a
`COPY` row its table's name; a side is absent only when the kind says
so. `KeyError` reaches callers as `Error::Keyed`, and its first variant
is duplicate keys, each with its table. `rift --key` prints the changes
described under "Key mode".

**`MovedBlock`** (`moves`). Two line ranges of the same length, one in A
and one in B, holding the same bytes. `DiffView::moved_blocks` returns
them ordered by A, and its default returns none. A moved block annotates
the diff and never changes the edit script. It is an exact copy that may
be partly aligned: the diff can align some of its lines with another copy
of them, and those print as context rather than as a deletion and an
insertion. No line is in two blocks.

**`rift-mcp`**. A crate with an MCP server on standard input and output,
built on `rmcp`. It answers `initialize` and serves the tools described
under "MCP server". The workspace manifest lists what the server needs:
`rmcp`, `tokio`, `serde`, `serde_json` and `schemars`. `rift-core` gains
no dependency.

**Generator profiles** (`rift-gen`). `nokey` draws every row from a pool
of 1024 rows without an id, so in a file of a few MiB no line occurs only
once. `shuffled` gives every row a unique id in the first column (the `id`
field for NDJSON) and moves blocks of 1 to 50 rows in B, each across at
least four times its length; inserts, deletes and modifies act on keys,
and a modify keeps its key. `--rows csv|sql|ndjson` picks the row format.
The manifest lists every change and every block move with its line in A
and in B.

### Shingle anchors

A dump without an id column gives the skeleton few unique lines, so it
ends up with few anchors and large `Approx` regions. A shingle is the hash
of a window of `w` consecutive samples, combined from line hashes instead
of hashing the bytes again; at stratum 0 every line is a sample, so a
window is `w` consecutive lines. The strata rule picks the samples, and
every window of them is hashed, none is dropped. A shingle that occurs once
in each file becomes a candidate pointing at the first line of its window. They come from a second `CandidateSource` and
are paid from the skeleton half; when they do not fit, the skeleton falls back to unique
lines alone and does not fail. A shingle anchor is confirmed like any
other, by comparing its first line byte by byte; the rest of its window
lies in the gaps after it, which are compared or refined.

A window is `w = 3` consecutive samples, not lines, so it needs nothing
the scan does not already keep. Its hash also covers the line count and
byte length between its samples, which gives a window enough entropy at a
high stratum, where few distinct rows are sampled. On a 1 GiB `nokey` CSV
pair at stratum 6, windows of 2, 3, 4, 6, 8 and 16 samples gave 90k, 254k,
215k, 156k, 114k and 34k anchors: longer windows break on more edits, and
16 left an `Approx` region. Shingles run only in gaps of at least 32
samples between unique-line candidates. Such gaps hold none of the samples
of tlc and gh, 0.08% of pagila, 0.34% of the 1 GiB `sql` pair, and all of
them on `nokey`. Run everywhere, shingles made pagila, tlc and the `sql`
pair 19 to 33% slower and found no extra anchor there. With the gap rule
those pairs stay within run-to-run noise of main, and on `nokey` the share
of lines in `Approx` regions drops from 100% to 0 on the 64 MiB CSV, SQL
and NDJSON pairs and the 1 GiB CSV pair, which takes 3.6 s instead of
12.9 s (medians of 5, machine under load). Peak heap is unchanged on every
pair measured.

### Key mode

`rift --key SPEC a b` compares records by key, in any row order, and
prints the added, removed and changed keys with their line numbers. Each
pass owns a range of key hashes and reads A and B side by side, a window
of each at the same relative position, skipping records outside its
range. A record waits in memory, bytes included, until its key turns up
in the other file; the two records are then compared byte by byte and
only a 31-bit fingerprint of the key hash stays, in a 4-byte table slot,
to catch a third occurrence. At 80% load that is 5 bytes per key, and
files in roughly the same order keep few records waiting. The tables
come from the skeleton half; the windows, their record lists and the
waiting records from the refine half. Each pass rereads both files and
writes nothing to disk.

The work is spread over threads twice. Each window is cut into chunks
at line breaks and every chunk is split into records on its own thread,
assuming a record starts at its first byte and the parser is in the
state the window started in. A chunk counts only if the one before it
ended where it starts, in that state; a quoted line break at a cut, or
a `COPY` header or terminator inside the window, makes the rest parse
again from there. The pass's range is then split between shards by
bits of the key hash the table does not use, and each shard takes its
records with a table and waiting records of its own. There is one shard
per MiB of the refine half, from 1 to 8 (`plan`), whatever the machine:
every shard scans all records of a round for its own, so more shards
cost more than they split. The shards run on a rayon pool of their own,
one thread per shard and at most rayon's pool size (`workers`); rayon's
global pool is never started. The pool's heap is held in the refine
half at 16 KiB per shard, not per thread, so the rest of the half does
not depend on the pool. A thread has no other working set: windows,
chunk lists, tables and waiting records belong to a file, a chunk or a
shard. One shard runs on the caller's thread and holds no pool.

Lists that grow side by side never race for the refine half. Before
each round, single-threaded, what the half has free is split into equal
credits: one per chunk list of the two windows before they are parsed,
one per shard before the shards take their records. A list grows only
within its credit (`grow` in `read.rs`). A window that must grow for a
long record grows before the round, A then B. Each file pays for a
`COPY` table name the first time it gives it, from the first chunk's
credit, and a later chunk sees only the names its file gave in earlier
rounds, so a chunk stops at the same header whatever the other reader,
or its own first chunk, has named meanwhile. Whether a list runs out
then depends on its own records only. A name is kept once, with its
reference counts in the price; a change shares it rather than copying
it, so naming a change's table takes no memory.

Each pass prints its changes sorted by line, so the output holds the
same set of lines at any budget, in an order that depends on how the
passes split the keys, and so on the input and `--mem` alone: the same
files under the same `--mem` print the same bytes on every run, on any
machine and any number of threads. Up to 0.3.2 the shard count followed
the thread count and the shards grew from the shared half at the same
time, so the order could differ between machines and between runs.

With `csv:` and `json:` keys, the first pass takes the whole hash range
only if the tables hold as many keys as the larger file has lines, the
count extrapolated from its first window that also sizes the tables. A
key takes one slot whichever file holds it, so that is what files
sharing their keys put in the tables. Otherwise the pass takes the share
the tables should hold at 90% by the end, as after an overflow, so it
does not read part of both files only to start over. A count that runs
high, from a first window of shorter lines than the rest, leaves the
tables under-filled; the next pass then widens to 90% at once, without
the twofold cap, so the misjudgment costs about one pass, or more if the
wider pass's waiting records fill the refine half and it starts over. Files with keys of their
own can still overflow. A `pg_dump` has lines outside the keyed table,
so with `copy:` the first pass keeps the whole range. Up to 0.4.0 every
first pass took the whole range: on the 1 GiB shuffled CSV pair
(`rift-gen --seed 7 --profile shuffled --rows csv --size 1G`,
`rift --key csv:id --mem 64M`) it read 46% of both files before its
waiting records filled the refine half, four reads of both files for
three passes, now three.

A fingerprint cannot tell which keys lie above a new top of the range,
so when a shard's table or waiting records fill up the pass starts over
on a narrower range. The tables fill as the files are read, so when
they overflow the new range keeps the share that leaves them 90% full
at the end: `0.9 × progress / fill` of the old one. Waiting records do
not pile up that way, so when they overflow the refine half the new
range keeps the smaller of that share and one half: it is at least
halved and can shrink further. That overflow also sets a ceiling of 90%
of the range that overflowed. A window that cannot keep its first
record or pay for a table name is short of what the shards hold: the
shards free their lists and the pass starts over on a range at least
halved, like a refine overflow. A shard that overflows on a record
larger than half its credit cannot be helped by a narrower range; from
then on the shards take their turns, in order, each from the whole
refine half, which is as deterministic and only slower. A pass that
ends with its tables under
90% full widens the next one toward 90%, at most twofold (except after
a first pass sized from the line count, above) and never above the
ceiling. On the 10 GiB `shuffled` CSV pair (seed 7,
`--mem 256M`, Apple M1, files larger than the page cache) this takes
6 passes and about 41 s, against 13 passes and 157 to 231 s before;
each pass now runs at the speed of the disk, about 3.2 GB/s.

A key found twice while its first record waits is a duplicate. A key
whose fingerprint matches a matched key is only a suspect, since the
matched key's bytes are gone; the next pass, or one more read when
there is none, counts the suspects in their file, so a duplicate can
surface after the changes of its pass were printed. A pass that piles
up too many suspects stops and counts them at once. The error lists the
first few duplicates, each with its `COPY` table, which `rift --key`
also prints before every `COPY` key. Storing A's records whole, as a
plain partition by key hash would, costs about 28 times more memory per
record on `shuffled` CSV (138 bytes against 5 for an 81-byte row) and as
many more passes. A record counts as unchanged only after its bytes compare
equal. `shuffled` is the test bed: its manifest names every
change, and a pair that is only reordered reports none.

A run takes at most 64 passes (`MAX_PASSES`). Each time a pass ends or
starts over, `passes_left` bounds the passes still to come from below.
A pass that ends holds every key of its range, so it covers at most the
tables' capacity, and each reader counts the records it has read whose
key hash lies above the pass's range (`Reader::above`). Each file holds
a key once, so the keys still to come number at least the larger of the
two counts, plus, after an overflow, the keys of the range the tables
met; a pass that ends has read both files whole. After a refine
overflow no pass is wider than the ceiling, so the rest of the hash
range takes at least its width over the ceiling. Both counts come from
records read, never from an estimate, so the bound holds for any keys
and any layout of the files, and is the same on any machine. When the
passes done plus the bound exceed the limit, key mode refuses the
budget and asks for a half twice as many times larger as the bound
exceeds the limit, and `doubled` for at least twice the half, so
following the advice steps up geometrically. The counting adds one
comparison per record, in place of the range check it extends.

When a range of width 1 still overflows, or a window cannot grow for a
record, key mode refuses the budget. Where the passes end moves with
`--mem`, so no refusal can say what a rerun needs; it asks for a half
at least twice the size, or the size `sized_for_record` finds for a
long record when that is more (`doubled`). Following the advice takes
a few reruns and overshoots at most about twofold. The refusal is built
after the run has dropped its reservations, so its text is the same on
every run.

`--show-records` prints the records of each change. `compare_with_ranges`
keeps the file offset and length of each record in A and in B, 24 bytes
more per waiting or changed record (72 instead of 48), from the refine
half, and hands out a `RangedChange` with both ranges. Plain `compare`
keeps its 48 bytes and its `KeyedChange`, and runs the same passes as
before. A key matched with equal bytes still leaves only its
fingerprint, so the extra cost follows the waiting and changed records,
not the key count. `RecordReader` reads each record back with `pread`
through one 64 KiB buffer, reserved from the refine half before the
first pass. A record longer than the buffer streams through it in
pieces: cutting it short would lose bytes, and streaming costs no more
memory.

`--show-fields` names the fields that differ under each changed key.
`compare_fields` runs the passes of `compare_with_ranges` and, as each
change is handed out, reads its two records back with `pread` into one
buffer from the refine half. Room for 4 KiB of records and 64 fields is
reserved before the first pass, since at emit the pass holds most of the
half; past that the buffer grows to the largest pair and is kept to the
end of the run. A pair that does not fit is a budget
error built like any other refusal, never a skipped change. The records
met in memory during the pass, but the pass hands out its changes sorted
by line once it ends, so a field diff found then would have to be kept
per change; reading back keeps one pair at a time. Fields are CSV cells
named by the file's header row, NDJSON top-level members, or `COPY`
cells named by their table's column list. In this mode only, the table
of names (`Tables`) keeps each file's header row and each table's
column list, paid from the same refine-half credit as a table name.
Fields match by name and compare byte by byte: CSV cells without their
quotes, with an unquoted empty cell apart from `""`, NDJSON values and
`COPY` cells as they are. `--fields` drops a changed key whose named
fields are equal when it is handed out, so the key holds its kept
record until its pass ends, as any changed key does. `compare` and
`compare_with_ranges` run as before.

### Moved blocks

A block that moved shows up as a deletion and an insertion. Its lines
still match between the files, and the chain search leaves those matches
out because they cross the chain: they are the `OffChain` pairs.
`moves::Moves::find` takes each pair as a seed and compares its two lines
byte by byte, since a pair is only a hash match. It then extends the run
in both directions, 16 lines per side and read, while the lines are equal
and neither lies in an `Equal` segment. Runs of at least 3 lines are kept.
A seed inside a block already found adds nothing, so consecutive pairs
form one run, and a seed costs two reads. On the generated profiles, with
and without moves, and on the real data sets, no block came out false at
any length, so the minimum of 3 only drops moves of one or two lines,
which read well as a plain deletion and insertion. Seeds are the
`OffChain` pairs: the unique-line and shingle candidates from
`anchors::select` that cross the chain, kept up to 1/8 of the skeleton
half that is free when the chain search starts. Every seed is a sampled
line, so at stratum `L` a block of `n` lines has no seed, and goes
unreported, with chance at least `(1 - 2^-L)^n`. On `gen1g`
(stratum 4) that leaves 424 of the 1 062 moves of 3 lines or more found.

Memory comes from the refine half. The block list takes 32 bytes per
block, for at most one block per seed and at most 1/8 of the half's
capacity (`Moves::list_bytes`). The diff reserves that much before the
workers and holds it for its whole life, with the search on or off, so
neither the search nor the blocks it finds change what the scheduler
gets. While the search runs, it also takes two readers with 4 KiB
buffers and two comparison buffers of 128 KiB. The diff looks for moves
only when its refine half holds the list besides the larger of what it
holds while the search runs (the front end's share, one worker's
buffers, the search's readers and buffers) and after it (the least the
diff needs) (`diff::moves_fit`); otherwise the search keeps nothing and
the summary says moves were not searched. Since the list is reserved for
its worst case, one block per seed, a diff within a few tens of KiB of
that point skips moves that 0.3.2, which reserved only the blocks it
found, listed. `--summary` asks the same question before its own search
where a full diff would run, so both modes agree on it; below the full
diff's smallest `--mem` it searches whenever the search itself fits. When the list fills up, the search stops and keeps
the blocks found so far, and the summary says later moves are not
listed. `--no-moves` (`diff::Config { moves: false }`) skips the search
and allocates nothing for it; `--summary` and `--stats` say so, and the
terminal status line shows `moves off`. `--summary` and `--stats` print the block count, the first ten
blocks as `a` and `b` ranges, and how many candidates the skeleton
dropped, when it dropped any. The terminal view marks both sides of a
moved block with `m` and a colour of their own, and `m` jumps from the
first moved row on screen to the other end of its block. The unified diff
stays byte-identical.

### MCP server

`rift-mcp` lets an MCP client explore the diff of two large files through
small answers instead of megabytes of text: `summary`, `hunks_at` and
`next_difference`. Each pair of files has one `Diff` that stays alive
between calls, so the skeleton is built once. At most four diffs are
alive and their `--mem` budgets sum to at most 512 MiB, which bounds the
server's accounted heap. A new pair evicts idle diffs first, then the
least recently used one that no call holds. When every diff is in use
it waits up to five seconds for one to free, at most four calls at a
time, then fails with "busy" and a time to retry after. `rift serve`
waits the same way only for a client that declares
`capabilities.retry_after` in `initialize`, and answers other clients
busy at once with that time (#64). A diff idle for five minutes is
dropped. The server
opens regular files only, read-only, and refuses symbolic links in the
last path component. Every answer has a size bound: 20 ranges in a
summary, and at most 500 lines, 64 KiB and 256 bytes per line of diff
text. It reads a segment's script through `DiffView` and renders it
itself; the ranges it reports come from segments, so they can be a few
lines wider than the change.

Two more tools, `keyed_summary` and `keyed_changes`, run key mode. They
keep nothing between calls: a keyed run holds tables sized from its
budget, so each call, each page included, runs the whole comparison.
The run takes a lease from the same set of sessions: its `mem` counts
in the 512 MiB total and it takes one of the four slots until it
returns. The core's own budget of that size pays for the run, and 128
KiB of its refine half is held for the answer, which stops at 64 KiB of
JSON. A page is addressed by an opaque cursor that carries the position
and a fingerprint of the key, `mem`, `fields` and both files, so a
cursor of another call is refused and a page never comes from a
different comparison. The fingerprint only guards paging; the
comparison confirms every match byte by byte.

### Performance

The performance pass profiles the full diff and `--summary` on a 10 GiB
pair and targets the second pass over differing regions. It starts after
shingle anchors, since both change the skeleton's comparison path.

What the pass changed, measured on an Apple M1 with warm cache unless
stated. The serial part of the skeleton shrank: the chain search reads
its tails from a dense array and skips the search when a candidate
extends the longest chain, the unique-line table is filled by every
thread, each owning a range of its slots, and shingles find their gaps
without copying or sorting the candidates. The scheduler wakes one
worker per new job instead of every thread, and the unified writer
reuses the bytes its last read left in the buffer and moves the visible
window a quarter of its length at a time. Together, on the 1 GiB `sql`
pair, `--summary` at `--mem 1G` went from 0.81 to 0.57 s and the full
diff from 0.99 to 0.67 s at `--mem 1G` and from 0.58 to 0.45 s at the
default 256 MiB (medians of 6); pagila takes 34.5 ms for `--summary` and 37.6 ms for
the full diff, against 45.9 and 52.4 ms before (means of 50 runs). A
larger budget still costs more than a smaller one, since it picks a
lower stratum and every stage handles more samples, for a finer map.
On the 10 GiB pair, which is larger than the page cache, both modes are
bound by the disk: `--summary` takes 2.2 times `cat` and the full diff
spends 93% of its samples in `pread`, mostly the reads of differing
regions.

## Clients (0.3)

`rift-mcp` ships in 0.2. The protocol, `rift serve`, `rift-session` and the
VS Code extension ship in 0.3.

One protocol serves every client that is not the terminal interface:
`rift serve`, JSON-RPC 2.0 over standard input and output with LSP's
`Content-Length` framing, specified in `docs/protocol.md` with a JSON
schema per message under `docs/protocol/`. It is a subcommand of the
`rift` binary, so a client ships or finds one executable. Two clients
use it or are planned on it:

- **The VS Code extension** (`editors/vscode/`) never opens the big
  files in an editor. It lists the differing segments and moved blocks
  in a tree, asks for one segment's lines on both sides with context,
  and opens VS Code's own diff editor on those two excerpts, titled
  with their line ranges in the original files.
- **`rift-mcp`** answers MCP clients with the same sessions. It keeps
  its MCP transport and renders its own unified text, and moves onto
  the protocol once that covers what its tools return.

The session logic lives once, in `rift-session`: one diff per pair of
files, opened read-only after the path checks of the MCP server, cached
while the files are unchanged, dropped when idle or for room, and
bounded in count and in the sum of budgets. It is synchronous. The core
has nothing to await: scanning is two passes of `pread`, refinement runs
on the scheduler's threads, and an excerpt is a bounded number of reads.
`rift serve` reads requests on one thread and answers each on its own;
`rift-mcp`, whose MCP library runs on tokio, calls in from
`spawn_blocking`.

A session that `rift serve` opens scans on a thread of its own, so
`open` answers at once. The core's scan takes a `Watch`: it counts the
bytes both passes have covered, which the server reports as progress,
and is checked before every read, so closing the session stops the scan
within one chunk per scan thread and frees its memory then. One thread
looks at every session each 50 ms and sends what changed, which caps
notifications at 20 a second per session. The server keeps 8 MiB of
`--max-total-mem` for its own buffers and gives the rest to sessions:
request bodies are capped at 64 KiB, and every message is written
through one fixed buffer after a pass that counts its length.

Every response has a bound that does not depend on the files: pages of
at most 1000 segments or blocks, which borrow from the map, and
excerpts of at most `max_lines` lines per side and `max_line_bytes`
bytes per line. An excerpt's lines and text are built inside a response
pool taken from the session's Refine half when it opens, 1/16 of the
half and at most 8 MiB, so the budget covers responses as it covers the
diff, and a larger `--mem` allows larger excerpts.

Line text crosses the protocol as UTF-8 with invalid sequences
replaced and the line flagged `lossy`, with its terminator named apart.
Every client shows text, none applies a patch from an excerpt, and an
excerpt cut at `max_line_bytes` is not exact anyway; the byte-exact
edit script stays in `rift`'s own output.

Errors are typed from the core to the client. Each has a JSON-RPC code
in Rift's range and structured data; a budget refusal carries the
`--mem` to reopen with, computed by `BudgetExceeded::mem_advice`, the
same function behind the CLI's `rerun with --mem`.

## Directory diff (0.4)

`rift A B` on two directories compares the trees in the CLI only; the
walk lives in `rift-cli` (`src/dir/`), and `rift-core` sees each file
pair through `Source` as before. The terminal view, `rift serve` and the
VS Code tree are later.

Output follows `diff -r`: `Only in DIR: NAME`, `diff -r A/x B/x` before
a changed file's unified diff, `Binary files A/x and B/x differ` when
the first 8 KiB of either file hold a NUL (directory mode only, #72),
`Symbolic links A/x and B/x differ`, and GNU's line for a type change.
`Renamed: A/x -> B/y` and a first line `Renames approximate: ...` are
Rift's own. `--summary` prints a status per relative path and counts.

The walk goes depth first through both trees in step and sorts each
directory's names as bytes, so the order depends on the trees alone.
Each directory is listed twice: once to count entries and name bytes,
once to fill two vectors of exactly that size (8 bytes per entry plus
its name), so a listing never reallocates. Both trees' listings of a
level are reserved together. Symbolic links are not followed; special
files are never opened. One directory handle is open at a time.

A directory that changes between the two listings cannot overrun them:
the fill stops at the counted entries and name bytes, so a directory
that gained an entry or a longer name is an error for that directory,
reported on standard error with exit status 2, and the walk does not
descend there. One that lost entries lists what is left. A directory
that grows between the walks needs more than the first walk held; the
later walk then takes it from the share like any listing, and a refusal
ends the run with a `--mem` to rerun with.

Renames are exact content only, in three walks: the first counts
one-sided regular files per bucket of sizes (64 Ki buckets, two 2-bit
counters each); the second keeps the one-sided files whose bucket has
files in both trees, hashed with xxh3 unless the bucket holds one file
per tree; the tables are sorted by size, hash and path, and files are
paired only after a byte compare. A file of A takes the first file of B
in path order with equal bytes; a file that fails 8 compares stops
looking. Paths sort by component, as the walk visits them. When a walk
finds no shared bucket, the second walk is skipped.

### Memory

The listings on the current path, the two path buffers (4 KiB of
relative path each), the 32 KiB output buffer, two 32 KiB compare
buffers, the 64 KiB size counters and the two rename tables all come
from the Skeleton half, and together take at most half of it, `B/4`
(`take` in `dir/mod.rs`). A file diff runs below them with at least the
other half of the Skeleton half and the whole Refine half, so the floor
of a full diff does not move. A refusal reports its figures doubled, as
if the share were the whole half, so `mem_advice` names a `--mem` whose
share holds what was asked; the share's fixed part does not grow with
`--mem`, so one rerun at that limit gets past the listing that failed.

The first walk records the peak the Skeleton half reached. The rename
tables get what is left of `B/4` after that peak, half each, so the later
walks, which list the same directories, always fit. A table grows by
doubling into a new allocation, and both are counted until the copy is
done. When a table is full, the run says so on its first line and the
remaining one-sided files are listed as only in one tree.

What `--mem` bounds is one directory, not the tree: the walk holds the
listings of the directories on its path and frees each on the way back.
Measured on an Apple M1 with flat directories of empty files named
`f0000000` to `f0199999` on both sides, the peak heap of
`rift --summary --mem 256M` grew by 16 bytes per entry per side, the
8-byte entry plus the 8-byte name. At `256M` the share is 64 MiB less
about 172 KiB of fixed buffers, so a directory both trees hold fits
about 2.09 million entries with 8-byte names (inferred from the measured
cost; not run at that size).

A file diff inside a tree can differ from `rift A/x B/x` at the same
`--mem`, since its skeleton gets less room. The walk's holdings at each
file depend only on the trees and `--mem`, so the same trees and
`--mem` give the same bytes on any machine and thread count;
`tests/dir.rs` checks two creation orders and three thread settings.


## Saved results (experimental)

`rift A B --save FILE` writes the result of a run to a `.riftdiff` file,
specified in `docs/riftdiff.md`, and `rift open FILE` shows it in the
terminal view without diffing again. The module is `rift-core`'s
`saved`: a `Writer` writes through a `Sink`, positional writes plus
reads of what was written, and `SavedFile` reads through `Source`, so
the core still knows no file system.

A result holds structure, not text: the segment map with the byte
length of every segment, the script of every refined segment as kinds
and line counts, the moved blocks, both sparse line indexes, and an
xxh3-64 hash of every 1 MiB chunk of both files. The line index takes
the place of per-edit byte offsets: any line is one binary search and a
read of less than one index block away, as in a live diff. The header,
the section table, every section and every segment block carry an
xxh3-64. An unknown major is refused; an unknown section is skipped
unless marked critical.

Writing does not change the diff. The scan hashes the chunks as it
reads: the worker whose scan chunk holds a hash chunk's start hashes all
of it, reading past its own end when the hash chunk crosses it, and
writes the hash at its slot of the table in the result file. Scan chunks
follow the index interval, which follows `--mem`, so they rarely start
on a MiB; the extra read, at most 1 MiB per 4 MiB scan chunk, is the
price of a table that does not depend on `--mem` or the thread count.
The segments and scripts come from the walk of `Diff::write_unified`, in
order, as it reaches each one. Before the footer the CLI compares both
files' identity with the one taken at open and saves nothing if either
changed; it writes `FILE.tmp`, syncs it and renames it.

Memory of a save, all in the Skeleton half and none of it before the
first segment is written, so the diff gets the same budget, and prints
the same bytes, with or without `--save`: one 64 KiB block buffer, the
section table, and the block index, 32 bytes per block of about 64 KiB
of result, grown as blocks close. The samples have been released by
then. A half too full for them refuses the save with a `--mem` to rerun
with, and the diff printed before the refusal is still the same. The chunk tables take no heap. The line indexes and the moved
blocks are written from what the diff holds.

Memory of an open. Skeleton half: the segment map with each segment's
byte starts, 56 bytes per segment as in the live diff, the block index
and both line indexes, which a result written under the same `--mem`
fits, since the live diff held the same map and indexes there. Refine half: the meta section, both
chunk tables (8 bytes per MiB), two 1 MiB chunk buffers, two 16 KiB line
readers, the moved blocks, one buffer for the longest block and a cache
of decoded blocks, at least the largest decoded block and up to four
times that or 4 MiB, within half of what the half has free. Opening
reads every block once to check it and build the map.

Validation. At open the CLI compares each file's size, modification
time, device and inode with the result: a size that differs refuses it
as stale; anything else opens it as unverified. Every read of text,
fresh or unverified, loads the whole chunk it falls in, hashes it and
serves the text from the same buffer, so a writer cannot change the file
between the check and the read; one mismatch fails every later read of
that file. A same-size edit in a region nobody reads is not seen: the
list of differences is only as fresh as the identity check says.

Not yet: opening a `--summary` result (its segments would need the
scheduler), `rift verify`, export, filters, search, the protocol, VS Code
and `rift-mcp`.

## Incremental re-diff (experimental)

`rift_core::incremental` diffs A against a new version B' of B, guided
by the map of an earlier diff of A and B, and gives the same segments,
hunks and unified output as a fresh diff of A and B'. The command line
reaches it through the hidden `--experimental-from FILE`, FILE a result
saved by `--save`; nothing in the default path changes. It cannot yet be
combined with `--save`: A is not scanned, so its chunk table would be
missing.

A fresh diff reads both files twice: the scan hashes every line, and
the skeleton then compares the equal stretches between its anchors. The
guided run takes the `Equal` ranges of the earlier map as a guide and
reads A once:

1. B' is scanned as a fresh diff scans it.
2. Each guide range that starts and ends at a line start on both sides
   is compared byte by byte, A against B', on up to `MAX_THREADS`
   lanes, counting line starts on the way.
3. Where a range matched, A's lines are B''s lines, so A's samples are
   B''s moved to A's numbering, and A's index comes from the counted line
   starts. The rest of A is scanned directly. The result has the samples,
   stratum and index a scan of A would have, since all three depend only
   on A's bytes and the configuration.
4. The skeleton is built from both scans. A gap inside a compared range,
   on its diagonal, is not read again: its verdict is known.
5. Refinement and output are a fresh diff's.

The output is the fresh diff's because the skeleton and the refinement
see the same inputs and both halves hold the same bytes when the
skeleton starts. One condition is checked first: a fresh diff scans A,
then B' while A's samples are held. If the Skeleton half could refuse
either scan, the stratum would depend on the refusal, so the run falls
back to a fresh diff. It also falls back when its own working set does
not fit.

A wrong guide costs time, never correctness: a range whose bytes differ
is scanned in A like a range outside the guide. When B' is B with lines
appended, every range lies at the same offsets. After an insertion in B',
the ranges behind it can be moved through content-defined chunk tables
of B and B' (`incremental::cdc`): line `i` starts a chunk when the high
32 bits of its xxh3 are below `round(2^32 / n)`, `n = max(1, 0.75 *
target / mean line length)`, with starts closer than `target / 4`
ignored and a cut forced at `4 * target`; chunks carry an xxh3-128 of
their bytes. Matching walks both tables in order with a lookahead of 64
old chunks and a sparse table of every 64th one. A chunk match is only a
guide: the ranges it moves are compared byte by byte like any other.

Memory: A's samples and index come from the Skeleton half, reserved at
the most a scan of A keeps and trimmed as a scan trims them. The guide
(24 bytes per range), the comparison units, their checkpoint slots and
two comparison buffers per lane come from the Refine half, which a
fresh diff leaves empty until its skeleton is built; all of it but the
guide is released before the skeleton, and the guide right after it.
