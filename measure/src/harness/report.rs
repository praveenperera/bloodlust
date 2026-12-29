//! JSON files and Markdown tables

use std::{fmt::Write as _, fs, path::Path};

use bloodlust_measure::{
    stats::{Comparison, Estimate, Spread},
    steps::Charge,
    storage::Kind,
    worker::Job,
};
use color_eyre::eyre::Result;
use serde::Serialize;

use super::{
    builds::{BuildResults, CostSpread, Size},
    counted::{CountedResults, Instructions},
    runtime::{Layout, Matchup, MatchupResult, RuntimeResults, Variant},
};

const MATCHUP_HEADER: &str = "| Candidate | Baseline CPU ns/op | Candidate CPU ns/op | CPU overhead [95% CI] | Added CPU ns/op [95% CI] | Overhead of the median chunk [95% CI] | Throughput change [95% CI] |";

/// Writes one indented JSON file
pub fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    Ok(fs::write(path, serde_json::to_vec_pretty(value)?)?)
}

/// Renders the runtime part, one table for each workload and number of workers
pub fn runtime_tables(results: &RuntimeResults) -> String {
    let mut text = String::new();
    for (job, layout, title) in [
        (Job::Frame, Layout::Aligned, "Frame"),
        (Job::Copy, Layout::Aligned, "Copy"),
        (Job::ExportDirect, Layout::Aligned, "Export"),
        (Job::Empty, Layout::Aligned, "Empty call, diagnostic only"),
        (
            Job::FrameInline,
            Layout::Aligned,
            "Inlined pixel loop, aligned functions",
        ),
        (
            Job::FrameInline,
            Layout::AlignedLoops,
            "Inlined pixel loop, aligned loops",
        ),
        (
            Job::FrameInline,
            Layout::Default,
            "Inlined pixel loop, default placement",
        ),
    ] {
        for workers in [1, 4] {
            let rows = results
                .matchups
                .iter()
                .filter(|result| {
                    let matchup = result.matchup;
                    (matchup.baseline.1, matchup.workers, matchup.layout) == (job, workers, layout)
                })
                .collect::<Vec<_>>();
            if rows.is_empty() {
                continue;
            }
            let plural = if workers == 1 { "" } else { "s" };
            line(
                &mut text,
                &format!("### {title}, {workers} worker{plural}\n"),
            );
            line(&mut text, MATCHUP_HEADER);
            line(&mut text, "|---|---|---|---|---|---|---|");
            for row in rows {
                line(&mut text, &matchup_row(row));
            }
            text.push('\n');
        }
    }

    line(&mut text, "### Start and preparation\n");
    line(
        &mut text,
        "| Measurement | Baseline | Candidate | Overhead [95% CI] | Difference [95% CI] |",
    );
    line(&mut text, "|---|---|---|---|---|");
    for (name, comparison) in [
        (
            "Process, plain against itself, ms",
            &results.startup_control_ms,
        ),
        ("Process, prepared main thread, ms", &results.startup_ms),
    ] {
        line(&mut text, &comparison_row(name, comparison));
    }
    line(
        &mut text,
        &format!(
            "\nFirst `prepare_counting` on a fresh thread: {} ns\n",
            spread(&results.prepare_ns)
        ),
    );

    text
}

/// Names a program and its workload in the group of its baseline
fn name((variant, job): (Variant, Job)) -> &'static str {
    match (variant, job) {
        (Variant::Plain, Job::ExportDirect) => "Direct against itself",
        (Variant::Plain, Job::ExportScoped) => "Scoped",
        (Variant::Plain, Job::Steps(Charge::Byte)) => "One tick per byte",
        (Variant::Plain, Job::Steps(Charge::Word)) => "One tick per word",
        (Variant::System, _) => "New lists, system allocator",
        (Variant::Plain, Job::Storage(_, kind)) => match kind {
            Kind::Fresh => "New lists, against itself",
            Kind::FreshTry => "New lists, `try_reserve` before each value",
            Kind::Reused => "Cleared and reused lists",
            Kind::FixedOrdinary => "`Scratch`, ordinary methods",
            Kind::FixedTry => "`Scratch`, `try_` methods",
            Kind::BumpScope => "`bump-scope`",
            Kind::RetainedHeap => "Kept lists on the heap, against themselves",
            Kind::RetainedHeapTry => "Kept lists on the heap, `try_reserve` before each value",
            Kind::RetainedFixed => "Kept lists in `Scratch`, ordinary methods",
            Kind::RetainedFixedTry => "Kept lists in `Scratch`, `try_` methods",
        },
        (Variant::Plain, _) => "Plain against itself",
        (Variant::Effects, _) => "`effects()` only",
        (Variant::Idle, _) => "Idle wrapper",
        (Variant::Zero, _) => "`no_alloc`",
        (Variant::Budget, _) => "`budget(...)`",
        (Variant::Nested, _) => "Nested guards",
    }
}

fn matchup_row(result: &MatchupResult) -> String {
    let name = name(result.matchup.candidate);
    let MatchupResult {
        cpu_ns,
        typical_cpu_ns,
        per_second,
        ..
    } = result;

    format!(
        "| {name} | {} | {} | {} | {} | {} | {} |",
        spread(&cpu_ns.baseline),
        spread(&cpu_ns.candidate),
        percent(&cpu_ns.overhead_percent),
        estimate(&cpu_ns.difference),
        percent(&typical_cpu_ns.overhead_percent),
        percent(&per_second.overhead_percent),
    )
}

