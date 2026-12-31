use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, canonical_body_digest};

fn check(value: &JsonValue, bytes: &str, hash: &str) -> bool {
    let expected = Ok((bytes.as_bytes().to_vec(), hash.to_string()));
    let first = canonical_body_digest(value);
    let second = canonical_body_digest(value);
    first == expected && second == expected && first == second
}

fn refused(value: &JsonValue) -> bool {
    match canonical_body_digest(value) {
        Err(error) => {
            error.code == ErrorCode::InvalidInput
                && error.message == "Invalid canonical choice body"
                && error.details.len() == 1
                && error.details.get("reason")
                    == Some(&JsonValue::String("choice_shape_invalid".to_string()))
        }
        Ok(_) => false,
    }
}

fn object(key: &str, value: JsonValue) -> JsonValue {
    let mut result = BTreeMap::new();
    result.insert(key.to_string(), value);
    JsonValue::Object(result)
}

fn signed(n: i64) -> JsonValue {
    JsonValue::Number(JsonNumber::Signed(n))
}

#[test]
fn empty_object() {
    let value = JsonValue::Object(BTreeMap::new());
    let expected = "{}";
    let hash = "44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a";
    assert!(check(&value, expected, hash), "canonical bytes and digest");
}

#[test]
fn nested_keys() {
    let mut map = BTreeMap::new();
    map.insert("😀".to_string(), JsonValue::Null);
    map.insert("中".to_string(), JsonValue::Null);
    map.insert("é".to_string(), JsonValue::Null);
    map.insert("aa".to_string(), JsonValue::Null);
    map.insert("a".to_string(), JsonValue::Null);
    map.insert("B".to_string(), JsonValue::Null);

    let value = object("outer", JsonValue::Object(map));
    let expected = concat!(
        "{\"outer\":{\"B\":null,\"a\":null,\"aa\":null,",
        "\"é\":null,\"中\":null,\"😀\":null}}",
    );
    let hash = "c3b67846df719b243405262b220bffc7b203ba3f318d73e0c73535f4b6e29c00";
    assert!(check(&value, expected, hash), "canonical bytes and digest");
}

#[test]
fn array_literals() {
    let value = JsonValue::Array(vec![
        JsonValue::Null,
        JsonValue::Bool(true),
        JsonValue::Bool(false),
    ]);
    let expected = "[null,true,false]";
    let hash = "37257214f22b92121c5ff4d7e29ed2d31b3f1129ee698e96e581ec05cb2e3cf7";
    assert!(check(&value, expected, hash), "canonical bytes and digest");
}

#[test]
fn zero() {
    let value = signed(0);
    let expected = "0";
    let hash = "5feceb66ffc86f38d952786c6d696c79c2dbc239dd4e91b46729d73a27fb57e9";
    assert!(check(&value, expected, hash), "canonical bytes and digest");
}

#[test]
fn minus_one() {
    let value = signed(-1);
    let expected = "-1";
    let hash = "1bad6b8cf97131fceab8543e81f7757195fbb1d36b376ee994ad1cf17699c464";
    assert!(check(&value, expected, hash), "canonical bytes and digest");
}

#[test]
fn positive_bound() {
    let value = signed(9_007_199_254_740_991);
    let expected = "9007199254740991";
    let hash = "f40b423c2dd95ff2b2f027e22208f438cf7242862e5e746860e697308c9add26";
    assert!(check(&value, expected, hash), "canonical bytes and digest");
}

#[test]
fn negative_bound() {
    let value = signed(-9_007_199_254_740_991);
    let expected = "-9007199254740991";
    let hash = "4c933a456bb8f2e9894b2d0b26480439cd72d52fb8a27cbf8fd7f323f22c7815";
    assert!(check(&value, expected, hash), "canonical bytes and digest");
}

#[test]
fn unsigned_bound() {
    let value = JsonValue::Number(JsonNumber::Unsigned(9_007_199_254_740_991));
    let expected = "9007199254740991";
    let hash = "f40b423c2dd95ff2b2f027e22208f438cf7242862e5e746860e697308c9add26";
    assert!(check(&value, expected, hash), "canonical bytes and digest");
}

#[test]
fn one_control() {
    let value = signed(1);
    let expected = "1";
    let hash = "6b86b273ff34fce19d6b804eff5a3f5747ada4eaa22f1d49c01e52ddb7875b4b";
    assert!(check(&value, expected, hash), "canonical bytes and digest");
}

