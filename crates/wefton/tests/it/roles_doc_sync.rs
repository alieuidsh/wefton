use std::collections::BTreeMap;
use std::path::PathBuf;
use wefton_contracts::dispatch_directives::{DispatchDirective, dispatch_decision_of};
use wefton_foundation::core_error::JsonValue;
use wefton_isolation_rules::iso_policy::{WorkAccess, role_limits};
use wefton_isolation_rules::mount_plan::{HostMaskInputs, MountAccess, host_masks};
use wefton_policy_rules::rbac::{AgentRole, permissions};
use wefton_session_rules::role_context::rights_of;
use wefton_session_rules::role_prompts::{profile, prompt};
use wefton_sessions::session_command::host_admission::conversation_rule;

fn docs_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs")
        .join(name)
}

fn read_doc(name: &str) -> String {
    let path = docs_path(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn cells_of(line: &str) -> Vec<String> {
    line.split('|')
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(str::to_string)
        .collect()
}

fn is_separator(line: &str) -> bool {
    let t = line.trim();
    !t.is_empty() && t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

fn rights_rows(text: &str) -> Vec<Vec<String>> {
    let lines: Vec<&str> = text
        .lines()
        .filter(|l| l.trim_start().starts_with('|'))
        .collect();
    assert!(
        lines.len() >= 2,
        "no pipe table found ({} pipe lines)",
        lines.len()
    );
    assert!(
        is_separator(lines[1]),
        "second table line is not a separator"
    );
    lines
        .into_iter()
        .skip(2)
        .filter(|l| !is_separator(l))
        .map(cells_of)
        .collect()
}

fn role_key(cell: &str) -> &str {
    match cell {
        "leader" | "主控" => "leader",
        "worker" | "員工" => "worker",
        "reviewer" | "審查員" => "reviewer",
        "researcher" | "研究員" => "researcher",
        "dispatcher" | "派工員" => "dispatcher",
        "integrator" | "整合員" => "integrator",
        other => panic!("unknown role cell {other:?}"),
    }
}

fn code_blocks(text: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut current: Option<Vec<&str>> = None;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            if let Some(body) = current.take() {
                blocks.push(body.join("\n"));
            } else {
                current = Some(Vec::new());
            }
        } else if let Some(body) = current.as_mut() {
            body.push(line);
        }
    }
    assert!(current.is_none(), "unclosed fenced block in doc");
    blocks
}

fn empty_limits() -> JsonValue {
    JsonValue::Object(BTreeMap::new())
}

#[test]
fn rights_table_cells_equal_rights_of() {
    let rows = rights_rows(&read_doc("roles.md"));
    assert_eq!(rows.len(), 6, "rights table must have six role rows");
    for row in &rows {
        assert_eq!(row.len(), 7, "rights row must have seven cells: {row:?}");
    }
    for row in &rows {
        let role = role_key(&row[0]);
        if role == "leader" {
            for (i, cell) in row[1..5].iter().enumerate() {
                assert!(
                    cell.starts_with("n/a"),
                    "leader cell {i} must be n/a, got {cell:?}"
                );
            }
            assert_eq!(row[5], "none", "leader has no prompt");
            continue;
        }
        let rights = rights_of(role);
        assert_eq!(row[1], rights.fs, "filesystem cell for {role}");
        assert_eq!(row[2], rights.workspace, "workspace cell for {role}");
        assert_eq!(row[3], rights.network, "network cell for {role}");
    }
}

#[test]
fn leader_row_is_na_and_role_limits_refuses_leader() {
    let rows = rights_rows(&read_doc("roles.md"));
    let leader = rows
        .iter()
        .find(|r| role_key(&r[0]) == "leader")
        .expect("leader row present");
    assert!(leader[1..5].iter().all(|c| c.starts_with("n/a")));
    assert_eq!(leader[5], "none");
    assert!(
        role_limits(None, "leader", 8 << 30, 4).is_err(),
        "production limits refuse the leader (leader_identity_only)"
    );
    assert_eq!(profile("leader", "a", "b", &empty_limits()), None);
}

#[test]
fn workspace_cells_match_role_limits_work_access() {
    let rows = rights_rows(&read_doc("roles.md"));
    for row in &rows {
        let role = role_key(&row[0]);
        if role == "leader" {
            continue;
        }
        let limits = role_limits(None, role, 8 << 30, 4)
            .unwrap_or_else(|e| panic!("role_limits for {role}: {e:?}"));
        let writable = limits.work_access == WorkAccess::ReadWrite;
        assert_eq!(
            row[2] == "own writable worktree",
            writable,
            "workspace cell for {role} must agree with work_access"
        );
    }
}

#[test]
fn filesystem_masks_cover_credential_paths() {
    let home = String::from("/tmp/roles-doc-sync/home");
    let data = String::from("/tmp/roles-doc-sync/data");
    let inputs = HostMaskInputs {
        user_homes: &[home],
        data_dir: &data,
        login_dirs: &[],
        host_login_dir: None,
    };
    let masks = host_masks(&inputs).expect("host_masks builds without host I/O");
    assert!(!masks.is_empty(), "credential masks must exist");
    let targets: Vec<&str> = masks.iter().map(|m| m.target.as_str()).collect();
    for dir in [".ssh", "auth", "credentials", "logins", ".codex"] {
        assert!(
            targets.iter().any(|t| t.ends_with(dir))
                && masks
                    .iter()
                    .any(|m| m.target.ends_with(dir) && m.access == MountAccess::MaskDirectory),
            "masked directory for {dir} present"
        );
    }
    assert!(
        targets.iter().all(|t| t.starts_with("/host/")),
        "every mask sits under the read-only /host bind"
    );
}

#[test]
fn prompt_cells_match_prompt_files() {
    let rows = rights_rows(&read_doc("roles.md"));
    for row in &rows {
        let role = role_key(&row[0]);
        let limits = empty_limits();
        let expected = if role == "leader" {
            None
        } else {
            profile(role, "agent-x", "name-x", &limits)
        };
        match expected {
            None => assert_eq!(row[5], "none", "prompt cell for {role}"),
            Some(p) => {
                assert_eq!(row[5], format!("{p}.md"), "prompt cell for {role}");
                assert!(prompt(p).is_some(), "embedded prompt text exists for {p}");
            }
        }
    }
    assert_eq!(
        prompt("engineer"),
        prompt("worker"),
        "engineer resolves to the worker prompt text"
    );
    assert_eq!(
        profile("engineer", "agent-x", "name-x", &empty_limits()),
        Some("worker"),
        "engineer resolves to the worker profile"
    );
    assert_eq!(prompt("leader"), None, "no prompt text for the leader");
}

fn conversation_mismatches(rows: &[Vec<String>]) -> Vec<String> {
    let mut bad = Vec::new();
    for row in rows {
        let role = role_key(&row[0]);
        if role == "leader" {
            if !row[4].starts_with("n/a") {
                bad.push(format!("leader conversation must be n/a, got {:?}", row[4]));
            }
            continue;
        }
        let want = conversation_rule(role);
        if row[4] != want {
            bad.push(format!(
                "{role} says {:?}, production rule is {want:?}",
                row[4]
            ));
        }
    }
    bad
}

#[test]
fn conversation_cells_match_production_freshness_rule() {
    let rows = rights_rows(&read_doc("roles.md"));
    assert_eq!(rows.len(), 6, "rights table must have six role rows");
    let bad = conversation_mismatches(&rows);
    assert!(bad.is_empty(), "conversation cells drifted: {bad:?}");
}

#[test]
fn swapped_conversation_cells_fail_the_check() {
    let mut rows = rights_rows(&read_doc("roles.md"));
    assert_eq!(rows.len(), 6);
    let reviewer = rows
        .iter()
        .position(|r| role_key(&r[0]) == "reviewer")
        .expect("reviewer row present");
    let worker = rows
        .iter()
        .position(|r| role_key(&r[0]) == "worker")
        .expect("worker row present");
    assert_ne!(
        rows[reviewer][4], rows[worker][4],
        "the two meanings must differ for the swap to mean anything"
    );
    let tmp = rows[reviewer][4].clone();
    rows[reviewer][4] = rows[worker][4].clone();
    rows[worker][4] = tmp;
    assert!(
        !conversation_mismatches(&rows).is_empty(),
        "swapped conversation cells must fail"
    );
}

#[test]
fn host_line_blocks_parse_with_production_parser() {
    let blocks = code_blocks(&read_doc("roles.md"));
    assert_eq!(blocks.len(), 3, "exactly the three host-line examples");
    match dispatch_decision_of(&blocks[0]) {
        Ok(DispatchDirective::Dispatch {
            task_id,
            seat,
            tier,
            review,
            reviewer,
            skills,
            context: None,
        }) => {
            assert_eq!(task_id, "t1");
            assert_eq!(seat, "agent-2");
            assert_eq!(tier, "T2");
            assert_eq!(review, "full");
            assert_eq!(reviewer, "any");
            assert!(skills.is_empty(), "doc example names no skills");
        }
        other => panic!("DISPATCH block must parse as Dispatch, got {other:?}"),
    }
    match dispatch_decision_of(&blocks[1]) {
        Ok(DispatchDirective::Return { task_id, reasons }) => {
            assert_eq!(task_id, "t1");
            assert!(!reasons.trim().is_empty(), "RETURN needs reasons");
        }
        other => panic!("RETURN block must parse as Return, got {other:?}"),
    }
    match dispatch_decision_of(&blocks[2]) {
        Ok(DispatchDirective::SeatsNeeded {
            task_id,
            seats,
            tier,
        }) => {
            assert_eq!(task_id, "t1");
            assert_eq!(
                seats,
                vec![("worker".to_string(), 2), ("reviewer".to_string(), 1)]
            );
            assert_eq!(tier.as_deref(), Some("T2"));
        }
        other => panic!("SEATS_NEEDED block must parse as SeatsNeeded, got {other:?}"),
    }
}

fn table_header(text: &str) -> Vec<String> {
    let line = text
        .lines()
        .find(|l| l.trim_start().starts_with('|'))
        .expect("pipe table present");
    cells_of(line)
}

fn zh_cell(en: &str) -> &'static str {
    match en {
        "role" => "角色",
        "filesystem" => "檔案系統",
        "workspace" => "工作區",
        "network" => "網路",
        "conversation" => "對話",
        "prompt" => "提示詞",
        "special" => "特殊",
        "leader" => "主控",
        "worker" => "員工",
        "reviewer" => "審查員",
        "researcher" => "研究員",
        "dispatcher" => "派工員",
        "integrator" => "整合員",
        "n/a (user side)" => "不適用（使用者端）",
        "none" => "無",
        "host read-only" => "主機唯讀",
        "own dispatch pack read-only" => "僅自己的派工包（唯讀）",
        "own writable worktree" => "自己的可寫工作區",
        "one disposable copy wiped after verdict" => "裁決後即棄的一次性副本",
        "on" => "開啟",
        "off" => "關閉",
        "follows the context decision" => "依情境決定",
        "forced fresh (never resumes)" => "強制全新（不接續）",
        "worker.md" => "worker.md",
        "reviewer.md" => "reviewer.md",
        "researcher.md" => "researcher.md",
        "dispatcher.md" => "dispatcher.md",
        "integrator.md" => "integrator.md",
        "holds `agent.spawn` and `task.close`; opening seats is leader-only" => {
            "持有 `agent.spawn` 與 `task.close`；開位僅限主控"
        }
        "holds `task.report`; delivers the result once to the creator" => {
            "持有 `task.report`；結果交付建立者一次"
        }
        "holds `task.verify`; verdict PASS or FAIL per review" => {
            "持有 `task.verify`；每次審查裁決 PASS 或 FAIL"
        }
        "holds `task.report`; reply saved by the host" => "持有 `task.report`；回覆由主機儲存",
        "holds `task.assign` (no agent.spawn); assigns work and messages existing seats; never opens seats" => {
            "持有 `task.assign`（無 agent.spawn）；指派工作並傳訊既有席位；絕不開位"
        }
        "no task grant; writes only through host-validated integrate requests in its live assignment; never reviews its own resolution" => {
            "無任務授權；只能在有效指派內透過主機驗證的整合請求寫入；絕不審查自己的解決結果"
        }
        _ => panic!("no zh-TW mapping for {en:?}"),
    }
}

