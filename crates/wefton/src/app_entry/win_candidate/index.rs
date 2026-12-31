use super::{ErrorCode, WeftonError, refuse};
use std::collections::HashSet;

const INDEX_LIMIT: usize = 16 * 1024 * 1024;
const ENTRY_LIMIT: usize = 100_000;
const HEADER: usize = 12;
const FIXED_ENTRY: usize = 62;
const CHECKSUM: usize = 20;

pub fn rebuild_candidate_index(
    bytes: &[u8],
    sha1: fn(&[u8]) -> [u8; CHECKSUM],
) -> Result<Vec<u8>, WeftonError> {
    rebuild_candidate_index_checked(bytes, sha1, |_| Ok(()))
}

pub(super) fn rebuild_candidate_index_checked(
    bytes: &[u8],
    sha1: fn(&[u8]) -> [u8; CHECKSUM],
    mut check_path: impl FnMut(&str) -> Result<(), WeftonError>,
) -> Result<Vec<u8>, WeftonError> {
    let malformed = || refuse(ErrorCode::IntegrityFailure, "win_candidate_index_invalid");
    if bytes.len() < HEADER + CHECKSUM
        || bytes.len() > INDEX_LIMIT
        || &bytes[..8] != b"DIRC\0\0\0\x02"
    {
        return Err(malformed());
    }
    let (body, recorded) = bytes.split_at(bytes.len() - CHECKSUM);
    if sha1(body).as_slice() != recorded {
        return Err(malformed());
    }
    let entry_count = u32::from_be_bytes(body[8..HEADER].try_into().unwrap()) as usize;
    if entry_count > ENTRY_LIMIT || entry_count > (body.len() - HEADER) / FIXED_ENTRY {
        return Err(malformed());
    }
    let mut clean = body[..HEADER].to_vec();
    let mut remaining = &body[HEADER..];
    let mut previous = b"".as_slice();
    let mut folded = HashSet::with_capacity(entry_count);
    for _ in 0..entry_count {
        if remaining.len() < FIXED_ENTRY {
            return Err(malformed());
        }
        let flags = u16::from_be_bytes(remaining[60..FIXED_ENTRY].try_into().unwrap());
        let mode = u32::from_be_bytes(remaining[24..28].try_into().unwrap());
        if flags & 0xf000 != 0 || !matches!(mode, 0o100644 | 0o100755) {
            return Err(malformed());
        }
        let path = &remaining[FIXED_ENTRY..];
        let end = path
            .iter()
            .position(|&byte| byte == 0)
            .ok_or_else(malformed)?;
        if end == 0 || end > 32_767 || usize::from(flags) != end.min(0x0fff) {
            return Err(malformed());
        }
        let name = &path[..end];
        let name_text = std::str::from_utf8(name).map_err(|_| malformed())?;
        if name <= previous || !name_text.split('/').all(valid_windows_part) {
            return Err(malformed());
        }
        let lower = name_text.to_lowercase();
        if !folded.insert(lower) {
            return Err(malformed());
        }
        check_path(name_text)?;
        previous = name;
        let padded = (FIXED_ENTRY + end + 1).next_multiple_of(8);
        let entry = remaining.get(..padded).ok_or_else(malformed)?;
        if entry[FIXED_ENTRY + end..].iter().any(|byte| *byte != 0) {
            return Err(malformed());
        }
        let offset = clean.len();
        clean.extend_from_slice(entry);
        clean[offset..offset + 24].fill(0);
        clean[offset + 28..offset + 40].fill(0);
        remaining = &remaining[padded..];
    }
    for path in &folded {
        if path
            .match_indices('/')
            .any(|(end, _)| folded.contains(&path[..end]))
        {
            return Err(malformed());
        }
    }
    if !remaining.is_empty() {
        if remaining.len() < 8 || !remaining.starts_with(b"TREE") {
            return Err(malformed());
        }
        let size = u32::from_be_bytes(remaining[4..8].try_into().unwrap()) as usize;
        if size != remaining.len() - 8 {
            return Err(malformed());
        }
    }
    clean.extend_from_slice(&sha1(&clean));
    Ok(clean)
}