#[test]
fn escape_cases() {
    for (name, input, expected, hash) in [
        (
            "escape_quote",
            "\"",
            "\"\\\"\"",
            "0c926fba014b31b506cd4ceb60d646c0c867432650fa0671fcafed6b772614a3",
        ),
        (
            "escape_backslash",
            "\\",
            "\"\\\\\"",
            "687a9ed5a2b7019504648f874bb683f56e7787e1a4738493d84349c8d4e72b23",
        ),
        (
            "escape_backspace",
            "\u{8}",
            "\"\\b\"",
            "764b71f1436ed52909511f169b4a41282426dc60382846132cd6c2a02f4df149",
        ),
        (
            "escape_formfeed",
            "\u{c}",
            "\"\\f\"",
            "28712b453e305cb36748f9f0aed7bf52bdc87fc8666627c3cd647d3fba5f61c1",
        ),
        (
            "escape_newline",
            "\n",
            "\"\\n\"",
            "d7a5e915306d21dc1937ad5616f1dc9682e759e75ef51dd05fd9ddc98a078ea1",
        ),
        (
            "escape_return",
            "\r",
            "\"\\r\"",
            "8eb852fe331310caa37e80df8a4d52ee8deb3ddc0a5143b52c662d984d9e8018",
        ),
        (
            "escape_tab",
            "\t",
            "\"\\t\"",
            "729e2865c247816a9f99d1f7fe87f8b8fe1e74815fdb5547de30a0e570b275ea",
        ),
        (
            "escape_nul",
            "\u{0}",
            "\"\\u0000\"",
            "700174b26850d224c7a156cb6a45cea08031eab640fcfc1eaf7f770ab9aeaa66",
        ),
        (
            "escape_unit_separator",
            "\u{1f}",
            "\"\\u001f\"",
            "6e1f297fd3657440862f051f44e4bc0ee6b26348011e5891e91aa1aa7e9c0759",
        ),
    ] {
        let _case_on_panic = crate::case_on_panic::CaseOnPanic(name);
        let value = JsonValue::String(input.to_string());
        assert!(check(&value, expected, hash), "{name}");
    }
}

#[test]
fn literal_del() {
    let value = JsonValue::String("\u{7f}".to_string());
    let expected = "\"\u{7f}\"";
    let hash = "6fe76740e12a93d5598fe685cb6ad3d3c94e44609065a56866b69647772026ec";
    assert!(check(&value, expected, hash), "canonical bytes and digest");
}

#[test]
fn literal_line_separator() {
    let value = JsonValue::String(" ".to_string());
    let expected = "\" \"";
    let hash = "8aa716ff98153a8b537e4e21f27cb75d7ebe92f4754aca11a38ee7a27b714941";
    assert!(check(&value, expected, hash), "canonical bytes and digest");
}

#[test]
fn literal_paragraph_separator() {
    let value = JsonValue::String(" ".to_string());
    let expected = "\" \"";
    let hash = "301d777bfad5f47e69141d3dfebb34b4f16b755845525ec6076a99c4bc194135";
    assert!(check(&value, expected, hash), "canonical bytes and digest");
}

#[test]
fn literal_slash() {
    let value = JsonValue::String("/".to_string());
    let expected = "\"/\"";
    let hash = "df7e940f72aa93cbcb6d70cc35124b0767c7a0e353043c7c24b660ea9be7b952";
    assert!(check(&value, expected, hash), "canonical bytes and digest");
}

#[test]
fn literal_emoji() {
    let value = JsonValue::String("😀".to_string());
    let expected = "\"😀\"";
    let hash = "7a0c50b92434b015545fe93ab723db2d4b2cdd14a441405624a9ce8be29f1d5a";
    assert!(check(&value, expected, hash), "canonical bytes and digest");
}

