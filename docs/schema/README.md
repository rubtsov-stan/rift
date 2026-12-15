# rift-diff/v1

The machine-readable output of a diff: NDJSON, one JSON object per line,
written as the run goes: `rift --format ndjson A B`. A preview: field
names may still change until phases (c) and (d) of
[#161](https://github.com/rubtsov-stan/rift/issues/161) land.

Each record has a type `t`, and the stream has this order:

1. `header`: the schema (`rift-diff/v1`), the Rift version, the mode, the
   arguments as given, `--mem`, and each file's path, size and modification
   time (`mtime_s` and `mtime_nsec`; a directory has its path only). A file
   hash (`xxh3_128`, `sha256`) is reserved and not written yet
   ([#169](https://github.com/rubtsov-stan/rift/issues/169)). A hash
   identifies a file; it is never used as equality inside the diff.
2. `move`: the moved blocks, as two ranges of the same length, ordered by
   A. The move search runs over the map before any segment is refined, so
   they are all known before the first hunk.
3. The records of the mode:
   - `lines`: a `hunk` per differing segment, in file order: the segment's
     index (`seg`), `status` (`differs`, or `approx` with a `reason`), both
     ranges, and the edit script as runs `[op, lines]` (`=`, `-`, `+`).
     `--offsets` adds byte ranges and a byte count to each run; `--text` adds
     the lines, where `eol: "none"` marks a last line without a newline.
     A line is written whole, however long. `approx` marks a hunk that may
     not be minimal: where refinement stopped it holds a whole replacement,
     and its other runs are exact.
   - `key`: a `key` record per key added (`+`), removed (`-`) or changed
     (`~`), with its lines, and records and fields when asked for, written
     whole.
   - `dirs`: a `file` record per path that differs, a changed file's `hunk`
     records after it, carrying its path. A directory only in one tree is
     one record. Renames are not looked for: a renamed file is a path only
     in A and a path only in B.

   Reserved and not written yet
   ([#170](https://github.com/rubtsov-stan/rift/issues/170)): a text
   line's `moved` and `truncated`, a key's `key_truncated` and
   `fields_more`, and renames in directory mode.
4. `error`, if the run fails after the header, with `message`, the line
   Rift prints to standard error, and `code`, as in the
   [protocol](../protocol.md#errors) where one fits: -32003 the budget
   refused (with `data`), -32007 a read failed or a path could not be
   compared, -32010 an input that cannot be compared as asked, such as a
   duplicate key, -32603 anything else.
5. `footer`: the exit status (0 identical, 1 different, 2 trouble) and the
   totals. A stream without a footer was cut off.

Conventions, as in `rift serve` and `rift-mcp`: lines are 1-based, a range is
`{"start": s, "count": n}` (an empty range sits before `start`), every
integer is below 2^53, and optional flags that would be `false` are left out.

Stability: once the preview ends, changes within v1 only add (new optional fields, record types,
values); a consumer ignores what it does not know. Anything else is v2.

The schemas are JSON Schema (draft 2020-12), one file per record type, with
shared definitions in `defs.json`. `examples/` holds a stream for each mode.
`node scripts/check-output-schema.js` checks every example against the
schemas and against the rules a schema cannot state (record order, edit runs
covering their ranges, footer totals matching the records); CI runs it.