pub(super) fn valid_windows_part(part: &str) -> bool {
    if part.is_empty()
        || matches!(part, "." | "..")
        || part.ends_with(['.', ' '])
        || part
            .chars()
            .any(|c| c.is_control() || "\\:\"<>|?*".contains(c))
    {
        return false;
    }
    let lower = part.to_lowercase();
    if lower == ".git" || lower.starts_with("git~") || lower.starts_with(".git~") {
        return false;
    }
    let device = lower.split('.').next().unwrap().trim_end_matches(' ');
    !matches!(device, "con" | "prn" | "aux" | "nul" | "conin$" | "conout$")
        && !["com", "lpt"].iter().any(|prefix| {
            device.strip_prefix(*prefix).is_some_and(|suffix| {
                matches!(
                    suffix,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha1(data: &[u8]) -> [u8; CHECKSUM] {
        ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, data)
            .as_ref()
            .try_into()
            .unwrap()
    }

    fn index(entries: &[(&str, u32, u16)], tail: &[u8]) -> Vec<u8> {
        let mut bytes = b"DIRC\0\0\0\x02".to_vec();
        bytes.extend_from_slice(&(entries.len() as u32).to_be_bytes());
        for (path, mode, flags) in entries {
            let start = bytes.len();
            bytes.extend([0x44; FIXED_ENTRY]);
            bytes[start + 24..start + 28].copy_from_slice(&mode.to_be_bytes());
            bytes[start + 60..start + FIXED_ENTRY].copy_from_slice(&flags.to_be_bytes());
            bytes.extend_from_slice(path.as_bytes());
            bytes.resize(
                start + (FIXED_ENTRY + path.len() + 1).next_multiple_of(8),
                0,
            );
        }
        bytes.extend_from_slice(tail);
        bytes.extend_from_slice(&sha1(&bytes));
        bytes
    }

    #[test]
    fn rebuild_index_discards_worker_stat_records_and_cache() {
        let bytes = index(&[("file", 0o100644, 4)], b"TREE\0\0\0\x03raw");
        let rebuilt = rebuild_candidate_index(&bytes, sha1).unwrap();
        assert_eq!(rebuilt.len(), HEADER + 72 + CHECKSUM);
        assert_eq!(&rebuilt[HEADER..HEADER + 24], &[0; 24]);
        assert_eq!(&rebuilt[HEADER + 28..HEADER + 40], &[0; 12]);
        assert_eq!(&rebuilt[HEADER + 40..HEADER + 60], &[0x44; 20]);
        assert_eq!(rebuild_candidate_index(&rebuilt, sha1).unwrap(), rebuilt);
    }

    #[test]
    fn rebuild_index_refuses_untrusted_metadata_and_path_collisions() {
        for path in [
            "../outside",
            ".git/config",
            "dir/GIT~1/config",
            "dir/trailing.",
            "aux.txt",
            "file:ads",
        ] {
            let bad = index(&[(path, 0o100644, path.len() as u16)], b"");
            assert!(rebuild_candidate_index(&bad, sha1).is_err(), "{path}");
        }
        for bad in [
            index(&[("mod", 0o160000, 3)], b""),
            index(&[("file", 0o100644, 0x8004)], b""),
            index(&[("A", 0o100644, 1), ("a", 0o100644, 1)], b""),
            index(&[("A", 0o100644, 1), ("a/b", 0o100644, 3)], b""),
            index(&[("file", 0o100644, 4)], b"link\0\0\0\0"),
            index(&[("file", 0o100644, 4)], b"FSMN\0\0\0\0"),
        ] {
            assert!(rebuild_candidate_index(&bad, sha1).is_err());
        }
        let mut bad_checksum = index(&[], b"");
        *bad_checksum.last_mut().unwrap() ^= 1;
        assert!(rebuild_candidate_index(&bad_checksum, sha1).is_err());
    }
}
