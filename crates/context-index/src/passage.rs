use crate::reference::RefRange;
use crate::tokenise::tokenise;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PassagePiece {
    pub(crate) range: RefRange,
    pub(crate) first_byte: u64,
    pub(crate) last_byte: u64,
}

pub(crate) fn partition(bytes: &[u8], p: u32) -> Vec<PassagePiece> {
    let limit = p as usize;
    let mut result = Vec::new();
    let mut open: Option<PassagePiece> = None;
    let mut pos = 0usize;
    let mut line_number = 0u64;
    for line in bytes.split_inclusive(|b| *b == b'\n') {
        line_number = line_number.saturating_add(1);
        let end = pos.saturating_add(line.len());
        if line.len() > limit {
            if let Some(piece) = open.take() {
                result.push(piece);
            }
            let mut rest = line;
            let mut at = pos;
            while !rest.is_empty() {
                let cut = safe_cut(rest, limit);
                let (head, tail) = rest.split_at(cut);
                let next = at.saturating_add(head.len());
                result.push(PassagePiece {
                    range: RefRange::Bytes {
                        first: at as u64,
                        last: next.saturating_sub(1) as u64,
                    },
                    first_byte: at as u64,
                    last_byte: next.saturating_sub(1) as u64,
                });
                at = next;
                rest = tail;
            }
        } else {
            if open.is_some_and(|piece| end.saturating_sub(piece.first_byte as usize) > limit) {
                result.extend(open.take());
            }
            if let Some(piece) = open.as_mut() {
                if let RefRange::Lines { last, .. } = &mut piece.range {
                    *last = line_number;
                }
                piece.last_byte = end.saturating_sub(1) as u64;
            } else {
                open = Some(PassagePiece {
                    range: RefRange::Lines {
                        first: line_number,
                        last: line_number,
                    },
                    first_byte: pos as u64,
                    last_byte: end.saturating_sub(1) as u64,
                });
            }
        }
        pos = end;
    }
    if let Some(piece) = open {
        result.push(piece);
    }
    result
}

fn safe_cut(bytes: &[u8], limit: usize) -> usize {
    if bytes.len() <= limit {
        return bytes.len();
    }
    let decoded = String::from_utf8_lossy(bytes);
    let tokens = tokenise(&decoded);
    for cut in (1..=limit.min(bytes.len())).rev() {
        if is_safe(bytes, cut, &decoded, &tokens) {
            return cut;
        }
    }
    for cut in limit.saturating_add(1)..bytes.len() {
        if is_safe(bytes, cut, &decoded, &tokens) {
            return cut;
        }
    }
    bytes.len()
}

fn is_safe(bytes: &[u8], cut: usize, decoded: &str, tokens: &[String]) -> bool {
    let (left, right) = bytes.split_at(cut);
    let left = String::from_utf8_lossy(left);
    let right = String::from_utf8_lossy(right);
    if !left.chars().chain(right.chars()).eq(decoded.chars()) {
        return false;
    }
    tokenise(&left)
        .into_iter()
        .chain(tokenise(&right))
        .eq(tokens.iter().cloned())
}

#[cfg(test)]
mod tests {
    use super::{PassagePiece, RefRange, partition};

    fn lines(first: u64, last: u64, start: u64, end: u64) -> PassagePiece {
        PassagePiece {
            range: RefRange::Lines { first, last },
            first_byte: start,
            last_byte: end,
        }
    }

    fn bytes(start: u64, end: u64) -> PassagePiece {
        PassagePiece {
            range: RefRange::Bytes {
                first: start,
                last: end,
            },
            first_byte: start,
            last_byte: end,
        }
    }

    #[test]
    fn u8_partition() {
        assert_eq!(
            partition(b"line1\nline2\nline3\n", 16),
            vec![lines(1, 2, 0, 11), lines(3, 3, 12, 17)]
        );
        assert_eq!(
            partition(format!("{}\n", "快取".repeat(5)).as_bytes(), 16),
            vec![bytes(0, 29), bytes(30, 30)]
        );
        assert_eq!(
            partition(format!("ab\n{}\ncd\n", "x".repeat(40)).as_bytes(), 16),
            vec![
                lines(1, 1, 0, 2),
                bytes(3, 42),
                bytes(43, 43),
                lines(3, 3, 44, 46),
            ]
        );
        assert_eq!(
            partition(b"no newline at end", 1024),
            vec![lines(1, 1, 0, 16)]
        );
        assert_eq!(partition(b"-- ,, ;;\n", 1024), vec![lines(1, 1, 0, 8)]);
        assert_eq!(partition("甲乙丙丁戊己".as_bytes(), 16), vec![bytes(0, 17)]);
        assert_eq!(partition(b"abcdefghijklmnopq", 16), vec![bytes(0, 16)]);
        assert!(partition(b"", 16).is_empty());
    }

    #[test]
    fn u8_partition_covers() {
        let mut state = 0x7134_85af_8129_5d67_u64;
        for case in 0..100 {
            let mut source = Vec::new();
            for _ in 0..80 {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                match state % 8 {
                    0 => source.push(b'\n'),
                    1 => source.push(b'\r'),
                    2 => source.push(0xff),
                    3 => source.extend_from_slice("快".as_bytes()),
                    4 => source.extend_from_slice("取".as_bytes()),
                    _ => source.push(b'a' + (state % 26) as u8),
                }
            }
            let p = 16 + case % 49;
            let parts = partition(&source, p);
            let mut expected_start = 0u64;
            for piece in parts {
                assert_eq!(piece.first_byte, expected_start);
                assert!(piece.last_byte >= piece.first_byte);
                expected_start = piece.last_byte.saturating_add(1);
                match piece.range {
                    RefRange::Bytes { first, last } => {
                        assert_eq!((first, last), (piece.first_byte, piece.last_byte));
                    }
                    RefRange::Lines { first, last } => {
                        let mut line_number = 0u64;
                        let mut offset = 0u64;
                        let mut range_start = None;
                        let mut range_end = None;
                        for line in source.split_inclusive(|b| *b == b'\n') {
                            line_number = line_number.saturating_add(1);
                            if line_number == first {
                                range_start = Some(offset);
                            }
                            offset = offset.saturating_add(line.len() as u64);
                            if line_number == last {
                                range_end = Some(offset.saturating_sub(1));
                            }
                        }
                        assert_eq!(range_start, Some(piece.first_byte));
                        assert_eq!(range_end, Some(piece.last_byte));
                    }
                }
            }
            assert_eq!(expected_start, source.len() as u64);
        }
    }
}