#[test]
fn zhtw_table_and_host_lines_parity() {
    let en_text = read_doc("roles.md");
    let zh_text = read_doc("roles.zh-TW.md");
    let en_head = table_header(&en_text);
    let zh_head = table_header(&zh_text);
    assert_eq!(en_head.len(), 7, "rights table must have seven columns");
    assert_eq!(zh_head.len(), en_head.len());
    for (en, zh) in en_head.iter().zip(zh_head.iter()) {
        assert_eq!(zh_cell(en), zh.as_str(), "heading {en:?}");
    }
    let en_rows = rights_rows(&en_text);
    let zh_rows = rights_rows(&zh_text);
    assert_eq!(en_rows.len(), 6);
    assert_eq!(
        zh_rows.len(),
        en_rows.len(),
        "zh-TW rights table must have the same number of rows"
    );
    let en_roles: Vec<&str> = en_rows.iter().map(|r| role_key(&r[0])).collect();
    let zh_roles: Vec<&str> = zh_rows.iter().map(|r| role_key(&r[0])).collect();
    assert_eq!(en_roles, zh_roles, "same roles in the same order");
    for (en, zh) in en_rows.iter().zip(zh_rows.iter()) {
        for (i, (e, z)) in en.iter().zip(zh.iter()).enumerate() {
            assert_eq!(zh_cell(e), z.as_str(), "cell {i} of {}", en[0]);
        }
    }
    let en_blocks = code_blocks(&en_text);
    let zh_blocks = code_blocks(&zh_text);
    assert_eq!(en_blocks, zh_blocks, "host-line blocks byte-equal");
}

