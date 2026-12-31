//! ACCEPTANCE:
use super::super::*;
use ort::{session::Session, value::Tensor};
use wefton_library::embed::npu::onnx_proto::{
    Dimension, TensorShapeProto, TensorTypeProto, TypeProto,
};
use wefton_library::embed::{cosine_f32, init_ort_dynamic};

fn value(name: &str, elem_type: i32, dims: &[i64]) -> ValueInfoProto {
    ValueInfoProto {
        name: name.into(),
        r#type: Some(TypeProto {
            tensor_type: Some(TensorTypeProto {
                elem_type,
                shape: Some(TensorShapeProto {
                    dim: dims
                        .iter()
                        .map(|&n| Dimension {
                            dim_value: Some(n),
                            ..Default::default()
                        })
                        .collect(),
                }),
            }),
        }),
        ..Default::default()
    }
}

fn cpu_fixture() -> Vec<u8> {
    let mut model = ModelProto::decode(&*synthetic_model(0, vec![1], 21)).unwrap();
    model.functions.clear();
    let g = model.graph.as_mut().unwrap();
    let dims = [1, 3, 8];
    g.input = vec![
        value("x", TENSOR_FLOAT, &dims),
        value("skip", TENSOR_FLOAT, &dims),
    ];
    g.output = ["rope_out", "skip_y", "skip_res", "sln_y"]
        .map(|name| value(name, TENSOR_FLOAT, &dims))
        .to_vec();
    g.output.push(value("total_elems", TENSOR_INT64, &[]));
    // The optional mean and inverse outputs are unused by the host model.
    g.node[1].output[1].clear();
    g.node[1].output[2].clear();
    g.node[2].output.truncate(1);
    for t in &mut g.initializer {
        match t.name.as_str() {
            "cos_cache" => t.float_data = (0..64).map(|n| (n as f32 * 0.17).cos()).collect(),
            "sin_cache" => t.float_data = (0..64).map(|n| (n as f32 * 0.17).sin()).collect(),
            "gamma" => t.float_data = vec![1., 0.5, 2., 1.5, 0.5, 1., 1.5, 2.],
            _ => {}
        }
    }
    model.encode_to_vec()
}

#[test]
fn cpu_fixture_rewrites_all_four_ops() {
    let (_, counts) = rewrite_onnx_bytes(&cpu_fixture()).unwrap();
    assert_eq!(
        [
            counts.rotary_embedding,
            counts.skip_simplified_ln,
            counts.simplified_ln,
            counts.size_ops
        ],
        [1; 4]
    );
}

#[test]
#[ignore = "requires staged ONNX Runtime CPU shared library in WEFTON_TEST_ONNXRUNTIME"]
fn ort_cpu_original_vs_rewritten() {
    let path = PathBuf::from(
        std::env::var_os("WEFTON_TEST_ONNXRUNTIME").expect("set WEFTON_TEST_ONNXRUNTIME"),
    );
    let env = init_ort_dynamic(&path).unwrap();
    let original = cpu_fixture();
    let (rewritten, _) = rewrite_onnx_bytes(&original).unwrap();
    let run = |bytes: &[u8]| {
        let mut session = Session::builder(env)
            .unwrap()
            .commit_from_memory(bytes)
            .unwrap();
        let x = Tensor::from_array((
            [1, 3, 8],
            (0..24).map(|i| i as f32 / 8. - 1.).collect::<Vec<_>>(),
        ))
        .unwrap();
        let skip = Tensor::from_array(([1, 3, 8], vec![0.25f32; 24])).unwrap();
        let output = session.run(ort::inputs![x, skip]).unwrap();
        assert_eq!(
            output["total_elems"].try_extract_tensor::<i64>().unwrap().1,
            &[24]
        );
        ["rope_out", "skip_y", "skip_res", "sln_y"].map(|name| {
            let (dims, values) = output[name].try_extract_tensor::<f32>().unwrap();
            assert_eq!(&dims[..], &[1, 3, 8]);
            values.to_vec()
        })
    };
    for (before, after) in run(&original).iter().zip(run(&rewritten)) {
        let cosine = cosine_f32(before, &after);
        assert!(cosine >= 0.9999, "cosine={cosine}");
    }
}

// Small offline CPU oracle for this fixture. Integral shape values and indices
// here all fit exactly in f32. The ORT test above also checks native types.
use ndarray::{ArrayD, Axis, arr0, arr1, concatenate};
use std::collections::HashMap;

