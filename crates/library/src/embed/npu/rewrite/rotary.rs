use super::*;

pub(super) fn rewrite_rotary(
    node: &NodeProto,
    prefix: &str,
    initializers: &HashMap<String, &TensorProto>,
    new_inits: &mut Vec<TensorProto>,
) -> Result<Vec<NodeProto>, WeftonError> {
    let interleaved = attr_int(node, "interleaved", 0);
    let num_heads = attr_int(node, "num_heads", 0);
    let rotary_dim = attr_int(node, "rotary_embedding_dim", 0);
    let packed = attr_int(node, "is_packed_batching", 0);
    if interleaved != 0 || num_heads != 0 || rotary_dim != 0 || packed != 0 {
        return Err(model_unavailable_error(format!(
            "RotaryEmbedding node `{prefix}` has unsupported attributes (interleaved={interleaved}, num_heads={num_heads}, rotary_embedding_dim={rotary_dim}, is_packed_batching={packed})"
        )));
    }
    if node.input.len() < 4 || node.output.is_empty() {
        return Err(model_unavailable_error(format!(
            "RotaryEmbedding node `{prefix}` missing required inputs/outputs"
        )));
    }
    let x = &node.input[0];
    let pos_ids = &node.input[1];
    let cos_cache = &node.input[2];
    let sin_cache = &node.input[3];
    let out_y = &node.output[0];

    let Some(pos_tensor) = initializers.get(pos_ids) else {
        return Err(model_unavailable_error(format!(
            "RotaryEmbedding node `{prefix}` position_ids `{pos_ids}` must be an INT64 initializer with dims [1]"
        )));
    };
    if pos_tensor.data_type != TENSOR_INT64 || pos_tensor.dims != [1] {
        return Err(model_unavailable_error(format!(
            "RotaryEmbedding node `{prefix}` position_ids must be INT64 dims [1], got type={} dims={:?}",
            pos_tensor.data_type, pos_tensor.dims
        )));
    }

    let c_neg1 = rw_name(prefix, "c_neg1");
    let c_0 = rw_name(prefix, "c_0");
    let c_1 = rw_name(prefix, "c_1");
    let c_2 = rw_name(prefix, "c_2");
    let c_axes_02 = rw_name(prefix, "c_axes_02");
    let c_shape_prefix = rw_name(prefix, "c_shape_prefix");
    let c_1d = rw_name(prefix, "c_1d");
    new_inits.push(make_int64_tensor(&c_neg1, vec![], vec![-1]));
    new_inits.push(make_int64_tensor(&c_0, vec![], vec![0]));
    new_inits.push(make_int64_tensor(&c_1, vec![], vec![1]));
    new_inits.push(make_int64_tensor(&c_2, vec![], vec![2]));
    new_inits.push(make_int64_tensor(&c_axes_02, vec![2], vec![0, 2]));
    new_inits.push(make_int64_tensor(&c_shape_prefix, vec![3], vec![0, 0, -1]));
    new_inits.push(make_int64_tensor(&c_1d, vec![1], vec![1]));

    let cos_shape = rw_name(prefix, "cos_shape");
    let half = rw_name(prefix, "half");
    let two_half = rw_name(prefix, "two_half");
    let two_half_1d = rw_name(prefix, "two_half_1d");
    let target_shape = rw_name(prefix, "target_shape");
    let x_shape = rw_name(prefix, "x_shape");
    let x_4d = rw_name(prefix, "x_4d");
    let x1 = rw_name(prefix, "x1");
    let x2 = rw_name(prefix, "x2");
    let seq_len = rw_name(prefix, "seq_len");
    let range_s = rw_name(prefix, "range_s");
    let pos = rw_name(prefix, "pos");
    let cos_g = rw_name(prefix, "cos_gather");
    let sin_g = rw_name(prefix, "sin_gather");
    let cos_u = rw_name(prefix, "cos_unsq");
    let sin_u = rw_name(prefix, "sin_unsq");
    let x1_cos = rw_name(prefix, "x1_cos");
    let x2_sin = rw_name(prefix, "x2_sin");
    let r1 = rw_name(prefix, "r1");
    let x2_cos = rw_name(prefix, "x2_cos");
    let x1_sin = rw_name(prefix, "x1_sin");
    let r2 = rw_name(prefix, "r2");
    let y_4d = rw_name(prefix, "y_4d");

    Ok(vec![
        make_node(
            "Shape",
            rw_name(prefix, "shape_cos"),
            vec![cos_cache.clone()],
            vec![cos_shape.clone()],
            vec![],
        ),
        make_node(
            "Gather",
            rw_name(prefix, "gather_half"),
            vec![cos_shape, c_neg1],
            vec![half.clone()],
            vec![make_int_attr("axis", 0)],
        ),
        make_node(
            "Mul",
            rw_name(prefix, "mul_two_half"),
            vec![half, c_2],
            vec![two_half.clone()],
            vec![],
        ),
        make_node(
            "Reshape",
            rw_name(prefix, "reshape_two_half"),
            vec![two_half, c_1d],
            vec![two_half_1d.clone()],
            vec![],
        ),
        make_node(
            "Concat",
            rw_name(prefix, "concat_shape"),
            vec![c_shape_prefix, two_half_1d],
            vec![target_shape.clone()],
            vec![make_int_attr("axis", 0)],
        ),
        make_node(
            "Shape",
            rw_name(prefix, "shape_x"),
            vec![x.clone()],
            vec![x_shape.clone()],
            vec![],
        ),
        make_node(
            "Reshape",
            rw_name(prefix, "reshape_x_4d"),
            vec![x.clone(), target_shape],
            vec![x_4d.clone()],
            vec![],
        ),
        make_node(
            "Split",
            rw_name(prefix, "split_x"),
            vec![x_4d],
            vec![x1.clone(), x2.clone()],
            vec![make_int_attr("axis", -1), make_int_attr("num_outputs", 2)],
        ),
        make_node(
            "Gather",
            rw_name(prefix, "gather_seq"),
            vec![x_shape.clone(), c_1.clone()],
            vec![seq_len.clone()],
            vec![make_int_attr("axis", 0)],
        ),
        make_node(
            "Range",
            rw_name(prefix, "range_seq"),
            vec![c_0, seq_len, c_1],
            vec![range_s.clone()],
            vec![],
        ),
        make_node(
            "Add",
            rw_name(prefix, "add_pos"),
            vec![pos_ids.clone(), range_s],
            vec![pos.clone()],
            vec![],
        ),
        make_node(
            "Gather",
            rw_name(prefix, "gather_cos"),
            vec![cos_cache.clone(), pos.clone()],
            vec![cos_g.clone()],
            vec![make_int_attr("axis", 0)],
        ),
        make_node(
            "Gather",
            rw_name(prefix, "gather_sin"),
            vec![sin_cache.clone(), pos],
            vec![sin_g.clone()],
            vec![make_int_attr("axis", 0)],
        ),
        make_node(
            "Unsqueeze",
            rw_name(prefix, "unsq_cos"),
            vec![cos_g, c_axes_02.clone()],
            vec![cos_u.clone()],
            vec![],
        ),
        make_node(
            "Unsqueeze",
            rw_name(prefix, "unsq_sin"),
            vec![sin_g, c_axes_02],
            vec![sin_u.clone()],
            vec![],
        ),
        make_node(
            "Mul",
            rw_name(prefix, "mul_x1_cos"),
            vec![x1.clone(), cos_u.clone()],
            vec![x1_cos.clone()],
            vec![],
        ),
        make_node(
            "Mul",
            rw_name(prefix, "mul_x2_sin"),
            vec![x2.clone(), sin_u.clone()],
            vec![x2_sin.clone()],
            vec![],
        ),
        make_node(
            "Sub",
            rw_name(prefix, "sub_r1"),
            vec![x1_cos, x2_sin],
            vec![r1.clone()],
            vec![],
        ),
        make_node(
            "Mul",
            rw_name(prefix, "mul_x2_cos"),
            vec![x2, cos_u],
            vec![x2_cos.clone()],
            vec![],
        ),
        make_node(
            "Mul",
            rw_name(prefix, "mul_x1_sin"),
            vec![x1, sin_u],
            vec![x1_sin.clone()],
            vec![],
        ),
        make_node(
            "Add",
            rw_name(prefix, "add_r2"),
            vec![x2_cos, x1_sin],
            vec![r2.clone()],
            vec![],
        ),
        make_node(
            "Concat",
            rw_name(prefix, "concat_y"),
            vec![r1, r2],
            vec![y_4d.clone()],
            vec![make_int_attr("axis", -1)],
        ),
        make_node(
            "Reshape",
            rw_name(prefix, "reshape_out"),
            vec![y_4d, x_shape],
            vec![out_y.clone()],
            vec![],
        ),
    ])
}
