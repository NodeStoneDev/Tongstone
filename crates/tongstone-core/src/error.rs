// Copyright (c) Nodestone contributors
// SPDX-License-Identifier: Apache-2.0

//! One error type for every failure mode.

use std::fmt;

/// A Tongstone result.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Everything that can go wrong while measuring.
#[derive(Debug)]
pub enum Error {
    /// A HTTP transfer failed.
    Http(String),
    /// A path could not be read or written.
    Io {
        /// The path involved.
        path: String,
        /// The underlying error.
        source: std::io::Error,
    },
    /// A torrent file could not be decoded.
    Bencode(String),
    /// The signed manifest or a torrent did not contain what was needed.
    Data(String),
    /// The Nodestone SDK reported an error.
    Sdk {
        /// The SDK's own error code.
        code: i32,
        /// The SDK's message.
        message: String,
    },
    /// The user asked for something that cannot be satisfied.
    Usage(String),
    /// A measurement was interrupted.
    Cancelled,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Http(m) => write!(f, "http: {m}"),
            Error::Io { path, source } => write!(f, "io: {path}: {source}"),
            Error::Bencode(m) => write!(f, "bencode: {m}"),
            Error::Data(m) => write!(f, "data: {m}"),
            Error::Sdk { code, message } => write!(f, "sdk error {code}: {message}"),
            Error::Usage(m) => write!(f, "usage: {m}"),
            Error::Cancelled => write!(f, "cancelled"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

impl Error {
    /// Wraps an IO error with the path that produced it.
    pub fn io(path: impl fmt::Display, source: std::io::Error) -> Self {
        Error::Io {
            path: path.to_string(),
            source,
        }
    }
}
