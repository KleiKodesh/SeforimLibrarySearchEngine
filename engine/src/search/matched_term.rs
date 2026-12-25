//! One matched index term of a search, its text held once ([`MatchedTerm`]).

use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// An index term a search matched. A clone shares the text: the matchers, the
/// group terms, the term table, the positions, the cross-line pass and the
/// scores all name one copy (issue #55 item 72). Reads, compares, hashes and
/// serializes as its text.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MatchedTerm(Arc<str>);

/// One query slot's matched terms, sorted; a clone shares the list.
pub type SlotTerms = Arc<[MatchedTerm]>;

/// The terms `sink` collected (it is drained).
pub(crate) fn slot_terms(sink: &tantivy::query::MatchedTermsSink) -> SlotTerms {
    sink.take_strings()
        .into_iter()
        .map(MatchedTerm::from)
        .collect()
}

impl MatchedTerm {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::ops::Deref for MatchedTerm {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for MatchedTerm {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

// (the derived `Hash` and `Eq` are the text's, so a map is probed by `&str`)
impl std::borrow::Borrow<str> for MatchedTerm {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl From<&str> for MatchedTerm {
    fn from(text: &str) -> MatchedTerm {
        MatchedTerm(text.into())
    }
}

impl From<String> for MatchedTerm {
    fn from(text: String) -> MatchedTerm {
        MatchedTerm(text.into())
    }
}

impl PartialEq<str> for MatchedTerm {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<&str> for MatchedTerm {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl PartialEq<String> for MatchedTerm {
    fn eq(&self, other: &String) -> bool {
        self.as_str() == other.as_str()
    }
}

impl std::fmt::Debug for MatchedTerm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(self.as_str(), f)
    }
}

impl std::fmt::Display for MatchedTerm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for MatchedTerm {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for MatchedTerm {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<MatchedTerm, D::Error> {
        String::deserialize(deserializer).map(MatchedTerm::from)
    }
}
