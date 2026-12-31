//! ACCEPTANCE:
use super::super::*;

#[test]
fn fresh_readers_see_second_process_wal_update() {
    const KEY: &str = "WEFTON_TEST_VECTOR_DB";
    if let Some(path) = std::env::var_os(KEY) {
        let db = Connection::open(path).unwrap();
        assert_eq!(
            db.execute("UPDATE vectors SET data=x'007f' WHERE chunk_id=1", [])
                .unwrap(),
            1
        );
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("library.db");
    let keeper = Connection::open(&path).unwrap();
    keeper.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE chunks(id INTEGER PRIMARY KEY); INSERT INTO chunks VALUES (1);").unwrap();
    wefton_library::embed::ensure_schema(&crate::writer(&keeper)).unwrap();
    keeper
        .execute("INSERT INTO vectors VALUES (1,1.0,x'7f00','recipe')", [])
        .unwrap();
    let mut cache = VectorIndexCache::new();
    let mut score = || {
        let db =
            Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        cache
            .get_or_load(&path, &db, None)
            .unwrap()
            .search(&[0., 1.], 1)[0]
            .1
    };
    assert_eq!(score(), 0.);
    assert_eq!(score(), 0.);
    assert!(
        std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "udb14_npu::round4::fresh_readers_see_second_process_wal_update"
            ])
            .env(KEY, &path)
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(score(), 1.);
    assert_eq!(cache.load_count(), 2);
    keeper.execute("DELETE FROM chunks", []).unwrap();
    assert!(cache.get_or_load(&path, &keeper, None).unwrap().is_empty());
}

fn model() -> ModelProto {
    ModelProto {
        graph: Some(GraphProto::default()),
        opset_import: vec![OperatorSetIdProto {
            domain: String::new(),
            version: 21,
        }],
        ..Default::default()
    }
}

#[test]
fn refuse_non_microsoft_rotary_even_in_function_subgraph() {
    use wefton_library::embed::npu::onnx_proto::AttributeProto;
    for domain in ["", "other"] {
        let mut m = model();
        let rotary = NodeProto {
            domain: domain.into(),
            op_type: "RotaryEmbedding".into(),
            ..Default::default()
        };
        m.graph.as_mut().unwrap().node.push(rotary);
        let mut nested = model();
        nested.functions.push(FunctionProto {
            node: vec![NodeProto {
                op_type: "If".into(),
                attribute: vec![AttributeProto {
                    g: m.graph.clone(),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        });
        for input in [m, nested] {
            let err = rewrite_onnx_bytes(&input.encode_to_vec()).unwrap_err();
            assert!(err.message.contains("RotaryEmbedding"), "{err:?}");
        }
    }
}

#[test]
fn nested_and_non_graph_fields_cannot_disappear() {
    for (path, kind) in [
        (&[25, 7, 5, 5, 6][..], "TensorProto"),
        (&[7, 1, 5, 10, 6], "TensorProto"),
        (&[7, 1, 5, 6, 15], "GraphProto"),
        (&[7, 1, 5, 11, 5, 6], "TensorProto"),
        (&[7, 11, 2, 4], "TypeProto"),
        (&[7, 12, 4], "ValueInfoProto"),
        (&[7, 13, 2, 1, 2, 1, 3], "Dimension"),
        (&[7, 1, 8], "NodeProto"),
        (&[7, 1, 5, 22], "AttributeProto"),
        (&[25, 11], "FunctionProto"),
        (&[14, 3], "StringStringEntryProto"),
        (&[8, 3], "OperatorSetIdProto"),
        (&[20], "ModelProto"),
    ] {
        let mut bytes = vec![];
        for &tag in path.iter().rev() {
            let mut outer = vec![];
            prost::encoding::encode_key(
                tag,
                prost::encoding::WireType::LengthDelimited,
                &mut outer,
            );
            outer.push(bytes.len() as u8);
            outer.extend(bytes);
            bytes = outer;
        }
        let mut input = model().encode_to_vec();
        input.extend(bytes);
        let err = rewrite_onnx_bytes(&input).unwrap_err();
        assert!(
            is_model_integrity(&err) && err.message.contains(kind),
            "{path:?} {err:?}"
        );
    }
}

#[test]
fn explicit_zero_dimension_survives_round_trip() {
    // graph.input.type.tensor_type.shape.dim.dim_value = 0, distinct from unknown.
    let bytes = [
        0x3a, 12, 0x5a, 10, 0x12, 8, 0x0a, 6, 0x12, 4, 0x0a, 2, 0x08, 0, 0x42, 2, 0x10, 21,
    ];
    assert_eq!(rewrite_onnx_bytes(&bytes).unwrap().0, bytes);
}

#[test]
fn malformed_framing_is_an_integrity_failure() {
    for tail in [
        &[0x3a, 3, 0x0a, 4, 0][..],
        &[0x3a, 0x80],
        &[0x80; 12],
        &[0x3a, 1, 0],
        &[0x3a, 1, 0x0f],
        &[
            0x12, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 1,
        ],
    ] {
        let mut input = model().encode_to_vec();
        input.extend(tail);
        let error = rewrite_onnx_bytes(&input).unwrap_err();
        assert!(is_model_integrity(&error), "{error:?}");
    }
}