fn evaluate(bytes: &[u8]) -> HashMap<String, ArrayD<f32>> {
    let graph = ModelProto::decode(bytes).unwrap().graph.unwrap();
    let mut tensors = HashMap::new();
    for t in graph.initializer {
        let dims: Vec<_> = t.dims.iter().map(|&i| i as usize).collect();
        let values = match t.data_type {
            TENSOR_INT64 => t.int64_data.iter().map(|&i| i as f32).collect(),
            TENSOR_FLOAT => t.float_data,
            _ => panic!("unexpected initializer"),
        };
        tensors.insert(t.name, ArrayD::from_shape_vec(dims, values).unwrap());
    }
    tensors.insert(
        "x".into(),
        ArrayD::from_shape_vec(vec![1, 3, 8], (0..24).map(|i| i as f32 / 8. - 1.).collect())
            .unwrap(),
    );
    tensors.insert("skip".into(), ArrayD::from_elem(vec![1, 3, 8], 0.25));
    for node in graph.node {
        let inputs: Vec<_> = node.input.iter().map(|k| &tensors[k]).collect();
        let x = inputs[0];
        let last = || Axis(x.ndim() - 1);
        let attr = |name: &str| node.attribute.iter().find(|a| a.name == name).unwrap();
        let mut extra = None;
        let result = match node.op_type.as_str() {
            // Direct per-token definitions of the original fused operations.
            "RotaryEmbedding" => {
                let mut y = x.clone();
                for token in 0..3 {
                    let pos = inputs[1][[0]] as usize + token;
                    for j in 0..4 {
                        let (c, s) = (inputs[2][[pos, j]], inputs[3][[pos, j]]);
                        let (a, b) = (x[[0, token, j]], x[[0, token, j + 4]]);
                        y[[0, token, j]] = a * c - b * s;
                        y[[0, token, j + 4]] = b * c + a * s;
                    }
                }
                y
            }
            "SkipSimplifiedLayerNormalization" | "SimplifiedLayerNormalization" => {
                let mut y = x.clone();
                if inputs.len() == 3 {
                    y += inputs[1];
                    extra = Some((3, y.clone()));
                }
                let gamma = inputs.last().unwrap();
                for mut row in y.lanes_mut(last()) {
                    let ms = row.iter().map(|v| v * v).sum::<f32>() / row.len() as f32;
                    let rms = (ms + attr("epsilon").f.unwrap()).sqrt();
                    for (elem, scale) in row.iter_mut().zip(gamma.iter()) {
                        *elem = *elem * scale / rms;
                    }
                }
                y
            }
            "Size" => arr0(x.len() as f32).into_dyn(),
            // Execute the emitted primitive graph in dependency order.
            "Shape" => arr1(&x.shape().iter().map(|&v| v as f32).collect::<Vec<_>>()).into_dyn(),
            "Gather" => {
                assert_eq!(attr("axis").i, Some(0));
                let ids: Vec<_> = inputs[1]
                    .iter()
                    .map(|&v| (v as isize).rem_euclid(x.shape()[0] as isize) as usize)
                    .collect();
                if inputs[1].ndim() == 0 {
                    x.index_axis(Axis(0), ids[0]).to_owned()
                } else {
                    x.select(Axis(0), &ids)
                }
            }
            "Range" => ndarray::Array::range(x[[]], inputs[1][[]], inputs[2][[]]).into_dyn(),
            "Reshape" => {
                let mut shape: Vec<_> = inputs[1]
                    .iter()
                    .enumerate()
                    .map(|(i, &v)| if v == 0. { x.shape()[i] } else { v as usize })
                    .collect();
                if let Some(i) = inputs[1].iter().position(|&v| v == -1.) {
                    shape[i] = 1;
                    shape[i] = x.len() / shape.iter().product::<usize>();
                }
                x.to_shape(shape).unwrap().into_owned()
            }
            "Split" => {
                assert_eq!(attr("axis").i, Some(-1));
                assert_eq!(attr("num_outputs").i, Some(2));
                let (first, second) = x.view().split_at(last(), x.len_of(last()) / 2);
                extra = Some((1, second.to_owned()));
                first.to_owned()
            }
            "Unsqueeze" => {
                let mut out = x.view();
                for &axis in inputs[1] {
                    out = out.insert_axis(Axis(axis as usize));
                }
                out.to_owned()
            }
            "Concat" => {
                let axis = attr("axis").i.unwrap().rem_euclid(x.ndim() as i64);
                concatenate(Axis(axis as usize), &[x.view(), inputs[1].view()]).unwrap()
            }
            "Add" => x + inputs[1],
            "Sub" => x - inputs[1],
            "Mul" => x * inputs[1],
            "Div" => x / inputs[1],
            "Sqrt" => x.mapv(f32::sqrt),
            "ReduceMean" => {
                assert_eq!(inputs[1][[0]], -1.);
                assert_eq!(attr("keepdims").i, Some(1));
                x.mean_axis(last()).unwrap().insert_axis(last())
            }
            "ReduceProd" => {
                assert_eq!(attr("keepdims").i, Some(0));
                arr0(x.product()).into_dyn()
            }
            other => panic!("unhandled fixture operator {other}"),
        };
        tensors.insert(node.output[0].clone(), result);
        if let Some((slot, value)) = extra {
            tensors.insert(node.output[slot].clone(), value);
        }
    }
    graph
        .output
        .into_iter()
        .map(|v| {
            let tensor = tensors.remove(&v.name).unwrap();
            (v.name, tensor)
        })
        .collect()
}

#[test]
fn offline_cpu_original_vs_rewritten() {
    let before = cpu_fixture();
    let (after, _) = rewrite_onnx_bytes(&before).unwrap();
    let actual = evaluate(&after);
    assert_eq!(actual.len(), 5);
    for (name, want) in evaluate(&before) {
        let got = &actual[&name];
        assert_eq!(got.shape(), want.shape());
        for (a, b) in got.iter().zip(&want) {
            assert!((a - b).abs() < 1e-6, "{name}: {a} vs {b}");
        }
    }
}
