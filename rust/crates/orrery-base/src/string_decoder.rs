//! `node:string_decoder` for UTF-8: text from a byte stream whose chunks may end inside a
//! character. `stream.setEncoding("utf8")` decodes this way.

use std::str::from_utf8;

const REPLACEMENT: char = '\u{fffd}';

#[derive(Clone, Debug, Default)]
pub struct StringDecoder {
    /// The first bytes of a character whose rest has not come yet. Never more than three.
    partial: Vec<u8>,
}

impl StringDecoder {
    /// The text of `chunk`, less an incomplete character at its end, which is kept for later.
    pub fn write(&mut self, chunk: &[u8]) -> String {
        let joined;
        let mut rest = if self.partial.is_empty() {
            chunk
        } else {
            self.partial.extend_from_slice(chunk);
            joined = std::mem::take(&mut self.partial);
            &joined
        };
        let mut text = String::with_capacity(rest.len());
        loop {
            match from_utf8(rest) {
                Ok(valid) => {
                    text.push_str(valid);
                    return text;
                }
                Err(error) => {
                    let (valid, bad) = rest.split_at(error.valid_up_to());
                    text.push_str(from_utf8(valid).unwrap_or_default());
                    let Some(length) = error.error_len() else {
                        self.partial = bad.to_vec();
                        return text;
                    };
                    text.push(REPLACEMENT);
                    rest = &bad[length..];
                }
            }
        }
    }

    /// What is left when the stream ends: a replacement character for an unfinished one.
    pub fn end(&mut self) -> String {
        if self.partial.is_empty() {
            return String::new();
        }
        self.partial.clear();
        REPLACEMENT.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn joins_a_character_cut_by_a_chunk_boundary() {
        let bytes = "a✓b😀".as_bytes();
        for size in 1..bytes.len() {
            let mut decoder = StringDecoder::default();
            let mut text: String = bytes.chunks(size).map(|chunk| decoder.write(chunk)).collect();
            text.push_str(&decoder.end());
            assert_eq!(text, "a✓b😀", "in chunks of {size}");
        }
    }

    #[test]
    fn replaces_what_is_not_utf8_as_the_whole_text_would_be() {
        let bytes = b"a\xffb\xe2\x82c\xf0\x9f\x98";
        for size in 1..=bytes.len() {
            let mut decoder = StringDecoder::default();
            let mut text: String = bytes.chunks(size).map(|chunk| decoder.write(chunk)).collect();
            text.push_str(&decoder.end());
            assert_eq!(text, String::from_utf8_lossy(bytes), "in chunks of {size}");
        }
    }
}
