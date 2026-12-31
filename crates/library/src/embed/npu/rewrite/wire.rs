//! Inspect before prost drops unknown fields. Only recurse into message
//! payloads. Strings, packed scalars and raw tensor data stay opaque.
use prost::encoding::{DecodeContext, WireType, decode_key, decode_varint, skip_field};

#[derive(Clone, Copy, Debug)]
enum Kind {
    ModelProto,
    GraphProto,
    NodeProto,
    AttributeProto,
    TensorProto,
    ValueInfoProto,
    TypeProto,
    TensorTypeProto,
    TensorShapeProto,
    Dimension,
    FunctionProto,
    StringStringEntryProto,
    OperatorSetIdProto,
}

pub(super) fn validate(bytes: &[u8]) -> Result<(), String> {
    scan(Kind::ModelProto, bytes, 0)
}

fn scan(kind: Kind, mut bytes: &[u8], depth: u32) -> Result<(), String> {
    use Kind::*;
    let malformed = || format!("malformed {kind:?} / {kind:?} 格式錯誤");
    if depth > 64 {
        return Err(malformed());
    }
    while !bytes.is_empty() {
        let (tag, wire) = decode_key(&mut bytes).map_err(|_| malformed())?;
        let child = match (kind, tag) {
            (ModelProto, 7) | (AttributeProto, 6 | 11) => GraphProto,
            (ModelProto, 8) | (FunctionProto, 9) => OperatorSetIdProto,
            (ModelProto, 14) | (TensorProto, 13) => StringStringEntryProto,
            (ModelProto, 25) => FunctionProto,
            (GraphProto, 1) | (FunctionProto, 7) => NodeProto,
            (GraphProto, 5) | (AttributeProto, 5 | 10) => TensorProto,
            (GraphProto, 11..=13) => ValueInfoProto,
            (NodeProto, 5) => AttributeProto,
            (ValueInfoProto, 2) => TypeProto,
            (TypeProto, 1) => TensorTypeProto,
            (TensorTypeProto, 2) => TensorShapeProto,
            (TensorShapeProto, 1) => Dimension,
            (ModelProto, 1..=6)
            | (FunctionProto, 1 | 4..=6 | 8 | 10)
            | (GraphProto, 2 | 10)
            | (NodeProto, 1..=4 | 6 | 7)
            | (AttributeProto, 1..=4 | 7..=9 | 13 | 20 | 21)
            | (TensorProto, 1 | 2 | 4 | 5 | 7..=9 | 12 | 14)
            | (ValueInfoProto, 1 | 3)
            | (TensorTypeProto, 1)
            | (Dimension | StringStringEntryProto | OperatorSetIdProto, 1 | 2) => {
                // The following typed decode enforces scalar wire types.
                if matches!(wire, WireType::StartGroup | WireType::EndGroup) {
                    return Err(malformed());
                }
                skip_field(wire, tag, &mut bytes, DecodeContext::default())
                    .map_err(|_| malformed())?;
                continue;
            }
            _ => {
                return Err(format!(
                    "unsupported {kind:?} field {tag} / 不支援 {kind:?} 欄位 {tag}"
                ));
            }
        };
        if wire != WireType::LengthDelimited {
            return Err(malformed());
        }
        let len = decode_varint(&mut bytes).map_err(|_| malformed())?;
        let (payload, rest) = bytes
            .split_at_checked(usize::try_from(len).map_err(|_| malformed())?)
            .ok_or_else(malformed)?;
        scan(child, payload, depth + 1)?;
        bytes = rest;
    }
    Ok(())
}
