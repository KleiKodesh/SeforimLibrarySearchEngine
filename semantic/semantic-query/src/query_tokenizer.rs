//! The tokenizer of a query model: its HF `tokenizer.json`, encoded with the specials of its template and
//! truncated on the right to the model's query length (the specials counted), padding off. This is what the
//! C# ports (Unigram for Meivin, WordPiece for Daas / Pardes) reproduce by hand.

use std::path::Path;

use tokenizers::{Tokenizer, TruncationDirection, TruncationParams, TruncationStrategy};

use crate::{err, Error, Result};

pub struct QueryTokenizer {
    inner: Tokenizer,
}

impl QueryTokenizer {
    pub fn open(path: &Path, max_tokens: usize) -> Result<Self> {
        Self::open_capped(path, Some(max_tokens))
    }

    /// `None` = no truncation: the whole text's ids (token counts).
    pub fn open_capped(path: &Path, max_tokens: Option<usize>) -> Result<Self> {
        let mut inner = Tokenizer::from_file(path).map_err(err(&path.display().to_string()))?;
        inner.with_padding(None);
        let truncation = max_tokens.map(|max_length| TruncationParams {
            max_length,
            strategy: TruncationStrategy::LongestFirst,
            direction: TruncationDirection::Right,
            stride: 0,
        });
        inner.with_truncation(truncation).map_err(err("tokenizer truncation"))?;
        Ok(Self { inner })
    }

    /// Token ids with the template's specials.
    pub fn encode(&self, text: &str) -> Result<Vec<i64>> {
        let e = self.inner.encode(text, true).map_err(|e| Error(format!("tokenizer: {e}")))?;
        Ok(e.get_ids().iter().map(|&i| i as i64).collect())
    }
}
