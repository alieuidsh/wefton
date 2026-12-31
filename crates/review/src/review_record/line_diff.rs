const CONTEXT: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Equal,
    Delete,
    Insert,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileDiff {
    pub(crate) text: String,
    pub(crate) changed_lines: usize,
    pub(crate) first_hunk: String,
}

fn split_lines(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

fn myers(a: &[&str], b: &[&str], max_d: usize) -> Option<Vec<Op>> {
    let n = a.len();
    let m = b.len();
    if n == 0 || m == 0 {
        return (n + m <= max_d).then(|| {
            let mut ops = vec![Op::Delete; n];
            ops.extend(vec![Op::Insert; m]);
            ops
        });
    }
    let max = max_d.min(n + m);
    let offset = max + 1;
    let mut v = vec![0usize; 2 * max + 3];
    let mut trace: Vec<Vec<usize>> = Vec::new();
    let (n_i, m_i) = (n as isize, m as isize);
    for d in 0..=max {
        trace.push(v.clone());
        let d_i = d as isize;
        let mut k = -d_i;
        while k <= d_i {
            let idx = (k + offset as isize) as usize;
            let down = k == -d_i || (k != d_i && v[idx - 1] < v[idx + 1]);
            let mut x = (if down { v[idx + 1] } else { v[idx - 1] + 1 }) as isize;
            let mut y = x - k;
            while x < n_i && y < m_i && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[idx] = x as usize;
            if x >= n_i && y >= m_i {
                return Some(backtrack(&trace, n_i, m_i, offset as isize));
            }
            k += 2;
        }
    }
    None
}

fn backtrack(trace: &[Vec<usize>], n: isize, m: isize, offset: isize) -> Vec<Op> {
    let mut ops = Vec::new();
    let (mut x, mut y) = (n, m);
    for (d, v) in trace.iter().enumerate().rev() {
        let d_i = d as isize;
        let k = x - y;
        let at = |key: isize| v[(key + offset) as usize] as isize;
        let prev_k = if k == -d_i || (k != d_i && at(k - 1) < at(k + 1)) {
            k + 1
        } else {
            k - 1
        };
        let prev_x = at(prev_k);
        let prev_y = prev_x - prev_k;
        while x > prev_x && y > prev_y {
            ops.push(Op::Equal);
            x -= 1;
            y -= 1;
        }
        if d > 0 {
            ops.push(if x == prev_x { Op::Insert } else { Op::Delete });
        }
        x = prev_x;
        y = prev_y;
    }
    ops.reverse();
    ops
}

// Same test-file convention as the release feature check in xtask.
fn test_file(path: &str) -> bool {
    path.split('/').any(|part| part == "tests")
        || path.rsplit('/').next().is_some_and(|name| {
            name == "tests.rs" || name.ends_with("_tests.rs") || name.ends_with("_test.rs")
        })
}

impl FileDiff {
    pub(crate) fn budget_lines(&self, path: &str) -> usize {
        if test_file(path) {
            0
        } else {
            self.changed_lines
        }
    }
}

fn edit_script(a: &[&str], b: &[&str], max_d: usize, free: bool) -> Option<Vec<Op>> {
    let mut prefix = 0;
    while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < a.len() - prefix
        && suffix < b.len() - prefix
        && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let old = &a[prefix..a.len() - suffix];
    let new = &b[prefix..b.len() - suffix];
    // Bound the quadratic search even when the line budget is waived.
    // A larger test edit can use one replacement within the patch byte cap.
    let middle = myers(old, new, max_d).or_else(|| {
        free.then(|| {
            std::iter::repeat_n(Op::Delete, old.len())
                .chain(std::iter::repeat_n(Op::Insert, new.len()))
                .collect()
        })
    })?;
    let mut ops = vec![Op::Equal; prefix];
    ops.extend(middle);
    ops.extend(vec![Op::Equal; suffix]);
    Some(ops)
}

fn push_line(out: &mut String, sign: char, line: &str) {
    out.push(sign);
    out.push_str(line);
    if !line.ends_with('\n') {
        out.push_str("\n\\ No newline at end of file\n");
    }
}

fn range(start: usize, len: usize) -> String {
    let first = if len == 0 { start } else { start + 1 };
    format!("{first},{len}")
}

pub(crate) fn unified_diff(
    path: &str,
    before: &str,
    after: &str,
    max_edits: usize,
) -> Option<FileDiff> {
    let a = split_lines(before);
    let b = split_lines(after);
    let ops = edit_script(&a, &b, max_edits, test_file(path))?;
    let mut positions = Vec::with_capacity(ops.len());
    let (mut i, mut j) = (0usize, 0usize);
    for op in &ops {
        positions.push((i, j));
        match op {
            Op::Equal => {
                i += 1;
                j += 1;
            }
            Op::Delete => i += 1,
            Op::Insert => j += 1,
        }
    }
    let mut blocks: Vec<(usize, usize)> = Vec::new();
    let mut index = 0;
    while index < ops.len() {
        if ops[index] == Op::Equal {
            index += 1;
            continue;
        }
        let start = index;
        while index < ops.len() && ops[index] != Op::Equal {
            index += 1;
        }
        blocks.push((start, index));
    }
    let mut changed_lines = 0;
    let mut hunks: Vec<(usize, usize)> = Vec::new();
    for (start, end) in blocks {
        match hunks.last_mut() {
            Some(last) if start - last.1 <= 2 * CONTEXT => last.1 = end,
            _ => hunks.push((start, end)),
        }
    }
    let mut text = format!("--- a/{path}\n+++ b/{path}\n");
    let mut first_hunk = String::new();
    for (start, end) in hunks {
        let from = start.saturating_sub(CONTEXT);
        let to = (end + CONTEXT).min(ops.len());
        let slice = &ops[from..to];
        let removed = slice.iter().filter(|op| **op == Op::Delete).count();
        let added = slice.iter().filter(|op| **op == Op::Insert).count();
        changed_lines += removed + added;
        let old_len = slice.iter().filter(|op| **op != Op::Insert).count();
        let new_len = slice.iter().filter(|op| **op != Op::Delete).count();
        let (old_start, new_start) = positions[from];
        let header = format!(
            "@@ -{} +{} @@",
            range(old_start, old_len),
            range(new_start, new_len)
        );
        if first_hunk.is_empty() {
            first_hunk = header.clone();
        }
        text.push_str(&header);
        text.push('\n');
        for (offset, op) in slice.iter().enumerate() {
            let (ai, bj) = positions[from + offset];
            match op {
                Op::Equal => push_line(&mut text, ' ', a[ai]),
                Op::Delete => push_line(&mut text, '-', a[ai]),
                Op::Insert => push_line(&mut text, '+', b[bj]),
            }
        }
    }
    Some(FileDiff {
        text,
        changed_lines,
        first_hunk,
    })
}

#[cfg(test)]
mod tests {
    use super::unified_diff;

    #[test]
    fn modified_line_counts_twice_with_context() {
        let diff = unified_diff("f.txt", "1\n2\n3\n4\n5\n", "1\n2\nX\n4\n5\n", 60).expect("diff");
        assert_eq!(diff.changed_lines, 2);
        assert_eq!(diff.first_hunk, "@@ -1,5 +1,5 @@");
        assert_eq!(
            diff.text,
            "--- a/f.txt\n+++ b/f.txt\n@@ -1,5 +1,5 @@\n 1\n 2\n-3\n+X\n 4\n 5\n"
        );
    }

    #[test]
    fn two_removed_three_added_counts_five() {
        let diff = unified_diff("f", "a\nb\nc\nd\n", "a\nx\ny\nz\nd\n", 60).expect("diff");
        assert_eq!(diff.changed_lines, 5);
    }

    #[test]
    fn insertion_at_start_and_missing_newline() {
        let diff = unified_diff("f", "a", "n\na", 60).expect("diff");
        assert_eq!(diff.changed_lines, 1);
        assert_eq!(diff.first_hunk, "@@ -1,1 +1,2 @@");
        assert!(diff.text.ends_with(" a\n\\ No newline at end of file\n"));
        let empty = unified_diff("f", "", "x\n", 60).expect("diff");
        assert_eq!(empty.first_hunk, "@@ -0,0 +1,1 @@");
    }

    #[test]
    fn separate_blocks_each_count_and_far_blocks_split_hunks() {
        let before: String = (1..=20).map(|n| format!("{n}\n")).collect();
        let after: String = (1..=20)
            .map(|n| match n {
                2 => "two\n".to_string(),
                19 => "nineteen\n".to_string(),
                _ => format!("{n}\n"),
            })
            .collect();
        let diff = unified_diff("f", &before, &after, 60).expect("diff");
        assert_eq!(diff.changed_lines, 4);
        assert_eq!(diff.text.matches("@@ -").count(), 2);
    }

    #[test]
    fn separated_changes_in_one_hunk_count_together() {
        let diff = unified_diff("f", "a\nb\nc\nd\n", "a\nc\nd\nx\n", 60).expect("diff");
        assert_eq!(diff.text.matches("@@ -").count(), 1);
        assert_eq!(diff.changed_lines, 2);
    }

    #[test]
    fn edit_bound_refuses_large_rewrite() {
        let before: String = (0..100).map(|n| format!("{n}\n")).collect();
        let after: String = (0..100).map(|n| format!("x{n}\n")).collect();
        assert!(unified_diff("f", &before, &after, 60).is_none());
    }
}
