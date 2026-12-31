use super::{CandidateRequest, ErrorCode, WeftonError, refuse, verify_export_envelope};
use flate2::{Decompress, FlushDecompress, Status};
use std::time::Instant;

const MAX_COUNT: u32 = 100_000;
const MAX_OBJECT: u64 = 64 * 1024 * 1024;
const MAX_DECODED: u64 = 256 * 1024 * 1024;
const PACK_TRAILER: usize = 20;

fn invalid() -> WeftonError {
    refuse(ErrorCode::IntegrityFailure, "win_candidate_pack_invalid")
}

fn exceeded() -> WeftonError {
    refuse(
        ErrorCode::LimitExceeded,
        "win_candidate_pack_budget_exceeded",
    )
}

fn byte(input: &mut &[u8]) -> Result<u8, WeftonError> {
    let (next, rest) = input.split_first().ok_or_else(invalid)?;
    *input = rest;
    Ok(*next)
}

fn var_size(input: &mut &[u8], mut size: u64, mut shift: u32) -> Result<u64, WeftonError> {
    loop {
        let next = byte(input)?;
        let low = u64::from(next & 127);
        if shift >= 64 || low > (MAX_OBJECT >> shift) {
            return Err(exceeded());
        }
        size |= low << shift;
        if size > MAX_OBJECT {
            return Err(exceeded());
        }
        if next & 128 == 0 {
            return Ok(size);
        }
        shift += 7;
    }
}

fn read_ofs(input: &mut &[u8], max: usize) -> Result<(), WeftonError> {
    let mut next = byte(input)?;
    let mut offset = usize::from(next & 127);
    while next & 128 != 0 {
        next = byte(input)?;
        offset = offset
            .checked_add(1)
            .and_then(|n| n.checked_mul(128))
            .and_then(|n| n.checked_add(usize::from(next & 127)))
            .filter(|&n| n <= max)
            .ok_or_else(invalid)?;
    }
    if offset == 0 || offset > max {
        return Err(invalid());
    }
    Ok(())
}

fn inflate(
    pack: &mut &[u8],
    declared: u64,
    delta: bool,
    deadline: Instant,
) -> Result<u64, WeftonError> {
    let mut stream = Decompress::new(true);
    let mut prefix = [0_u8; 20];
    let mut prefix_len = 0;
    let mut buffer = [0_u8; 8192];
    loop {
        if Instant::now() >= deadline {
            return Err(exceeded());
        }
        let old_in = stream.total_in();
        let old_out = stream.total_out();
        let result = stream
            .decompress(pack, &mut buffer, FlushDecompress::None)
            .map_err(|_| invalid())?;
        let consumed = (stream.total_in() - old_in) as usize;
        let written = (stream.total_out() - old_out) as usize;
        *pack = pack.get(consumed..).ok_or_else(invalid)?;
        if stream.total_out() > declared {
            return Err(invalid());
        }
        if delta {
            let n = written.min(prefix.len() - prefix_len);
            prefix[prefix_len..prefix_len + n].copy_from_slice(&buffer[..n]);
            prefix_len += n;
        }
        if result == Status::StreamEnd {
            if stream.total_out() != declared {
                return Err(invalid());
            }
            if !delta {
                return Ok(declared);
            }
            let mut header = &prefix[..prefix_len];
            let _source_size = var_size(&mut header, 0, 0)?;
            let result_size = var_size(&mut header, 0, 0)?;
            return Ok(declared + result_size);
        }
        if consumed == 0 && written == 0 {
            return Err(invalid());
        }
    }
}

pub fn check_candidate_pack_budget(
    request: &CandidateRequest<'_>,
    bundle: &[u8],
    deadline: Instant,
) -> Result<u64, WeftonError> {
    Ok(candidate_pack_for_import(request, bundle, deadline)?.1)
}

