//! The name git gives a blob, computed while the blob is written: what proves that a
//! file of the copy is the file of the commit.
//! 寫檔時同步計算 git 的 blob 名稱，用來證明副本中的檔案就是提交中的檔案。

use sha2::Digest;
use std::io::Read;

/// SHA-1 as git uses it for repositories of the old object format.
struct Sha1 {
    state: [u32; 5],
    block: [u8; 64],
    held: usize,
    length: u64,
}

impl Sha1 {
    fn new() -> Self {
        Self {
            state: [
                0x6745_2301,
                0xefcd_ab89,
                0x98ba_dcfe,
                0x1032_5476,
                0xc3d2_e1f0,
            ],
            block: [0; 64],
            held: 0,
            length: 0,
        }
    }

    fn compress(state: &mut [u32; 5], block: &[u8; 64]) {
        let mut words = [0_u32; 80];
        for (word, bytes) in words.iter_mut().zip(block.as_chunks::<4>().0) {
            *word = u32::from_be_bytes(*bytes);
        }
        for at in 16..80 {
            words[at] =
                (words[at - 3] ^ words[at - 8] ^ words[at - 14] ^ words[at - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = *state;
        for (at, word) in words.iter().enumerate() {
            let (mixed, constant) = match at {
                0..=19 => ((b & c) | (!b & d), 0x5a82_7999),
                20..=39 => (b ^ c ^ d, 0x6ed9_eba1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc),
                _ => (b ^ c ^ d, 0xca62_c1d6),
            };
            let next = a
                .rotate_left(5)
                .wrapping_add(mixed)
                .wrapping_add(e)
                .wrapping_add(constant)
                .wrapping_add(*word);
            (e, d, c, b, a) = (d, c, b.rotate_left(30), a, next);
        }
        for (slot, value) in state.iter_mut().zip([a, b, c, d, e]) {
            *slot = slot.wrapping_add(value);
        }
    }

    fn update(&mut self, mut bytes: &[u8]) {
        self.length = self.length.wrapping_add(bytes.len() as u64);
        while !bytes.is_empty() {
            let count = bytes.len().min(64 - self.held);
            self.block[self.held..self.held + count].copy_from_slice(&bytes[..count]);
            self.held += count;
            bytes = &bytes[count..];
            if self.held == 64 {
                Self::compress(&mut self.state, &self.block);
                self.held = 0;
            }
        }
    }

    fn finish(mut self) -> String {
        let bits = self.length.wrapping_mul(8);
        self.update(&[0x80]);
        while self.held != 56 {
            self.update(&[0]);
        }
        self.update(&bits.to_be_bytes());
        self.state
            .iter()
            .map(|word| format!("{word:08x}"))
            .collect()
    }
}

enum Hash {
    Sha1(Box<Sha1>),
    Sha256(Box<sha2::Sha256>),
}

/// Reads on from `inner` and names what went past as a blob of `size` bytes.
pub(super) struct Naming<'a> {
    inner: &'a mut dyn Read,
    hash: Hash,
}

impl<'a> Naming<'a> {
    /// `like` is an id of the same repository: its length tells the object format.
    pub(super) fn new(inner: &'a mut dyn Read, like: &str, size: u64) -> Self {
        let mut hash = if like.len() == 64 {
            Hash::Sha256(Box::default())
        } else {
            Hash::Sha1(Box::new(Sha1::new()))
        };
        add(&mut hash, format!("blob {size}\0").as_bytes());
        Self { inner, hash }
    }

    pub(super) fn id(self) -> String {
        match self.hash {
            Hash::Sha1(hash) => hash.finish(),
            Hash::Sha256(hash) => hash
                .finalize()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
        }
    }
}

fn add(hash: &mut Hash, bytes: &[u8]) {
    match hash {
        Hash::Sha1(hash) => hash.update(bytes),
        Hash::Sha256(hash) => hash.update(bytes),
    }
}

impl Read for Naming<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let count = self.inner.read(buffer)?;
        add(&mut self.hash, &buffer[..count]);
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_names_are_the_ones_git_gives() {
        let name = |content: &[u8], like: &str| {
            let mut input = content;
            let mut naming = Naming::new(&mut input, like, content.len() as u64);
            std::io::copy(&mut naming, &mut std::io::sink()).unwrap();
            naming.id()
        };
        let sha1 = "0".repeat(40);
        assert_eq!(name(b"", &sha1), "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391");
        assert_eq!(
            name(b"hello\n", &sha1),
            "ce013625030ba8dba906f756967f9e9ca394464a"
        );
        // Longer than one block, so that the padding crosses it.
        assert_eq!(
            name(&[b'a'; 200], &sha1),
            "1d33d17ad3abab24046a78cf5a4abc31e69865b3"
        );
        assert_eq!(
            name(b"", &"0".repeat(64)),
            "473a0f4c3be8a93681a267e3b1e9a7dcda1185436fe141f7749120a303721813"
        );
    }
}
