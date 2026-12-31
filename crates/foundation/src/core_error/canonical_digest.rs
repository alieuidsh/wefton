use super::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use std::collections::BTreeMap;

fn invalid() -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert(
        "reason".to_string(),
        JsonValue::String("choice_shape_invalid".to_string()),
    );
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "Invalid canonical choice body".to_string(),
        details,
    }
}

fn append(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), WeftonError> {
    out.len().checked_add(bytes.len()).ok_or_else(invalid)?;
    out.try_reserve(bytes.len()).map_err(|_| invalid())?;
    out.extend_from_slice(bytes);
    Ok(())
}

fn string(out: &mut Vec<u8>, s: &str) -> Result<(), WeftonError> {
    append(out, b"\"")?;
    for c in s.chars() {
        match c {
            '"' => append(out, br#"\""#)?,
            '\\' => append(out, br"\\")?,
            '\u{8}' => append(out, br"\b")?,
            '\u{c}' => append(out, br"\f")?,
            '\n' => append(out, br"\n")?,
            '\r' => append(out, br"\r")?,
            '\t' => append(out, br"\t")?,
            c if c <= '\u{1f}' => {
                const HEX: &[u8; 16] = b"0123456789abcdef";
                let n = c as usize;
                let high = HEX.get(n >> 4).copied().unwrap_or(b'0');
                let low = HEX.get(n & 15).copied().unwrap_or(b'0');
                append(out, &[b'\\', b'u', b'0', b'0', high, low])?;
            }
            c => {
                let mut buf = [0; 4];
                append(out, c.encode_utf8(&mut buf).as_bytes())?;
            }
        }
    }
    append(out, b"\"")
}

fn encode(value: &JsonValue, out: &mut Vec<u8>) -> Result<(), WeftonError> {
    const LIMIT: i64 = 9_007_199_254_740_991;
    match value {
        JsonValue::Null => append(out, b"null")?,
        JsonValue::Bool(b) => append(out, if *b { b"true" } else { b"false" })?,
        JsonValue::String(s) => string(out, s)?,
        JsonValue::Number(JsonNumber::Signed(n)) if (-LIMIT..=LIMIT).contains(n) => {
            append(out, n.to_string().as_bytes())?;
        }
        JsonValue::Number(JsonNumber::Unsigned(n)) if *n <= LIMIT as u64 => {
            append(out, n.to_string().as_bytes())?;
        }
        JsonValue::Number(_) => return Err(invalid()),
        JsonValue::Array(values) => {
            append(out, b"[")?;
            for (i, v) in values.iter().enumerate() {
                if i != 0 {
                    append(out, b",")?;
                }
                encode(v, out)?;
            }
            append(out, b"]")?;
        }
        JsonValue::Object(values) => {
            append(out, b"{")?;
            for (i, (k, v)) in values.iter().enumerate() {
                if i != 0 {
                    append(out, b",")?;
                }
                string(out, k)?;
                append(out, b":")?;
                encode(v, out)?;
            }
            append(out, b"}")?;
        }
    }
    Ok(())
}

pub(super) fn digest(body: &JsonValue) -> Result<(Vec<u8>, String), WeftonError> {
    if crate::server_depth::exceeds_json_depth(body, None) {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    encode(body, &mut bytes)?;
    let hash = sha256(&bytes).ok_or_else(invalid)?;
    Ok((bytes, hash))
}

fn sha256(data: &[u8]) -> Option<String> {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let bits = u64::try_from(data.len()).ok()?.checked_mul(8)?;
    let padded_len = data.len().checked_add(9)?.checked_add(63)? / 64 * 64;
    let mut padded = Vec::new();
    padded.try_reserve_exact(padded_len).ok()?;
    padded.extend_from_slice(data);
    padded.push(0x80);
    padded.resize(padded_len.checked_sub(8)?, 0);
    padded.extend_from_slice(&bits.to_be_bytes());
    let mut h = [
        0x6a09e667u32,
        0xbb67ae85,
        0x3c6ef372,
        0xa54ff53a,
        0x510e527f,
        0x9b05688c,
        0x1f83d9ab,
        0x5be0cd19,
    ];
    for block in 0..padded.len() / 64 {
        let start = block * 64;
        let chunk = padded.get(start..start + 64)?;
        let mut w = [0u32; 64];
        for (i, slot) in w.iter_mut().take(16).enumerate() {
            let offset = i * 4;
            *slot = u32::from_be_bytes([
                *chunk.get(offset)?,
                *chunk.get(offset + 1)?,
                *chunk.get(offset + 2)?,
                *chunk.get(offset + 3)?,
            ]);
        }
        for i in 16..64 {
            let a = *w.get(i - 15)?;
            let b = *w.get(i - 2)?;
            let s0 = a.rotate_right(7) ^ a.rotate_right(18) ^ (a >> 3);
            let s1 = b.rotate_right(17) ^ b.rotate_right(19) ^ (b >> 10);
            let next = w
                .get(i - 16)?
                .wrapping_add(s0)
                .wrapping_add(*w.get(i - 7)?)
                .wrapping_add(s1);
            *w.get_mut(i)? = next;
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for (&word, &k) in w.iter().zip(K.iter()) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(k)
                .wrapping_add(word);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let t2 = s0.wrapping_add((a & b) ^ (a & c) ^ (b & c));
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (state, value) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *state = state.wrapping_add(value);
        }
    }
    let mut result = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        write!(&mut result, "{word:08x}").ok()?;
    }
    Some(result)
}
