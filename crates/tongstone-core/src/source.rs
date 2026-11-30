// Copyright (c) Nodestone contributors
// SPDX-License-Identifier: Apache-2.0

//! Which HTTP sources a measurement may use, and how a file maps onto them.
//!
//! A Nodestone torrent names, for every file, its origin host and path in the
//! BitTorrent v2 file tree (`<host>/<path/elements>`), plus `ns-mirrors` in the
//! info dictionary, which says that some hosts can be served from a mirror
//! prefix instead. [`SourceMap`] turns that into concrete URLs for the plain
//! downloader, so both engines can be pointed at exactly the same bytes.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::bencode::{self, Value};
use crate::error::{Error, Result};

/// Which of a torrent's HTTP sources may be used.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum SourceFilter {
    /// Origin and mirrors compete. What a normal download does.
    #[default]
    Both,
    /// Only the `ns-mirrors` prefixes; origin hosts are never contacted.
    MirrorOnly,
    /// Only origin hosts; mirror prefixes are never contacted.
    OriginOnly,
}

impl SourceFilter {
    /// Every filter, in the order the matrix runs them.
    pub const ALL: [SourceFilter; 3] = [
        SourceFilter::OriginOnly,
        SourceFilter::MirrorOnly,
        SourceFilter::Both,
    ];

    /// The label used in reports and by `--sources`.
    pub fn label(self) -> &'static str {
        match self {
            SourceFilter::Both => "both",
            SourceFilter::MirrorOnly => "mirror",
            SourceFilter::OriginOnly => "origin",
        }
    }

    /// Parses a label, accepting a few obvious spellings.
    pub fn parse(text: &str) -> Result<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "both" | "all" => Ok(SourceFilter::Both),
            "mirror" | "mirrors" | "bmclapi" => Ok(SourceFilter::MirrorOnly),
            "origin" | "mojang" => Ok(SourceFilter::OriginOnly),
            other => Err(Error::Usage(format!(
                "unknown source filter {other:?}; expected origin, mirror or both"
            ))),
        }
    }
}

impl std::fmt::Display for SourceFilter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

/// How each origin host in a torrent is served.
#[derive(Debug, Clone, Default)]
pub struct SourceMap {
    /// Schemes the torrent says to use, e.g. `https`.
    pub schemes: Vec<String>,
    /// Origin host -> mirror prefixes that serve the same paths.
    pub mirrors: BTreeMap<String, Vec<String>>,
}

impl SourceMap {
    /// Reads `ns-schemes` and `ns-mirrors` out of a `.torrent` file.
    pub fn from_torrent_file(path: &std::path::Path) -> Result<Self> {
        let data = std::fs::read(path).map_err(|e| Error::io(path.display(), e))?;
        Self::from_torrent_bytes(&data)
    }

    /// Reads `ns-schemes` and `ns-mirrors` out of `.torrent` file contents.
    pub fn from_torrent_bytes(data: &[u8]) -> Result<Self> {
        let root = bencode::decode(data)?;
        let info = root
            .get("info")
            .ok_or_else(|| Error::Data("torrent has no info dictionary".into()))?;

        let schemes = match info.get("ns-schemes").and_then(Value::as_list) {
            Some(items) => items
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.trim_end_matches("://").to_string()))
                .filter(|s| !s.is_empty())
                .collect(),
            None => Vec::new(),
        };

        let mut mirrors = BTreeMap::new();
        if let Some(dict) = info.get("ns-mirrors").and_then(Value::as_dict) {
            for (host, value) in dict {
                let host = String::from_utf8_lossy(host).to_string();
                let prefixes = match value.as_list() {
                    Some(items) => items
                        .iter()
                        .filter_map(|v| v.as_str().map(|s| s.trim_end_matches('/').to_string()))
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>(),
                    None => continue,
                };
                if !prefixes.is_empty() {
                    mirrors.insert(host, prefixes);
                }
            }
        }

        Ok(SourceMap { schemes, mirrors })
    }

    /// The schemes to build origin URLs with, falling back to `https`.
    pub fn effective_schemes(&self) -> Vec<String> {
        if self.schemes.is_empty() {
            vec!["https".to_string()]
        } else {
            self.schemes.clone()
        }
    }

    /// Every origin URL for a torrent-relative path such as
    /// `resources.download.minecraft.net/ab/abcdef`.
    ///
    /// Returns one entry per configured scheme.
    pub fn origin_urls(&self, rel_path: &str) -> Vec<String> {
        let Some((host, rest)) = split_rel_path(rel_path) else {
            return Vec::new();
        };
        self.effective_schemes()
            .into_iter()
            .map(|scheme| format!("{scheme}://{host}/{rest}"))
            .collect()
    }

    /// Every mirror URL for a torrent-relative path, or an empty vector when
    /// no mirror serves that host.
    pub fn mirror_urls(&self, rel_path: &str) -> Vec<String> {
        let Some((host, rest)) = split_rel_path(rel_path) else {
            return Vec::new();
        };
        match self.mirrors.get(host) {
            Some(prefixes) => prefixes
                .iter()
                .map(|prefix| format!("{prefix}/{rest}"))
                .collect(),
            None => Vec::new(),
        }
    }

    /// The URLs a worker is allowed to try for `rel_path` under `filter`.
    ///
    /// Order matters: the first entry is what the plain downloader tries
    /// first, and later entries are fallbacks.
    pub fn urls_for(&self, rel_path: &str, filter: SourceFilter) -> Vec<String> {
        let origins = self.origin_urls(rel_path);
        let mirrors = self.mirror_urls(rel_path);
        match filter {
            SourceFilter::OriginOnly => origins,
            SourceFilter::MirrorOnly => mirrors,
            SourceFilter::Both => {
                let mut all = origins;
                all.extend(mirrors);
                all
            }
        }
    }

    /// True when the filter leaves this path with no reachable URL at all,
    /// which happens for hosts no mirror covers under [`SourceFilter::MirrorOnly`].
    pub fn is_uncovered(&self, rel_path: &str, filter: SourceFilter) -> bool {
        self.urls_for(rel_path, filter).is_empty()
    }
}

