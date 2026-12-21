//! A compact binary batch of documents to add: each distinct string sent once, field names
//! once per batch, numbers as varints. The host writes it straight from its own values (no
//! value tree, no per-word map); the engine decodes it into the same [`InputValue`]s the
//! wire documents become and adds them through the same path, so a document indexes alike
//! either way.
//!
//! Layout (little-endian; `varint` = unsigned LEB128, `zigzag` = signed LEB128 zigzag):
//! ```text
//! "SDB1"
//! varint string_count, then per string: varint byte_length, UTF-8 bytes
//! varint field_count,  then per field:  varint string index of its name
//! varint doc_count,    then per document:
//!     varint value_count, then per value: varint field index, u8 kind, payload
//!         kind 0 u64     varint
//!         kind 1 i64     zigzag
//!         kind 2 f64     8 bytes
//!         kind 3 string  varint string index
//!         kind 4 tokens  varint string index of the stored text, varint token_count,
//!                        then per token a varint string index (position = its index)
//! ```
//! A field given several values in one document adds each (as a wire array does).

use super::{DocWriter, HostToken, HostTokens, InputValue};
use crate::{Error, Result};
use tantivy::schema::TantivyDocument;

const MAGIC: &[u8; 4] = b"SDB1";
const KIND_U64: u8 = 0;
const KIND_I64: u8 = 1;
const KIND_F64: u8 = 2;
const KIND_STR: u8 = 3;
const KIND_TOKENS: u8 = 4;

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

fn malformed(what: &str) -> Error {
    Error::Unsupported(format!("document batch: {what}"))
}

impl<'a> Reader<'a> {
    fn byte(&mut self) -> Result<u8> {
        let b = *self
            .bytes
            .get(self.at)
            .ok_or_else(|| malformed("ends early"))?;
        self.at += 1;
        Ok(b)
    }

    fn varint(&mut self) -> Result<u64> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let b = self.byte()?;
            value |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(malformed("varint too long"))
    }

    fn index(&mut self, len: usize, what: &str) -> Result<usize> {
        let i = self.varint()? as usize;
        if i < len {
            Ok(i)
        } else {
            Err(malformed(&format!("{what} index {i} out of range")))
        }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self
            .at
            .checked_add(n)
            .filter(|&e| e <= self.bytes.len())
            .ok_or_else(|| malformed("ends early"))?;
        let slice = &self.bytes[self.at..end];
        self.at = end;
        Ok(slice)
    }
}

impl DocWriter {
    /// Adds every document of a batch (layout in this module's docs). Returns how many were
    /// added. The whole batch is decoded first, so a malformed batch adds nothing; a writer
    /// error while adding leaves the documents before it added until a rollback.
    pub fn add_batch(&mut self, bytes: &[u8]) -> Result<usize> {
        let mut r = Reader { bytes, at: 0 };
        if r.take(4)? != MAGIC {
            return Err(malformed("not a document batch (magic)"));
        }
        let string_count = r.varint()? as usize;
        let mut strings: Vec<&str> = Vec::with_capacity(string_count.min(bytes.len()));
        for _ in 0..string_count {
            let n = r.varint()? as usize;
            strings.push(
                std::str::from_utf8(r.take(n)?).map_err(|_| malformed("a string is not UTF-8"))?,
            );
        }
        let field_count = r.varint()? as usize;
        let mut fields = Vec::with_capacity(field_count.min(bytes.len()));
        for _ in 0..field_count {
            let name = strings[r.index(strings.len(), "string")?];
            let (field, spec) = self.index.schema.field(name)?;
            fields.push((field, spec.clone()));
        }
        let doc_count = r.varint()? as usize;
        // Every document is decoded before any is added: a damaged batch adds nothing.
        let mut docs = Vec::with_capacity(doc_count.min(bytes.len()));
        for _ in 0..doc_count {
            let mut out = TantivyDocument::default();
            let value_count = r.varint()? as usize;
            for _ in 0..value_count {
                let (field, spec) = &fields[r.index(fields.len(), "field")?];
                let value = match r.byte()? {
                    KIND_U64 => InputValue::U64(r.varint()?),
                    KIND_I64 => {
                        let z = r.varint()?;
                        InputValue::I64(((z >> 1) as i64) ^ -((z & 1) as i64))
                    }
                    KIND_F64 => {
                        let b = r.take(8)?;
                        InputValue::F64(f64::from_le_bytes(b.try_into().expect("8 bytes")))
                    }
                    KIND_STR => {
                        InputValue::Str(strings[r.index(strings.len(), "string")?].to_owned())
                    }
                    KIND_TOKENS => {
                        let text = strings[r.index(strings.len(), "string")?].to_owned();
                        let n = r.varint()? as usize;
                        let mut tokens = Vec::with_capacity(n.min(bytes.len()));
                        for _ in 0..n {
                            let t = strings[r.index(strings.len(), "string")?];
                            tokens.push(HostToken {
                                text: t.to_owned(),
                                position: None,
                            });
                        }
                        InputValue::Tokens(HostTokens { text, tokens })
                    }
                    kind => return Err(malformed(&format!("unknown value kind {kind}"))),
                };
                self.add_value(&mut out, *field, spec, value)?;
            }
            docs.push(out);
        }
        if r.at != bytes.len() {
            return Err(malformed("trailing bytes"));
        }
        for doc in docs {
            self.writer.add_document(doc)?;
        }
        Ok(doc_count)
    }
}

