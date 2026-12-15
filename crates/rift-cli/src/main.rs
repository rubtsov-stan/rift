//! Command-line entry point for Rift.
#![deny(unsafe_code)]

mod dir;
mod full;
mod gitdiff;
mod keyed;
mod lfs;
mod ndjson;
mod serve;
mod source;
mod summary;

use std::process::ExitCode;
use std::sync::Arc;

use clap::Parser;
use rift_core::alloc::CountingAlloc;
use rift_core::unified::DEFAULT_CONTEXT;
use rift_core::{Budget, Bytes, Source};
use rift_diff::{Args, Command, FULL_DIFF_MEM, Format};

use crate::source::{open, shown};

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

/// Heap kept out of the budget for what it does not count: parsing the
/// command line, standard output's buffers, error and advice messages,
/// thread records, and the heap of rayon's global pool, which the scan
/// and the skeleton use. The pool grows with its thread count, so the
/// reserve has a part per thread the run may use, a function of `--mem`
/// alone; see [`rift_core::budget::threads`]. Key mode runs its passes on
/// a pool of its own, held in the budget, and never starts rayon's, so it
/// keeps only [`RESERVE`].
///
/// Sized from a trace of every allocation on macOS, 8 threads (1 to 32
/// for the pool), at `--mem` 1 to 12M in every mode, refusals and error
/// exits included: at most 30 KiB outside the pool and 7.5 KiB per pool
/// thread, rounded up to 1.5 times that. `tests/small_budget_heap.rs` and
/// the small budgets of `bench/ci-mem.sh` fail when an untracked
/// allocation outgrows it.
const RESERVE: Bytes = Bytes(48 << 10);
/// The reserve's part per thread; see [`RESERVE`].
const RESERVE_PER_THREAD: Bytes = Bytes(12 << 10);

/// The heap `--mem mem` keeps out of the budget for a run that uses
/// rayon's global pool, or for one that does not.
fn reserve(mem: Bytes, global_pool: bool) -> Bytes {
    let threads = if global_pool {
        rift_core::budget::threads(mem) as u64
    } else {
        0
    };
    Bytes(RESERVE.0 + RESERVE_PER_THREAD.0 * threads)
}

/// The budget of a run under `--mem mem`: what is left after
/// [`reserve`], split into the two halves. A run that uses rayon's global
/// pool starts it here, with no more threads than the reserve pays for.
fn budget(mem: Bytes, global_pool: bool) -> Budget {
    if global_pool {
        rift_core::budget::start_pool(mem);
    }
    Budget::new(Bytes(mem.0.saturating_sub(reserve(mem, global_pool).0)))
}

/// `rift tui A B` is `rift -i A B`. With fewer than two more arguments
/// `tui` is a file name: `rift tui other` diffs a file called `tui`.
fn tui_alias(mut args: Vec<std::ffi::OsString>) -> Vec<std::ffi::OsString> {
    if args.len() >= 4 && args[1] == "tui" {
        args[1] = "-i".into();
    }
    args
}

