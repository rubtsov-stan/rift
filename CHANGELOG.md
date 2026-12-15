# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.5.0] - 2026-12-15

### Added

- `--format ndjson` writes the result as `rift-diff/v1` records, one
  JSON object per line, as the run goes: a header, the moved blocks, a
  record per changed region with 1-based line ranges and the edit script
  as runs, and a footer with the totals and the exit status. `--text`
  adds the lines (with `--context N`), `--offsets` byte ranges. Key mode
  writes a record per changed key and two directories a record per path
  that differs; renamed files are not paired in this format. An error
  after the header ends the stream with an `error` record and a footer
  with exit 2. This is a preview: field names may still change until
  phases (c) and (d) of #161 land. The JSON Schema is in `docs/schema`.

### Changed

- `rift A -` with no file named `-` now says that standard input is not
  read and to write it to a file first, instead of "No such file or
  directory". The exit status is still 2 and stdout stays empty; a script
  that matches the old text on stderr needs the new one.
- `rift-mcp` answers `resources/list` and `prompts/list` with error
  -32601 (method not found) instead of empty lists, since it advertises
  only tools. This comes with rmcp 3.11.
- The library crates are renamed for crates.io, where `rift-core` is
  another project's name: `rift-diff-core`, `rift-diff-session` and
  `rift-diff-tui`. In code they are still `rift_core`, `rift_session` and
  `rift_tui`; `cargo -p` takes the new names. `rift-diff` and `rift-mcp`
  keep theirs. Each published crate now has a README, keywords,
  categories and both license files, and the internal dependencies are
  pinned to the workspace version.

### Fixed

- Key mode with `csv:NAME` no longer counts the header row as a record:
  `keyed_summary` and `rift --key csv:...` report the data rows.
- `rift-mcp` `hunks_at` prints `\ No newline at end of file` after a
  last line that has no final newline, as `rift` does.
- A budget refusal from `rift-mcp` names the `mem` parameter to call
  again with, not the `--mem` flag. `summary` gives the figure too.

## [0.4.2] - 2026-11-23

### Changed

- `rift` tells the OS which byte range a refinement reads next
  (`posix_fadvise` on Linux, `F_RDADVISE` on macOS), so the read can
  start before the worker gets to it. Measured with
  `rift --stats --mem 256M` on generated sql pairs, output byte-identical
  and peak heap unchanged: -3.8% from a cold cache on a SATA SSD (Linux,
  i5-10600, 50 GiB per side, three runs per side), and -25% on an Apple
  M1 with NVMe, where the 8 GiB-per-side pair is larger than the page
  cache (ten runs per side). No gain is claimed for a warm cache or other
  disks.
- Refinement checks the bytes of matched lines where it read them, in
  reads of up to 64 KiB, instead of copying them 64 lines at a time. The
  output and peak heap are the same. On the `periodic --period 1000`
  pairs, where every line is refined, `rift --stats` is 8 to 10% faster
  at `--mem 256M` and 5 to 8% faster at `--mem 1G` (256 MiB and 1 GiB,
  `rift-gen --seed 7 --change-ratio 0.001`, Apple M1, warm cache, ten
  runs per side). Other reference pairs are unchanged.

### Fixed

- `rift serve` answers `changed` instead of `io` for a hunk whose
  refinement failed because a file was cut or rewritten after the open.
  The VS Code extension reopens the pair on `changed`; on `io` it showed
  an error.
- `rift-mcp`'s `hunks_at` answers that the file changed when a file was
  cut after the open, instead of an internal error from a panic.

## [0.4.1] - 2026-11-21

### Changed

- Refinement hashes a segment's lines where it read them, in reads of up
  to 64 KiB, instead of copying them 64 lines at a time. The output and
  peak heap are the same. Files of a few repeated lines, where every line
  is refined, diff faster: 9 to 13% on the 256 MiB and 1 GiB
  `periodic --period 1000` pairs on an Apple M1 at `--mem 256M` and `1G`.
  Other reference pairs are unchanged.
- The scan reads with eight threads at any `--mem` a full diff runs
  under. Up to `--mem 64M` it used one thread, and seven at `256M`,
  because each thread's read buffer held a whole chunk; a thread now
  reads its chunk through a buffer of 64 to 256 KiB. The output is the same, and the peak
  heap is lower on the reference pairs from `--mem 16M` to `1G`.
- The line index keeps the first line start of every block of bytes
  instead of one per run of lines, so a line is reached by scanning less
  than one block, however long the lines, and the scan's chunk size no
  longer touches the index.
