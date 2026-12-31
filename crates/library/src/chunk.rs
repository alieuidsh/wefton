use wefton_foundation::token_estimate::TokenCount;

#[derive(Debug, PartialEq, Eq)]
pub struct Chunk {
    pub heading_path: String,
    pub line_start: usize,
    pub line_end: usize,
    pub text: String,
}

fn heading(line: &str) -> Option<(usize, &str)> {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return None;
    }
    let line = trimmed;
    let count = line.bytes().take_while(|b| *b == b'#').count();
    if !(1..=6).contains(&count)
        || (!line[count..].is_empty() && !line[count..].starts_with(char::is_whitespace))
    {
        return None;
    }
    let title = line[count..].trim();
    let stripped = title.trim_end_matches('#');
    let title = if stripped.is_empty() || stripped.ends_with(char::is_whitespace) {
        stripped.trim_end()
    } else {
        title
    };
    Some((count, title))
}

pub fn split(text: &str, markdown: bool, first_line: usize) -> Vec<Chunk> {
    let mut chunks = Vec::new();
    let mut titles: Vec<String> = Vec::new();
    let mut section = Vec::new();
    let mut path = String::new();
    let mut fence: Option<(char, usize)> = None;
    for (offset, line) in text.split_inclusive('\n').enumerate() {
        let trimmed = line.trim_start_matches(' ');
        let indent = line.len() - trimmed.len();
        let marker = trimmed.chars().next().filter(|c| *c == '`' || *c == '~');
        let fence_run = marker.map(|c| (c, trimmed.chars().take_while(|v| *v == c).count()));
        let in_fence = fence.is_some();
        if markdown
            && indent <= 3
            && let Some((mark, count)) = fence_run
            && count >= 3
        {
            if let Some((open, size)) = fence {
                if mark == open && count >= size && trimmed[count..].trim().is_empty() {
                    fence = None;
                }
            } else {
                fence = Some((mark, count));
            }
        }
        if markdown
            && !in_fence
            && fence.is_none()
            && let Some((level, title)) = heading(line.trim_end_matches(['\r', '\n']))
        {
            flush_section(&mut chunks, &path, &mut section);
            titles.truncate(level - 1);
            while titles.len() < level - 1 {
                titles.push(String::new());
            }
            titles.push(title.to_owned());
            path = titles
                .iter()
                .filter(|s| !s.is_empty())
                .cloned()
                .collect::<Vec<_>>()
                .join(" > ");
        }
        section.push((first_line + offset, line));
    }
    flush_section(&mut chunks, &path, &mut section);
    chunks
}

