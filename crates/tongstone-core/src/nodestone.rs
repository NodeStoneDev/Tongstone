// Copyright (c) Nodestone contributors
// SPDX-License-Identifier: Apache-2.0

//! The `ns` engine: the Nodestone SDK, i.e. libtorrent with the NCP web-seed
//! extension.
//!
//! Everything BitTorrent-shaped lives in the SDK; this module only translates a
//! [`Corpus`] into an SDK batch, sets the two knobs the matrix varies
//! (concurrent web seeds and the source filter), and times the result. That is
//! the whole point of reusing the client crates instead of writing a downloader
//! from scratch: the engine under test is the one that ships.

use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

use nodestone_core::{Client, Config, FileRequest, Options};

use crate::corpus::Corpus;
use crate::error::{Error, Result};
use crate::matrix::{Engine, RunOutcome};
use crate::source::SourceFilter;

/// How one `ns` cell is set up.
#[derive(Debug, Clone)]
pub struct NsSetup {
    /// Directory for the SDK's manifest/torrent cache.
    pub cache_dir: std::path::PathBuf,
    /// Directory files are written into.
    pub download_dir: std::path::PathBuf,
    /// Concurrent web-seed connections, the engine's parallelism knob.
    pub web_seeds: usize,
    /// Which delivery paths the torrent may use.
    pub filter: SourceFilter,
}

/// Translates Tongstone's filter into the client crate's equivalent.
fn to_core_filter(filter: SourceFilter) -> nodestone_core::SourceFilter {
    match filter {
        SourceFilter::Both => nodestone_core::SourceFilter::Both,
        SourceFilter::MirrorOnly => nodestone_core::SourceFilter::MirrorOnly,
        SourceFilter::OriginOnly => nodestone_core::SourceFilter::OriginOnly,
    }
}

/// Runs the Nodestone arm of one matrix cell.
pub fn run(
    corpus: &Corpus,
    setup: &NsSetup,
    cancel: Arc<AtomicBool>,
    mut on_tick: impl FnMut(u64, u64),
) -> Result<RunOutcome> {
    let reachable = corpus.reachable(setup.filter);
    let skipped = corpus.len() - reachable.len();
    let total: u64 = reachable.files.iter().map(|f| f.size.max(0) as u64).sum();

    if reachable.is_empty() {
        return Err(Error::Usage(format!(
            "every file is unreachable under {}; there is nothing to measure",
            setup.filter
        )));
    }

    std::fs::create_dir_all(&setup.download_dir)
        .map_err(|e| Error::io(setup.download_dir.display(), e))?;
    std::fs::create_dir_all(&setup.cache_dir)
        .map_err(|e| Error::io(setup.cache_dir.display(), e))?;

    let mut config = Config::minecraft(&setup.cache_dir, &setup.download_dir);
    config.options = Options {
        enable_dht: Some(false),
        max_web_seed_connections: setup.web_seeds as i32,
        source_filter: to_core_filter(setup.filter),
        ..Options::default()
    };

    let mut client = Client::open(config).map_err(map_error)?;
    client.refresh_manifest().map_err(map_error)?;

    let delivery = client.get_torrent(&corpus.torrenthash).map_err(map_error)?;
    if delivery.meta.torrenthash != corpus.torrenthash {
        return Err(Error::Data(format!(
            "SDK resolved {} instead of {}",
            delivery.meta.torrenthash, corpus.torrenthash
        )));
    }

    let requests: Vec<FileRequest> = reachable
        .files
        .iter()
        .filter_map(|f| {
            let id = f.nsfid.clone().or_else(|| f.orig_url.clone())?;
            Some(FileRequest {
                nsfid_or_url: id,
                target_path: None,
            })
        })
        .collect();

    let started = Instant::now();
    let mut last_report = Instant::now();
    let mut reported = 0u64;
    let mut progress = |p: nodestone_core::Progress| {
        if last_report.elapsed() >= Duration::from_millis(500) {
            last_report = Instant::now();
            reported = p.bytes_done.max(0) as u64;
            on_tick(reported, total);
        }
    };

    let outcome = client
        .download_files(&requests, Some(&mut progress), Some(Arc::clone(&cancel)))
        .map_err(map_error)?;

    let elapsed = started.elapsed();
    // Trust the on-disk sizes over the SDK's running counter: a resumed or
    // partly cached file still counts as bytes moved for the plain engine, so
    // it has to for this one too.
    let bytes: u64 = outcome
        .files
        .iter()
        .map(|f| std::fs::metadata(&f.local_path).map_or(0, |m| m.len()))
        .sum();

    Ok(RunOutcome {
        engine: Engine::Nodestone,
        threads: Some(setup.web_seeds),
        filter: setup.filter,
        bytes: if bytes == 0 { reported } else { bytes },
        files_ok: outcome.files.len(),
        files_failed: outcome.failures.len(),
        files_total: reachable.len(),
        skipped_uncovered: skipped,
        elapsed,
        error: None,
    })
}

fn map_error(error: nodestone_core::Error) -> Error {
    Error::Sdk {
        code: error.code,
        message: format!("{}: {}", error.code_name, error.message),
    }
}

/// Reports what the linked SDK is, for `tongstone info`.
pub fn describe_sdk(sdk_dir: Option<&Path>) -> Vec<(String, String)> {
    vec![
        ("sdk version".to_string(), nodestone_core::sdk_version()),
        ("ncp version".to_string(), nodestone_core::ncp_version()),
        (
            "libtorrent".to_string(),
            nodestone_core::libtorrent_version(),
        ),
        (
            "sdk dir".to_string(),
            sdk_dir
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "(from the build)".to_string()),
        ),
    ]
}
