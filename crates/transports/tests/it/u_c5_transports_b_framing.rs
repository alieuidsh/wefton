use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_transports::framing::{
    DecodedFrame, FrameProblem, ParsedFrame, decode_chunk, encode_frame, frame_preview_chars,
    max_line_bytes, ndjson_decoder, parse_frame,
};

const MIB: usize = 1024 * 1024;
const LCG_MULTIPLIER: u64 = 6_364_136_223_846_793_005;

fn object(entries: Vec<(&str, JsonValue)>) -> JsonValue {
    let map = entries
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect();
    JsonValue::Object(map)
}

fn string(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn signed(value: i64) -> JsonValue {
    JsonValue::Number(JsonNumber::Signed(value))
}

fn line(value: &str) -> DecodedFrame {
    DecodedFrame::Line(value.to_string())
}

fn too_large() -> DecodedFrame {
    DecodedFrame::LineTooLarge { limit: 16_777_216 }
}

fn malformed(problem: FrameProblem, input: &str) -> ParsedFrame {
    ParsedFrame::Malformed {
        problem,
        length: input.encode_utf16().count(),
        preview: input.to_string(),
    }
}

fn no_frames() -> Vec<DecodedFrame> {
    Vec::new()
}

fn decode_all(pieces: &[&[u8]]) -> Vec<DecodedFrame> {
    let mut decoder = ndjson_decoder();
    let mut frames = Vec::new();
    for piece in pieces {
        frames.extend(decode_chunk(&mut decoder, piece));
    }
    frames
}

fn decode_pieces(input: &[u8], size: usize) -> Vec<DecodedFrame> {
    let mut decoder = ndjson_decoder();
    let mut frames = Vec::new();
    for piece in input.chunks(size) {
        frames.extend(decode_chunk(&mut decoder, piece));
    }
    frames
}

fn stream() -> Vec<u8> {
    "{\"id\":1,\"text\":\"中文 🚀\"}\n\n{\"id\":2}\r\n{\"id\":3}\n"
        .as_bytes()
        .to_vec()
}

fn stream_lines() -> Vec<DecodedFrame> {
    vec![
        line("{\"id\":1,\"text\":\"中文 🚀\"}"),
        line("{\"id\":2}"),
        line("{\"id\":3}"),
    ]
}

fn big_text(size: usize, fill: char) -> String {
    let overhead = "{\"id\":1,\"result\":\"\"}".len();
    let body = fill.to_string().repeat(size - overhead);
    format!("{{\"id\":1,\"result\":\"{body}\"}}")
}

fn preview_of(frame: ParsedFrame) -> String {
    match frame {
        ParsedFrame::Malformed { preview, .. } => preview,
        ParsedFrame::Message(_) => String::new(),
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> usize {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
        .unwrap_or(0)
}

#[test]
fn t10_framing_line_cap_is_16_mib() {
    assert_eq!(max_line_bytes(), 16_777_216);
}

#[test]
fn t10_framing_preview_cap_is_120() {
    assert_eq!(frame_preview_chars(), 120);
}

#[test]
fn t10_framing_splits_two_lines() {
    let mut decoder = ndjson_decoder();
    let first = decode_chunk(&mut decoder, b"a\nb\n");
    assert!(first == vec![line("a"), line("b")], "frame mismatch");
    assert!(
        decode_chunk(&mut decoder, b"") == no_frames(),
        "frame mismatch"
    );
}

#[test]
fn t10_framing_empty_chunk_and_unfinished_tail() {
    let mut decoder = ndjson_decoder();
    assert!(
        decode_chunk(&mut decoder, b"") == no_frames(),
        "fresh decoder"
    );
    assert!(
        decode_chunk(&mut decoder, b"abc") == no_frames(),
        "partial line"
    );
    assert!(
        decode_chunk(&mut decoder, b"") == no_frames(),
        "buffered tail"
    );
    assert!(
        decode_chunk(&mut decoder, b"\n") == vec![line("abc")],
        "completed line"
    );
}

#[test]
fn t10_framing_line_split_across_chunks_with_crlf() {
    let text = "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"text\":\"héllo\"}}";
    let mut decoder = ndjson_decoder();
    assert!(
        decode_chunk(&mut decoder, &text.as_bytes()[..10]) == no_frames(),
        "frame value mismatch"
    );
    let mut rest = text.as_bytes()[10..].to_vec();
    rest.extend_from_slice(b"\r\n");
    assert!(
        decode_chunk(&mut decoder, &rest) == vec![line(text)],
        "frame value mismatch"
    );
}

#[test]
fn t10_framing_blank_lines_skipped() {
    let mut decoder = ndjson_decoder();
    let first = decode_chunk(&mut decoder, b"\n\r\n\nx\n\n");
    assert!(first == vec![line("x")], "frame value mismatch");
    let second = decode_chunk(&mut decoder, b"  \nx\n");
    assert!(second == vec![line("x")], "frame value mismatch");
    let third = decode_chunk(&mut decoder, b" \t\n");
    assert!(third == no_frames(), "frame value mismatch");
}

#[test]
fn t10_framing_split_multibyte_char_intact() {
    let text = "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"value\":\"中文 🚀\"}}";
    let mut bytes = text.as_bytes().to_vec();
    bytes.push(b'\n');
    let cut = find(&bytes, "中".as_bytes()) + 1;
    let mut decoder = ndjson_decoder();
    assert!(
        decode_chunk(&mut decoder, &bytes[..cut]) == no_frames(),
        "frame value mismatch"
    );
    let result = decode_chunk(&mut decoder, &bytes[cut..]);
    assert!(result == vec![line(text)], "frame value mismatch");
    assert!(matches!(result.first(), Some(DecodedFrame::Line(d)) if !d.contains('\u{fffd}')));
}

#[test]
fn t10_framing_invalid_utf8_replaced() {
    let mut bytes = b"{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"value\":\"".to_vec();
    bytes.push(0xff);
    bytes.extend_from_slice(b"\"}}\n");
    let frames = decode_all(&[bytes.as_slice()]);
    let expected = "{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"value\":\"\u{fffd}\"}}";
    assert!(frames == vec![line(expected)], "frame value mismatch");
    let message = object(vec![
        ("jsonrpc", string("2.0")),
        ("id", signed(2)),
        ("result", object(vec![("value", string("\u{fffd}"))])),
    ]);
    assert!(
        parse_frame(expected) == ParsedFrame::Message(message),
        "frame value mismatch"
    );
}

#[test]
fn t10_framing_nine_mib_line_in_pieces() {
    let text = big_text(9 * MIB, 'z');
    let mut bytes = text.as_bytes().to_vec();
    bytes.push(b'\n');
    let frames = decode_pieces(&bytes, MIB);
    assert!(frames == vec![line(&text)], "frame value mismatch");
}

#[test]
fn t10_framing_crlf_nine_mib_then_next_line() {
    let text = big_text(9 * MIB, 'y');
    let input = format!("{text}\r\n{{\"id\":2}}\n");
    let frames = decode_all(&[input.as_bytes()]);
    assert!(
        frames == vec![line(&text), line("{\"id\":2}")],
        "frame value mismatch"
    );
}

#[test]
fn t10_framing_exact_cap_line_accepted() {
    let text = "a".repeat(max_line_bytes());
    let mut bytes = text.as_bytes().to_vec();
    bytes.push(b'\n');
    assert!(
        decode_all(&[bytes.as_slice()]) == vec![line(&text)],
        "frame value mismatch"
    );
}

#[test]
fn t10_framing_one_over_cap_is_too_large() {
    let mut bytes = vec![b'a'; max_line_bytes() + 1];
    bytes.push(b'\n');
    assert!(
        decode_all(&[bytes.as_slice()]) == vec![too_large()],
        "frame value mismatch"
    );
}

#[test]
fn t10_framing_unterminated_17_mib_too_large() {
    let chunk = vec![b'a'; MIB];
    let pieces: Vec<&[u8]> = (0..17).map(|_| chunk.as_slice()).collect();
    assert!(
        decode_all(&pieces) == vec![too_large()],
        "frame value mismatch"
    );
}

#[test]
fn t10_framing_oversize_discards_rest_then_resumes() {
    let chunk = vec![b'a'; MIB];
    let mut decoder = ndjson_decoder();
    for _ in 0..16 {
        assert!(decode_chunk(&mut decoder, &chunk) == no_frames(), "at cap");
    }
    assert!(
        decode_chunk(&mut decoder, b"a") == vec![too_large()],
        "one byte over cap"
    );
    let more = vec![b'b'; 2 * MIB];
    assert!(
        decode_chunk(&mut decoder, &more) == no_frames(),
        "discard remainder"
    );
    let last = decode_chunk(&mut decoder, b"tail\nnext\n");
    assert!(last == vec![line("next")], "resume after newline");
}

#[test]
fn b4_framing_one_byte_chunks_match_single_chunk() {
    let input = stream();
    let expected = stream_lines();
    assert!(
        decode_all(&[input.as_slice()]) == expected,
        "single-chunk frames"
    );
    assert!(decode_pieces(&input, 1) == expected, "frame value mismatch");
}

#[test]
fn b4_framing_random_partitions_match_single_chunk() {
    let input = stream();
    let expected = stream_lines();
    assert!(
        decode_all(&[input.as_slice()]) == expected,
        "single-chunk frames"
    );
    let chinese = find(&input, "中".as_bytes());
    let rocket = find(&input, "🚀".as_bytes());
    let cr = find(&input, b"\r\n");
    let mut seed = 0x4d59_5df4_d0f3_3173_u64;
    for _ in 0..200 {
        let mut cuts = vec![0, chinese + 1, rocket + 1, cr + 1, input.len()];
        for _ in 0..12 {
            seed = seed.wrapping_mul(LCG_MULTIPLIER);
            seed = seed.wrapping_add(1);
            cuts.push((seed >> 33) as usize % (input.len() + 1));
        }
        cuts.sort_unstable();
        cuts.dedup();
        let pieces: Vec<&[u8]> = cuts
            .windows(2)
            .map(|pair| &input[pair[0]..pair[1]])
            .collect();
        assert!(decode_all(&pieces) == expected, "frame value mismatch");
    }
}

#[test]
fn b4_framing_work_linear_in_bytes() {
    let text = big_text(max_line_bytes(), 'a');
    let mut input = text.as_bytes().to_vec();
    input.push(b'\n');
    let frames = decode_pieces(&input, 1);
    assert!(frames == vec![line(&text)], "frame value mismatch");
}

#[test]
fn t10_framing_parse_valid_message() {
    let input = "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"ok\":true}}";
    let message = object(vec![
        ("jsonrpc", string("2.0")),
        ("id", signed(1)),
        ("result", object(vec![("ok", JsonValue::Bool(true))])),
    ]);
    assert!(
        parse_frame(input) == ParsedFrame::Message(message),
        "frame value mismatch"
    );
}

#[test]
fn t10_framing_malformed_line_report() {
    let expected = ParsedFrame::Malformed {
        problem: FrameProblem::MalformedLine,
        length: 16,
        preview: "this is not json".to_string(),
    };
    assert!(
        parse_frame("this is not json") == expected,
        "frame value mismatch"
    );
}

#[test]
fn t10_framing_non_object_is_invalid_message() {
    for input in ["[1,2]", "42", "\"s\"", "null"] {
        let expected = malformed(FrameProblem::InvalidMessage, input);
        assert!(parse_frame(input) == expected, "frame value mismatch");
    }
}

#[test]
fn t10_framing_object_without_method_or_id_invalid() {
    let input = "{\"jsonrpc\":\"2.0\"}";
    let expected = ParsedFrame::Malformed {
        problem: FrameProblem::InvalidMessage,
        length: 17,
        preview: input.to_string(),
    };
    assert!(parse_frame(input) == expected, "frame value mismatch");
}

#[test]
fn t14_framing_preview_clipped_and_sanitized() {
    let input = format!("\u{1b}[31m{}", "x".repeat(295));
    assert_eq!(input.chars().count(), 300);
    let frame = parse_frame(&input);
    assert!(matches!(
        frame,
        ParsedFrame::Malformed {
            problem: FrameProblem::MalformedLine,
            length: 300,
            ..
        }
    ));
    let preview = preview_of(frame);
    assert!(preview.chars().count() <= 120);
    assert!(preview.starts_with('x'));
    assert!(!preview.contains('\u{1b}'));
}

#[test]
fn t10_framing_proto_and_constructor_keys_inert() {
    let input = "{\"jsonrpc\":\"2.0\",\"method\":\"test/keys\",\"params\":{\"__proto__\":{\"polluted\":true},\"constructor\":\"data\"}}";
    let polluted = object(vec![("polluted", JsonValue::Bool(true))]);
    let params = object(vec![
        ("__proto__", polluted),
        ("constructor", string("data")),
    ]);
    let message = object(vec![
        ("jsonrpc", string("2.0")),
        ("method", string("test/keys")),
        ("params", params),
    ]);
    assert!(
        parse_frame(input) == ParsedFrame::Message(message),
        "frame value mismatch"
    );
}

#[test]
fn t10_framing_encode_single_trailing_newline() {
    let input = object(vec![
        ("jsonrpc", string("2.0")),
        ("id", signed(1)),
        ("method", string("m")),
        ("params", object(vec![("s", string("a\nb"))])),
    ]);
    let encoded = encode_frame(&input);
    assert!(encoded.last() == Some(&b'\n'), "trailing newline missing");
    assert_eq!(encoded.iter().filter(|byte| **byte == b'\n').count(), 1);
    let text = String::from_utf8_lossy(&encoded[..encoded.len() - 1]).into_owned();
    assert!(
        parse_frame(&text) == ParsedFrame::Message(input),
        "frame value mismatch"
    );
}

#[test]
fn framing_boundary_below_cap_line_accepted() {
    let text = "a".repeat(max_line_bytes() - 1);
    let mut decoder = ndjson_decoder();
    assert!(
        decode_chunk(&mut decoder, text.as_bytes()) == no_frames(),
        "frame value mismatch"
    );
    assert!(
        decode_chunk(&mut decoder, b"\n") == vec![line(&text)],
        "frame value mismatch"
    );
}

#[test]
fn framing_exact_unterminated_control() {
    let chunk = vec![b'a'; MIB];
    let mut decoder = ndjson_decoder();
    for _ in 0..16 {
        assert!(
            decode_chunk(&mut decoder, &chunk) == no_frames(),
            "frame value mismatch"
        );
    }
    let last = decode_chunk(&mut decoder, b"\n");
    assert!(
        last == vec![line(&"a".repeat(max_line_bytes()))],
        "frame value mismatch"
    );
}

#[test]
fn framing_zero_byte_is_ordinary_text() {
    assert!(
        decode_all(&[&b"\0\n"[..]]) == vec![line("\0")],
        "frame value mismatch"
    );
}

#[test]
fn framing_duplicate_lines_kept() {
    let frames = decode_all(&[&b"same\nsame\n"[..]]);
    assert!(
        frames == vec![line("same"), line("same")],
        "frame value mismatch"
    );
}

#[test]
fn framing_decoder_debug_hides_pending_bytes() {
    let mut decoder = ndjson_decoder();
    assert!(
        decode_chunk(&mut decoder, b"secret-token") == no_frames(),
        "partial line"
    );
    assert!(decoder.clone() == decoder, "decoder clone differs");
    assert!(!format!("{decoder:?}").contains("secret-token"));
}

#[test]
fn framing_parse_empty_line() {
    assert!(
        parse_frame("") == malformed(FrameProblem::MalformedLine, ""),
        "frame value mismatch"
    );
}

#[test]
fn framing_parse_whitespace_line() {
    let expected = malformed(FrameProblem::MalformedLine, "  ");
    assert!(parse_frame("  ") == expected, "frame value mismatch");
}

#[test]
fn framing_parse_empty_object_is_invalid() {
    let expected = malformed(FrameProblem::InvalidMessage, "{}");
    assert!(parse_frame("{}") == expected, "frame value mismatch");
}

#[test]
fn framing_parse_zero_scalar_is_invalid() {
    let expected = malformed(FrameProblem::InvalidMessage, "0");
    assert!(parse_frame("0") == expected, "frame value mismatch");
}

#[test]
fn framing_parse_negative_scalar_is_invalid() {
    let expected = malformed(FrameProblem::InvalidMessage, "-1");
    assert!(parse_frame("-1") == expected, "frame value mismatch");
}

#[test]
fn framing_parse_object_with_id_only() {
    let message = object(vec![("id", signed(1))]);
    assert!(
        parse_frame("{\"id\":1}") == ParsedFrame::Message(message),
        "frame value mismatch"
    );
}

#[test]
fn framing_parse_extra_keys_and_numbers_kept() {
    let input =
        "{\"id\":-1,\"values\":[9223372036854775807,9223372036854775808,1.5],\"extra\":null}";
    let values = JsonValue::Array(vec![
        signed(i64::MAX),
        JsonValue::Number(JsonNumber::Unsigned(9_223_372_036_854_775_808_u64)),
        JsonValue::Number(JsonNumber::Float(1.5)),
    ]);
    let message = object(vec![
        ("id", signed(-1)),
        ("values", values),
        ("extra", JsonValue::Null),
    ]);
    assert!(
        parse_frame(input) == ParsedFrame::Message(message),
        "frame value mismatch"
    );
}

#[test]
fn framing_parse_duplicate_keys_last_wins() {
    let message = object(vec![("id", signed(2))]);
    let parsed = parse_frame("{\"id\":1,\"id\":2}");
    assert!(
        parsed == ParsedFrame::Message(message),
        "frame value mismatch"
    );
}

#[test]
fn framing_parse_non_ascii_malformed_line() {
    let expected = malformed(FrameProblem::MalformedLine, "中文");
    assert!(parse_frame("中文") == expected, "frame value mismatch");
}

#[test]
fn framing_preview_below_cap() {
    let input = "x".repeat(119);
    let expected = malformed(FrameProblem::MalformedLine, &input);
    assert!(parse_frame(&input) == expected, "frame value mismatch");
}

#[test]
fn framing_preview_at_cap() {
    let input = "x".repeat(120);
    let expected = malformed(FrameProblem::MalformedLine, &input);
    assert!(parse_frame(&input) == expected, "frame value mismatch");
}

#[test]
fn framing_encode_empty_string() {
    assert!(
        encode_frame(&string("")) == b"\"\"\n".to_vec(),
        "frame value mismatch"
    );
}

#[test]
fn framing_encode_empty_containers() {
    assert!(
        encode_frame(&object(vec![])) == b"{}\n".to_vec(),
        "frame value mismatch"
    );
    assert!(
        encode_frame(&JsonValue::Array(vec![])) == b"[]\n".to_vec(),
        "frame value mismatch"
    );
}

#[test]
fn framing_encode_whitespace_string() {
    assert!(
        encode_frame(&string("  ")) == b"\"  \"\n".to_vec(),
        "frame value mismatch"
    );
}

#[test]
fn framing_encode_zero() {
    assert!(
        encode_frame(&signed(0)) == b"0\n".to_vec(),
        "frame value mismatch"
    );
}

#[test]
fn framing_encode_null() {
    assert!(
        encode_frame(&JsonValue::Null) == b"null\n".to_vec(),
        "frame value mismatch"
    );
}

#[test]
fn framing_encode_extra_keys_roundtrip() {
    let message = object(vec![("id", signed(1)), ("zz_extra", JsonValue::Null)]);
    let encoded = encode_frame(&message);
    let text = String::from_utf8_lossy(&encoded[..encoded.len() - 1]).into_owned();
    assert!(
        text == "{\"id\":1,\"zz_extra\":null}",
        "frame value mismatch"
    );
    assert!(
        parse_frame(&text) == ParsedFrame::Message(message),
        "frame value mismatch"
    );
}

#[test]
fn framing_encode_negative_number() {
    assert!(
        encode_frame(&signed(-1)) == b"-1\n".to_vec(),
        "frame value mismatch"
    );
}

#[test]
fn framing_encode_array_value() {
    let array = JsonValue::Array(vec![signed(1), signed(2)]);
    assert!(
        encode_frame(&array) == b"[1,2]\n".to_vec(),
        "frame value mismatch"
    );
}

#[test]
fn framing_encode_non_ascii_text() {
    let expected = "\"中\"\n".as_bytes().to_vec();
    assert!(
        encode_frame(&string("中")) == expected,
        "frame value mismatch"
    );
}

#[test]
fn framing_encode_duplicate_elements() {
    let flag = JsonValue::Bool(true);
    let array = JsonValue::Array(vec![flag.clone(), flag]);
    assert!(
        encode_frame(&array) == b"[true,true]\n".to_vec(),
        "frame value mismatch"
    );
}
