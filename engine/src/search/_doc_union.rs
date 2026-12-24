//! The docs of several terms' postings, asked in ascending order (tantivy's
//! [`DocUnion`], also behind its span and phrase slots). Shared by the
//! relevance order's parts ([`crate::search::order`]), the line regex's word
//! positions ([`crate::search::_line_shape`]) and the cross-line slots
//! ([`crate::search::_cross_line`]).

pub use tantivy::query::DocUnion;
