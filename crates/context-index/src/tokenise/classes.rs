pub(crate) fn is_cjk(c: char) -> bool {
    matches!(
        c,
        '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}'
        | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{2a6df}'
        | '\u{2a700}'..='\u{2ebef}' | '\u{2f800}'..='\u{2fa1f}'
        | '\u{30000}'..='\u{323af}' | '\u{3041}'..='\u{3096}'
        | '\u{309d}'..='\u{309f}' | '\u{30a1}'..='\u{30fa}'
        | '\u{30fc}'..='\u{30ff}' | '\u{31f0}'..='\u{31ff}'
        | '\u{1100}'..='\u{11ff}' | '\u{3131}'..='\u{318e}'
        | '\u{a960}'..='\u{a97c}' | '\u{ac00}'..='\u{d7a3}'
        | '\u{d7b0}'..='\u{d7fb}'
    )
}

pub(crate) fn is_word(c: char) -> bool {
    !matches!(c, '\u{3005}' | '\u{3007}') && !is_cjk(c) && (c.is_alphabetic() || c.is_numeric())
}

pub(crate) fn is_joiner(c: char) -> bool {
    matches!(c, '_' | '-' | '.' | '/' | '\\')
}