fn ascii_words(cell: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    for (i, c) in cell.char_indices() {
        if c.is_ascii_alphanumeric() || c == '.' || c == '_' {
            if start.is_none() {
                start = Some(i);
            }
        } else if let Some(s) = start.take() {
            let token = &cell[s..i];
            if token.chars().filter(|c| c.is_ascii_alphabetic()).count() >= 3 {
                out.push(token);
            }
        }
    }
    if let Some(s) = start {
        let token = &cell[s..];
        if token.chars().filter(|c| c.is_ascii_alphabetic()).count() >= 3 {
            out.push(token);
        }
    }
    out
}

#[test]
fn zhtw_table_has_no_untranslated_descriptive_english() {
    const ALLOWED: [&str; 12] = [
        "agent.spawn",
        "task.assign",
        "task.close",
        "task.report",
        "task.verify",
        "worker.md",
        "reviewer.md",
        "researcher.md",
        "dispatcher.md",
        "integrator.md",
        "PASS",
        "FAIL",
    ];
    let text = read_doc("roles.zh-TW.md");
    let mut cells = table_header(&text);
    for row in rights_rows(&text) {
        cells.extend(row);
    }
    assert!(cells.len() > 7, "rights table must be present");
    for cell in &cells {
        for word in ascii_words(cell) {
            assert!(
                ALLOWED.contains(&word),
                "untranslated English {word:?} in zh-TW cell {cell:?}"
            );
        }
    }
}

