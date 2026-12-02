//! Shared token-estimation convention.
//!
//! The context engines, the runtime's prompt assembler and the replay
//! harness all measure the same quantity, so budget checks and the A/B/C
//! comparison stay comparable across implementations.

/// Estimate the token cost of a text: every four ASCII characters cost one
/// token, and every non-ASCII, non-whitespace character costs one token.
pub fn approx_tokens(text: &str) -> usize {
    let mut units = TokenUnits::default();
    for ch in text.chars() {
        units.count_char(ch);
    }
    units.tokens()
}

/// Largest whole-character prefix that fits the shared text estimate.
pub fn prefix_within_tokens(text: &str, budget: usize) -> &str {
    let mut units = TokenUnits::default();
    for (offset, ch) in text.char_indices() {
        units.count_char(ch);
        if units.tokens() > budget {
            return &text[..offset];
        }
    }
    text
}

/// The same convention applied to serialized JSON without allocating a body.
/// Serialization failure is explicit; budget owners must not turn it into a
/// free/zero-cost request. This remains a local estimate, never billed usage.
pub fn approx_json_tokens(value: &impl serde::Serialize) -> serde_json::Result<usize> {
    let mut counter = JsonTokenCounter::default();
    serde_json::to_writer(&mut counter, value)?;
    counter.finish().map_err(serde_json::Error::io)
}

/// Unrounded components for request-local exact sequence accounting. Rounding
/// each message independently would charge a different budget than the wire.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct TokenUnits {
    ascii: usize,
    non_ascii: usize,
}
impl TokenUnits {
    fn count_char(&mut self, ch: char) {
        if ch.is_ascii() {
            self.ascii += 1;
        } else if !ch.is_whitespace() {
            self.non_ascii += 1;
        }
    }

    pub(crate) fn ascii(count: usize) -> Self {
        Self {
            ascii: count,
            non_ascii: 0,
        }
    }
    pub(crate) fn checked_add(self, other: Self) -> Option<Self> {
        Some(Self {
            ascii: self.ascii.checked_add(other.ascii)?,
            non_ascii: self.non_ascii.checked_add(other.non_ascii)?,
        })
    }
    pub(crate) fn checked_sub(self, other: Self) -> Option<Self> {
        Some(Self {
            ascii: self.ascii.checked_sub(other.ascii)?,
            non_ascii: self.non_ascii.checked_sub(other.non_ascii)?,
        })
    }
    pub(crate) fn tokens(self) -> usize {
        self.ascii.div_ceil(4).saturating_add(self.non_ascii)
    }
}
pub(crate) fn json_token_units(value: &impl serde::Serialize) -> serde_json::Result<TokenUnits> {
    let mut counter = JsonTokenCounter::default();
    serde_json::to_writer(&mut counter, value)?;
    if counter.pending_len > 0 || counter.overflowed {
        return Err(serde_json::Error::io(JsonTokenCounter::invalid_utf8()));
    }
    Ok(TokenUnits {
        ascii: counter.ascii,
        non_ascii: counter.non_ascii,
    })
}

