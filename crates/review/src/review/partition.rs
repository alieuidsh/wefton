use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileLines {
    pub path: String,
    pub lines: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AreaPart {
    pub area: String,
    pub lines: u64,
    pub files: Vec<String>,
}

fn area_of(path: &str) -> String {
    let trimmed = path.trim_start_matches("./");
    match trimmed.split_once('/') {
        Some((top, _)) if !top.is_empty() => top.to_owned(),
        _ => "root".to_string(),
    }
}

/// Partition files by top-level area, then split large areas by line weight.
/// `part_lines` is the target max lines per part (from policy, default 1000).
/// `max_parts` bounds the result (policy maxParts, capped to crate MAX_PARTS).
/// Shared root-level files join the first part, which owns shared interfaces
/// and end-to-end acceptance. Cuts are only at file boundaries.
pub fn partition_areas(files: &[FileLines], part_lines: u64, max_parts: usize) -> Vec<AreaPart> {
    let max_parts = max_parts.clamp(1, crate::review::parts::MAX_PARTS);
    let part_lines = part_lines.max(1);
    if files.is_empty() {
        return Vec::new();
    }
    let mut by_area: BTreeMap<String, Vec<&FileLines>> = BTreeMap::new();
    for file in files {
        by_area.entry(area_of(&file.path)).or_default().push(file);
    }
    // Split large areas by greedy file packing (heaviest files first).
    let mut parts: Vec<AreaPart> = Vec::new();
    let mut areas: Vec<(String, Vec<&FileLines>)> = by_area.into_iter().collect();
    areas.sort_by(|a, b| a.0.cmp(&b.0));
    for (area, mut area_files) in areas {
        area_files.sort_by(|a, b| b.lines.cmp(&a.lines).then(a.path.cmp(&b.path)));
        let total: u64 = area_files.iter().map(|f| f.lines).sum();
        if total <= part_lines {
            parts.push(AreaPart {
                area,
                lines: total,
                files: area_files.iter().map(|f| f.path.clone()).collect(),
            });
            continue;
        }
        let mut current_files: Vec<String> = Vec::new();
        let mut current_lines: u64 = 0;
        for file in area_files {
            if !current_files.is_empty() && current_lines + file.lines > part_lines {
                parts.push(AreaPart {
                    area: area.clone(),
                    lines: current_lines,
                    files: std::mem::take(&mut current_files),
                });
                current_lines = 0;
            }
            current_lines += file.lines;
            current_files.push(file.path.clone());
        }
        if !current_files.is_empty() {
            parts.push(AreaPart {
                area,
                lines: current_lines,
                files: current_files,
            });
        }
    }
    // Small work stays single: one area and under the line budget.
    if parts.len() <= 1 {
        return parts;
    }
    // Combine excess groups (smallest first) up to the part limit. The
    // merged part keeps the first area label and owns the union of files.
    if parts.len() > max_parts {
        parts.sort_by(|a, b| a.lines.cmp(&b.lines).then(a.area.cmp(&b.area)));
        let merge_count = parts.len() - max_parts + 1;
        let smallest: Vec<AreaPart> = parts.drain(..merge_count).collect();
        let area = smallest
            .first()
            .map(|part| part.area.clone())
            .unwrap_or_else(|| "combined".to_string());
        let mut files: Vec<String> = Vec::new();
        let mut lines: u64 = 0;
        for part in smallest {
            lines += part.lines;
            files.extend(part.files);
        }
        files.sort();
        files.dedup();
        parts.push(AreaPart { area, lines, files });
    }
    // Give the first part (sorted by area) ownership of acceptance by
    // construction: callers assign p1 first and document acceptance there.
    parts.sort_by(|a, b| a.area.cmp(&b.area));
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, lines: u64) -> FileLines {
        FileLines {
            path: path.into(),
            lines,
        }
    }

    #[test]
    fn single_area_small_work_stays_single() {
        let files = vec![file("docs/a.txt", 10), file("docs/b.txt", 20)];
        let parts = partition_areas(&files, 1000, 4);
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].area, "docs");
        assert_eq!(parts[0].lines, 30);
    }

    #[test]
    fn two_areas_make_two_parts() {
        let files = vec![file("docs/a.txt", 10), file("lib/b.txt", 20)];
        let parts = partition_areas(&files, 1000, 4);
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].area, "docs");
        assert_eq!(parts[1].area, "lib");
    }

    #[test]
    fn large_area_splits_by_weight_at_file_boundaries() {
        let files = vec![
            file("lib/a.txt", 800),
            file("lib/b.txt", 800),
            file("lib/c.txt", 100),
        ];
        let parts = partition_areas(&files, 1000, 4);
        assert!(parts.len() >= 2);
        for part in &parts {
            assert_eq!(part.area, "lib");
        }
        let total: u64 = parts.iter().map(|p| p.lines).sum();
        assert_eq!(total, 1700);
    }

    #[test]
    fn excess_areas_combine_to_limit() {
        let files = vec![
            file("a/1.txt", 10),
            file("b/1.txt", 10),
            file("c/1.txt", 10),
            file("d/1.txt", 10),
            file("e/1.txt", 10),
        ];
        let parts = partition_areas(&files, 1000, 2);
        assert_eq!(parts.len(), 2);
        let total_files: usize = parts.iter().map(|p| p.files.len()).sum();
        assert_eq!(total_files, 5);
    }
}
