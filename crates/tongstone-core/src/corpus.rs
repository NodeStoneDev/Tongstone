// Copyright (c) Nodestone contributors
// SPDX-License-Identifier: Apache-2.0

//! The file set every cell downloads.
//!
//! A measurement is only comparable if every cell moves the same bytes, so the
//! corpus is resolved once — from a torrent hash through the Nodestone SDK —
//! and then handed to both engines unchanged.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::source::{SourceFilter, SourceMap};

/// One file in the corpus.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CorpusFile {
    /// Torrent-relative path, `<host>/<path>`; also the on-disk layout.
    pub rel_path: String,
    /// Declared size in bytes.
    pub size: i64,
    /// Nodestone file id, which the SDK's batch API accepts.
    pub nsfid: Option<String>,
    /// Origin URL as recorded by the torrent, when it had one.
    pub orig_url: Option<String>,
}

/// The resolved file set plus the torrent's source map.
#[derive(Debug, Clone)]
pub struct Corpus {
    /// Human label, e.g. `minecraft-1.20-full`.
    pub label: String,
    /// The torrent this came from.
    pub torrenthash: String,
    /// The cached `.torrent` file, needed for the mirror mapping.
    pub torrent_file: PathBuf,
    /// Files to download, in a stable order.
    pub files: Vec<CorpusFile>,
    /// Origin/mirror mapping for this torrent.
    pub sources: SourceMap,
}

impl Corpus {
    /// Total payload in bytes.
    pub fn total_bytes(&self) -> i64 {
        self.files.iter().map(|f| f.size).sum()
    }

    /// Number of files.
    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// True when the corpus has no files.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// How many files have no URL at all under `filter`.
    ///
    /// This is the honest denominator for a mirror-only run: a host that no
    /// mirror covers simply cannot be fetched that way, and reporting it as a
    /// failure would compare two different file sets.
    pub fn uncovered(&self, filter: SourceFilter) -> usize {
        self.files
            .iter()
            .filter(|f| self.sources.is_uncovered(&f.rel_path, filter))
            .count()
    }

    /// The corpus restricted to files reachable under `filter`, which is what
    /// each cell actually attempts.
    pub fn reachable(&self, filter: SourceFilter) -> Corpus {
        let mut out = self.clone();
        out.files
            .retain(|f| !self.sources.is_uncovered(&f.rel_path, filter));
        out
    }

    /// Keeps at most `max_files` files spread evenly across the corpus, and
    /// at most `max_bytes` of payload.
    ///
    /// Sampling is by stride over the size-sorted order rather than by taking
    /// a prefix, because Minecraft version torrents mix a few hundred large
    /// libraries with thousands of tiny assets: a prefix would measure the
    /// wrong mix.
    pub fn sample(&self, max_files: Option<usize>, max_bytes: Option<i64>) -> Corpus {
        let mut out = self.clone();
        if max_files.is_none() && max_bytes.is_none() {
            return out;
        }

        let mut ordered: Vec<CorpusFile> = out.files.clone();
        ordered.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));

        let wanted_files = max_files.unwrap_or(ordered.len()).min(ordered.len());
        if wanted_files == 0 {
            out.files.clear();
            return out;
        }

        let stride = (ordered.len() as f64 / wanted_files as f64).max(1.0);
        let mut picked: Vec<CorpusFile> = Vec::with_capacity(wanted_files);
        let mut cursor = 0.0f64;
        while picked.len() < wanted_files && (cursor as usize) < ordered.len() {
            picked.push(ordered[cursor as usize].clone());
            cursor += stride;
        }
        if picked.is_empty() {
            picked.push(ordered[0].clone());
        }

        if let Some(budget) = max_bytes {
            let mut used = 0i64;
            picked.retain(|f| {
                if used + f.size > budget && used > 0 {
                    return false;
                }
                used += f.size;
                true
            });
        }

        out.files = picked;
        out
    }

    /// Builds a corpus from an already-resolved torrent.
    pub fn from_resolved(
        label: impl Into<String>,
        torrenthash: impl Into<String>,
        torrent_file: &Path,
        files: Vec<CorpusFile>,
    ) -> Result<Corpus> {
        let sources = SourceMap::from_torrent_file(torrent_file)?;
        if files.is_empty() {
            return Err(Error::Data("torrent has no real files".into()));
        }
        Ok(Corpus {
            label: label.into(),
            torrenthash: torrenthash.into(),
            torrent_file: torrent_file.to_path_buf(),
            files,
            sources,
        })
    }

    /// A short human summary, e.g. `487 files, 51.3 MiB`.
    pub fn summary(&self) -> String {
        format!(
            "{} files, {}",
            self.files.len(),
            crate::report::human_bytes(self.total_bytes())
        )
    }
}
