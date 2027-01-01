pub fn help_topic(argv: &[String]) -> Vec<String> {
    // Flag-first help must resolve the entire route, including notices
    // specific to a subcommand. A data directory is never a topic word.
    let mut args = argv;
    while let [first, rest @ ..] = args {
        args = match first.as_str() {
            "--data-dir" => rest.get(1..).unwrap_or_default(),
            "help" => rest,
            flag if flag.starts_with('-') => rest,
            _ => break,
        };
    }
    args.iter()
        .take_while(|s| !s.starts_with('-'))
        .cloned()
        .collect()
}

fn topic_notice(topic: &[String]) -> &'static str {
    if topic.len() >= 2 && topic[0] == "browser" && topic[1] == "open" {
        "\nWith network policy none, only pages inside the space (file://) open. / 網路政策為 none 時，只能開啟空間內的頁面（file://）。\nThe browser does not isolate web origins. Sign in only to a site you run on this machine for development, with a test account made for it. Never a real account, never on a public site. / 瀏覽器沒有隔離不同的網頁來源。只能登入自己在這台機器上執行的開發網站，並使用專為該站建立的測試帳號。絕不要使用真實帳號，也不要登入公開網站。\nIn a worker turn, use `browser open` once, sign in with `act`, then use `snap` and `act` to follow links. A new `open` loses the session even with `--keep`. / 工作代理在同一回合只用一次 `browser open`，用 `act` 登入後，以 `snap` 取得新快照，再用 `act` 點連結。再次 `open` 即使加上 `--keep` 也會失去登入狀態。\n"
    } else if topic.len() >= 2 && topic[0] == "session" && topic[1] == "run" {
        "\nReviewer sessions launch with write access to the review workspace even without --write. / 即使沒有 --write，審查員工作階段仍以可寫入權限啟動於審查工作區。\n"
    } else if topic.first().map(String::as_str) == Some("maintenance") {
        "\nHow the CLIs stay up to date on Linux. The resident runner checks the signed list and installs eligible updates to wefton-fetched copies. User-installed CLIs are never written. Set `runtimes.auto_update` to false to disable background CLI updates for a project. Run `wefton maintenance` for a manual pass. / Linux 上的 CLI 更新方式。常駐執行器會檢查簽署清單，並更新 wefton 下載的副本。使用者自裝的 CLI 絕不寫入。將專案的 `runtimes.auto_update` 設為 false 可停用該專案的 CLI 背景更新。手動更新請執行 `wefton maintenance`。\n"
    } else if topic.first().map(String::as_str) == Some("red-list") {
        "\nPrecedence: a user-added red-list entry wins over a user exception for the same path. / 優先順序：同一路徑上，使用者新增的紅名單項目優先於使用者例外規則。\nA new entry applies to launches started after it is added. A path that does not exist yet is still accepted: launches started after the path exists will hide it, while a sandbox already running when it appears can still see it. On Windows, launches do not apply red-list entries yet. / 新項目適用於新增後啟動的沙盒。不存在的路徑仍可新增：在其出現後啟動的沙盒會將其隱藏，但在其出現時已在執行的沙盒仍可看見。在 Windows 上，啟動目前不會套用紅名單項目。\n"
    } else {
        ""
    }
}

fn runner_idle_notice(topic: &[String]) -> &'static str {
    if cfg!(target_os = "linux") && topic.first().is_some_and(|t| *t == "runner") {
        "\nCommands that queue runner work start an idle-exited runner again through the same start path as `runner start` and print one plain line to standard error that they did; when the start fails the command still succeeds in queuing and the line tells how to start the runner by hand (`wefton runner start --project <id>`). A queuing command never needs an explicit start, and standard output stays machine-readable. Pending timer alerts also keep the runner resident past the idle window: the first alert step (`runner.alert_first_minutes`, default 15) fires first. The project limit `runner.auto_start` (default true) opts out of automatic starts. The environment override `WEFTON_RUNNER_AUTO_START=0` disables automatic starts; `=1` keeps them enabled unless the project limit opts out. / 排入執行器工作的指令會以與 `runner start` 相同的啟動路徑重新啟動已閒置結束的執行器，並向標準錯誤印出一行純文字說明；若啟動失敗，指令仍會成功排入工作，該行會說明如何手動啟動（`wefton runner start --project <id>`）。排入工作的指令永遠不需要明確啟動，且標準輸出保持機器可讀。尚未觸發的計時器提醒也會讓執行器在閒置期限之後保持常駐：第一個提醒步驟（`runner.alert_first_minutes`，預設 15）會先觸發。專案限制 `runner.auto_start`（預設 true）可退出自動啟動。環境變數 `WEFTON_RUNNER_AUTO_START=0` 可停用自動啟動，`=1` 則保持啟用（專案限制退出時仍不啟動）。\n"
    } else {
        ""
    }
}