fn flush_section(chunks: &mut Vec<Chunk>, path: &str, section: &mut Vec<(usize, &str)>) {
    let mut text = String::new();
    let mut start = 0;
    let mut end = 0;
    let mut blank_boundary = None;
    for &(line_no, line) in section.iter() {
        let mut remainder = line;
        let mut rem_count: Option<TokenCount> = None;
        while !remainder.is_empty() {
            if text.is_empty() {
                start = line_no;
            }
            let rest = *rem_count.get_or_insert_with(|| TokenCount::of(remainder));
            if TokenCount::of(&text).plus(rest).tokens() <= 1024 {
                text.push_str(remainder);
                end = line_no;
                if remainder.trim().is_empty() {
                    blank_boundary = Some((text.len(), end));
                }
                break;
            }
            if let Some((boundary, boundary_line)) = blank_boundary.take() {
                let tail = text.split_off(boundary);
                chunks.push(Chunk {
                    heading_path: path.into(),
                    line_start: start,
                    line_end: boundary_line,
                    text: std::mem::take(&mut text),
                });
                text = tail;
                start = boundary_line + 1;
                continue;
            }
            if !text.is_empty() {
                chunks.push(Chunk {
                    heading_path: path.into(),
                    line_start: start,
                    line_end: end,
                    text: std::mem::take(&mut text),
                });
                continue;
            }
            let mut boundary = 0;
            let mut run = TokenCount::default();
            let mut slice = run;
            for (idx, ch) in remainder.char_indices() {
                let next = idx + ch.len_utf8();
                run.push(ch);
                if run.tokens() > 1024 {
                    break;
                }
                boundary = next;
                slice = run;
            }
            chunks.push(Chunk {
                heading_path: path.into(),
                line_start: line_no,
                line_end: line_no,
                text: remainder[..boundary].into(),
            });
            rem_count = rem_count.map(|count| count.less(slice));
            remainder = &remainder[boundary..];
        }
    }
    if !text.is_empty() {
        chunks.push(Chunk {
            heading_path: path.into(),
            line_start: start,
            line_end: end,
            text,
        });
    }
    section.clear();
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_foundation::token_estimate::est_tokens;

    // CPU time excludes scheduling delays while comparing the same work at
    // two input sizes. Both clocks measure only this test's thread.
    #[cfg(target_os = "linux")]
    #[allow(unsafe_code, reason = "read the current thread's CPU clock")]
    fn thread_cpu_time() -> std::time::Duration {
        #[repr(C)]
        struct Timespec {
            sec: std::ffi::c_long,
            nsec: std::ffi::c_long,
        }
        unsafe extern "C" {
            fn clock_gettime(clock: std::ffi::c_int, result: *mut Timespec) -> std::ffi::c_int;
        }
        let mut time = Timespec { sec: 0, nsec: 0 };
        // SAFETY: `time` is writable and clock 3 is CLOCK_THREAD_CPUTIME_ID on Linux.
        assert_eq!(unsafe { clock_gettime(3, &mut time) }, 0);
        std::time::Duration::new(
            u64::try_from(time.sec).unwrap(),
            u32::try_from(time.nsec).unwrap(),
        )
    }

    #[cfg(windows)]
    #[allow(unsafe_code, reason = "read the current thread's CPU clock")]
    fn thread_cpu_time() -> std::time::Duration {
        #[repr(C)]
        #[derive(Default)]
        struct FileTime {
            low: u32,
            high: u32,
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetCurrentThread() -> *mut std::ffi::c_void;
            fn GetThreadTimes(
                thread: *mut std::ffi::c_void,
                creation: *mut FileTime,
                exit: *mut FileTime,
                kernel: *mut FileTime,
                user: *mut FileTime,
            ) -> i32;
        }
        let (mut creation, mut exit, mut kernel, mut user) = (
            FileTime::default(),
            FileTime::default(),
            FileTime::default(),
            FileTime::default(),
        );
        // SAFETY: the pseudo-handle names this thread and all outputs are writable.
        let ok = unsafe {
            GetThreadTimes(
                GetCurrentThread(),
                &mut creation,
                &mut exit,
                &mut kernel,
                &mut user,
            )
        };
        assert_ne!(ok, 0);
        let ticks = |time: FileTime| (u64::from(time.high) << 32) | u64::from(time.low);
        std::time::Duration::from_nanos((ticks(kernel) + ticks(user)) * 100)
    }
    #[test]
    fn headings_and_long_sections() {
        let input = format!("# 中文\n{}", "一行文字\n".repeat(3000));
        let chunks = split(&input, true, 1);
        assert!(chunks.len() > 1);
        assert!(
            chunks
                .iter()
                .all(|c| c.heading_path == "中文" && est_tokens(&c.text) <= 1024)
        );
        assert_eq!(
            chunks.iter().map(|c| c.text.as_str()).collect::<String>(),
            input
        );
        assert!(
            chunks
                .windows(2)
                .all(|w| w[0].line_end + 1 == w[1].line_start)
        );
    }
    #[test]
    fn oversized_line_is_lossless_and_capped() {
        let input = "文".repeat(3000);
        let chunks = split(&input, false, 1);
        assert!(chunks.iter().all(|c| est_tokens(&c.text) <= 1024));
        assert_eq!(
            chunks.iter().map(|c| c.text.as_str()).collect::<String>(),
            input
        );
        assert!(chunks.iter().all(|c| c.line_start == 1 && c.line_end == 1));
    }
    #[test]
    fn huge_single_line_is_lossless_capped_and_fast() {
        let input = "x".repeat(3_300_000);
        // The best of three: a busy host makes a single short reading jump.
        #[cfg(any(target_os = "linux", windows))]
        let cpu_of = |text: &str| {
            (0..3)
                .map(|_| {
                    let before = thread_cpu_time();
                    std::hint::black_box(split(text, false, 1));
                    thread_cpu_time().saturating_sub(before)
                })
                .min()
                .unwrap()
        };
        let started = std::time::Instant::now();
        let chunks = split(&input, false, 1);
        #[cfg(any(target_os = "linux", windows))]
        {
            let small_cpu = cpu_of(&input[..input.len() / 2]);
            let large_cpu = cpu_of(&input);
            eprintln!("single-line chunking CPU: half={small_cpu:?}, full={large_cpu:?}");
            assert!(
                large_cpu.as_nanos() <= (small_cpu.as_nanos() * 3).max(100_000_000),
                "doubling input must not require quadratic CPU work"
            );
        }
        eprintln!("single-line chunking wall time: {:?}", started.elapsed());
        assert!(chunks.iter().all(|c| est_tokens(&c.text) <= 1024));
        assert_eq!(
            chunks.iter().map(|c| c.text.len()).sum::<usize>(),
            input.len()
        );
        assert_eq!(
            chunks.iter().map(|c| c.text.as_str()).collect::<String>(),
            input
        );
    }
    #[test]
    fn fenced_code_is_not_a_heading() {
        let input = "# title\n```\n# code\n```\n# next\n";
        let chunks = split(input, true, 1);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].heading_path, "title");
        assert!(chunks[0].text.contains("# code"));
        assert_eq!(chunks[1].heading_path, "next");
    }
    #[test]
    fn plain_text_does_not_parse_headings() {
        assert_eq!(split("# title\nbody\n", false, 1)[0].heading_path, "");
    }
}