fn split_rel_path(rel_path: &str) -> Option<(&str, &str)> {
    let trimmed = rel_path.trim_start_matches('/');
    let (host, rest) = trimmed.split_once('/')?;
    if host.is_empty() || rest.is_empty() {
        return None;
    }
    Some((host, rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map() -> SourceMap {
        let mut mirrors = BTreeMap::new();
        mirrors.insert(
            "libraries.minecraft.net".to_string(),
            vec!["https://bmclapi2.bangbang93.com/maven".to_string()],
        );
        SourceMap {
            schemes: vec!["https".to_string()],
            mirrors,
        }
    }

    #[test]
    fn origin_url_keeps_host_and_path() {
        let urls = map().origin_urls("libraries.minecraft.net/com/mojang/a.jar");
        assert_eq!(urls, ["https://libraries.minecraft.net/com/mojang/a.jar"]);
    }

    #[test]
    fn mirror_url_uses_the_prefix() {
        let urls = map().mirror_urls("libraries.minecraft.net/com/mojang/a.jar");
        assert_eq!(
            urls,
            ["https://bmclapi2.bangbang93.com/maven/com/mojang/a.jar"]
        );
    }

    #[test]
    fn mirror_only_yields_nothing_for_an_unmirrored_host() {
        let m = map();
        let path = "piston-data.mojang.com/v1/objects/abc/server.jar";
        assert!(m.urls_for(path, SourceFilter::MirrorOnly).is_empty());
        assert!(m.is_uncovered(path, SourceFilter::MirrorOnly));
        assert_eq!(m.urls_for(path, SourceFilter::OriginOnly).len(), 1);
        assert_eq!(m.urls_for(path, SourceFilter::Both).len(), 1);
    }

    #[test]
    fn both_lists_origin_first_then_mirrors() {
        let urls = map().urls_for("libraries.minecraft.net/a.jar", SourceFilter::Both);
        assert_eq!(
            urls,
            [
                "https://libraries.minecraft.net/a.jar",
                "https://bmclapi2.bangbang93.com/maven/a.jar"
            ]
        );
    }

    #[test]
    fn relative_paths_without_a_slash_are_ignored() {
        assert!(map().origin_urls("justahost").is_empty());
        assert!(map().origin_urls("/host").is_empty());
    }

    #[test]
    fn filter_labels_round_trip() {
        for f in SourceFilter::ALL {
            assert_eq!(SourceFilter::parse(f.label()).unwrap(), f);
        }
        assert_eq!(
            SourceFilter::parse("bmclapi").unwrap(),
            SourceFilter::MirrorOnly
        );
        assert_eq!(
            SourceFilter::parse("mojang").unwrap(),
            SourceFilter::OriginOnly
        );
        assert!(SourceFilter::parse("nope").is_err());
    }
}
