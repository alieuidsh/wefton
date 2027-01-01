use super::*;

/// One masking for everything a provider sends to the agent: streams,
/// translated streams, whole bodies, error texts. Masked are only the
/// secrets the gateway itself holds — the exact bytes of every
/// provider's key, as it is, as it reads inside a JSON string and in
/// base64 — searched on BYTES, never looked at as UTF-8, never
/// by pattern: the agent's own work passes through byte for byte.
/// `feed` holds back the last (longest key - 1) bytes between pieces so
/// a key split across pieces is still masked; `finish` flushes the
/// held tail masked.
pub(crate) struct Masking {
    /// Held keys, longest first; empty keys are never held.
    keys: Vec<Vec<u8>>,
    /// First bytes of held keys, to skip plain bytes fast.
    starts: [bool; 256],
    /// Bytes held back between pieces: longest key length minus one.
    tail: usize,
    held: Vec<u8>,
}

/// The ways a provider can say a key back: as it is, escaped inside a JSON
/// string, in base64 of either alphabet, and escaped for a URL. They are
/// masked here, before an answer is cut into chunks: afterwards a chunk header
/// can stand in the middle of one.
pub fn key_forms(key: &str) -> Vec<String> {
    use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
    use base64::Engine as _;
    let quoted = serde_json::Value::from(key).to_string();
    let mut forms = vec![
        key.to_owned(),
        quoted[1..quoted.len() - 1].to_owned(),
        STANDARD.encode(key),
        URL_SAFE_NO_PAD.encode(key),
    ];
    if let Ok(mut url) = reqwest::Url::parse("https://localhost/") {
        url.query_pairs_mut().append_key_only(key);
        forms.extend(url.query().map(str::to_owned));
    }
    let mut seen = std::collections::HashSet::new();
    forms.retain(|form| seen.insert(form.clone()));
    forms
}

impl Masking {
    pub(crate) fn new(providers: &[crate::state::ProviderState]) -> Self {
        let mut keys: Vec<Vec<u8>> = providers
            .iter()
            .map(|p| p.api_key.as_str())
            .filter(|key| !key.is_empty())
            .flat_map(key_forms)
            .map(String::into_bytes)
            .collect();
        keys.sort_by(|a, b| b.len().cmp(&a.len()).then(a.cmp(b)));
        keys.dedup();
        let mut starts = [false; 256];
        for key in &keys {
            starts[key[0] as usize] = true;
        }
        let tail = keys.first().map_or(0, |key| key.len() - 1);
        Self {
            keys,
            starts,
            tail,
            held: Vec::new(),
        }
    }

    /// Mask one piece of a stream, holding the tail back for the next.
    pub(crate) fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.held.extend_from_slice(bytes);
        let emit = self.held.len().saturating_sub(self.tail);
        let mut out = Vec::with_capacity(emit);
        let consumed = self.mask_into(emit, &mut out);
        self.held.drain(..consumed);
        out
    }

    /// Flush the held tail, masked.
    pub(crate) fn finish(&mut self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.held.len());
        let emit = self.held.len();
        let consumed = self.mask_into(emit, &mut out);
        self.held.drain(..consumed);
        debug_assert!(self.held.is_empty(), "finish must flush the tail");
        out
    }

    /// Mask a piece of a key that the text ends or begins with.
    fn mask_ends(&self, mut text: String) -> String {
        let pieces = |key: &Vec<u8>| KEY_PIECE..key.len();
        let end = self.keys.iter().filter_map(|key| {
            pieces(key)
                .rev()
                .find(|len| text.as_bytes().ends_with(&key[..*len]))
        });
        if let Some(len) = end.max() {
            text.truncate(text.len() - len);
            text.push_str("***");
        }
        let start = self.keys.iter().filter_map(|key| {
            pieces(key)
                .rev()
                .find(|len| text.as_bytes().starts_with(&key[key.len() - *len..]))
        });
        if let Some(len) = start.max() {
            text.replace_range(..len, "***");
        }
        text
    }

    /// Mask one whole body.
    pub(crate) fn mask_bytes(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut out = self.feed(bytes);
        out.extend_from_slice(&self.finish());
        out
    }

    /// Mask the held piece into `out`, one left-to-right pass over the
    /// first `emit` bytes: at each byte the longest held key wins, and
    /// anything else passes through unchanged. An occurrence is matched
    /// against the whole held piece (it is always complete there: the
    /// tail holds longest - 1 bytes), but one crossing into the held
    /// tail is not started: emitting stops and the tail keeps it whole
    /// for the next piece. Returns the bytes consumed.
    fn mask_into(&self, emit: usize, out: &mut Vec<u8>) -> usize {
        let held = &self.held;
        let mut i = 0;
        while i < emit {
            if !self.starts[held[i] as usize] {
                out.push(held[i]);
                i += 1;
                continue;
            }
            let hit = self.keys.iter().find_map(|key| {
                (held.len() - i >= key.len() && &held[i..i + key.len()] == key.as_slice())
                    .then_some(key.len())
            });
            match hit {
                Some(len) if i + len <= emit => {
                    out.extend_from_slice(b"***");
                    i += len;
                }
                Some(_) => break,
                None => {
                    out.push(held[i]);
                    i += 1;
                }
            }
        }
        i
    }
}

/// Mask one error text with the same one-pass longest-first masking
/// the streams use: only the exact bytes of held keys change. The
/// output stays valid UTF-8: a held key is valid UTF-8, so a match
/// starts at a character boundary (its first byte is never a
/// continuation byte) and consumes whole characters.
///
/// A text can begin or end inside a key: the provider split it over two fields,
/// or the reading stopped there. Such a piece of a key is masked too.
pub(super) fn scrub(text: &str, providers: &[crate::state::ProviderState]) -> String {
    let mut masking = Masking::new(providers);
    let text = String::from_utf8(masking.mask_bytes(text.as_bytes()))
        .expect("key masking preserves UTF-8");
    masking.mask_ends(text)
}

