use crate::core_error::JsonValue;

pub fn max_json_depth() -> usize {
    64
}

fn is_container(value: &JsonValue) -> bool {
    matches!(value, JsonValue::Array(_) | JsonValue::Object(_))
}

pub fn exceeds_json_depth(value: &crate::core_error::JsonValue, max: Option<usize>) -> bool {
    let max = max.unwrap_or_else(max_json_depth);
    let mut stack: Vec<(&JsonValue, usize)> = Vec::new();
    if is_container(value) {
        stack.push((value, 1));
    }
    while let Some((node, depth)) = stack.pop() {
        if depth > max {
            return true;
        }
        match node {
            JsonValue::Array(items) => {
                stack.extend(
                    items
                        .iter()
                        .filter(|c| is_container(c))
                        .map(|c| (c, depth + 1)),
                );
            }
            JsonValue::Object(map) => {
                stack.extend(
                    map.values()
                        .filter(|c| is_container(c))
                        .map(|c| (c, depth + 1)),
                );
            }
            _ => {}
        }
    }
    false
}