#[cfg(test)]
pub(super) mod encode {
    //! A test-only writer of the batch layout (the hosts have their own).
    use std::collections::HashMap;

    pub enum V<'a> {
        U(u64),
        I(i64),
        S(&'a str),
        T(&'a str, &'a [&'a str]),
    }

    pub fn batch(docs: &[Vec<(&str, V)>]) -> Vec<u8> {
        let mut strings: Vec<String> = Vec::new();
        let mut ids: HashMap<String, u64> = HashMap::new();
        let mut sid = |s: &str, strings: &mut Vec<String>| -> u64 {
            *ids.entry(s.to_owned()).or_insert_with(|| {
                strings.push(s.to_owned());
                strings.len() as u64 - 1
            })
        };
        let mut fields: Vec<u64> = Vec::new();
        let mut field_ids: HashMap<String, u64> = HashMap::new();
        let mut body = Vec::new();
        for doc in docs {
            varint(&mut body, doc.len() as u64);
            for (name, value) in doc {
                let f = match field_ids.get(*name) {
                    Some(&f) => f,
                    None => {
                        let s = sid(name, &mut strings);
                        fields.push(s);
                        field_ids.insert(name.to_string(), fields.len() as u64 - 1);
                        fields.len() as u64 - 1
                    }
                };
                varint(&mut body, f);
                match value {
                    V::U(v) => {
                        body.push(0);
                        varint(&mut body, *v);
                    }
                    V::I(v) => {
                        body.push(1);
                        varint(&mut body, ((*v << 1) ^ (*v >> 63)) as u64);
                    }
                    V::S(s) => {
                        body.push(3);
                        let id = sid(s, &mut strings);
                        varint(&mut body, id);
                    }
                    V::T(text, tokens) => {
                        body.push(4);
                        let id = sid(text, &mut strings);
                        varint(&mut body, id);
                        varint(&mut body, tokens.len() as u64);
                        for t in tokens.iter() {
                            let id = sid(t, &mut strings);
                            varint(&mut body, id);
                        }
                    }
                }
            }
        }
        let mut out = b"SDB1".to_vec();
        varint(&mut out, strings.len() as u64);
        for s in &strings {
            varint(&mut out, s.len() as u64);
            out.extend_from_slice(s.as_bytes());
        }
        varint(&mut out, fields.len() as u64);
        for f in &fields {
            varint(&mut out, *f);
        }
        varint(&mut out, docs.len() as u64);
        out.extend_from_slice(&body);
        out
    }

    fn varint(out: &mut Vec<u8>, mut v: u64) {
        while v >= 0x80 {
            out.push((v as u8) | 0x80);
            v >>= 7;
        }
        out.push(v as u8);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varint_and_zigzag_decode() {
        let mut r = Reader {
            bytes: &[0xac, 0x02, 0x03],
            at: 0,
        };
        assert_eq!(r.varint().unwrap(), 300);
        let z = r.varint().unwrap();
        assert_eq!(((z >> 1) as i64) ^ -((z & 1) as i64), -2);
    }

    #[test]
    fn truncated_batch_is_an_error() {
        let mut r = Reader {
            bytes: &[0x80],
            at: 0,
        };
        assert!(r.varint().is_err());
    }
}
