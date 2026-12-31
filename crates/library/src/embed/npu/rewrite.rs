use super::onnx_proto::{
    ATTR_FLOAT, ATTR_INT, ATTR_INTS, ATTR_TENSOR, AttributeProto, GraphProto, ModelProto,
    NodeProto, TENSOR_FLOAT, TENSOR_INT64, TensorProto,
};
use crate::embed::{model_integrity_error, model_unavailable_error};
use prost::Message;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::Path;
use wefton_foundation::core_error::WeftonError;

mod wire;

pub const REQUIRED_OPSET: i64 = 21;
pub const DROPPED_FEATURE_INPUTS: [&str; 3] =
    ["image_features", "video_features", "audio_features"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RewriteOpCounts {
    pub dropped_inputs: usize,
    pub rotary_embedding: usize,
    pub skip_simplified_ln: usize,
    pub simplified_ln: usize,
    pub size_ops: usize,
}

impl RewriteOpCounts {
    pub fn json(&self) -> Value {
        json!({
            "dropped_inputs": self.dropped_inputs,
            "rotary_embedding": self.rotary_embedding,
            "skip_simplified_ln": self.skip_simplified_ln,
            "simplified_ln": self.simplified_ln,
            "size_ops": self.size_ops,
        })
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn attr_int(node: &NodeProto, name: &str, default: i64) -> i64 {
    node.attribute
        .iter()
        .find(|a| a.name == name)
        .and_then(|a| a.i)
        .unwrap_or(default)
}

fn attr_float(node: &NodeProto, name: &str, default: f32) -> f32 {
    node.attribute
        .iter()
        .find(|a| a.name == name)
        .and_then(|a| a.f)
        .unwrap_or(default)
}

fn make_int_attr(name: &str, v: i64) -> AttributeProto {
    AttributeProto {
        name: name.to_owned(),
        r#type: ATTR_INT,
        i: Some(v),
        ..Default::default()
    }
}

fn make_ints_attr(name: &str, vals: Vec<i64>) -> AttributeProto {
    AttributeProto {
        name: name.to_owned(),
        r#type: ATTR_INTS,
        ints: vals,
        ..Default::default()
    }
}

fn make_float_tensor(name: &str, dims: Vec<i64>, vals: Vec<f32>) -> TensorProto {
    TensorProto {
        name: name.to_owned(),
        dims,
        data_type: TENSOR_FLOAT,
        float_data: vals,
        ..Default::default()
    }
}

fn make_int64_tensor(name: &str, dims: Vec<i64>, vals: Vec<i64>) -> TensorProto {
    TensorProto {
        name: name.to_owned(),
        dims,
        data_type: TENSOR_INT64,
        int64_data: vals,
        ..Default::default()
    }
}

fn make_node(
    op_type: &str,
    name: String,
    inputs: Vec<String>,
    outputs: Vec<String>,
    attribute: Vec<AttributeProto>,
) -> NodeProto {
    NodeProto {
        op_type: op_type.to_owned(),
        name,
        input: inputs,
        output: outputs,
        domain: String::new(),
        attribute,
        doc_string: String::new(),
    }
}

fn rw_name(prefix: &str, label: &str) -> String {
    format!("{prefix}/rewrite/{label}")
}

mod rotary;
use rotary::rewrite_rotary;

fn rewrite_skip_sln(
    node: &NodeProto,
    prefix: &str,
    new_inits: &mut Vec<TensorProto>,
) -> Result<Vec<NodeProto>, WeftonError> {
    if node.input.len() < 3 || node.output.is_empty() {
        return Err(model_unavailable_error(format!(
            "SkipSimplifiedLayerNormalization `{prefix}` missing required inputs/outputs"
        )));
    }
    // Brief transform (c) is fp32-only: refuse non-float stash types instead
    // of rewriting them into an unverified graph.
    let stash_type = attr_int(node, "stash_type", i64::from(TENSOR_FLOAT));
    if stash_type != i64::from(TENSOR_FLOAT) {
        return Err(model_unavailable_error(format!(
            "SkipSimplifiedLayerNormalization `{prefix}` requires stash_type=FLOAT, got stash_type={stash_type}"
        )));
    }
    let x = &node.input[0];
    let skip = &node.input[1];
    let gamma = &node.input[2];
    let bias = node.input.get(3).filter(|s| !s.is_empty());
    let eps = attr_float(node, "epsilon", 1e-12);

    let out_y = &node.output[0];
    let out_mean = node.output.get(1).filter(|s| !s.is_empty());
    let out_inv_std = node.output.get(2).filter(|s| !s.is_empty());
    let out_residual = node.output.get(3).filter(|s| !s.is_empty());

    let c_eps = rw_name(prefix, "eps");
    let c_axes = rw_name(prefix, "axes_neg1");
    new_inits.push(make_float_tensor(&c_eps, vec![], vec![eps]));
    new_inits.push(make_int64_tensor(&c_axes, vec![1], vec![-1]));

    let mut nodes = Vec::new();
    let s_name = if let Some(b) = bias {
        let s_pre = rw_name(prefix, "x_plus_skip");
        let s_final = out_residual
            .cloned()
            .unwrap_or_else(|| rw_name(prefix, "residual"));
        nodes.push(make_node(
            "Add",
            rw_name(prefix, "add_skip"),
            vec![x.clone(), skip.clone()],
            vec![s_pre.clone()],
            vec![],
        ));
        nodes.push(make_node(
            "Add",
            rw_name(prefix, "add_bias"),
            vec![s_pre, b.clone()],
            vec![s_final.clone()],
            vec![],
        ));
        s_final
    } else {
        let s_final = out_residual
            .cloned()
            .unwrap_or_else(|| rw_name(prefix, "residual"));
        nodes.push(make_node(
            "Add",
            rw_name(prefix, "add_skip"),
            vec![x.clone(), skip.clone()],
            vec![s_final.clone()],
            vec![],
        ));
        s_final
    };

    let sq = rw_name(prefix, "sq");
    let mean_sq = rw_name(prefix, "mean_sq");
    let var_eps = rw_name(prefix, "var_eps");
    let rms = rw_name(prefix, "rms");
    let normed = rw_name(prefix, "normed");

    nodes.push(make_node(
        "Mul",
        rw_name(prefix, "mul_sq"),
        vec![s_name.clone(), s_name.clone()],
        vec![sq.clone()],
        vec![],
    ));
    nodes.push(make_node(
        "ReduceMean",
        rw_name(prefix, "reduce_mean"),
        vec![sq, c_axes],
        vec![mean_sq.clone()],
        vec![make_int_attr("keepdims", 1)],
    ));
    nodes.push(make_node(
        "Add",
        rw_name(prefix, "add_eps"),
        vec![mean_sq, c_eps],
        vec![var_eps.clone()],
        vec![],
    ));
    nodes.push(make_node(
        "Sqrt",
        rw_name(prefix, "sqrt_rms"),
        vec![var_eps],
        vec![rms.clone()],
        vec![],
    ));
    nodes.push(make_node(
        "Div",
        rw_name(prefix, "div_rms"),
        vec![s_name, rms.clone()],
        vec![normed.clone()],
        vec![],
    ));
    nodes.push(make_node(
        "Mul",
        rw_name(prefix, "mul_gamma"),
        vec![normed, gamma.clone()],
        vec![out_y.clone()],
        vec![],
    ));

    if let Some(m_out) = out_mean {
        let rms_shape = rw_name(prefix, "rms_shape");
        nodes.push(make_node(
            "Shape",
            rw_name(prefix, "shape_rms"),
            vec![rms.clone()],
            vec![rms_shape.clone()],
            vec![],
        ));
        let zero_attr = AttributeProto {
            name: "value".to_owned(),
            r#type: ATTR_TENSOR,
            t: Some(make_float_tensor("", vec![1], vec![0.0])),
            ..Default::default()
        };
        nodes.push(make_node(
            "ConstantOfShape",
            rw_name(prefix, "zero_mean"),
            vec![rms_shape],
            vec![m_out.clone()],
            vec![zero_attr],
        ));
    }
    if let Some(inv_out) = out_inv_std {
        nodes.push(make_node(
            "Reciprocal",
            rw_name(prefix, "recip_rms"),
            vec![rms],
            vec![inv_out.clone()],
            vec![],
        ));
    }
    Ok(nodes)
}

fn rewrite_sln(
    node: &NodeProto,
    prefix: &str,
    new_inits: &mut Vec<TensorProto>,
) -> Result<Vec<NodeProto>, WeftonError> {
    if node.input.len() < 2 || node.output.is_empty() {
        return Err(model_unavailable_error(format!(
            "SimplifiedLayerNormalization `{prefix}` missing required inputs/outputs"
        )));
    }
    let axis = attr_int(node, "axis", -1);
    let stash_type = attr_int(node, "stash_type", i64::from(TENSOR_FLOAT));
    if axis != -1 || stash_type != i64::from(TENSOR_FLOAT) {
        return Err(model_unavailable_error(format!(
            "SimplifiedLayerNormalization `{prefix}` requires axis=-1 and stash_type=FLOAT, got axis={axis} stash_type={stash_type}"
        )));
    }
    let eps = attr_float(node, "epsilon", 1e-5);
    let x = &node.input[0];
    let gamma = &node.input[1];
    let out_y = &node.output[0];
    let out_inv_std = node.output.get(1).filter(|s| !s.is_empty());

    let c_eps = rw_name(prefix, "eps");
    let c_axes = rw_name(prefix, "axes_neg1");
    new_inits.push(make_float_tensor(&c_eps, vec![], vec![eps]));
    new_inits.push(make_int64_tensor(&c_axes, vec![1], vec![-1]));

    let sq = rw_name(prefix, "sq");
    let mean_sq = rw_name(prefix, "mean_sq");
    let var_eps = rw_name(prefix, "var_eps");
    let rms = rw_name(prefix, "rms");
    let normed = rw_name(prefix, "normed");

    let mut nodes = vec![
        make_node(
            "Mul",
            rw_name(prefix, "mul_sq"),
            vec![x.clone(), x.clone()],
            vec![sq.clone()],
            vec![],
        ),
        make_node(
            "ReduceMean",
            rw_name(prefix, "reduce_mean"),
            vec![sq, c_axes],
            vec![mean_sq.clone()],
            vec![make_int_attr("keepdims", 1)],
        ),
        make_node(
            "Add",
            rw_name(prefix, "add_eps"),
            vec![mean_sq, c_eps],
            vec![var_eps.clone()],
            vec![],
        ),
        make_node(
            "Sqrt",
            rw_name(prefix, "sqrt_rms"),
            vec![var_eps],
            vec![rms.clone()],
            vec![],
        ),
        make_node(
            "Div",
            rw_name(prefix, "div_rms"),
            vec![x.clone(), rms.clone()],
            vec![normed.clone()],
            vec![],
        ),
        make_node(
            "Mul",
            rw_name(prefix, "mul_gamma"),
            vec![normed, gamma.clone()],
            vec![out_y.clone()],
            vec![],
        ),
    ];
    if let Some(inv_out) = out_inv_std {
        nodes.push(make_node(
            "Reciprocal",
            rw_name(prefix, "recip_rms"),
            vec![rms],
            vec![inv_out.clone()],
            vec![],
        ));
    }
    Ok(nodes)
}

fn rewrite_size_node(node: &NodeProto, prefix: &str) -> Result<Vec<NodeProto>, WeftonError> {
    if node.input.is_empty() || node.output.is_empty() {
        return Err(model_unavailable_error(format!(
            "Size node `{prefix}` missing input/output"
        )));
    }
    let shape_out = rw_name(prefix, "shape");
    Ok(vec![
        make_node(
            "Shape",
            rw_name(prefix, "shape_op"),
            vec![node.input[0].clone()],
            vec![shape_out.clone()],
            vec![],
        ),
        make_node(
            "ReduceProd",
            rw_name(prefix, "reduce_prod"),
            vec![shape_out],
            vec![node.output[0].clone()],
            vec![make_int_attr("keepdims", 0)],
        ),
    ])
}

fn rewrite_graph(graph: &mut GraphProto, counts: &mut RewriteOpCounts) -> Result<(), WeftonError> {
    let mut dropped = Vec::new();
    graph.input.retain(|vi| {
        if DROPPED_FEATURE_INPUTS.contains(&vi.name.as_str()) {
            dropped.push(vi.name.clone());
            false
        } else {
            true
        }
    });
    for name in dropped {
        if !graph.initializer.iter().any(|t| t.name == name) {
            graph
                .initializer
                .push(make_float_tensor(&name, vec![0, 512], vec![]));
        }
        counts.dropped_inputs += 1;
    }

    let init_snapshot: Vec<TensorProto> = graph.initializer.clone();
    let init_map: HashMap<String, &TensorProto> =
        init_snapshot.iter().map(|t| (t.name.clone(), t)).collect();

    let mut new_nodes = Vec::with_capacity(graph.node.len());
    let mut new_inits = Vec::new();

    for (idx, mut node) in std::mem::take(&mut graph.node).into_iter().enumerate() {
        for attr in &mut node.attribute {
            if let Some(sub) = attr.g.as_mut() {
                rewrite_graph(sub, counts)?;
            }
            for sub in &mut attr.graphs {
                rewrite_graph(sub, counts)?;
            }
        }
        let prefix = if node.name.is_empty() {
            format!("{}_{idx}", node.op_type)
        } else {
            node.name.clone()
        };
        if node.domain == "com.microsoft" && node.op_type == "RotaryEmbedding" {
            let expanded = rewrite_rotary(&node, &prefix, &init_map, &mut new_inits)?;
            new_nodes.extend(expanded);
            counts.rotary_embedding += 1;
        } else if node.op_type == "SkipSimplifiedLayerNormalization" {
            let expanded = rewrite_skip_sln(&node, &prefix, &mut new_inits)?;
            new_nodes.extend(expanded);
            counts.skip_simplified_ln += 1;
        } else if node.op_type == "SimplifiedLayerNormalization" {
            let expanded = rewrite_sln(&node, &prefix, &mut new_inits)?;
            new_nodes.extend(expanded);
            counts.simplified_ln += 1;
        } else if node.op_type == "Size" {
            let expanded = rewrite_size_node(&node, &prefix)?;
            new_nodes.extend(expanded);
            counts.size_ops += 1;
        } else {
            new_nodes.push(node);
        }
    }

    graph.node = new_nodes;
    graph.initializer.extend(new_inits);
    Ok(())
}

fn verify_nodes(nodes: &[NodeProto]) -> Result<(), WeftonError> {
    for node in nodes {
        if node.domain == "com.microsoft" {
            return Err(model_unavailable_error(format!(
                "post-rewrite graph still contains com.microsoft node `{}` ({})",
                node.name, node.op_type
            )));
        }
        if matches!(
            node.op_type.as_str(),
            "SimplifiedLayerNormalization"
                | "SkipSimplifiedLayerNormalization"
                | "Size"
                | "RotaryEmbedding"
        ) {
            return Err(model_unavailable_error(format!(
                "post-rewrite graph still contains disallowed op `{}` on node `{}`",
                node.op_type, node.name
            )));
        }
        for attr in &node.attribute {
            if let Some(sub) = &attr.g {
                verify_nodes(&sub.node)?;
            }
            for sub in &attr.graphs {
                verify_nodes(&sub.node)?;
            }
        }
    }
    Ok(())
}

pub fn rewrite_onnx_bytes(input_bytes: &[u8]) -> Result<(Vec<u8>, RewriteOpCounts), WeftonError> {
    wire::validate(input_bytes).map_err(model_integrity_error)?;
    let mut model = ModelProto::decode(input_bytes)
        .map_err(|e| model_integrity_error(format!("failed to decode ONNX protobuf: {e}")))?;

    let has_opset_21 = model
        .opset_import
        .iter()
        .any(|o| (o.domain.is_empty() || o.domain == "ai.onnx") && o.version == REQUIRED_OPSET);
    if !has_opset_21 {
        return Err(model_unavailable_error(format!(
            "ONNX model opset must include ai.onnx opset {REQUIRED_OPSET}"
        )));
    }

    // Snapshot named graph entries before the rewrite: prost drops fields
    // the subset structs do not model, so verify afterwards that every named
    // input, output, and initializer survived the round-trip.
    let (orig_inputs, orig_outputs, orig_inits): (Vec<String>, Vec<String>, Vec<String>) =
        match &model.graph {
            Some(graph) => (
                graph.input.iter().map(|v| v.name.clone()).collect(),
                graph.output.iter().map(|v| v.name.clone()).collect(),
                graph.initializer.iter().map(|t| t.name.clone()).collect(),
            ),
            None => return Err(model_integrity_error("ONNX model has no graph")),
        };

    let mut counts = RewriteOpCounts::default();
    if let Some(graph) = model.graph.as_mut() {
        rewrite_graph(graph, &mut counts)?;
    } else {
        return Err(model_integrity_error("ONNX model has no graph"));
    }

    for func in &mut model.functions {
        let mut new_nodes = Vec::with_capacity(func.node.len());
        for (idx, node) in std::mem::take(&mut func.node).into_iter().enumerate() {
            let prefix = if node.name.is_empty() {
                format!("{}_{idx}", node.op_type)
            } else {
                node.name.clone()
            };
            if node.op_type == "Size" {
                new_nodes.extend(rewrite_size_node(&node, &prefix)?);
                counts.size_ops += 1;
            } else if matches!(
                node.op_type.as_str(),
                "SimplifiedLayerNormalization"
                    | "SkipSimplifiedLayerNormalization"
                    | "RotaryEmbedding"
            ) {
                // Function bodies have no initializer table for the rewrite
                // to extend, so these nodes cannot be rewritten here. Refuse
                // with a named error instead of leaving them for NPU silence.
                return Err(model_unavailable_error(format!(
                    "function `{}` contains `{}` on node `{prefix}` which cannot be rewritten inside a function body",
                    func.name, node.op_type
                )));
            } else {
                new_nodes.push(node);
            }
        }
        func.node = new_nodes;
    }

    model.opset_import.retain(|o| o.domain != "com.microsoft");

    if let Some(graph) = &model.graph {
        verify_nodes(&graph.node)?;
        // Round-trip fidelity: every named pre-rewrite entry must still exist.
        // Transform (a) intentionally replaces the multimodal feature inputs
        // with zero initializers, so those names are exempt here.
        for name in &orig_inputs {
            if DROPPED_FEATURE_INPUTS.contains(&name.as_str()) {
                continue;
            }
            if !graph.input.iter().any(|v| &v.name == name) {
                return Err(model_integrity_error(format!(
                    "ONNX rewrite dropped graph input `{name}`; refusing rewritten model"
                )));
            }
        }
        for name in &orig_outputs {
            if !graph.output.iter().any(|v| &v.name == name) {
                return Err(model_integrity_error(format!(
                    "ONNX rewrite dropped graph output `{name}`; refusing rewritten model"
                )));
            }
        }
        let init_names: std::collections::HashSet<&str> =
            graph.initializer.iter().map(|t| t.name.as_str()).collect();
        for name in &orig_inits {
            if !init_names.contains(name.as_str()) {
                return Err(model_integrity_error(format!(
                    "ONNX rewrite dropped initializer `{name}`; refusing rewritten model"
                )));
            }
        }
    }
    for func in &model.functions {
        verify_nodes(&func.node)?;
    }

    let mut out = Vec::with_capacity(model.encoded_len());
    model
        .encode(&mut out)
        .map_err(|e| model_unavailable_error(format!("ONNX protobuf encode failed: {e}")))?;
    Ok((out, counts))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewrittenModelInfo {
    pub input_sha256: String,
    pub output_sha256: String,
    pub counts: RewriteOpCounts,
    pub rebuilt: bool,
}

pub fn ensure_rewritten_model(
    input_path: &Path,
    expected_input_sha256: &str,
    output_path: &Path,
    manifest_path: &Path,
) -> Result<RewrittenModelInfo, WeftonError> {
    let input_bytes = std::fs::read(input_path).map_err(|e| {
        model_unavailable_error(format!("cannot read {}: {e}", input_path.display()))
    })?;
    let actual_input_sha = sha256_hex(&input_bytes);
    if !actual_input_sha.eq_ignore_ascii_case(expected_input_sha256) {
        let _ = std::fs::remove_file(output_path);
        return Err(model_integrity_error(format!(
            "input model sha256 mismatch: expected {expected_input_sha256}, got {actual_input_sha}"
        )));
    }

    if output_path.is_file()
        && manifest_path.is_file()
        && let Ok(manifest_raw) = std::fs::read_to_string(manifest_path)
        && let Ok(manifest) = serde_json::from_str::<Value>(&manifest_raw)
        && manifest.get("rewrite_version") == Some(&json!(2))
        && manifest.get("input_sha256").and_then(Value::as_str) == Some(actual_input_sha.as_str())
        && let Some(recorded_out_sha) = manifest.get("output_sha256").and_then(Value::as_str)
        && let Ok(existing_bytes) = std::fs::read(output_path)
        && sha256_hex(&existing_bytes) == recorded_out_sha
    {
        let counts = RewriteOpCounts {
            dropped_inputs: manifest
                .pointer("/op_counts/dropped_inputs")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize,
            rotary_embedding: manifest
                .pointer("/op_counts/rotary_embedding")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize,
            skip_simplified_ln: manifest
                .pointer("/op_counts/skip_simplified_ln")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize,
            simplified_ln: manifest
                .pointer("/op_counts/simplified_ln")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize,
            size_ops: manifest
                .pointer("/op_counts/size_ops")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize,
        };
        return Ok(RewrittenModelInfo {
            input_sha256: actual_input_sha,
            output_sha256: recorded_out_sha.to_owned(),
            counts,
            rebuilt: false,
        });
    }

    let (rewritten, counts) = rewrite_onnx_bytes(&input_bytes)?;
    let out_sha = sha256_hex(&rewritten);
    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            model_unavailable_error(format!("cannot create {}: {e}", parent.display()))
        })?;
    }
    let tmp_out = output_path.with_extension("onnx.part");
    std::fs::write(&tmp_out, &rewritten)
        .map_err(|e| model_unavailable_error(format!("cannot write {}: {e}", tmp_out.display())))?;
    std::fs::rename(&tmp_out, output_path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp_out);
        model_unavailable_error(format!("cannot place {}: {e}", output_path.display()))
    })?;

    let mut manifest = manifest_path
        .is_file()
        .then(|| std::fs::read_to_string(manifest_path).ok())
        .flatten()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .unwrap_or_else(|| json!({}));
    if let Some(obj) = manifest.as_object_mut() {
        obj.insert("rewrite_version".into(), json!(2));
        obj.insert("input_sha256".into(), json!(actual_input_sha));
        obj.insert("output_sha256".into(), json!(out_sha));
        obj.insert("op_counts".into(), counts.json());
    }
    std::fs::write(
        manifest_path,
        serde_json::to_string_pretty(&manifest).unwrap_or_else(|_| "{}".to_owned()),
    )
    .map_err(|e| {
        model_unavailable_error(format!("cannot write {}: {e}", manifest_path.display()))
    })?;

    Ok(RewrittenModelInfo {
        input_sha256: actual_input_sha,
        output_sha256: out_sha,
        counts,
        rebuilt: true,
    })
}

pub fn make_float_attr(name: &str, v: f32) -> AttributeProto {
    AttributeProto {
        name: name.to_owned(),
        r#type: ATTR_FLOAT,
        f: Some(v),
        ..Default::default()
    }
}

pub fn make_ints_attr_pub(name: &str, vals: Vec<i64>) -> AttributeProto {
    make_ints_attr(name, vals)
}

pub fn make_int_attr_pub(name: &str, v: i64) -> AttributeProto {
    make_int_attr(name, v)
}