#[test]
fn canonical_length_cases() {
    for (name, count, expected, hash) in [
        (
            "canonical_length_55",
            53,
            "\"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\"",
            "783f74c73f8654f718e07bec598776a19b057f7dad695f6d4e6316f2e9685f62",
        ),
        (
            "canonical_length_56",
            54,
            "\"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\"",
            "b6787b475157ff695183233cc525db66782450178f611e338960fae3c329964b",
        ),
        (
            "canonical_length_58",
            56,
            "\"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\"",
            "64b285eddf437594c494db9d667e776c391522c7d2676d130adad2521784db65",
        ),
        (
            "canonical_length_63",
            61,
            "\"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\"",
            "ad8f43b18c240a25337a74f67f2a718eb42a44d1da7fed35ee20f67647fc6fe6",
        ),
        (
            "canonical_length_64",
            62,
            "\"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\"",
            "54313ab1988244854fb289b2c8386feb6c9e2599cf344b725d100381abb011c3",
        ),
        (
            "canonical_length_65",
            63,
            "\"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\"",
            "349ce33d127f84be4af98c636166aa885fcaaaa3b7b4a92689a73af084d13413",
        ),
        (
            "canonical_length_66",
            64,
            "\"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\"",
            "424049efe493d98e71271123c2600cba2b1752860d2a2dba7d6b25bcda4ae9e6",
        ),
    ] {
        let _case_on_panic = crate::case_on_panic::CaseOnPanic(name);
        let chars = vec!['x'; count];
        assert!(chars.len() == count, "{name}: input length");
        let mut text = String::new();
        for character in chars {
            text.push(character);
        }
        let value = JsonValue::String(text);
        assert!(check(&value, expected, hash), "{name}");
    }
}

#[test]
fn canonical_length_119() {
    let chars = vec!['x'; 117];
    assert!(chars.len() == 117, "input length");
    let mut text = String::new();
    for character in chars {
        text.push(character);
    }
    let value = JsonValue::String(text);
    let expected = concat!(
        "\"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\"",
    );
    let hash = "ca7bcee09d34bb75160c74788dcd299b294708877358880f999b29f904dfd5b4";
    assert!(check(&value, expected, hash), "canonical bytes and digest");
}

#[test]
fn canonical_length_120() {
    let chars = vec!['x'; 118];
    assert!(chars.len() == 118, "input length");
    let mut text = String::new();
    for character in chars {
        text.push(character);
    }
    let value = JsonValue::String(text);
    let expected = concat!(
        "\"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\"",
    );
    let hash = "183027f07b72705a88c709a62f80d8d9544200501ac6c8ce92c146ac1c2bc994";
    assert!(check(&value, expected, hash), "canonical bytes and digest");
}

#[test]
fn canonical_length_1002() {
    let chars = vec!['x'; 1000];
    assert!(chars.len() == 1000, "input length");
    let mut text = String::new();
    for character in chars {
        text.push(character);
    }
    let value = JsonValue::String(text);
    let expected = concat!(
        "\"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\"",
    );
    let hash = "fa0831df6ae1d266cfba38a70a6774843977f9f70bd53b12ac2d5d70eb1c5404";
    assert!(check(&value, expected, hash), "canonical bytes and digest");
}

#[test]
fn array_control() {
    let value = JsonValue::Array(vec![signed(1)]);
    let expected = "[1]";
    let hash = "080a9ed428559ef602668b4c00f114f1a11c3f6b02a435f0bdc154578e4d7f22";
    assert!(check(&value, expected, hash), "canonical bytes and digest");
}

#[test]
fn object_control() {
    let value = object("a", signed(1));
    let expected = "{\"a\":1}";
    let hash = "015abd7f5cc57a2dd94b7590f04ad8084273905ee33ec5cebeae62276a97f862";
    assert!(check(&value, expected, hash), "canonical bytes and digest");
}

#[test]
fn second_level_control() {
    let value = object("a", JsonValue::Array(vec![signed(1)]));
    let expected = "{\"a\":[1]}";
    let hash = "ff5464c34287e9ec505b9f76573a4cb0bd408c96c6537b458fdd993fc7c615ce";
    assert!(check(&value, expected, hash), "canonical bytes and digest");
}

#[test]
fn float_refused() {
    let control = signed(1);
    let expected = "1";
    let hash = "6b86b273ff34fce19d6b804eff5a3f5747ada4eaa22f1d49c01e52ddb7875b4b";
    assert!(check(&control, expected, hash), "control bytes and digest");
    let changed = JsonValue::Number(JsonNumber::Float(1.0));
    assert!(refused(&changed), "exact refusal");
}

#[test]
fn nan_refused() {
    let control = signed(1);
    let expected = "1";
    let hash = "6b86b273ff34fce19d6b804eff5a3f5747ada4eaa22f1d49c01e52ddb7875b4b";
    assert!(check(&control, expected, hash), "control bytes and digest");
    let changed = JsonValue::Number(JsonNumber::Float(f64::NAN));
    assert!(refused(&changed), "exact refusal");
}

