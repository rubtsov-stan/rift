+++
title = "rift --format ndjson: the diff as JSON lines"
description = "Rift's diff as JSON lines for jq and scripts: changed regions with 1-based ranges and edit runs, moved blocks, changed keys and totals."
weight = 12
[extra]
nav = "--format ndjson"
h1 = "--format ndjson"
lead = "The same diff, as records a script can read with jq instead of parsing @@ lines."
summary = "Changed regions, moves, keys and totals as JSON lines, for scripts and CI."
+++

```
rift --format ndjson a.sql b.sql > changes.ndjson
```

{{ term(name="format-ndjson", title="a.sql, b.sql: a 64 MiB pair") }}

Each line is one JSON object, and `t` says what it is:

- **`header`** comes first: the schema (`rift-diff/v1`), the Rift version, the arguments, `--mem`, and each file's path, size and modification time.
- **`move`** records list the [moved blocks](@/guide/moves.md), as two 1-based ranges of the same length. Rift finds them before it refines any region, so they all come before the first change.
- **`hunk`** records follow in file order, one per changed region: both ranges, `status` (`differs`, or `approx` with the reason), and the edit script as runs: `["=", 1]` keeps a line, `["-", 2]` deletes two lines of A, `["+", 3]` inserts three lines of B.
- **`footer`** comes last: line counts, the equal, differing and approximate regions, the moves, the peak heap and `exit`, the status Rift exits with. A stream without a footer was cut off.

The records are written as the diff is refined, so a reader can start before the run ends, and the run uses no more memory than the unified diff.

## Read it with jq

{{ term(name="format-ndjson-jq", title="where each region starts in B, and its size on each side") }}

By default a record holds ranges, not lines, so the output stays small: about 60 KB here, where the unified diff is 1.5 MB. A script reads the lines it needs from the files by range. `--offsets` adds each region's byte ranges and the bytes of each run, so a reader can seek straight to them.

## The lines themselves

`--text` adds the lines of each region, with `--context N` equal lines around them (3 by default):

{{ term(name="format-ndjson-text", title="the first changed lines, as text") }}

`text` is the line without its terminator, `bytes` its length in the file, and `eol` is `lf`, `crlf`, or `none` for a last line without a newline. Bytes that are not UTF-8 are replaced and the line gets `"lossy": true`; `bytes` still counts the original.

## Keys and directories

With [`--key`](@/guide/key-mode.md), each added, removed or changed key is a `key` record with its 1-based lines, and `--show-fields` and `--show-records` add the fields that differ and the records. Two [directories](@/guide/directories.md) give a `file` record per path that differs (`changed`, `only_a`, `only_b`, `type`, `symlink`), each changed file's hunks after it. Renamed files are not paired in this format: they are a path only in A and a path only in B.

## Errors

An error before the header, such as a missing file, goes to standard error only, as without `--format`. An error after it, such as a `--mem` too small, adds an `error` record with the message Rift prints and then a footer with `exit: 2`. The [exit status](@/guide/exit-codes.md) is the footer's.

## The schema

The format is a preview: field names may still change until phases (c) and (d) of [#161](https://github.com/rubtsov-stan/rift/issues/161) land. The JSON Schema of each record is in [docs/schema](https://github.com/rubtsov-stan/rift/tree/main/docs/schema), with an example stream for each mode. After the preview, changes within v1 only add: new optional fields, new record types. A reader should ignore what it does not know.