#[derive(Default)]
struct JsonTokenCounter {
    ascii: usize,
    non_ascii: usize,
    pending: [u8; 4],
    pending_len: usize,
    overflowed: bool,
}
impl JsonTokenCounter {
    fn add_ascii(&mut self, value: usize) {
        match self.ascii.checked_add(value) {
            Some(sum) => self.ascii = sum,
            None => self.overflowed = true,
        }
    }
    fn add_text(&mut self, text: &str) {
        for ch in text.chars() {
            if ch.is_ascii() {
                self.add_ascii(1);
            } else if !ch.is_whitespace() {
                match self.non_ascii.checked_add(1) {
                    Some(sum) => self.non_ascii = sum,
                    None => self.overflowed = true,
                }
            }
        }
    }
    fn invalid_utf8() -> std::io::Error {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "serialized JSON contains incomplete or invalid UTF-8",
        )
    }
    fn consume(&mut self, mut bytes: &[u8]) -> std::io::Result<()> {
        if self.pending_len > 0 {
            while !bytes.is_empty() {
                self.pending[self.pending_len] = bytes[0];
                self.pending_len += 1;
                bytes = &bytes[1..];
                match std::str::from_utf8(&self.pending[..self.pending_len]) {
                    Ok(text) => {
                        let ch = text.chars().next().ok_or_else(Self::invalid_utf8)?;
                        if !ch.is_whitespace() {
                            match self.non_ascii.checked_add(1) {
                                Some(sum) => self.non_ascii = sum,
                                None => self.overflowed = true,
                            }
                        }
                        self.pending_len = 0;
                        break;
                    }
                    Err(error) if error.error_len().is_none() && self.pending_len < 4 => {}
                    Err(_) => return Err(Self::invalid_utf8()),
                }
            }
            if self.pending_len > 0 {
                return Ok(());
            }
        }
        if bytes.is_ascii() {
            self.add_ascii(bytes.len());
            return Ok(());
        }
        match std::str::from_utf8(bytes) {
            Ok(text) => self.add_text(text),
            Err(error) => {
                let valid = error.valid_up_to();
                self.add_text(
                    std::str::from_utf8(&bytes[..valid]).map_err(|_| Self::invalid_utf8())?,
                );
                if error.error_len().is_some() {
                    return Err(Self::invalid_utf8());
                }
                let suffix = &bytes[valid..];
                if suffix.len() > 3 {
                    return Err(Self::invalid_utf8());
                }
                self.pending[..suffix.len()].copy_from_slice(suffix);
                self.pending_len = suffix.len();
            }
        }
        Ok(())
    }
    fn finish(self) -> std::io::Result<usize> {
        if self.pending_len > 0 {
            return Err(Self::invalid_utf8());
        }
        Ok(if self.overflowed {
            usize::MAX
        } else {
            self.ascii.div_ceil(4).saturating_add(self.non_ascii)
        })
    }
}
impl std::io::Write for JsonTokenCounter {
    #[inline]
    fn write_all(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        if self.pending_len == 0 && bytes.is_ascii() {
            self.add_ascii(bytes.len());
            Ok(())
        } else {
            self.consume(bytes)
        }
    }
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.write_all(bytes)?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    #[test]
    fn fitted_prefix_uses_the_longest_whole_character_range_in_budget() {
        let text = "x中\u{2003}ab🙂\n控z";
        for budget in 0..=approx_tokens(text) + 1 {
            let prefix = prefix_within_tokens(text, budget);
            assert!(approx_tokens(prefix) <= budget);
            if let Some(next) = text[prefix.len()..].chars().next() {
                assert!(approx_tokens(&text[..prefix.len() + next.len_utf8()]) > budget);
            }
        }
    }
    #[test]
    fn json_estimate_matches_serialized_unicode_escapes_and_nested_values() {
        let texts = [
            "",
            "ascii quotes \" \\ \n\t",
            "汉字αβ🧪",
            "\u{a0}\u{2003}\u{200b}\u{2028}",
            "mixed 汉 a🙂\n",
        ];
        for text in texts {
            for length in [1, 4, 128, 1024] {
                let value = serde_json::json!({"name":text.repeat(length),"array":[null,true,false,123,-9,0.125],"nested":{"key":text}});
                assert_eq!(
                    approx_json_tokens(&value).unwrap(),
                    approx_tokens(&serde_json::to_string(&value).unwrap())
                );
            }
        }
    }
    #[test]
    fn streaming_counter_preserves_utf8_across_every_split_and_flush() {
        let text = "a中🙂\u{a0} x\u{2003} β\u{200b}".repeat(20);
        for chunk_size in 1..=text.len() {
            let mut counter = JsonTokenCounter::default();
            for chunk in text.as_bytes().chunks(chunk_size) {
                counter.write_all(chunk).unwrap();
                counter.flush().unwrap();
            }
            assert_eq!(counter.finish().unwrap(), approx_tokens(&text));
        }
        let mut invalid = JsonTokenCounter::default();
        assert!(invalid.write_all(&[0xff]).is_err());
        let mut partial = JsonTokenCounter::default();
        partial.write_all(&[0xf0, 0x9f]).unwrap();
        assert!(partial.finish().is_err());
    }
    #[test]
    fn failed_serialization_does_not_return_a_partial_zero_estimate() {
        struct Broken;
        impl serde::Serialize for Broken {
            fn serialize<S: serde::Serializer>(&self, _serializer: S) -> Result<S::Ok, S::Error> {
                Err(serde::ser::Error::custom("injected serialization failure"))
            }
        }
        assert!(approx_json_tokens(&Broken).is_err());
    }
}