fn heading(lang: &crate::cli_output::Language) -> String {
    match lang {
        crate::cli_output::Language::En => {
            crate::cli_output::usage_heading(crate::cli_output::Language::En).to_owned()
        }
        crate::cli_output::Language::ZhTw => format!(
            "{} / {}",
            crate::cli_output::usage_heading(crate::cli_output::Language::ZhTw),
            crate::cli_output::usage_heading(crate::cli_output::Language::En)
        ),
    }
}

/// Help for a real group the registry on this platform does not carry:
/// the heading plus the group's usage, shaped like [`help_text`] for a
/// registered group. `None` when the word names no catalog group.
pub fn off_platform_group_help(
    group: &str,
    windows: bool,
    lang: crate::cli_output::Language,
) -> Option<String> {
    let usage = crate::compose::off_platform_group_usage(group, windows)?;
    if usage.is_empty() {
        return None;
    }
    let topic = vec![group.to_owned()];
    let notice = format!("{}{}", topic_notice(&topic), runner_idle_notice(&topic));
    let mut out = format!("{}\n\n{}", heading(&lang), usage.join("\n"));
    if let Some(spec) = single_route_topic(&topic) {
        out.push_str(&route_detail_text(spec));
    }
    out.push_str(&format!("\n{notice}"));
    Some(out)
}

pub fn help_text(
    registry: &dyn wefton_feature_ports::commands::CommandRegistry,
    topic: &[String],
    lang: crate::cli_output::Language,
) -> String {
    let heading = heading(&lang);
    let commands = registry.commands();
    for length in (1..=topic.len()).rev() {
        let matches: Vec<_> = commands
            .iter()
            .flat_map(|c| c.usage.iter())
            .filter(|line| {
                let mut words = line.split_whitespace();
                topic[..length].iter().all(|t| {
                    words
                        .next()
                        .is_some_and(|word| word.split('|').any(|part| part == t))
                })
            })
            .collect();
        if !matches.is_empty() {
            let notice = format!("{}{}", topic_notice(topic), runner_idle_notice(topic));
            let checks = if matches!(topic,[project,checks,..] if project=="project" && checks=="checks")
            {
                format!("{}\n\n", crate::cli_output::check_decision(lang.clone()))
            } else {
                String::new()
            };
            let mut out = format!(
                "{heading}\n\n{checks}{}",
                matches
                    .iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            );
            if let Some(spec) = single_route_topic(topic) {
                out.push_str(&route_detail_text(spec));
            }
            out.push_str(&format!("\n{notice}"));
            return out;
        }
    }
    let notice = format!("{}{}", topic_notice(topic), runner_idle_notice(topic));
    if notice.is_empty() {
        crate::cli_output::usage(registry, lang)
    } else {
        format!("{heading}\n{notice}")
    }
}

pub fn help_schema(
    registry: &dyn wefton_feature_ports::commands::CommandRegistry,
    area: &str,
    element: &str,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    registry.help_schema(area, element)
}

/// The one catalog route a topic names: an exact multi-word route, or the
/// only route of its group (so `help setup fetch` still shows setup, whose
/// detail documents fetch).
fn single_route_topic(
    topic: &[String],
) -> Option<&'static wefton_feature_ports::commands::catalog::RouteSpec> {
    use wefton_feature_ports::commands::catalog;
    for length in [3, 2, 1] {
        if topic.len() < length {
            continue;
        }
        let candidate = topic[..length].join(" ");
        if let Some(spec) = catalog::route(&candidate) {
            // A Windows-only route names no detail elsewhere: its group
            // help already hides it there.
            if spec.windows_only && !cfg!(windows) {
                continue;
            }
            if topic.len() == length {
                return Some(spec);
            }
            let group = candidate.split(' ').next().unwrap_or_default();
            if catalog::group(group).is_some_and(|spec| spec.routes.len() == 1) {
                return Some(spec);
            }
            return None;
        }
    }
    None
}