#[test]
fn positive_overflow() {
    let control = signed(9_007_199_254_740_991);
    let expected = "9007199254740991";
    let hash = "f40b423c2dd95ff2b2f027e22208f438cf7242862e5e746860e697308c9add26";
    assert!(check(&control, expected, hash), "control bytes and digest");
    let changed = signed(9_007_199_254_740_992);
    assert!(refused(&changed), "exact refusal");
}

#[test]
fn negative_overflow() {
    let control = signed(-9_007_199_254_740_991);
    let expected = "-9007199254740991";
    let hash = "4c933a456bb8f2e9894b2d0b26480439cd72d52fb8a27cbf8fd7f323f22c7815";
    assert!(check(&control, expected, hash), "control bytes and digest");
    let changed = signed(-9_007_199_254_740_992);
    assert!(refused(&changed), "exact refusal");
}

#[test]
fn unsigned_overflow() {
    let control = JsonValue::Number(JsonNumber::Unsigned(9_007_199_254_740_991));
    let expected = "9007199254740991";
    let hash = "f40b423c2dd95ff2b2f027e22208f438cf7242862e5e746860e697308c9add26";
    assert!(check(&control, expected, hash), "control bytes and digest");
    let changed = JsonValue::Number(JsonNumber::Unsigned(9_007_199_254_740_992));
    assert!(refused(&changed), "exact refusal");
}

#[test]
fn nested_array_refusal() {
    let control = JsonValue::Array(vec![signed(1)]);
    let expected = "[1]";
    let hash = "080a9ed428559ef602668b4c00f114f1a11c3f6b02a435f0bdc154578e4d7f22";
    assert!(check(&control, expected, hash), "control bytes and digest");
    let changed = JsonValue::Array(vec![JsonValue::Number(JsonNumber::Float(1.0))]);
    assert!(refused(&changed), "exact refusal");
}

#[test]
fn nested_object_refusal() {
    let control = object("a", signed(1));
    let expected = "{\"a\":1}";
    let hash = "015abd7f5cc57a2dd94b7590f04ad8084273905ee33ec5cebeae62276a97f862";
    assert!(check(&control, expected, hash), "control bytes and digest");
    let changed = object("a", JsonValue::Number(JsonNumber::Float(1.0)));
    assert!(refused(&changed), "exact refusal");
}

#[test]
fn nested_second_level_refusal() {
    let control = object("a", JsonValue::Array(vec![signed(1)]));
    let expected = "{\"a\":[1]}";
    let hash = "ff5464c34287e9ec505b9f76573a4cb0bd408c96c6537b458fdd993fc7c615ce";
    assert!(check(&control, expected, hash), "control bytes and digest");
    let changed = object(
        "a",
        JsonValue::Array(vec![JsonValue::Number(JsonNumber::Float(1.0))]),
    );
    assert!(refused(&changed), "exact refusal");
}

fn deep(count: usize) -> JsonValue {
    let layers = vec![(); count];
    assert!(layers.len() == count, "depth input length");
    let mut value = JsonValue::Null;
    for _ in layers {
        value = JsonValue::Array(vec![value]);
    }
    value
}

#[test]
fn depth_control() {
    let value = deep(64);
    let expected = concat!(
        "[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[",
        "[[[[null]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]",
        "]]]]]]]]]]]]",
    );
    let hash = "90446a22034badcd5eaf4de52f6f1572f844d27acfffb38bbdc8fa1a34e65429";
    assert!(check(&value, expected, hash), "canonical bytes and digest");
}

#[test]
fn depth_refused() {
    let control = deep(64);
    let expected = concat!(
        "[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[",
        "[[[[null]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]",
        "]]]]]]]]]]]]",
    );
    let hash = "90446a22034badcd5eaf4de52f6f1572f844d27acfffb38bbdc8fa1a34e65429";
    assert!(check(&control, expected, hash), "depth control");
    assert!(refused(&deep(65)), "depth refusal");
}

#[test]
fn empty_array() {
    let value = JsonValue::Array(Vec::new());
    let expected = "[]";
    let hash = "4f53cda18c2baa0c0354bb5f9a3ecbe5ed12ab4d8e11ba873c2f11161202b945";
    assert!(check(&value, expected, hash), "canonical bytes and digest");
}