fn run(args: &Args) -> anyhow::Result<ExitCode> {
    let (Some(path_a), Some(path_b)) = (&args.a, &args.b) else {
        unreachable!("clap requires both files when no subcommand is given");
    };
    let json = args.format == Format::Ndjson;
    anyhow::ensure!(
        json || !(args.text || args.offsets),
        "--text and --offsets go with --format ndjson"
    );
    anyhow::ensure!(
        !(args.text || args.offsets) || (args.key.is_none() && !args.summary),
        "--text and --offsets add to the hunks of a line diff, which --key and --summary do not write"
    );
    let show = ndjson::Show {
        text: args.text,
        offsets: args.offsets,
        context: args.context.unwrap_or(DEFAULT_CONTEXT),
    };
    let (dir_a, dir_b) = (path_a.is_dir(), path_b.is_dir());
    if dir_a || dir_b {
        anyhow::ensure!(
            dir_a && dir_b,
            "{} and {}: give two files or two directories",
            shown(path_a),
            shown(path_b)
        );
        anyhow::ensure!(
            args.key.is_none() && !args.interactive,
            "--key and -i compare two files, not directories"
        );
        let opts = dir::Opts {
            summary: args.summary,
            moves: !args.no_moves,
            stats: args.stats,
            json: json.then_some(show),
        };
        let inputs = [ndjson::Input::Dir(path_a), ndjson::Input::Dir(path_b)];
        return streamed(args, "dirs", inputs, |s| {
            dir::run(path_a, path_b, args.mem, &opts, s)
        });
    }
    let a = open(path_a)?;
    let b = open(path_b)?;
    let inputs = [
        ndjson::Input::File(path_a, a.len()),
        ndjson::Input::File(path_b, b.len()),
    ];
    if let Some(spec) = &args.key {
        return streamed(args, "key", inputs, |json| {
            let show = keyed::Show {
                records: args.show_records,
                fields: args.show_fields || args.fields.is_some(),
                only: args.fields.as_deref(),
                json,
            };
            keyed::run(&a, &b, [path_a, path_b], spec, args.mem, args.stats, show)
        });
    }
    if args.summary {
        return streamed(args, "lines", inputs, |s| {
            summary::run(&a, &b, args.mem, !args.no_moves, s)
        });
    }
    let files = full::Files {
        a: Arc::new(a),
        b: Arc::new(b),
        path_a,
        path_b,
        moves: !args.no_moves,
    };
    if args.interactive {
        return full::interactive(&files, args.mem);
    }
    streamed(args, "lines", inputs, |s| match s {
        Some(s) => full::ndjson(&files, args.mem, show, args.stats, s),
        None => full::unified(&files, args.mem, args.stats),
    })
}