/// Purpose, options, example and next step for one route.
fn route_detail_text(spec: &wefton_feature_ports::commands::catalog::RouteSpec) -> String {
    let mut out = String::new();
    let group = spec.route.split(' ').next().unwrap_or_default();
    let purpose = spec
        .about
        .or_else(|| crate::help_detail::group_sentence(group));
    if let Some(purpose) = purpose {
        out.push_str(&format!("\nPurpose / 用途: {purpose}"));
    }
    out.push_str("\nOptions / 選項:");
    if let Some(positional) = spec.positional {
        out.push_str(&format!("\n  {positional} (positional / 位置參數)"));
    }
    for flag in spec.visible_flags(cfg!(windows)) {
        let rendered = match flag.value {
            Some(hint) => format!("--{} <{hint}>", flag.name),
            None => format!("--{}", flag.name),
        };
        let required = if flag.required {
            " (required / 必要)"
        } else {
            ""
        };
        let blurb = match (spec.route, flag.name) {
            ("task return", "to" | "base") => "pending repair only / 僅限待決修補",
            ("desktop shot", "area") => "full-screen x,y,width,height / 全圖的 x,y,寬,高",
            ("desktop shot", "out") => "picture path / 截圖路徑",
            ("project open", "name") => "project name / 專案名稱",
            ("project open", "repo") => "repository path / 倉庫路徑",
            ("leader acquire" | "leader renew", "ttl") => {
                "lease lifetime in seconds, default 900 / 租約秒數，預設 900"
            }
            ("wait", "for") => "which events to wait for / 要等待的事件",
            ("message settle", "outcome") => {
                "done for confirmed delivery, dropped to abandon / 確認已送達用 done，放棄用 dropped"
            }
            ("update", "check") => {
                "show both versions without installing / 顯示兩個版本，不執行安裝"
            }
            // On maintenance the flag destroys uncommitted work, so
            // its line says what survives and where.
            ("maintenance", "force") => {
                "remove dirty worktrees too, kept first under refs/wefton/kept/ / 有未提交變更的工作樹也移除，但先保存在 refs/wefton/kept/ 下"
            }
            _ => crate::help_detail::flag_blurb(flag.name).unwrap_or_default(),
        };
        out.push_str(&format!("\n  {rendered}{required}: {blurb}"));
    }
    if let Some(detail) = crate::help_detail::route_detail(spec.route) {
        out.push_str(&format!("\nExample / 例如:\n  {}", detail.example));
        out.push_str(&format!(
            "\nNext: {} / 下一步：{}\n  {}",
            detail.next_en, detail.next_zh, detail.next_cmd
        ));
        if let Some(extra) = detail.extra {
            out.push_str(&format!("\nMore / 更多:\n  {extra}"));
        }
    }
    out
}

#[cfg(test)]
mod windows_only_tests {
    use super::single_route_topic;

    #[test]
    fn windows_only_route_names_no_detail_elsewhere() {
        let topic: Vec<String> = ["login", "revoke", "codex"]
            .iter()
            .map(|word| (*word).to_owned())
            .collect();
        if cfg!(windows) {
            assert!(single_route_topic(&topic).is_some());
        } else {
            assert!(single_route_topic(&topic).is_none());
        }
    }
}

#[cfg(test)]
mod notice_tests {
    use super::{runner_idle_notice, topic_notice};

    fn topic(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn runner_topic_documents_the_auto_start_rule() {
        let notice = runner_idle_notice(&topic(&["runner"]));
        assert!(
            notice.contains("`runner start`"),
            "runner help names the start path it reuses"
        );
        assert!(
            notice.contains("`wefton runner start --project <id>`"),
            "runner help tells how to start the runner by hand"
        );
        assert!(
            notice.contains("`runner.auto_start`"),
            "runner help names the opt-out limit"
        );
        assert!(
            notice.contains("WEFTON_RUNNER_AUTO_START=0"),
            "runner help documents the environment override"
        );
        assert!(
            notice.contains("`runner.alert_first_minutes`"),
            "runner help notes pending timer alerts keep the runner resident"
        );
        assert!(
            !notice.contains('\\'),
            "runner help prints real line breaks"
        );
    }

    #[test]
    #[cfg(not(target_os = "linux"))]
    fn runner_topic_omits_unavailable_auto_start_rule() {
        assert_eq!(runner_idle_notice(&topic(&["runner"])), "");
    }

    #[test]
    fn other_topics_get_no_runner_notice() {
        assert_eq!(runner_idle_notice(&topic(&["agent"])), "");
        assert_eq!(runner_idle_notice(&topic(&[])), "");
    }

    #[test]
    fn maintenance_topic_names_the_runner_and_update_settings() {
        let notice = topic_notice(&topic(&["maintenance"]));
        for needle in [
            "How the CLIs stay up to date",
            "never written",
            "resident runner",
            "`runtimes.auto_update`",
            "Linux 上的 CLI 更新方式",
            "常駐執行器會檢查簽署清單",
        ] {
            assert!(notice.contains(needle), "missing {needle}");
        }
        assert_eq!(topic_notice(&topic(&["agent"])), "");
    }
}