pub fn candidate_pack_for_import<'a>(
    request: &CandidateRequest<'_>,
    bundle: &'a [u8],
    deadline: Instant,
) -> Result<(&'a [u8], u64), WeftonError> {
    verify_export_envelope(request, bundle)?;
    let separator = bundle
        .windows(2)
        .position(|bytes| bytes == b"\n\n")
        .ok_or_else(invalid)?;
    let pack = &bundle[separator + 2..];
    if pack.len() < 12 + PACK_TRAILER || pack[..8] != *b"PACK\0\0\0\x02" {
        return Err(invalid());
    }
    let count = u32::from_be_bytes(pack[8..12].try_into().unwrap());
    if count == 0 || count > MAX_COUNT {
        return Err(exceeded());
    }
    let data = &pack[12..pack.len() - PACK_TRAILER];
    let mut body = data;
    let mut decoded = 0;
    for _ in 0..count {
        let max_offset = data.len() - body.len();
        let first = byte(&mut body)?;
        let kind = (first >> 4) & 7;
        let size = u64::from(first & 15);
        let size = if first & 128 == 0 {
            size
        } else {
            var_size(&mut body, size, 4)?
        };
        match kind {
            1..=4 => {}
            6 => read_ofs(&mut body, max_offset)?,
            7 => {
                let base = body.get(..20).ok_or_else(invalid)?;
                if base.iter().all(|&b| b == 0) {
                    return Err(invalid());
                }
                body = &body[20..];
            }
            _ => return Err(invalid()),
        }
        let charge = inflate(&mut body, size, matches!(kind, 6 | 7), deadline)?;
        decoded += charge;
        if decoded > MAX_DECODED {
            return Err(exceeded());
        }
    }
    if !body.is_empty() {
        return Err(invalid());
    }
    Ok((pack, decoded))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::ZlibEncoder};
    use std::{io::Write, time::Duration};

    const REQUEST: CandidateRequest<'_> = CandidateRequest {
        project_id: "p1",
        agent_id: "agent_1",
        task_id: "task_1",
        report_revision: 1,
        assigned_branch: "wefton/p1/writer",
        expected_base: "1111111111111111111111111111111111111111",
        nominated_tip: "2222222222222222222222222222222222222222",
    };

    fn bundle(header: &[u8], plain: &[u8]) -> Vec<u8> {
        let mut data = format!(
            "# v2 git bundle\n-{} base\n{} refs/heads/{}\n\n",
            REQUEST.expected_base, REQUEST.nominated_tip, REQUEST.assigned_branch
        )
        .into_bytes();
        data.extend(b"PACK\0\0\0\x02\0\0\0\x01");
        data.extend(header);
        let mut compressor = ZlibEncoder::new(Vec::new(), Compression::fast());
        compressor.write_all(plain).unwrap();
        data.extend(compressor.finish().unwrap());
        data.extend([1; 20]);
        data
    }

    #[test]
    fn pack_budget_refuses_size_lies_and_truncation() {
        let soon = Instant::now() + Duration::from_secs(60);
        assert_eq!(
            check_candidate_pack_budget(&REQUEST, &bundle(&[0x33], b"abc"), soon).unwrap(),
            3
        );
        assert!(check_candidate_pack_budget(&REQUEST, &bundle(&[0x32], b"abc"), soon).is_err());
        let mut short = bundle(&[0x33], b"abc");
        short.pop();
        assert!(check_candidate_pack_budget(&REQUEST, &short, soon).is_err());
        assert!(
            check_candidate_pack_budget(&REQUEST, &bundle(&[0x30], b""), Instant::now()).is_err()
        );
    }

    #[test]
    fn pack_budget_counts_expanded_delta_target() {
        let mut header = vec![0x72];
        header.extend([1; 20]);
        let soon = Instant::now() + Duration::from_secs(60);
        assert_eq!(
            check_candidate_pack_budget(&REQUEST, &bundle(&header, &[3, 5]), soon).unwrap(),
            7
        );
        header[0] = 0x76;
        let too_large = bundle(&header, &[1, 128, 128, 128, 128, 1]);
        assert_eq!(
            check_candidate_pack_budget(&REQUEST, &too_large, soon)
                .unwrap_err()
                .code,
            ErrorCode::LimitExceeded,
        );
    }
}
