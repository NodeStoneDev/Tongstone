// Copyright (c) Nodestone contributors
// SPDX-License-Identifier: Apache-2.0

//! The `plain` engine: parallel HTTP GETs with no BitTorrent involved.
//!
//! This is the baseline a user would get from an ordinary downloader, kept as
//! simple as possible so the comparison is fair: `threads` worker threads, each
//! pulling files off a shared queue, one connection per file, no retries beyond
//! a fallback URL.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::corpus::Corpus;
use crate::error::{Error, Result};
use crate::matrix::{Engine, RunOutcome};
use crate::source::SourceFilter;

/// Runs the plain-HTTP arm of one matrix cell.
///
/// `threads` is the worker count; `filter` decides which URLs each worker may
/// use for its file. Returns throughput and failure counts.
pub fn run(
    corpus: &Corpus,
    threads: usize,
    filter: SourceFilter,
    out_dir: &Path,
    cancel: Arc<AtomicBool>,
    mut on_tick: impl FnMut(u64, u64),
) -> Result<RunOutcome> {
    let threads = threads.max(1);
    let reachable = corpus.reachable(filter);
    let total_bytes: u64 = reachable.files.iter().map(|f| f.size.max(0) as u64).sum();

    std::fs::create_dir_all(out_dir).map_err(|e| Error::io(out_dir.display(), e))?;

    let queue: Arc<Mutex<Vec<crate::corpus::CorpusFile>>> =
        Arc::new(Mutex::new(reachable.files.clone()));
    let bytes_done = Arc::new(AtomicU64::new(0));
    let failures = Arc::new(AtomicU64::new(0));
    let files_done = Arc::new(AtomicU64::new(0));

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(60))
        .user_agent(concat!("Tongstone/", env!("CARGO_PKG_VERSION")))
        .build();

    let started = Instant::now();
    let mut handles = Vec::with_capacity(threads);

    for _ in 0..threads {
        let queue = Arc::clone(&queue);
        let bytes_done = Arc::clone(&bytes_done);
        let failures = Arc::clone(&failures);
        let files_done = Arc::clone(&files_done);
        let cancel = Arc::clone(&cancel);
        let agent = agent.clone();
        let sources = reachable.sources.clone();
        let out_dir = out_dir.to_path_buf();

        handles.push(std::thread::spawn(move || {
            loop {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let Some(file) = queue.lock().map(|mut q| q.pop()).unwrap_or(None) else {
                    return;
                };

                let urls = sources.urls_for(&file.rel_path, filter);
                if urls.is_empty() {
                    failures.fetch_add(1, Ordering::Relaxed);
                    continue;
                }

                let dest = out_dir.join(&file.rel_path);
                if let Some(parent) = dest.parent() {
                    if std::fs::create_dir_all(parent).is_err() {
                        failures.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                }

                let mut written = 0u64;
                let mut ok = false;
                for url in urls {
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    match fetch_to(&agent, &url, &dest, &bytes_done, &cancel) {
                        Ok(n) => {
                            written = n;
                            ok = true;
                            break;
                        }
                        Err(_) => continue,
                    }
                }

                if ok {
                    files_done.fetch_add(1, Ordering::Relaxed);
                    // The incremental counter already accounted for the bytes as
                    // they arrived; correct it to the real size in case the
                    // server sent a shortened body.
                    let declared = file.size.max(0) as u64;
                    if written != declared {
                        if written < declared {
                            bytes_done.fetch_add(declared - written, Ordering::Relaxed);
                        } else {
                            bytes_done.fetch_sub(written - declared, Ordering::Relaxed);
                        }
                    }
                } else {
                    failures.fetch_add(1, Ordering::Relaxed);
                }
            }
        }));
    }

    // Report progress from this thread while the workers run: the callback
    // stays local, and the idle wait is also the join point.
    while !handles.iter().all(|h| h.is_finished()) {
        on_tick(bytes_done.load(Ordering::Relaxed), total_bytes);
        std::thread::sleep(Duration::from_millis(200));
    }
    on_tick(bytes_done.load(Ordering::Relaxed), total_bytes);

    for handle in handles {
        let _ = handle.join();
    }

    let elapsed = started.elapsed();
    let done = bytes_done.load(Ordering::Relaxed).min(total_bytes);

    Ok(RunOutcome {
        engine: Engine::Plain,
        threads: Some(threads),
        filter,
        bytes: done,
        files_ok: files_done.load(Ordering::Relaxed) as usize,
        files_failed: failures.load(Ordering::Relaxed) as usize,
        files_total: reachable.len(),
        skipped_uncovered: corpus.len() - reachable.len(),
        elapsed,
        error: None,
    })
}

fn fetch_to(
    agent: &ureq::Agent,
    url: &str,
    dest: &PathBuf,
    bytes_done: &AtomicU64,
    cancel: &AtomicBool,
) -> Result<u64> {
    let response = agent
        .get(url)
        .call()
        .map_err(|e| Error::Http(e.to_string()))?;
    let mut reader = response.into_reader();

    let tmp = dest.with_extension("tongstone-part");
    let mut file = std::fs::File::create(&tmp).map_err(|e| Error::io(tmp.display(), e))?;
    let mut buffer = vec![0u8; 64 * 1024];
    let mut written = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            drop(file);
            let _ = std::fs::remove_file(&tmp);
            return Err(Error::Cancelled);
        }
        let n = reader
            .read(&mut buffer)
            .map_err(|e| Error::Http(format!("reading {url}: {e}")))?;
        if n == 0 {
            break;
        }
        std::io::Write::write_all(&mut file, &buffer[..n])
            .map_err(|e| Error::io(tmp.display(), e))?;
        written += n as u64;
        bytes_done.fetch_add(n as u64, Ordering::Relaxed);
    }
    drop(file);
    std::fs::rename(&tmp, dest).map_err(|e| Error::io(dest.display(), e))?;
    Ok(written)
}
