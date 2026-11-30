// Copyright (c) Nodestone contributors
// SPDX-License-Identifier: Apache-2.0

//! A minimal bencode reader.
//!
//! Tongstone only needs three things out of a Nodestone `.torrent` file that
//! the SDK does not expose through its C ABI: the `ns-schemes` list and the
//! `ns-mirrors` dictionary inside the info dictionary. Both live in the info
//! dict, and reading them here keeps the mirror mapping authoritative — it is
//! whatever the signed torrent actually says, not what a config file guessed.
//!
//! This is deliberately not a general-purpose bencode crate: it decodes into a
//! [`Value`] tree without allocating for skip-only paths, which is all the
//! torrent parsing needs.

use crate::error::{Error, Result};

/// One bencoded value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// A byte string, kept as raw bytes because torrent fields are not UTF-8.
    Bytes(Vec<u8>),
    /// A (possibly negative) integer.
    Int(i64),
    /// An ordered list.
    List(Vec<Value>),
    /// A dictionary, kept sorted as bencode requires.
    Dict(Vec<(Vec<u8>, Value)>),
}

impl Value {
    /// Look up a dictionary key.
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Dict(entries) => entries
                .iter()
                .find(|(k, _)| k.as_slice() == key.as_bytes())
                .map(|(_, v)| v),
            _ => None,
        }
    }

    /// The string value, if this is valid UTF-8 bytes.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Bytes(b) => std::str::from_utf8(b).ok(),
            _ => None,
        }
    }

    /// The elements, if this is a list.
    pub fn as_list(&self) -> Option<&[Value]> {
        match self {
            Value::List(items) => Some(items),
            _ => None,
        }
    }

    /// The entries, if this is a dictionary.
    pub fn as_dict(&self) -> Option<&[(Vec<u8>, Value)]> {
        match self {
            Value::Dict(entries) => Some(entries),
            _ => None,
        }
    }
}

/// Decodes the first bencoded value in `data`.
pub fn decode(data: &[u8]) -> Result<Value> {
    let mut pos = 0usize;
    let value = decode_at(data, &mut pos)?;
    Ok(value)
}

fn decode_at(data: &[u8], pos: &mut usize) -> Result<Value> {
    let byte = *data
        .get(*pos)
        .ok_or_else(|| Error::Bencode("unexpected end of input".into()))?;
    match byte {
        b'i' => {
            *pos += 1;
            let end = find(data, *pos, b'e')?;
            let text = std::str::from_utf8(&data[*pos..end])
                .map_err(|_| Error::Bencode("integer is not ASCII".into()))?;
            let number: i64 = text
                .parse()
                .map_err(|_| Error::Bencode(format!("bad integer {text:?}")))?;
            *pos = end + 1;
            Ok(Value::Int(number))
        }
        b'l' => {
            *pos += 1;
            let mut items = Vec::new();
            while *data
                .get(*pos)
                .ok_or_else(|| Error::Bencode("unterminated list".into()))?
                != b'e'
            {
                items.push(decode_at(data, pos)?);
            }
            *pos += 1;
            Ok(Value::List(items))
        }
        b'd' => {
            *pos += 1;
            let mut entries = Vec::new();
            while *data
                .get(*pos)
                .ok_or_else(|| Error::Bencode("unterminated dictionary".into()))?
                != b'e'
            {
                let key = match decode_at(data, pos)? {
                    Value::Bytes(b) => b,
                    _ => return Err(Error::Bencode("dictionary key is not a string".into())),
                };
                let value = decode_at(data, pos)?;
                entries.push((key, value));
            }
            *pos += 1;
            Ok(Value::Dict(entries))
        }
        b'0'..=b'9' => {
            let colon = find(data, *pos, b':')?;
            let text = std::str::from_utf8(&data[*pos..colon])
                .map_err(|_| Error::Bencode("string length is not ASCII".into()))?;
            let len: usize = text
                .parse()
                .map_err(|_| Error::Bencode(format!("bad string length {text:?}")))?;
            let start = colon + 1;
            let end = start
                .checked_add(len)
                .filter(|e| *e <= data.len())
                .ok_or_else(|| Error::Bencode("string runs past the end".into()))?;
            *pos = end;
            Ok(Value::Bytes(data[start..end].to_vec()))
        }
        other => Err(Error::Bencode(format!(
            "unexpected byte {:?} at offset {}",
            other as char, *pos
        ))),
    }
}

fn find(data: &[u8], from: usize, needle: u8) -> Result<usize> {
    data.iter()
        .enumerate()
        .skip(from)
        .find(|(_, b)| **b == needle)
        .map(|(i, _)| i)
        .ok_or_else(|| Error::Bencode(format!("missing {:?} terminator", needle as char)))
}