fn section_body(text: &str, name: &str) -> String {
    let mut found = Vec::new();
    let mut heading: Option<&str> = None;
    let mut body: Vec<&str> = Vec::new();
    for line in text.lines() {
        if let Some(head) = line.strip_prefix("## ") {
            if heading.is_some_and(|h| h.contains(name)) {
                found.push(body.join("\n"));
            }
            heading = Some(head);
            body = Vec::new();
        } else if heading.is_some() {
            body.push(line);
        }
    }
    if heading.is_some_and(|h| h.contains(name)) {
        found.push(body.join("\n"));
    }
    assert_eq!(found.len(), 1, "exactly one section matching {name:?}");
    found.pop().unwrap()
}

#[test]
fn researcher_reports_section_names_host_report_path() {
    for (name, heading, saved_by_host) in [
        (
            "roles.md",
            "Researcher",
            "The host saves a researcher’s reply",
        ),
        ("roles.zh-TW.md", "研究員", "主機將研究員的回覆儲存在"),
    ] {
        let section = section_body(&read_doc(name), heading);
        for expected in [
            saved_by_host,
            "`<data-dir>/reports/<project>/`",
            "`<task>.md`",
        ] {
            assert!(section.contains(expected), "{name} omits {expected}");
        }
    }
}

fn backticks(cell: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = cell;
    while let Some(start) = rest.find('`') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('`') else {
            panic!("unclosed backtick in {cell:?}");
        };
        out.push(&after[..end]);
        rest = &after[end + 1..];
    }
    out
}

fn agent_role(role: &str) -> AgentRole {
    match role {
        "worker" => AgentRole::Worker,
        "reviewer" => AgentRole::Reviewer,
        "researcher" => AgentRole::Researcher,
        "dispatcher" => AgentRole::Dispatcher,
        "integrator" => AgentRole::Integrator,
        _ => panic!("no agent role for {role}"),
    }
}

fn grants_of(role: &str) -> Vec<String> {
    if role == "leader" {
        permissions(AgentRole::Leader)
    } else {
        permissions(agent_role(role))
    }
}

#[test]
fn special_cells_match_role_grants() {
    let rows = rights_rows(&read_doc("roles.md"));
    let cell_of = |role: &str| {
        rows.iter()
            .find(|r| role_key(&r[0]) == role)
            .unwrap_or_else(|| panic!("no row for {role}"))[6]
            .clone()
    };
    for row in &rows {
        let role = role_key(&row[0]);
        for token in backticks(&row[6]) {
            assert!(
                grants_of(role).iter().any(|g| g == token),
                "special cell names {token:?} but production does not grant it to {role}"
            );
        }
    }
    let leader_cell = cell_of("leader");
    let leader_tokens = backticks(&leader_cell);
    assert!(!leader_tokens.is_empty(), "leader cell names its grants");
    for role in [
        "worker",
        "reviewer",
        "researcher",
        "dispatcher",
        "integrator",
    ] {
        for token in &leader_tokens {
            assert!(
                !grants_of(role).iter().any(|g| g == token),
                "{token} must be leader-only, but {role} holds it"
            );
        }
    }
}
