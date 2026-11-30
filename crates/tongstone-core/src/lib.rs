// Copyright (c) Nodestone contributors
// SPDX-License-Identifier: Apache-2.0

//! Throughput matrix benchmark for Nodestone delivery.
//!
//! Tongstone answers one question — how fast can these bytes arrive, and does
//! the answer change when several HTTP sources are allowed to compete? — by
//! running the same file set through two engines:
//!
//! * [`plain`] — an ordinary parallel HTTP downloader, one connection per
//!   worker thread.
//! * [`nodestone`] — the Nodestone SDK, i.e. libtorrent with the NCP web-seed
//!   extension, where the knob is how many web seeds may be connected at once.
//!
//! Each engine is crossed with a [`SourceFilter`] (origin only, mirror only, or
//! both) to give the matrix cells, and every cell downloads the *same* [`Corpus`]
//! so the numbers are comparable.
//!
//! [`SourceFilter`]: source::SourceFilter

#![warn(missing_docs)]

pub mod bencode;
pub mod corpus;
pub mod error;
pub mod matrix;
pub mod nodestone;
pub mod plain;
pub mod report;
pub mod source;

pub use corpus::{Corpus, CorpusFile};
pub use error::{Error, Result};
pub use matrix::{Cell, Engine, Matrix, RunOutcome, Settings};
pub use source::{SourceFilter, SourceMap};
