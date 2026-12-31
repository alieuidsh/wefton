use super::{
    Failure,
    json::{bytes, one, parse},
    signed,
    verify::b64,
};
use crate::runtime_list::hex;
use serde_json::Value;
use sha2::{Digest, Sha256};

type Hash = [u8; 32];

fn integer(value: &Value) -> Option<u64> {
    let s = value.as_str()?;
    let n = s.parse::<u64>().ok()?;
    (s == n.to_string() && n <= i64::MAX as u64).then_some(n)
}

fn certificate(value: &Value) -> Option<Vec<u8>> {
    let pem = bytes(value)?;
    let text = std::str::from_utf8(&pem).ok()?;
    let text = text.strip_suffix('\n').unwrap_or(text);
    let body = text
        .strip_prefix("-----BEGIN CERTIFICATE-----\n")?
        .strip_suffix("\n-----END CERTIFICATE-----")?;
    b64(&body.replace('\n', ""))
}

fn match_body(body: &[u8], statement: &[u8], cert: &[u8]) -> Result<Vec<u8>, Failure> {
    let entry = parse(body).ok_or(Failure::Body)?;
    let spec = &entry["spec"];
    let signer = one(&spec["signatures"]).ok_or(Failure::Body)?;
    if entry["kind"] != "dsse"
        || entry["apiVersion"] != "0.0.1"
        || spec["payloadHash"]["algorithm"] != "sha256"
        || spec["payloadHash"]["value"] != hex(&Sha256::digest(statement))
        || certificate(&signer["verifier"]).as_deref() != Some(cert)
    {
        return Err(Failure::Body);
    }
    bytes(&signer["signature"]).ok_or(Failure::Body)
}

pub(super) fn verify(
    entry: &Value,
    log: &[u8],
    statement: &[u8],
    cert: &[u8],
) -> Result<(u64, Vec<u8>), Failure> {
    let id: Hash = Sha256::digest(log).into();
    if bytes(&entry["logId"]["keyId"]).as_deref() != Some(&id)
        || entry["kindVersion"]["kind"] != "dsse"
        || entry["kindVersion"]["version"] != "0.0.1"
    {
        return Err(Failure::Log);
    }
    let body = bytes(&entry["canonicalizedBody"]).ok_or(Failure::Body)?;
    // Check the binding independently of the log signatures.
    let signature = match_body(&body, statement, cert)?;
    let time = integer(&entry["integratedTime"]).ok_or(Failure::Set)?;
    let index = integer(&entry["logIndex"]).ok_or(Failure::Set)?;
    // The four keys are in JCS order. Base64 and lowercase hex need no
    // escaping. The SET uses the global index, unlike the per-tree proof.
    let message = format!(
        r#"{{"body":{},"integratedTime":{},"logID":"{}","logIndex":{}}}"#,
        entry["canonicalizedBody"],
        time,
        hex(&id),
        index
    );
    let set = bytes(&entry["inclusionPromise"]["signedEntryTimestamp"]).ok_or(Failure::Set)?;
    if !signed(log, message.as_bytes(), &set) {
        return Err(Failure::Set);
    }
    let proof = &entry["inclusionProof"];
    let size = integer(&proof["treeSize"]).ok_or(Failure::Proof)?;
    let root = inclusion(proof, &body, size).ok_or(Failure::Proof)?;
    checkpoint(proof, size, &root, log, &id)?;
    Ok((time, signature))
}

// RFC 6962 audit path. A lone rightmost subtree is promoted until
// it has a sibling. Consume exactly one hash per actual sibling.
fn inclusion(proof: &Value, body: &[u8], size: u64) -> Option<Hash> {
    let mut index = integer(&proof["logIndex"])?;
    if index >= size {
        return None;
    }
    let mut last = size - 1;
    let mut hash: Hash = Sha256::new()
        .chain_update([0])
        .chain_update(body)
        .finalize()
        .into();
    let mut path = proof["hashes"].as_array()?.iter();
    while last > 0 {
        if index % 2 == 1 || index < last {
            let sibling: Hash = bytes(path.next()?)?.try_into().ok()?;
            let (left, right) = if index % 2 == 1 {
                (sibling, hash)
            } else {
                (hash, sibling)
            };
            hash = Sha256::new()
                .chain_update([1])
                .chain_update(left)
                .chain_update(right)
                .finalize()
                .into();
        }
        last >>= 1;
        index >>= 1;
    }
    (path.next().is_none() && bytes(&proof["rootHash"])?.as_slice() == hash).then_some(hash)
}

fn checkpoint(proof: &Value, size: u64, root: &Hash, log: &[u8], id: &Hash) -> Result<(), Failure> {
    let envelope = proof["checkpoint"]["envelope"]
        .as_str()
        .ok_or(Failure::Checkpoint)?;
    let (header, signatures) = envelope.rsplit_once("\n\n").ok_or(Failure::Checkpoint)?;
    let mut lines = header.split('\n');
    let origin = lines.next().ok_or(Failure::Checkpoint)?;
    if !origin
        .strip_prefix("rekor.sigstore.dev - ")
        .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        || lines.next() != Some(size.to_string().as_str())
        || lines.next().and_then(b64).as_deref() != Some(root)
    {
        return Err(Failure::Checkpoint);
    }
    // The entire note, including any extensions and its final LF, is signed.
    let note = &envelope.as_bytes()[..header.len() + 1];
    let mut found = false;
    for line in signatures
        .strip_suffix('\n')
        .ok_or(Failure::Note)?
        .split('\n')
    {
        let (name, encoded) = line
            .strip_prefix("— ")
            .and_then(|s| s.split_once(' '))
            .ok_or(Failure::Note)?;
        let signature = b64(encoded).ok_or(Failure::Note)?;
        if name.is_empty() || name.contains(char::is_whitespace) || signature.len() <= 4 {
            return Err(Failure::Note);
        }
        if name == "rekor.sigstore.dev" && signature[..4] == id[..4] {
            if found || !signed(log, note, &signature[4..]) {
                return Err(Failure::Note);
            }
            found = true;
        }
    }
    if !found {
        return Err(Failure::Note);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    // Build complete trees recursively, independently of the iterative verifier.
    fn tree(start: u8, size: u8, index: u8, path: &mut Vec<String>) -> Hash {
        if size == 1 {
            return Sha256::digest([0, start]).into();
        }
        let split = size.next_power_of_two() / 2;
        let left = tree(start, split, index, path);
        let right = tree(start + split, size - split, index, path);
        if (start..start + size).contains(&index) {
            path.push(STANDARD.encode(if index < start + split { right } else { left }));
        }
        Sha256::digest([&[1][..], &left, &right].concat()).into()
    }

    #[test]
    fn inclusion_handles_unbalanced_right_edges() {
        for size in 1..=17 {
            for index in 0..size {
                let mut hashes = Vec::new();
                let root = tree(0, size, index, &mut hashes);
                let proof = serde_json::json!({
                    "logIndex":index.to_string(), "rootHash":STANDARD.encode(root), "hashes":hashes
                });
                assert_eq!(inclusion(&proof, &[index], size.into()), Some(root));
                assert_eq!(inclusion(&proof, &[index + 1], size.into()), None);
            }
        }
    }
}
