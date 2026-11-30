// Copyright (c) Nodestone contributors
// SPDX-License-Identifier: Apache-2.0

//! Tests for the matrix shape, corpus sampling and report formatting.
//!
//! These run without a network or an SDK build: they cover the parts that
//! decide *what* is measured, which is where a benchmark usually goes wrong.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use tongstone_core::corpus::{Corpus, CorpusFile};
use tongstone_core::matrix::{Cell, Engine, Matrix, RunOutcome, Settings};
use tongstone_core::report::{human_bytes, human_rate, Report};
use tongstone_core::source::{SourceFilter, SourceMap};

fn corpus_with(sizes: &[i64]) -> Corpus {
    let files = sizes
        .iter()
        .enumerate()
        .map(|(i, size)| CorpusFile {
            rel_path: format!("resources.download.minecraft.net/{i:02x}/file{i}"),
            size: *size,
            nsfid: Some(format!("nsfid-{i}")),
            orig_url: None,
        })
        .collect();
    let mut mirrors = BTreeMap::new();
    mirrors.insert(
        "resources.download.minecraft.net".to_string(),
        vec!["https://bmclapi2.bangbang93.com/assets".to_string()],
    );
    Corpus {
        label: "test-full".into(),
        torrenthash: "a".repeat(64),
        torrent_file: PathBuf::from("test.torrent"),
        files,
        sources: SourceMap {
            schemes: vec!["https".into()],
            mirrors,
        },
    }
}

fn outcome(engine: Engine, threads: usize, filter: SourceFilter, mib: f64) -> RunOutcome {
    let bytes = (mib * 1024.0 * 1024.0) as u64;
    RunOutcome {
        engine,
        threads: Some(threads),
        filter,
        bytes,
        files_ok: 10,
        files_failed: 0,
        files_total: 10,
        skipped_uncovered: 0,
        elapsed: Duration::from_secs(1),
        error: None,
    }
}

#[test]
fn the_full_matrix_has_twenty_four_cells() {
    let matrix = Matrix::full(corpus_with(&[1024; 4]), Settings::default());
    assert_eq!(matrix.len(), 24);

    // Every (engine, level, filter) triple appears exactly once.
    let mut seen = std::collections::HashSet::new();
    for cell in &matrix.cells {
        assert!(seen.insert(*cell), "duplicate cell {cell}");
    }
    assert_eq!(seen.len(), 24);
}

#[test]
fn each_engine_runs_its_own_parallelism_levels() {
    let matrix = Matrix::full(corpus_with(&[1024; 4]), Settings::default());
    let levels = |engine: Engine| -> Vec<usize> {
        let mut v: Vec<usize> = matrix
            .cells
            .iter()
            .filter(|c| c.engine == engine)
            .map(|c| c.threads)
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    };
    assert_eq!(levels(Engine::Plain), vec![1, 32, 64, 128]);
    assert_eq!(levels(Engine::Nodestone), vec![3, 32, 64, 128]);
}

#[test]
fn narrowing_keeps_only_the_requested_cells() {
    let matrix = Matrix::full(corpus_with(&[1024; 4]), Settings::default())
        .narrowed(&[Engine::Plain], &[SourceFilter::OriginOnly]);
    assert_eq!(matrix.len(), 4);
    assert!(matrix
        .cells
        .iter()
        .all(|c| c.engine == Engine::Plain && c.filter == SourceFilter::OriginOnly));

    let none = Matrix::full(corpus_with(&[1024; 4]), Settings::default()).narrowed(&[], &[]);
    assert_eq!(none.len(), 24, "empty filters mean no restriction");
}

#[test]
fn cell_ids_are_stable_and_unique() {
    let matrix = Matrix::full(corpus_with(&[1024; 4]), Settings::default());
    let ids: Vec<String> = matrix.cells.iter().map(Cell::id).collect();
    assert!(ids.contains(&"ns-32-mirror".to_string()));
    assert!(ids.contains(&"plain-1-origin".to_string()));
    let unique: std::collections::HashSet<_> = ids.iter().collect();
    assert_eq!(unique.len(), ids.len());
}

#[test]
fn sampling_keeps_the_requested_count_and_spreads_the_pick() {
    let corpus = corpus_with(&(0..100).map(|i| (i + 1) as i64).collect::<Vec<_>>());
    let sampled = corpus.sample(Some(10), None);
    assert_eq!(sampled.len(), 10);
    // A stride over the sorted order must not collapse onto the first files.
    assert!(sampled.files.last().unwrap().rel_path > sampled.files[0].rel_path);
    // A prefix would stop at the ten smallest files; a stride has to reach
    // deep into the size range.
    let largest = sampled.files.iter().map(|f| f.size).max().unwrap();
    assert!(
        largest > 50,
        "sample looks like a prefix: max size {largest}"
    );
}

