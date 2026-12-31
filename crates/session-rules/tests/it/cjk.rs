pub(super) fn is_cjk(c: char) -> bool {
    matches!(c,
        '\u{2E80}'..='\u{2FFF}' | '\u{3000}'..='\u{33FF}'
        | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}'
        | '\u{AC00}'..='\u{D7AF}' | '\u{F900}'..='\u{FAFF}'
        | '\u{FE30}'..='\u{FE4F}' | '\u{FF00}'..='\u{FFEF}'
        | '\u{1F200}'..='\u{1F2FF}' | '\u{20000}'..='\u{2EBEF}'
        | '\u{2F800}'..='\u{2FA1F}' | '\u{30000}'..='\u{323AF}')
}

#[test]
fn detector_covers_chinese_blocks() {
    for c in ['ㄅ', '⼀', '⺁', '㈱', '㍻', '㇠', '㇀'] {
        assert!(is_cjk(c), "missed {c}");
    }
    assert!(!is_cjk('A'));
}