/// Shortest piece of a key that is masked at the end or the beginning of a text.
const KEY_PIECE: usize = 8;

pub(super) fn scrub_bytes(bytes: &Bytes, providers: &[crate::state::ProviderState]) -> Bytes {
    Bytes::from(Masking::new(providers).mask_bytes(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keyed_test_provider(name: &str, key: &str) -> ProviderState {
        let mut provider = order_test_provider(name);
        provider.api_key = key.to_string().into();
        provider
    }

    fn next_random(rng: &mut u64) -> u64 {
        *rng ^= *rng << 13;
        *rng ^= *rng >> 7;
        *rng ^= *rng << 17;
        *rng
    }

    fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
        needle.is_empty()
            || haystack
                .windows(needle.len())
                .any(|window| window == needle)
    }

    /// A random character boundary of `s` at or after `floor`.
    fn char_boundary_near(s: &str, r: u64, floor: usize) -> usize {
        let mut bounds: Vec<usize> = s
            .char_indices()
            .map(|(i, _)| i)
            .filter(|&i| i >= floor)
            .collect();
        bounds.push(s.len());
        bounds[r as usize % bounds.len()]
    }

    /// Hundreds of random texts (code words, Chinese, emoji, long lines)
    /// cut at every byte: with no key inside, the masking changes nothing,
    /// byte for byte.
    #[test]
    fn test_masking_random_texts_cut_at_every_byte_are_identical() {
        let providers = vec![
            keyed_test_provider("a", "sk-test-key-Alpha-1999"),
            keyed_test_provider("b", "BETA-xyz-789-secret"),
        ];
        let parts: &[&str] = &[
            "let token = \"abc\"; ",
            "password = \"hunter2\"; ",
            "secret = \"s\"; api_key = \"k\"; ",
            "authorization: Bearer none; ",
            "繁體中文測試文字；",
            "emoji 🎉🦀🚀 mixed; ",
            "plain words without anything special; ",
            "{\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}; ",
            "data: [DONE]\n\n",
            "aaaaaaaabbbbbbbbccccccccddddddddeeeeeeeeffffffff",
            "\n",
            "x",
        ];
        let mut rng: u64 = 0x5eed_c0de;
        for round in 0..300 {
            let mut text = Vec::new();
            for _ in 0..=next_random(&mut rng) % 6 {
                text.extend_from_slice(
                    parts[next_random(&mut rng) as usize % parts.len()].as_bytes(),
                );
            }
            if round % 10 == 0 {
                text.extend_from_slice(&vec![b'y'; 4000]);
            }
            for key in ["sk-test-key-Alpha-1999", "BETA-xyz-789-secret"] {
                assert!(
                    !contains_bytes(&text, key.as_bytes()),
                    "round={round}: test text holds a key"
                );
            }
            for cut in 0..=text.len() {
                let mut masking = Masking::new(&providers);
                let mut out = masking.feed(&text[..cut]);
                out.extend_from_slice(&masking.feed(&text[cut..]));
                out.extend_from_slice(&masking.finish());
                assert_eq!(out, text, "round={round} cut={cut}");
            }
        }
    }

    /// The same texts with a key inside, cut at every byte: no key byte
    /// reaches the output, and every other byte is unchanged.
    #[test]
    fn test_masking_key_inside_cut_at_every_byte_masks_only_the_key() {
        let keys = ["sk-test-key-Alpha-1999", "BETA-xyz-789-secret"];
        let providers = vec![
            keyed_test_provider("a", keys[0]),
            keyed_test_provider("b", keys[1]),
        ];
        let parts: &[&str] = &[
            "let token = \"abc\"; ",
            "password = \"hunter2\"; ",
            "繁體中文測試；",
            "emoji 🎉 mixed; ",
            "plain words; ",
            "{\"delta\":{\"content\":\"hi\"}}; ",
            "data: [DONE]\n\n",
            "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
        ];
        let mut rng: u64 = 0xc0de_5eed;
        for round in 0..200 {
            let mut text_str = String::new();
            for _ in 0..=next_random(&mut rng) % 5 {
                text_str.push_str(parts[next_random(&mut rng) as usize % parts.len()]);
            }
            // One key per round, at a random character boundary (never
            // inside the other key: the oracle below replaces
            // sequentially). The cuts below still range over every byte.
            let key = keys[round % keys.len()];
            let at = char_boundary_near(&text_str, next_random(&mut rng), 0);
            text_str.insert_str(at, key);
            if round % 3 == 0 {
                let other = keys[(round + 1) % keys.len()];
                let at2 = char_boundary_near(&text_str, next_random(&mut rng), at + key.len());
                text_str.insert_str(at2, other);
            }
            let text = text_str.as_bytes().to_vec();
            let expected = text_str.replace(keys[0], "***").replace(keys[1], "***");
            for cut in 0..=text.len() {
                let mut masking = Masking::new(&providers);
                let mut out = masking.feed(&text[..cut]);
                out.extend_from_slice(&masking.feed(&text[cut..]));
                out.extend_from_slice(&masking.finish());
                assert_eq!(out, expected.as_bytes(), "round={round} cut={cut}");
                for key in keys {
                    assert!(
                        !contains_bytes(&out, key.as_bytes()),
                        "round={round} cut={cut}: key leaked"
                    );
                }
            }
        }
    }
}