/// Runs `run`, with a `rift-diff/v1` stream of `mode` to start with
/// `--format ndjson`; see [`ndjson::stream`].
fn streamed(
    args: &Args,
    mode: &'static str,
    [a, b]: [ndjson::Input<'_>; 2],
    run: impl FnOnce(Option<&ndjson::Stream<'_>>) -> anyhow::Result<ExitCode>,
) -> anyhow::Result<ExitCode> {
    if args.format != Format::Ndjson {
        return run(None);
    }
    // Equal lines around a hunk, in the modes that write hunks.
    let hunks = args.key.is_none() && !args.summary;
    let head = ndjson::Header {
        mode,
        summary: args.summary,
        key: args.key.as_ref().map(keyed::spec_text),
        mem: args.mem,
        context: hunks.then(|| args.context.unwrap_or(DEFAULT_CONTEXT)),
        a,
        b,
    };
    ndjson::stream(&head, |e| message(e, args), |s| run(Some(s)))
}

/// The error line printed after `rift: `, with a `--mem` to rerun with
/// when the budget refused.
fn message(err: &anyhow::Error, args: &Args) -> String {
    match mem_advice(
        err,
        args.mem,
        args.key.is_none(),
        args.key.is_none() && !args.summary,
    ) {
        Some(advice) => format!("{err:#}; {advice}"),
        None => format!("{err:#}"),
    }
}

fn main() -> ExitCode {
    let args = Args::parse_from(tui_alias(std::env::args_os().collect()));
    match &args.command {
        Some(Command::Serve(cli)) => return serve::main(cli),
        Some(Command::GitDiff(cli)) => return gitdiff::main(cli),
        None => {}
    }
    match run(&args) {
        Ok(code) => code,
        // Exit as a shell reports a `diff` killed by SIGPIPE: 128 + 13.
        Err(err) if broken_pipe(&err) => ExitCode::from(141),
        Err(err) => {
            eprintln!("rift: {}", message(&err, &args));
            if args.stats {
                eprintln!("{}", summary::peak_heap(args.mem));
            }
            ExitCode::from(2)
        }
    }
}

/// The output's reader went away, as in `rift a b | head`. Rust ignores
/// SIGPIPE, so this arrives as a failed write, and every write to standard
/// output reports it as [`rift_core::Error::Write`].
fn broken_pipe(err: &anyhow::Error) -> bool {
    err.chain()
        .any(|e| matches!(e.downcast_ref(), Some(rift_core::Error::Write(w)) if w.kind() == std::io::ErrorKind::BrokenPipe))
}

/// For a budget refusal, a `--mem` to rerun with: what
/// [`rift_core::BudgetExceeded::mem_advice`] asks of the budget, plus the reserve.
/// A `full_diff` is advised at least [`FULL_DIFF_MEM`], which it needs
/// whatever the refusal asks for. The advice covers what the refused
/// step needed; a later step can ask for more.
fn mem_advice(
    err: &anyhow::Error,
    mem: Bytes,
    global_pool: bool,
    full_diff: bool,
) -> Option<String> {
    let refusal = ndjson::budget_refusal(err)?;
    let need = refusal.mem_advice(Bytes(mem.0.saturating_sub(reserve(mem, global_pool).0)))?;
    // The reserve grows with `--mem` up to its largest, so the reserve of
    // `need` plus the largest covers the `--mem` advised.
    let most = reserve(Bytes(u64::MAX), global_pool);
    let reserve = reserve(Bytes(need.0.saturating_add(most.0)), global_pool);
    // The reserve is taken out of `mem` before the core doubles it, so
    // double the whole figure here.
    let floor = if full_diff { FULL_DIFF_MEM.0 } else { 0 };
    let advised = need
        .0
        .checked_add(reserve.0)?
        .max(mem.0.checked_mul(2)?)
        .max(floor);
    Some(format!("rerun with --mem {}", Bytes(advised).to_mem_arg()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rift_core::BudgetExceeded;

    fn alias(args: &[&str]) -> Vec<String> {
        tui_alias(args.iter().map(Into::into).collect())
            .into_iter()
            .map(|a| a.into_string().unwrap())
            .collect()
    }

    #[test]
    fn tui_is_interactive_unless_it_is_a_file() {
        assert_eq!(alias(&["rift", "tui", "a", "b"]), ["rift", "-i", "a", "b"]);
        assert_eq!(alias(&["rift", "tui", "other"]), ["rift", "tui", "other"]);
        assert_eq!(alias(&["rift", "a", "tui", "b"]), ["rift", "a", "tui", "b"]);
        let args = Args::parse_from(alias(&["rift", "tui", "--mem", "1G", "a", "b"]));
        assert!(args.interactive);
    }

    #[test]
    fn a_budget_refusal_names_a_mem_to_rerun_with() {
        let refusal = |half, requested, available| {
            anyhow::Error::from(rift_core::Error::Budget(BudgetExceeded {
                half,
                requested: Bytes(requested),
                available: Bytes(available),
            }))
        };
        let mem = Bytes(Bytes::mib(7).0 + reserve(Bytes::mib(7), true).0);
        // 3.5 MiB per half, 0.5 MiB of it free: 3 MiB held, 5 MiB needed,
        // and the reserve on top.
        let err = refusal(rift_core::Half::Refine, 8 << 20, 512 << 10);
        let advised = format!(
            "rerun with --mem {}",
            Bytes(Bytes::mib(22).0 + reserve(Bytes::mib(22), true).0).to_mem_arg()
        );
        assert_eq!(mem_advice(&err, mem, true, false), Some(advised));
        let err = err.context("the changes printed above are incomplete");
        assert!(
            mem_advice(&err, mem, true, false).is_some(),
            "found under a context"
        );
        // A need under twice `mem` is advised as twice `mem`.
        let err = refusal(rift_core::Half::Refine, 2 << 20, 512 << 10);
        let advised = format!("rerun with --mem {}", Bytes(2 * mem.0).to_mem_arg());
        assert_eq!(mem_advice(&err, mem, true, false), Some(advised));
        // A full diff is never advised less than it needs; other modes are.
        let tiny = Bytes(64 << 10);
        let err = refusal(rift_core::Half::Skeleton, 40 << 10, 0);
        assert_eq!(
            mem_advice(&err, tiny, true, true),
            Some(format!("rerun with --mem {}", FULL_DIFF_MEM.to_mem_arg()))
        );
        assert_eq!(
            mem_advice(&err, tiny, true, false),
            Some("rerun with --mem 144K".into())
        );
        let fits = refusal(rift_core::Half::Skeleton, 10, 20);
        assert_eq!(mem_advice(&fits, mem, true, false), None);
        assert_eq!(
            mem_advice(&anyhow::anyhow!("other"), mem, true, false),
            None
        );
    }
}
