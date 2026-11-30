// Copyright (c) Nodestone contributors
// SPDX-License-Identifier: Apache-2.0

//! Reporting: human tables and machine-readable JSON.

use std::fmt::Write as _;

use serde::Serialize;

use crate::matrix::{RunOutcome, Settings};

/// Formats a byte count the way the rest of the NodeStone tooling does.
pub fn human_bytes(bytes: i64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Formats a throughput so a slow cell still shows a real number.
///
/// Two decimal places of MiB/s would print `0.00` for anything under ~10 KiB/s,
/// which reads like a bug rather than a measurement; below 0.1 MiB/s the value
/// switches to KiB/s.
pub fn human_rate(mib_per_second: f64) -> String {
    if mib_per_second >= 0.1 {
        format!("{mib_per_second:.2} MiB/s")
    } else {
        format!("{:.1} KiB/s", mib_per_second * 1024.0)
    }
}

/// One row of the summary table: a cell and its best result.
#[derive(Debug, Clone, Serialize)]
pub struct Row {
    /// Cell id, e.g. `ns-32-mirror`.
    pub cell: String,
    /// Throughput of the best round, MiB/s.
    pub mib_per_second: Option<f64>,
    /// Wall-clock seconds of the best round.
    pub seconds: f64,
    /// Files delivered.
    pub files_ok: usize,
    /// Files attempted.
    pub files_total: usize,
    /// Files the filter could not reach.
    pub skipped: usize,
    /// Whether the best round completed cleanly.
    pub complete: bool,
    /// Error text from the best attempt, if every round failed.
    pub error: Option<String>,
}

/// A whole run, ready to serialise.
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    /// Corpus label.
    pub torrent: String,
    /// Corpus size in bytes.
    pub corpus_bytes: i64,
    /// Corpus file count.
    pub corpus_files: usize,
    /// How many rounds per cell.
    pub rounds: usize,
    /// Per-cell rows, in matrix order.
    pub rows: Vec<Row>,
    /// Every individual round, for variance.
    pub rounds_detail: Vec<RunOutcome>,
}

impl Report {
    /// Builds a report from the raw round outcomes.
    pub fn from_outcomes(
        corpus: &crate::corpus::Corpus,
        settings: &Settings,
        outcomes: Vec<RunOutcome>,
    ) -> Report {
        let mut rows = Vec::new();
        let mut seen: Vec<String> = Vec::new();

        for outcome in &outcomes {
            let id = cell_id(outcome);
            if seen.contains(&id) {
                continue;
            }
            seen.push(id.clone());
            let same: Vec<&RunOutcome> = outcomes.iter().filter(|o| cell_id(o) == id).collect();
            let best = same
                .iter()
                .filter_map(|o| o.mib_per_second().map(|v| (v, *o)))
                .max_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));

            match best {
                Some((speed, o)) => rows.push(Row {
                    cell: id,
                    mib_per_second: Some(speed),
                    seconds: o.elapsed.as_secs_f64(),
                    files_ok: o.files_ok,
                    files_total: o.files_total,
                    skipped: o.skipped_uncovered,
                    complete: o.complete(),
                    error: None,
                }),
                None => rows.push(Row {
                    cell: id,
                    mib_per_second: None,
                    seconds: 0.0,
                    files_ok: 0,
                    files_total: same.first().map_or(0, |o| o.files_total),
                    skipped: same.first().map_or(0, |o| o.skipped_uncovered),
                    complete: false,
                    error: same
                        .iter()
                        .find_map(|o| o.error.clone())
                        .or_else(|| Some("no successful round".to_string())),
                }),
            }
        }

        Report {
            torrent: corpus.label.clone(),
            corpus_bytes: corpus.total_bytes(),
            corpus_files: corpus.len(),
            rounds: settings.rounds,
            rows,
            rounds_detail: outcomes,
        }
    }

    /// A fixed-width table, one row per cell.
    pub fn table(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "{}: {} files, {}",
            self.torrent,
            self.corpus_files,
            human_bytes(self.corpus_bytes)
        );
        let _ = writeln!(
            out,
            "{:<18} {:>12} {:>9} {:>11} {:>7}",
            "cell", "rate", "seconds", "files", "skipped"
        );
        let _ = writeln!(out, "{}", "-".repeat(58));
        for row in &self.rows {
            let speed = row
                .mib_per_second
                .map(human_rate)
                .unwrap_or_else(|| "-".to_string());
            let files = format!("{}/{}", row.files_ok, row.files_total);
            let flag = if row.error.is_some() {
                " failed"
            } else if !row.complete {
                " partial"
            } else {
                ""
            };
            let _ = writeln!(
                out,
                "{:<18} {:>12} {:>9.1} {:>11} {:>7}{}",
                row.cell, speed, row.seconds, files, row.skipped, flag
            );
        }
        out
    }

    /// The largest speed-up of `filter` over origin-only, per engine and
    /// parallelism step, as a short table.
    ///
    /// This is the question the whole matrix exists to answer, so it gets its
    /// own view rather than being left to the reader to derive.
    pub fn speedups(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "{:<10} {:>6} {:>10} {:>10} {:>8}",
            "engine", "level", "origin", "best", "gain"
        );
        let _ = writeln!(out, "{}", "-".repeat(48));

        let mut keys: Vec<(String, String)> = Vec::new();
        for row in &self.rows {
            let mut parts = row.cell.rsplitn(2, '-');
            let _ = parts.next();
            if let Some(prefix) = parts.next() {
                let key = prefix.to_string();
                if !keys.iter().any(|(k, _)| *k == key) {
                    keys.push((key, row.cell.clone()));
                }
            }
        }
        for (prefix, _) in keys {
            let origin = self
                .rows
                .iter()
                .find(|r| r.cell == format!("{prefix}-origin"))
                .and_then(|r| r.mib_per_second);
            let best = self
                .rows
                .iter()
                .filter(|r| r.cell.starts_with(&format!("{prefix}-")))
                .filter_map(|r| r.mib_per_second)
                .fold(None::<f64>, |acc, v| Some(acc.map_or(v, |a| a.max(v))));
            let gain = match (origin, best) {
                (Some(o), Some(b)) if o > 0.0 => format!("{:.2}x", b / o),
                _ => "-".to_string(),
            };
            let _ = writeln!(
                out,
                "{:<10} {:>6} {:>10} {:>10} {:>8}",
                prefix,
                "",
                origin
                    .map(|v| format!("{v:.2}"))
                    .unwrap_or_else(|| "-".into()),
                best.map(|v| format!("{v:.2}"))
                    .unwrap_or_else(|| "-".into()),
                gain
            );
        }
        out
    }

    /// Machine-readable JSON.
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|e| format!("{{\"error\":\"{e}\"}}"))
    }
}

fn cell_id(outcome: &RunOutcome) -> String {
    format!(
        "{}-{}-{}",
        outcome.engine.label(),
        outcome.threads.unwrap_or(0),
        outcome.filter.label()
    )
}