- `rift serve` reads the bytes behind a hunk request once instead of
  once per line: the line reader keeps what one read brought in for the
  lines that follow. On a 64 MiB SQL pair at `--mem 256M`, the hunk
  requests the VS Code extension sends after opening a diff took 27.6%
  less time on an Apple M1, with the same answers and the same peak heap.
  The CLI's diff is unchanged.
- Output change: with `csv:` and `json:` keys, a run that takes more
  than one pass prints its changes in a different order than before. The
  set of lines is the same, and the order still depends only on the
  files and `--mem`, never on the thread count. Sort the output before
  comparing it with 0.4.0. The first pass now takes the share of the key
  hashes the tables hold, from the line count that sizes them, instead
  of reading part of both files and starting over when the tables cannot
  hold every key. On the 1 GiB shuffled CSV pair at `--mem 64M` a run
  reads both files three times instead of four. A file whose first lines
  are much shorter than the rest can take about one pass more. `copy:` runs
  are unchanged.

### Fixed

- `rift serve` and the MCP server check both files with `fstat` on every
  request that answers from a session, after its reads. A file written
  over in place after it was opened used to be read at offsets taken from
  its old contents, so a hunk could show wrong lines with no error. Now
  the request fails with the new `changed` error (-32009 in `rift serve`;
  "file changed since it was opened; call again" in the MCP server), and
  the session answers nothing more. Opening the pair again gives a new
  session. A writer that keeps the length and sets the modification time
  back is not detected.
- When a refinement worker thread cannot be started, the workers already
  started stop and free their share of the memory budget. They used to
  stay alive, idle, which in `rift serve` and the MCP server kept them and
  their memory past the failed request.
- A directory run names the side that failed when a file cannot be
  opened or read, or a symbolic link cannot be read, where it always
  named the path in the first directory.
- `--show-fields` prints a window of at most 64 bytes around the first
  difference of a long value, where it cut both sides at the same 64
  bytes and showed no change when the values differed after them. For a
  CSV cell that one side quotes and the other does not, or that escapes
  `"` differently, each side's window is centred on the first difference
  of the cells without their quotes, so a change after byte 64 shows on
  both sides.
- The `--mem` advice for a full diff is never below `10475K`, the least
  a full diff runs under, so a run refused at a tiny `--mem` no longer
  doubles its way up to it. The advice is the larger of twice the refused
  `--mem` and what the refused step asked for; it covers that step, and a
  later step can ask for more. The docs now call `10475K` the least a full
  diff runs under, not a limit that always works: a pair with many changed
  regions is refused there and needs more.

## [0.4.0] - 2026-11-19

### Added

- `rift A B` on two directories compares the trees, as `diff -r` prints
  them: files only in one tree, a unified diff per changed file under a
  `diff -r` header, `Binary files ... differ` for files with a NUL in
  their first 8 KiB, and `Renamed:` for a file moved with its content
  unchanged. Symbolic links are compared by target and never followed.
  `--summary` lists one status per path and the counts. The whole run
  stays under `--mem`; one directory's listing must fit in a quarter of
  it, about 2 million entries at the default `256M`, or the run is
  refused with a limit to rerun with.
- `rift --key --show-fields` prints under each changed key the fields
  that differ, one per line: `    price: 10 -> 12`. Fields are CSV
  columns named by the header (numbered for `csv:N`), top-level NDJSON
  members, or `COPY` columns. Values are cut at 64 bytes with `...`, and
  `(none)` marks a field one record lacks.
- `--fields a,b` compares only the named fields and implies
  `--show-fields`: a key whose other fields changed is not printed and
  does not count for the exit status.