/// Renders one table for each load, number of workers and layout
pub fn counted_tables(results: &CountedResults) -> String {
    let mut text = String::new();
    for group in results.matchups.chunk_by(|left, right| {
        let key = |result: &MatchupResult| {
            let Matchup {
                baseline,
                workers,
                layout,
                ..
            } = result.matchup;
            (baseline.1, workers, layout)
        };
        key(left) == key(right)
    }) {
        let Matchup {
            baseline: (_, job),
            workers,
            layout,
            ..
        } = group[0].matchup;
        let title = match job {
            Job::Steps(_) => "ASCII word scan".to_owned(),
            _ => format!("{job:?}"),
        };
        let plural = if workers == 1 { "" } else { "s" };
        line(
            &mut text,
            &format!("### {title}, {workers} worker{plural}, {layout:?}\n"),
        );
        line(&mut text, MATCHUP_HEADER);
        line(&mut text, "|---|---|---|---|---|---|---|");
        for row in group {
            line(&mut text, &matchup_row(row));
        }
        text.push('\n');
    }

    if results.instructions.is_empty() {
        return text;
    }
    line(&mut text, "### Instructions for each operation\n");
    line(&mut text, "| Load | Candidate | Instructions |");
    line(&mut text, "|---|---|---|");
    for Instructions { candidate, count } in &results.instructions {
        let load = match candidate.1 {
            Job::Storage(load, _) => format!("{load:?}"),
            Job::Steps(_) => "Word".to_owned(),
            job => format!("{job:?}"),
        };
        line(
            &mut text,
            &format!("| {load} | {} | {} |", name(*candidate), spread(count)),
        );
    }

    text.push('\n');
    text
}

/// Renders the build part
pub fn build_tables(results: &BuildResults) -> String {
    let mut text = String::new();
    for (title, metric) in [
        ("Process-tree CPU seconds", 0),
        ("Elapsed seconds", 1),
        ("Largest process, MiB", 2),
    ] {
        line(&mut text, &format!("### {title}\n"));
        line(
            &mut text,
            "| Build | Baseline | Candidate | Overhead [95% CI] | Difference [95% CI] |",
        );
        line(&mut text, "|---|---|---|---|---|");
        for comparison in &results.comparisons {
            let values = match metric {
                0 => &comparison.cpu_s,
                1 => &comparison.wall_s,
                _ => &comparison.peak_rss_mib,
            };
            line(&mut text, &comparison_row(&comparison.name, values));
        }
        text.push('\n');
    }

    line(&mut text, "### Building the checker\n");
    line(
        &mut text,
        "| Build | CPU s | Elapsed s | Largest process, MiB |",
    );
    line(&mut text, "|---|---|---|---|");
    for CostSpread {
        name,
        cpu_s,
        wall_s,
        peak_rss_mib,
    } in &results.checker
    {
        let row = [cpu_s, wall_s, peak_rss_mib].map(spread).join(" | ");
        line(&mut text, &format!("| {name} | {row} |"));
    }

    for (title, sizes) in [("Disk use", &results.disk), ("Programs", &results.programs)] {
        line(&mut text, &format!("\n### {title}\n"));
        line(&mut text, "| What | MiB |");
        line(&mut text, "|---|---|");
        for Size { name, bytes } in sizes {
            line(
                &mut text,
                &format!("| {name} | {:.2} |", *bytes as f64 / 1024.0 / 1024.0),
            );
        }
    }

    line(&mut text, "\n### Graph\n");
    line(
        &mut text,
        "| Profile | Nodes | Edges | Known contracts | Unknown contracts |",
    );
    line(&mut text, "|---|---|---|---|---|");
    for graph in &results.graphs {
        line(
            &mut text,
            &format!(
                "| {} | {} | {} | {} | {} |",
                graph.profile, graph.nodes, graph.edges, graph.known_roots, graph.unknown_roots
            ),
        );
    }

    text
}

fn comparison_row(name: &str, comparison: &Comparison) -> String {
    format!(
        "| {name} | {} | {} | {} | {} |",
        spread(&comparison.baseline),
        spread(&comparison.candidate),
        percent(&comparison.overhead_percent),
        estimate(&comparison.difference),
    )
}

/// Shows a median with its range
fn spread(spread: &Spread) -> String {
    let Spread { median, min, max } = spread;

    format!("{} ({}..{})", number(*median), number(*min), number(*max))
}

fn percent(estimate: &Estimate) -> String {
    let Estimate { median, low, high } = estimate;

    format!("{median:+.2}% [{low:+.2}, {high:+.2}]")
}

fn estimate(estimate: &Estimate) -> String {
    let Estimate { median, low, high } = estimate;

    format!("{median:+.2} [{low:+.2}, {high:+.2}]")
}

/// Keeps three or more significant digits without a long tail
fn number(value: f64) -> String {
    if value.abs() >= 1000.0 {
        format!("{value:.0}")
    } else if value.abs() >= 100.0 {
        format!("{value:.1}")
    } else {
        format!("{value:.2}")
    }
}

fn line(text: &mut String, line: &str) {
    // writing to a string cannot fail
    let _ = writeln!(text, "{line}");
}
