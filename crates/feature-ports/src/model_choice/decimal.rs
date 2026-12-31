pub(super) const DECIMAL_MAX_SIGNIFICANT: usize = 24;
pub(super) const DECIMAL_MAX_FRACTION: usize = 9;

pub(super) fn is_decimal_text(text: &str) -> bool {
    let body = text.strip_prefix('-').unwrap_or(text);
    let (int_part, frac_part) = match body.split_once('.') {
        Some((int_part, frac_part)) => (int_part, Some(frac_part)),
        None => (body, None),
    };
    let all_digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    if int_part.is_empty() || !all_digits(int_part) {
        return false;
    }
    let frac = frac_part.unwrap_or("");
    if frac_part.is_some() && (frac.is_empty() || frac.len() > DECIMAL_MAX_FRACTION) {
        return false;
    }
    if !all_digits(frac) {
        return false;
    }
    let digits = int_part.bytes().chain(frac.bytes());
    let significant = digits.skip_while(|b| *b == b'0').count();
    significant <= DECIMAL_MAX_SIGNIFICANT
}

#[derive(Clone)]
pub(super) struct DecimalMagnitude {
    digits: Vec<u8>,
}

#[derive(Clone)]
pub(super) struct DecimalParts {
    pub(super) negative: bool,
    pub(super) magnitude: DecimalMagnitude,
    pub(super) scale: usize,
}

impl DecimalMagnitude {
    fn trim(&mut self) {
        while self.digits.len() > 1 && self.digits.last() == Some(&0) {
            self.digits.pop();
        }
        if self.digits.is_empty() {
            self.digits.push(0);
        }
    }

    fn is_zero(&self) -> bool {
        self.digits.len() == 1 && self.digits[0] == 0
    }

    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.digits
            .len()
            .cmp(&other.digits.len())
            .then_with(|| self.digits.iter().rev().cmp(other.digits.iter().rev()))
    }
}

pub(super) fn decimal_parts(value: &crate::model_choice::Decimal) -> DecimalParts {
    let unsigned = value._text.strip_prefix('-').unwrap_or(&value._text);
    let (integer, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    let mut magnitude = DecimalMagnitude {
        digits: integer
            .bytes()
            .chain(fraction.bytes())
            .rev()
            .map(|digit| digit - b'0')
            .collect(),
    };
    magnitude.trim();
    let mut parts = DecimalParts {
        negative: value._text.starts_with('-') && !magnitude.is_zero(),
        magnitude,
        scale: fraction.len(),
    };
    normalize_parts(&mut parts);
    parts
}

pub(super) fn normalize_parts(parts: &mut DecimalParts) {
    parts.magnitude.trim();
    if parts.magnitude.is_zero() {
        parts.negative = false;
        parts.scale = 0;
        return;
    }
    while parts.scale > 0 && parts.magnitude.digits[0] == 0 {
        parts.magnitude.digits.remove(0);
        parts.scale -= 1;
    }
}

pub(super) fn compare_decimal_parts(
    left: &DecimalParts,
    right: &DecimalParts,
) -> std::cmp::Ordering {
    match (left.negative, right.negative) {
        (true, false) => return std::cmp::Ordering::Less,
        (false, true) => return std::cmp::Ordering::Greater,
        _ => {}
    }
    let scale = left.scale.max(right.scale);
    let mut left_magnitude = left.magnitude.clone();
    let mut right_magnitude = right.magnitude.clone();
    for _ in left.scale..scale {
        left_magnitude.digits.insert(0, 0);
    }
    for _ in right.scale..scale {
        right_magnitude.digits.insert(0, 0);
    }
    left_magnitude.trim();
    right_magnitude.trim();
    let order = left_magnitude.cmp(&right_magnitude);
    if left.negative {
        order.reverse()
    } else {
        order
    }
}

impl PartialEq for crate::model_choice::Decimal {
    fn eq(&self, other: &Self) -> bool {
        compare_decimal_parts(&decimal_parts(self), &decimal_parts(other))
            == std::cmp::Ordering::Equal
    }
}

impl Eq for crate::model_choice::Decimal {}

impl PartialOrd for crate::model_choice::Decimal {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for crate::model_choice::Decimal {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        compare_decimal_parts(&decimal_parts(self), &decimal_parts(other))
    }
}