#[test]
fn sampling_respects_the_byte_budget() {
    let corpus = corpus_with(&[1000; 100]);
    let sampled = corpus.sample(None, Some(5500));
    assert!(sampled.total_bytes() <= 5500);
    assert!(sampled.len() >= 5);
}

#[test]
fn sampling_without_limits_is_the_identity() {
    let corpus = corpus_with(&[1, 2, 3, 4]);
    assert_eq!(corpus.sample(None, None).len(), corpus.len());
}

#[test]
fn uncovered_files_are_reported_not_silently_dropped() {
    let mut corpus = corpus_with(&[1024; 4]);
    corpus.files.push(CorpusFile {
        rel_path: "piston-data.mojang.com/v1/objects/ab/server.jar".into(),
        size: 2048,
        nsfid: Some("nsfid-server".into()),
        orig_url: None,
    });

    assert_eq!(corpus.uncovered(SourceFilter::OriginOnly), 0);
    assert_eq!(corpus.uncovered(SourceFilter::MirrorOnly), 1);
    assert_eq!(corpus.reachable(SourceFilter::MirrorOnly).len(), 4);
    assert_eq!(corpus.reachable(SourceFilter::Both).len(), 5);
}

#[test]
fn report_keeps_the_best_round_per_cell() {
    let corpus = corpus_with(&[1024; 4]);
    let settings = Settings {
        rounds: 2,
        ..Settings::default()
    };
    let outcomes = vec![
        outcome(Engine::Plain, 1, SourceFilter::OriginOnly, 1.0),
        outcome(Engine::Plain, 1, SourceFilter::OriginOnly, 3.0),
        outcome(Engine::Plain, 1, SourceFilter::Both, 2.0),
        outcome(Engine::Plain, 1, SourceFilter::Both, 1.0),
    ];
    let report = Report::from_outcomes(&corpus, &settings, outcomes);
    assert_eq!(report.rows.len(), 2, "one row per cell, not per round");
    let origin = report
        .rows
        .iter()
        .find(|r| r.cell == "plain-1-origin")
        .unwrap();
    assert_eq!(origin.mib_per_second, Some(3.0));
    assert_eq!(report.rounds_detail.len(), 4);
}

#[test]
fn failed_cells_do_not_get_a_rate() {
    let mut failed = outcome(Engine::Nodestone, 32, SourceFilter::MirrorOnly, 0.0);
    failed.error = Some("stalled".into());
    let report =
        Report::from_outcomes(&corpus_with(&[1024; 4]), &Settings::default(), vec![failed]);
    let row = &report.rows[0];
    assert_eq!(row.mib_per_second, None);
    assert!(!row.complete);
    assert_eq!(row.error.as_deref(), Some("stalled"));
}

#[test]
fn speedups_compare_against_origin_only() {
    let corpus = corpus_with(&[1024; 4]);
    let outcomes = vec![
        outcome(Engine::Nodestone, 32, SourceFilter::OriginOnly, 2.0),
        outcome(Engine::Nodestone, 32, SourceFilter::MirrorOnly, 3.0),
        outcome(Engine::Nodestone, 32, SourceFilter::Both, 6.0),
    ];
    let text = Report::from_outcomes(&corpus, &Settings::default(), outcomes).speedups();
    assert!(
        text.contains("3.00x"),
        "both at 6 vs origin at 2 is 3x: {text}"
    );
}

#[test]
fn byte_and_rate_formatting_do_not_hide_small_values() {
    assert_eq!(human_bytes(512), "512 B");
    assert_eq!(human_bytes(1536), "1.5 KiB");
    assert_eq!(human_bytes(1024 * 1024 * 3 / 2), "1.5 MiB");
    assert!(human_rate(2.5).ends_with("MiB/s"));
    // A slow cell must not print "0.00 MiB/s".
    assert_eq!(human_rate(0.005), "5.1 KiB/s");
}

#[test]
fn json_report_round_trips_the_rows() {
    let corpus = corpus_with(&[1024; 4]);
    let report = Report::from_outcomes(
        &corpus,
        &Settings::default(),
        vec![outcome(Engine::Plain, 32, SourceFilter::Both, 1.5)],
    );
    let json = report.to_json();
    let value: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(value["rows"][0]["cell"], "plain-32-both");
    assert_eq!(value["corpus_files"], 4);
}
