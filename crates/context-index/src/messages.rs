use crate::{Lang, Unit};

pub(crate) fn bounds_unit(lang: Lang, unit: Unit) -> &'static str {
    match (lang, unit) {
        (Lang::En, Unit::Lines) => "lines",
        (Lang::En, Unit::Bytes) => "bytes",
        (Lang::ZhHant, Unit::Lines) => "行",
        (Lang::ZhHant, Unit::Bytes) => "位元組",
    }
}

pub(crate) fn none(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "none",
        Lang::ZhHant => "無",
    }
}

pub(crate) fn unknown_source(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "unknown_source",
        Lang::ZhHant => "未知來源",
    }
}

pub(crate) fn out_of_bounds(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "range_out_of_bounds: ",
        Lang::ZhHant => "範圍越界：",
    }
}

pub(crate) fn bundle_heading(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "== handoff ==\nsummary:\n",
        Lang::ZhHant => "== 交接 ==\n摘要：\n",
    }
}

pub(crate) fn summary_cut(lang: Lang, count: u64) -> String {
    match lang {
        Lang::En => format!("[... summary cut, bytes omitted: {count}]\n"),
        Lang::ZhHant => format!("[... 摘要已截斷：省略 {count} 位元組]\n"),
    }
}

pub(crate) fn refs_heading(lang: Lang, count: usize) -> String {
    match lang {
        Lang::En => format!("refs ({count}):\n"),
        Lang::ZhHant => format!("引用 ({count})：\n"),
    }
}

pub(crate) fn coverage_heading(
    lang: Lang,
    f: usize,
    p: usize,
    z: usize,
    u: usize,
    o: usize,
) -> String {
    match lang {
        Lang::En => {
            format!("coverage: full={f} partial={p} none={z} unknown={u} out_of_bounds={o}\n")
        }
        Lang::ZhHant => format!("覆蓋：完整={f} 部分={p} 無={z} 未知={u} 越界={o}\n"),
    }
}

pub(crate) fn bundle_detail(lang: Lang, kind: u8) -> &'static str {
    match (lang, kind) {
        (Lang::En, 0) => "partial",
        (Lang::En, 1) => "none",
        (Lang::En, 2) => "unknown_source",
        (Lang::En, _) => "range_out_of_bounds",
        (Lang::ZhHant, 0) => "部分",
        (Lang::ZhHant, 1) => "無",
        (Lang::ZhHant, 2) => "未知來源",
        (Lang::ZhHant, _) => "範圍越界",
    }
}

pub(crate) fn uncovered(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "uncovered",
        Lang::ZhHant => "未覆蓋",
    }
}

pub(crate) fn coverage_cut(lang: Lang, count: usize) -> String {
    match lang {
        Lang::En => format!("[... coverage lines omitted: {count}]\n"),
        Lang::ZhHant => format!("[... 省略 {count} 行覆蓋明細]\n"),
    }
}

pub(crate) fn status(status: crate::SearchStatus, lang: Lang) -> &'static str {
    match (status, lang) {
        (crate::SearchStatus::Hits, _) => "",
        (crate::SearchStatus::EmptyQuery, Lang::En) => "[empty query]\n",
        (crate::SearchStatus::EmptyQuery, Lang::ZhHant) => "[查詢為空]\n",
        (_, Lang::En) => "[no hits]\n",
        (_, Lang::ZhHant) => "[沒有符合的結果]\n",
    }
}

pub(crate) fn line_cut(lang: Lang, n: usize) -> String {
    match lang {
        Lang::En => format!("[... lines omitted: {n}]\n"),
        Lang::ZhHant => format!("[... 省略 {n} 行]\n"),
    }
}

pub(crate) fn byte_cut(lang: Lang, n: usize) -> String {
    match lang {
        Lang::En => format!("[... bytes omitted: {n}]\n"),
        Lang::ZhHant => format!("[... 省略 {n} 位元組]\n"),
    }
}

pub(crate) fn footer(lang: Lang, n: usize) -> String {
    if n == 0 {
        return String::new();
    }
    match lang {
        Lang::En => format!("[... hits not shown (byte budget): {n}]\n"),
        Lang::ZhHant => format!("[... 另有 {n} 筆結果未顯示（位元組預算）]\n"),
    }
}
