//! Real-world showcase: Hugging Face `tokenizers` exposed to .NET.
//! Measured against Microsoft.ML.Tokenizers in docs/SHOWCASE.md (samples/TokenizerShowcase).

use futures::{stream, Stream};
use taskferry_core::{RustError, RustResult};
use taskferry_macros::dotnet_export;
use tokenizers::Tokenizer;

/// A Hugging Face tokenizer owned on the Rust heap.
#[dotnet_export]
pub struct TokenizerEngine {
    tokenizer: Tokenizer,
}

impl TokenizerEngine {
    fn ids(&self, text: &str) -> RustResult<Vec<u32>> {
        // `encode_fast` skips the offset bookkeeping that ids do not need.
        Ok(self.tokenizer.encode_fast(text, false)?.get_ids().to_vec())
    }

    /// Splits `texts` at `ends`, encodes the pieces in parallel (rayon) and packs the result as
    /// `[id_end_0, .., id_end_{n-1}, ids..]`: text `i` has ids `[n + id_end_{i-1}, n + id_end_i)`.
    fn batch_ids(&self, texts: &[u8], ends: &[u32]) -> RustResult<Vec<u32>> {
        let mut pieces = Vec::with_capacity(ends.len());
        let mut start = 0;
        for &end in ends {
            let end = end as usize;
            let piece = texts.get(start..end).ok_or_else(|| {
                RustError::new(format!(
                    "text end {end} is out of order or past the {}-byte buffer",
                    texts.len()
                ))
            })?;
            pieces.push(std::str::from_utf8(piece)?);
            start = end;
        }
        let encodings = self.tokenizer.encode_batch_fast(pieces, false)?;
        let total: usize = encodings.iter().map(|e| e.get_ids().len()).sum();
        let mut out = Vec::with_capacity(ends.len() + total);
        let mut id_end = 0u32;
        for e in &encodings {
            id_end += e.get_ids().len() as u32;
            out.push(id_end);
        }
        for e in &encodings {
            out.extend_from_slice(e.get_ids());
        }
        Ok(out)
    }
}

#[dotnet_export]
impl TokenizerEngine {
    /// Loads a tokenizer from the contents of a `tokenizer.json` file.
    pub fn new(vocab_json: &[u8]) -> RustResult<Self> {
        Ok(Self {
            tokenizer: Tokenizer::from_bytes(vocab_json)?,
        })
    }

    /// Encodes UTF-8 `text` on Tokio's blocking pool (tokenizing is CPU-bound and
    /// would otherwise starve the async workers); never blocks a .NET ThreadPool
    /// thread. The ids are returned zero-copy; the input is copied once so that
    /// cancellation can resolve immediately while the encode runs to completion.
    #[taskferry(blocking)]
    pub async fn encode_async(&self, text: &[u8]) -> RustResult<Vec<u32>> {
        self.ids(std::str::from_utf8(text)?)
    }

    /// Synchronous encode.
    pub fn encode(&self, text: &str) -> RustResult<Vec<u32>> {
        self.ids(text)
    }

    /// Encodes many texts in one call, in parallel on rayon's pool. `texts` holds the UTF-8 texts
    /// back to back and `ends[i]` is the end offset of text `i` in it. Returns
    /// `[id_end_0, .., id_end_{n-1}, ids..]` (n = `ends.len()`): the ids of text `i` are
    /// `result[n + id_end_{i-1} .. n + id_end_i]`, with `id_end_{-1} = 0`.
    pub fn encode_batch(&self, texts: &[u8], ends: &[u32]) -> RustResult<Vec<u32>> {
        self.batch_ids(texts, ends)
    }

    /// [`Self::encode_batch`] on Tokio's blocking pool (inputs are copied once, as for
    /// `encode_async`).
    #[taskferry(blocking)]
    pub async fn encode_batch_async(&self, texts: &[u8], ends: &[u32]) -> RustResult<Vec<u32>> {
        self.batch_ids(texts, ends)
    }

    /// Decodes token ids back to text.
    pub fn decode(&self, ids: &[u32]) -> RustResult<String> {
        Ok(self.tokenizer.decode(ids, true)?)
    }

    /// Streams the token ids of `prompt` one at a time, with backpressure.
    pub fn stream_tokens(&self, prompt: String) -> impl Stream<Item = RustResult<u32>> {
        stream::iter(match self.ids(&prompt) {
            Ok(ids) => ids.into_iter().map(Ok).collect(),
            Err(e) => vec![Err(e)],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORDS: &str = r#"{"version":"1.0","truncation":null,"padding":null,"added_tokens":[],"normalizer":null,
        "pre_tokenizer":{"type":"Whitespace"},"post_processor":null,"decoder":null,
        "model":{"type":"WordLevel","vocab":{"[UNK]":0,"hello":1,"async":2,"rust":3,"from":4,"dotnet":5},"unk_token":"[UNK]"}}"#;

    fn engine() -> TokenizerEngine {
        TokenizerEngine::new(WORDS.as_bytes()).unwrap()
    }

    #[test]
    fn batch_matches_single_encodes() {
        let e = engine();
        let texts = ["hello rust", "", "from dotnet async", "nope hello"];
        let mut buf = Vec::new();
        let mut ends = Vec::new();
        for t in texts {
            buf.extend_from_slice(t.as_bytes());
            ends.push(buf.len() as u32);
        }
        let out = e.encode_batch(&buf, &ends).unwrap();
        let (id_ends, ids) = out.split_at(texts.len());
        let mut start = 0;
        for (t, &end) in texts.iter().zip(id_ends) {
            assert_eq!(ids[start..end as usize], e.encode(t).unwrap()[..]);
            start = end as usize;
        }
        assert_eq!(start, ids.len());
    }

    #[test]
    fn batch_of_nothing_is_empty() {
        assert!(engine().encode_batch(&[], &[]).unwrap().is_empty());
    }

    #[test]
    fn batch_rejects_bad_ends_and_utf8() {
        let e = engine();
        assert!(e.encode_batch(b"hello", &[6]).is_err());
        assert!(e.encode_batch(b"hello rust", &[5, 3]).is_err());
        assert!(e.encode_batch(&[0xFF], &[1]).is_err());
    }
}