- `rift-mcp` has two tools for key mode. `keyed_summary` counts the keys
  added, removed and changed between two files and lists the first ten
  of each kind. `keyed_changes` returns a page of the changed keys with
  both records and, for a changed key, the fields that differ, a page at a
  time by an opaque `cursor`: one from another call, or after a file
  changed, is refused with a message to start again. A key from
  a `pg_dump` carries its `COPY` table as a `table` field. `key` takes
  the CLI's `csv:NAME`, `csv:N`, `json:PATH` and `copy:NAME`, and errors
  use the CLI's wording, a budget refusal ending in `rerun with --mem`.
  A keyed run counts its `mem` in the server's 512 MiB total and takes
  one of its four slots, but is not kept between calls: each page reruns
  the whole comparison, and a `mem` under about 260K to 400K, depending on
  the pair, is refused (caching is #89).
- Each `.deb`, `.vsix` and `.mcpb` in a release has a `<file>.sha256`
  next to it, in the format of the archives' checksums: `sha256.sum`
  lists only the files `dist` builds (#69).
- `bench/compare.sh BASE HEAD SCRATCH` builds two refs, runs them
  interleaved on fixed generated pairs, checks that their outputs match
  and prints the medians, spreads, peak heap and load as a table.

### Changed

- Output change: with `--key copy:NAME`, every key line names its table
  before the key, `~public.item:1` instead of `~1`, in every output mode,
  so the same key in two tables no longer prints as the same line.
  Scripts that parse `COPY` key lines must strip the new prefix. A colon
  in the table name prints as `\:`. Duplicate-key errors name the table
  too: `duplicate keys: public.item:7`. CSV and NDJSON output is
  unchanged. In `rift-core`, `KeyedChange` gains a `table` field and
  `KeyError::Duplicate` lists `TableKey` values.
- A directory given with a file is refused with `give two files or two
  directories` (exit 2) instead of `not a regular file`.
- `rift serve` waits up to 5 seconds for room, at most four calls at a
  time, before it answers busy, but only for a client that declares
  `capabilities.retry_after` in `initialize`. Other clients keep the
  immediate busy answer. `initialize` ignores a capability it does not
  know and refuses a known one of the wrong type.

### Fixed

- `--key csv:` on a file whose last record leaves a quote open and that
  ends in a lone CR reported that record as changed against the same
  file without the CR, and kept the line breaks in the key when the
  quote was in the key column. The final CR now counts as a line break,
  as it does outside quotes, and such files compare equal.
- Key mode gave its threads' memory back to the budget before the
  threads had exited, so a few KiB they allocated on the way out counted
  against no reservation, and under `rift serve` or the MCP server
  against the next comparison. It now waits for them. With `--key copy:`
  the first table name could also take 80 bytes more than reserved.
- On a file with duplicate keys, `rift --key` could stop with a
  `rerun with --mem` refusal instead of the duplicate-key error, when a
  pass that met the duplicates ended with its share of `--mem` full.

## [0.3.4] - 2026-11-18

### Changed

- The `summary` and `next_difference` tools of `rift-mcp` say that their ranges come from the segment map before refinement and can take in equal lines next to a change, and that `hunks_at` gives the exact lines.
- `rift-mcp` waits up to 5 seconds for room instead of answering busy
  at once: a new pair waits for a scan to end or a call to let go of its
  diff. At most 4 calls wait at once. A busy answer that still comes
  says when to retry: when the nearest scan should end, or in 5000 ms.
- `rift serve` still answers `busy` at once, and its error data now
  carries `retry_after_ms`: when the nearest scan should end, or 50 ms.
  Waiting like `rift-mcp` waits for the VS Code extension to honour it
  (#64).

### Added

- Each release carries `rift-mcp-<version>.mcpb`, an MCP bundle of
  `rift-mcp` for macOS (universal) and Linux (x86_64, aarch64), with the
  same provenance files as the archives, and publishes it to the MCP
  Registry as `io.github.rubtsov-stan/rift-mcp`. MCPB clients install it
  from the file.
- `bench/linux-safe.sh --suite tools` runs Rift next to GNU `diff`,
  `git diff --no-index`, difftastic, DuckDB, csvdiff, qsv and daff on the
  same generated pairs, and keeps the counts each tool reports next to
  Rift's.

## [0.3.3] - 2026-11-14

### Changed

- Files with a few very long lines (e.g. 16 lines of 64 MiB) can diff
  up to ~12% slower than 0.3.2; 0.3.2 was faster there only because its
  checkpoints depended on the thread count. Byte-position checkpoints
  are planned for 0.4.
- `rift serve` reports `moves: "partial"` in `summary` and `moves` when the
  block list filled up and later moves may be missing; it said `found`.
  Clients must tolerate `moves` values they do not know. The VS Code
  extension shows `partial` and reads an unknown value as `found` when blocks are listed.
- The `--mem` a refusal advises is at least twice the `--mem` that was
  refused, in the CLI, `rift serve` and the MCP server, so following it
  reaches a working budget in a few reruns instead of many small steps
  (a nokey 4 MiB pair from 64K took 20 refusals, now 5). It can
  overshoot the real need by up to a factor of two.
- `--stats` names a `--mem` to try (twice the one used) next to the
  segments that came out approximate for lack of budget. On the shuffled
  16 MiB and nokey 4 MiB pairs, every budget in 32K steps from 10300K to 11800K that
  showed such segments is clear at the figure named.
- Documented that a full diff needs about 10.3 MiB (`--mem 10475K`)
  whatever the files hold, in `--help`, the man page and the memory
  guide.
- Documented that a moved block is an exact copy that may be partly
  aligned: lines the diff aligned with another copy print as context.
- Just above the full diff's smallest `--mem`, more regions can come out
  approximate than in 0.3.2, and the diff can skip moved blocks 0.3.2
  listed: the block list is now set aside for one block per seed before
  the workers, with or without `--no-moves`. On the pairs measured this
  ended within 1.2 MiB of the smallest `--mem` (0.45 MiB on a shuffled
  pair, 1.13 MiB on a nokey pair); from there up the output matched
  0.3.2.
- The output is identical on any machine for the same `--mem` and
  input. A run sizes its work for one thread per MiB of `--mem`, from 1
  to 8, in each of the scan, the refinement and the shared pool, and
  starts no more threads than the machine has cores;
  `RAYON_NUM_THREADS` can make the shared pool smaller. The cores and
  `RAYON_NUM_THREADS` now change only the speed. The reserve kept out of the budget is 48 KiB plus 12 KiB
  per thread that `--mem` allows, so it no longer grows with the cores.
  Below 8 MiB, machines with more cores than MiB of `--mem` run fewer
  threads than before. On more than 8 cores, the diff and `--summary`
  run at most 8 scan threads, 8 refine workers and 8 threads in the
  shared pool.
- Refusal points moved with the reserve. Measured on an Apple M1 with 8
  cores, where the reserve at 8 MiB and up is unchanged: the full diff
  of two one-line files still needs 10475K, `--summary` of them needs
  285K instead of 369K. `--summary` of a generated 1 GiB SQL pair needs
  1874K instead of 3020K: a scan cut into many chunks no longer runs out
  of room for checkpoints. On a machine with fewer cores the reserve at
  8 MiB and up grows by 12 KiB per missing core, so the same full diff
  needs up to 84K more than in 0.3.2 (10391K to 10475K on one core).
- Documented that Rift does not detect binary files: NUL bytes are
  printed in the diff and there is no `Binary files differ` message.
- Key mode's output order depends on the files and `--mem` only. The
  same pair under the same limit prints the same bytes on every run, on
  any machine and any number of threads. The order at a given `--mem`
  can differ from 0.3.1's where key mode used several threads; the set
  of lines is the same.
- Key mode runs one shard per MiB of the refine half, from 1 to 8, on a
  thread pool of its own with one thread per shard, at most one per core
  or `RAYON_NUM_THREADS`. It uses no more than 8 threads on any machine.
- Key mode runs at most 64 passes. A `--mem` under which the files
  would take more, counted from the records read so far, is refused with
  a budget error instead of rereading both files hundreds of times. The
  error names a `--mem` at least about twice as large; following it
  reaches one that works in a few reruns.
- Key mode keeps 48 KiB of `--mem` out of the budget, without the 12 KiB
  per pool thread: it no longer starts the shared pool, and holds its
  own pool's heap, 16 KiB per shard, in the budget.

### Fixed

- A gap whose two sides share no line, reached after 32 nested anchor
  levels, is replaced exactly instead of being marked approximate.
- `rift-mcp` renders a cached hunk without copying its edit script, so a
  call no longer raises the heap by the size of the script.
- An error that names a path longer than 256 bytes shows its first and
  last 120 bytes, so a command line of 200 KB no longer prints back whole.
  The command line is still outside the budget.
- A seek hint at the end of a file without a final newline no longer
  makes a read of an earlier line return the wrong bytes. No caller
  passed such a hint.
- Near the full diff's smallest `--mem`, `--summary` listed moved blocks
  that the full diff under the same `--mem` said it had not searched.
  Where the full diff runs, `--summary` now looks for moves exactly when
  it does; below the full diff's smallest `--mem` it still lists moves
  when the search fits. Within a few tens of KiB above that point the
  full diff can now skip moves that 0.3.2 listed, since the block list is
  reserved for one block per seed before the search.
- Two moved blocks could share lines of B, and `--summary` counted
  those lines twice. A block that starts inside another's B range now
  loses the shared lines, and is dropped when fewer than 3 remain.
- Looking for moved blocks could change the diff: the block list took
  its room from the refine half before the scheduler, so a region could
  be approximate for one reason with the search and another without it.
  The list's room is now sized from `--mem` and the seeds alone and set
  aside before the workers, with or without `--no-moves`. So a region
  that 0.3.2 refined exactly under `--no-moves` can now come out
  approximate near the same `--mem`, as it does with the search on.
- A move search whose list filled up dropped every block and reported
  `moved    not searched, the budget is too small`. It now keeps the
  blocks found so far and says the list is full and later moves are not
  listed. The list holds about one block per 512 bytes of `--mem`.
- The full diff, `--summary` and `--stats` could print different, equally
  valid output under different thread counts: each thread of the pool
  took 12 KiB from the budget, which moved the stratum or the point where
  a region came out approximate (300 000 equal lines with one changed, at
  `--mem 192000K`: 11 lines with one thread, 600 000 lines with 64).
- The full diff and `rift serve` set aside refine workers' buffers for
  as many workers as half of the free refine half holds, at most 8 (4
  for a session of `rift serve` or `rift-mcp`, which starts at most 4),
  however many start. The scheduler's share used to shrink with each
  worker, so a machine with more cores could mark a region approximate
  where one with fewer cores printed it exactly. Machines with more than
  8 cores start at most 8 refine workers.
- The line index's size no longer depends on the scan's chunk size,
  which followed the core count. Near some `--mem` values a few bytes of
  difference picked another stratum, so two machines printed different,
  equally valid diffs. The index now keeps one checkpoint per multiple
  of its interval, so two checkpoints can be up to twice the interval
  apart.
- Key mode: a duplicate key could be dropped without an error under a
  tight `--mem`; it is now always an error. With no room left to list
  the duplicate, 0.3.2 and earlier skipped the second record and could
  report the key as removed or changed. Such a run now ends in a budget
  error whose `--mem` has room to list the key, and a rerun there names
  the duplicate.
- Key mode names duplicate keys instead of refusing the budget once a
  pass has met them. A refusal can still come first when the duplicates
  lie in a part of the hash range no pass has reached; following its
  advice reaches the duplicate-key error.
- `rift serve` reports a segment whose refinement ended approximate as
  `approx` in `segments` pages, also when no `hunk` was asked for it.
  Before, a page showed only the map's status, so a client that re-read
  pages after refinement never saw the mark.
- A scan cancelled just as its reading ends no longer runs the move
  search, which reads both files again, before it stops.
- The protocol document says that an `open` right after closing a
  scanning session can answer `busy` until the scan has stopped, and
  that the client retries.
- A `not_ready` error on a failed session says "session 1 failed; open
  the files again" instead of asking the client to wait for it.
- `rift serve` answered `busy` to an `open` that needed a ready session's
  room while the notifier happened to hold that session for a look. The
  `open` now waits up to 250 ms for the notifier to let go, and never
  evicts a session whose memory it cannot free.
- `rift serve` could send `progress` or `session_state` for a session
  after it had answered that session's `close`. The notifier now lists
  the live sessions under the lock `close` answers under.
- `rift serve` could send a scan's last `progress` notification short of
  its total and then `session_state` ready, when the scan ended between
  the two reads. The notifier reads the state first.
- `rift serve` under a small `--max-total-mem` no longer advertises a
  `default_mem` or `max_session_mem` above what its sessions can hold.
  Every `open` used to answer `busy` forever; one that asks for more than
  the total now gets `too_large`. The server refuses to start when its
  limits leave a session less than 11 MiB, the least that runs even a
  one-line pair.
- `rift git-diff` prints `* Unmerged path <path>` and exits 0 when git
  passes the path alone, instead of exiting 2 and stopping `git diff`
  with status 128.
- `rift git-diff` quotes paths in `---` and `+++` lines and in
  `diff --git` headers the way git does (tab, newline, quote, backslash
  or non-ASCII byte), and a name with a space gets git's trailing tab, so
  `patch` and `git apply` read the headers.
- The plain `rift a b` diff names files as GNU diff 3.10 does: a name
  with a space, control character, `"` or `\` is wrapped in double quotes
  with C escapes, bytes above 0x7f included as octal (`"caf\303\251"`).
  This is GNU diff 3.10 on x86_64; on aarch64 that build prints those
  bytes raw. DEL stays raw. Before it printed every name raw.
- `rift git-diff` leaves out the `index` line when git gave no hash for a
  side, so `patch` no longer reads a work tree file as deleted.
- Key mode's line order no longer changes between runs once it uses
  several threads.
- Key mode no longer refuses budgets between ones that work: `COPY`
  dumps with many tables failed at 5M to 10M with a budget error, and
  inputs with records of hundreds of KB or keys of tens of KB failed at
  budgets where a smaller one worked.
- Every key-mode budget error names a `--mem` to rerun with, about twice
  the one refused or more, so following it takes a few reruns. Before,
  some errors named none, and others named a limit 1 KiB higher that
  failed again.
- A key-mode error prints the same text on every run and thread count.
- Key mode ignores a UTF-8 byte order mark before a CSV header, and
  NDJSON lines of only spaces or tabs, as it ignores blank lines.
- After a pass stopped on too many suspect keys, key mode could count
  the previous pass's suspects instead of its own and report hash
  collisions instead of a duplicate key.
- Key mode at `--mem 16M` runs on several threads again. The number of
  threads now grows with `--mem` instead of jumping from one at a refine
  half of 8 MiB. On the 128 MiB shuffled CSV pair it takes 1.09 s instead
  of 2.21 s in 0.3.1.
- A large segment made of one repeated line no longer takes heap past
  `--mem` while it is resampled. Two million copies of one line against
  two million and one took 154 MB of heap at `--mem 12M`; they now take
  3.8 MB.
- Asking for a hunk no longer takes heap outside `--mem`. Each segment
  a front end asked for and was not yet refined held about 20 bytes, so
  a `rift serve` or `rift-mcp` client asking for every segment of a
  large diff could add tens of megabytes.
- `Session::excerpt` on a session from `Sessions::get` returns
  `Error::NoResponsePool` instead of taking bytes from the diff's refine
  half after the scheduler was sized from it, which could leave a
  refinement waiting for them forever. Nothing in Rift made that call;
  `rift serve` opens its sessions with `Sessions::open`, which has a
  response pool.
- A finished refinement keeps its bytes reserved until the hunk cache
  holds it. Another worker could take them in between, and the heap
  could pass the refine half by up to the size of one job.

## [0.3.2] - 2026-11-10

### Fixed

- Earlier versions read FIFOs and process substitution (for example
  `rift <(cmd) file`) as empty files and printed a wrong diff with no
  error. Rift now refuses any operand that is not a regular file, with the
  path and a message to write the input to a file first. A directory names
  its path too, and `-` is documented as a file name.
- A Linux `/proc` file, which reports a length of 0 but has content, is
  refused the same way instead of being read as empty.
- A file cut while Rift reads it, or one that holds less than it reports,
  is an error naming the file. Key mode used to take the early end as the
  end of its records and print a wrong diff with no error.
- A file that grows while Rift reads it no longer yields bytes past the
  length taken at open, which could mix two versions of the file in one
  diff. Reads stop at that length.
- `rift serve` no longer hangs when a path is swapped for a FIFO between
  its check and its `open`. The open does not block, refuses a file that
  is not regular and never follows a symbolic link.
- `rift git-diff` no longer blocks on a FIFO operand while it looks for a
  Git LFS pointer.
- A source that returns short reads could make the line reader return the
  tail of a long line as a whole line instead of refusing it as too long.
  The reader now keeps the line's start across short reads.

### Known issues

- The two known issues of 0.3.1 remain in this release: key mode's line
  order can differ between runs once it uses several threads, and key mode
  at exactly `--mem 16M` runs on one thread. Both are fixed on `main` for
  the next release.

## [0.3.1] - 2026-11-09

### Added

- `rift --key --show-records` prints the records under each change: A's
  behind `  - `, B's behind `  + `, with the prefix on each line of a
  record that spans lines. Rift reads the records back from the files
  through a 64 KiB buffer taken from the `--mem` budget.
- `--stats` prints the peak heap after an error as well, and
  `rift git-diff --stats` prints it after the diff or the error.

### Changed

- `--mem` and `rift git-diff --mem` are at least 64K. Below that, parsing
  the command line alone took more heap than the limit. The reserve
  leaves key mode less room at a small `--mem`, so it takes more passes:
  at 1M a 128 MiB CSV pair takes 145 passes instead of 122 and runs about
  19% longer.
- With the reserve below, a run that only just fit a small limit can now
  stop with a budget error. `--summary` of a 32 MiB SQL dump at
  `--mem 1M` did on 8 threads. The `rerun with --mem N` it prints names a
  limit that gets past that point; here 1089K, which gives the same
  summary as before.
- An approximate hunk says why in plain words: the unified diff writes
  `@@ ... @@ approx: <reason>`, `--stats` counts the segments for each
  reason, the terminal view shows the reason in the status line when it
  fits, and `rift-mcp` adds it to the hunk header. `Hunk::approx` in
  `rift-core` is now an `Option<ApproxReason>`.

### Fixed

- Key mode at a small `--mem` peaked up to 10 KiB over the limit: its
  output buffers and other heap outside the budget went uncounted, and in
  the other modes so did the thread pool's heap. Rift now keeps 48 KiB
  plus 12 KiB per pool thread (one per core, or `RAYON_NUM_THREADS`) of
  `--mem` out of the budget for that heap, and
  `rerun with --mem N` adds it to its advice.
- Output closed early, as in `rift a b | head`, no longer prints an error.
  Rift exits 141 without a message, the status a shell reports for
  `diff` killed by SIGPIPE.
- `rift git-diff` exits 0 without a message when git's pager quits early,
  so `git diff` no longer reports "external diff died".
- A failed write to standard output says "write failed", not "read failed".
- Two files, or two regions, that share no line are no longer marked
  `approx`. Deleting one side and inserting the other is the smallest
  diff there, and Rift now proves it from the line hashes: a different
  hash means a different line. The script is the same as before.
- `--summary` no longer prints an `approx` line. It refines nothing, so
  its count was always 0 whatever the files.
- The `summary` of `rift serve` and `rift-mcp` counted `approx` segments
  by the map, which never marks one, so it read 0. `approx` now counts
  the refined segments that came out approximate, and `differs` the other
  differing segments; together they are still every differing segment.
  `rift-mcp` adds `refined_segments`; in `rift serve`, `progress.done` is
  that count.

### Known issues

- Key mode at exactly `--mem 16M` runs on one thread: the reserve takes
  the refine half just under the 8 MiB key mode needs for several. On a
  128 MiB CSV pair it takes 2.21 s instead of 1.25 s in 0.3.0, about 77%
  longer. `--mem 16528K` or more restores the old time.
- Key mode's line order can differ between runs once it uses several
  threads. The set of lines is always the same.

## [0.3.0] - 2026-11-08

### Added

- `rift git-diff`, the command git runs for an external diff. It takes
  the seven arguments git passes and prints a unified diff with git's
  headers, and reads a Git LFS object in place when a side is a pointer.
- `rift serve`, Rift's protocol on standard input and output, JSON-RPC 2.0
  framed as in LSP, for editors. `docs/protocol.md` specifies it.
- `rift-session`, the crate that keeps the live diffs shared by
  `rift serve` and `rift-mcp`.
- A VS Code extension in `editors/vscode`, built on `rift serve`.

### Changed

- `serve` and `git-diff` are subcommands, listed in `rift --help`, so a
  file named `serve` or `git-diff` must now be given as `./serve` or
  `./git-diff`.

## [0.2.0] - 2026-11-07

### Added

- Shingle anchors: where a region has no line that is unique in both
  files, Rift now anchors on short runs of lines, so fewer regions come
  out as approximate replacements.
- `--key SPEC` compares records by key and ignores row order. `SPEC` is
  `csv:N`, `csv:NAME`, `json:PATH` or `copy:NAME` (the COPY blocks of a
  `pg_dump` file). It prints added, removed and changed keys with their
  line numbers, compares record bytes before it calls a record unchanged,
  and stops with exit status 2 on a duplicate key. A larger `--mem` means
  fewer passes over the files.
- Moved blocks: `--summary` and `--stats` list blocks of at least three
  lines that appear in both files at different places, and the terminal
  view marks both ends of a block and jumps from one end to the other with
  `m`. The unified diff does not change. Detection starts from sampled
  lines and does not find every block.
- `--no-moves` skips the search for moved blocks. The unified diff is the
  same; `--summary`, `--stats` and the terminal view say that detection
  was off. It cannot be combined with `--key`.
- `rift-mcp`, an MCP server that lets a client explore the diff of two
  large files with `summary`, `hunks_at` and `next_difference`. It is
  released as its own archives for the four targets and with its own shell
  installer.
- The terminal interface is an optional `tui` feature, on by default. In a
  build without it, `-i` and `rift tui` exit with status 2.
- `.deb` packages for x86_64 and aarch64 Linux, attached to each release.
- A man page, `man/rift.1`, generated from the command-line definition
  with `cargo xtask man` and included in the `rift` release archives and
  the `.deb` packages.
- `bench/linux-safe.sh` runs the benchmark on a Linux host from RAM only,
  with memory caps, so it leaves the host and its disks alone.
- Fuzz targets for the line scanner, the key parsers, the pipeline, the
  unified writer, the terminal sanitizer and the MCP tools, with
  `fuzz/run-linux.sh` to run them on a Linux host.
- Release archives carry a build provenance attestation that
  `gh attestation verify` checks.
- CI runs `rift-core` tests under Miri, `cargo-deny` and `cargo-audit`,
  CodeQL and an OpenSSF Scorecard check. Dependabot watches cargo and
  GitHub Actions, and third-party actions are pinned by commit.

### Changed

- `--stats` and `--summary` print the peak heap as
  `peak heap X of Y (N bytes)`: the rounded figure for reading and the
  exact byte count for checking against `--mem`.
- In key mode, an error after some changes were printed now says on
  standard error that the output above is incomplete and must be
  discarded. Check the exit status before using key output.
- A budget error ends with a `--mem` to rerun with, in every mode:
  `refine budget exceeded: requested 5290144 bytes, 5242880 available;
  rerun with --mem 10333K`. It is not a lower bound: a smaller limit can
  take another path and succeed. A run at that limit can stop at a later
  stage and name a higher one. A diff whose refine half cannot hold one
  worker reports the whole amount at once. In key mode, a record too
  long for the budget is read to its end, and the limit named is one
  under which it fits.
- There is no fixed minimum `--mem`. The 0.1.0 notes said a budget below
  about 12 MiB is refused; the smallest budget that works depends on the
  files.
- Key-mode errors about a missing column or key name the file as well
  as the side: `a (data/a.csv) has no column "zz"`.
- Budget errors start in lowercase (`skeleton budget exceeded`), and an
  I/O error shows its text once instead of twice.
- Faster scanning, anchor selection, chain search, scheduling, unified
  output and key mode on large files, with the same output. DESIGN.md
  lists what changed and how it was measured.
- `release.yml` is generated by cargo-dist and changes only by upgrading
  cargo-dist and regenerating it; Dependabot no longer updates it.

### Fixed

- Header timestamps at the ends of the time range no longer overflow.
- `-i` and `rift tui` exit with status 2 and `-i needs a terminal` when
  standard input or output is not a terminal, instead of panicking.
- Key mode no longer reports the last CSV record as changed when a quote
  left open runs to the end of the file and the files differ only in the
  final newline or its line ending (`7dd49f5`).
- The same holds when such a file ends in blank lines that differ only in
  number or line endings (`b6b1de8`).
- Key mode on a `pg_dump` file with many tables no longer slows down and
  uses more memory with more threads: chunks parsed in parallel could
  register tables a sequential read never sees. The output was not
  affected (`3696ddd`).

### Known limits

- Speed on very low-entropy input (files of a few distinct short lines)
  is not yet characterised; memory stays within `--mem`.

## [0.1.0] - 2026-11-05

First release.

### Added

- `rift A B` writes a unified diff that `patch` applies to the first file
  to get the second. Lines are compared byte by byte, including line
  endings and a missing final newline. Lines longer than the read buffer
  are compared in pieces.
- `--mem` sets the heap limit (256M by default; K, M, G and T units). Every
  allocation on the data path is reserved from the budget, and files are
  read with `pread` into fixed buffers. CI fails when the peak heap of a
  1 GiB pair exceeds `--mem`. A budget below about 12 MiB is refused.
- Regions that do not fit the refinement budget are replaced as a whole and
  marked `approx` after the hunk header in the unified diff, in yellow with
  `~` in the terminal view, and counted by `--stats`.
- `--summary` prints line counts, the segment map and resource use instead
  of a diff, and counts the differing ranges past the first ten.
- `--stats` prints peak heap, time and approximate regions to standard
  error after a diff.
- `-i` (or `rift tui A B`) opens a terminal view: a minimap, a hunk view,
  `n` and `p` to jump between differences, space and `b` to page, `g` or
  `:` to go to a line of the first file, `q` to quit. Hunks still being
  refined show as pending rows and fill in by themselves.
- Exit codes follow `diff`: 0 for identical files, 1 for different files,
  2 on an error.
- `rift-gen` generates seeded file pairs with a manifest of the mutations.
- `bench/run.sh` compares Rift with `diff` and `git diff --no-index`;
  `bench/data.sh` regenerates the data sets.
- Release binaries for macOS and Linux, x86_64 and arm64, and a shell
  installer. The minimum supported Rust version for building from source
  is 1.97.

[Unreleased]: https://github.com/rubtsov-stan/rift/compare/v0.5.0...HEAD
[0.5.0]: https://github.com/rubtsov-stan/rift/compare/v0.4.2...v0.5.0
[0.4.2]: https://github.com/rubtsov-stan/rift/compare/v0.4.1...v0.4.2
[0.4.1]: https://github.com/rubtsov-stan/rift/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/rubtsov-stan/rift/compare/v0.3.4...v0.4.0
[0.3.4]: https://github.com/rubtsov-stan/rift/compare/v0.3.3...v0.3.4
[0.3.3]: https://github.com/rubtsov-stan/rift/compare/v0.3.2...v0.3.3
[0.3.2]: https://github.com/rubtsov-stan/rift/compare/v0.3.1...v0.3.2
[0.3.1]: https://github.com/rubtsov-stan/rift/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/rubtsov-stan/rift/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/rubtsov-stan/rift/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/rubtsov-stan/rift/releases/tag/v0.1.0
