//! ACCEPTANCE:

use serde_json::Value;
use std::fs;
use std::path::Path;
use wefton_library::wiki::sha256_hex;

fn run_wefton(data_dir: &Path, args: &[&str]) -> (bool, Value) {
    let bin = env!("CARGO_BIN_EXE_wefton");
    let mut cmd = crate::harness::ext::wefton_command_from(bin);
    cmd.args(args)
        .arg("--data-dir")
        .arg(data_dir)
        .env_remove("META_API_KEY");
    let out = cmd.output().expect("spawn wefton");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let val: Value = serde_json::from_str(stdout.trim()).unwrap_or_else(|e| {
        panic!(
            "expected JSON stdout from {:?}, err={e}\nstdout={stdout}\nstderr={}",
            args,
            String::from_utf8_lossy(&out.stderr)
        )
    });
    (out.status.success(), val)
}

#[test]
fn sr_pf_33_on_without_a_file_states_its_spend_and_explicit_off_refuses() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    fs::create_dir_all(&data).unwrap();

    // No file to edit first: on, and the status says what it will spend
    // before it spends.
    let (ok, status) = run_wefton(&data, &["library", "wiki", "status"]);
    assert!(ok, "{status}");
    assert_eq!(status["enabled"], true);
    for key in ["spend", "spend_zh_tw"] {
        assert!(
            status[key].as_str().unwrap_or_default().contains("US$1.00"),
            "{key}: {status}"
        );
    }

    // The gate is gone: eval and lint are never refused as disabled.
    for args in [
        vec!["library", "wiki", "eval"],
        vec!["library", "wiki", "lint", "--wiki-id", "w"],
    ] {
        let (ok_cmd, out) = run_wefton(&data, &args);
        if !ok_cmd {
            assert_ne!(
                out["error"]["reason"], "wiki_experiments_disabled",
                "{args:?}: {out}"
            );
        }
    }

    // Only an explicit "enabled": false switches it off.
    fs::create_dir_all(data.join("config")).unwrap();
    fs::write(
        data.join("config").join("wiki.json"),
        serde_json::json!({"enabled": false}).to_string(),
    )
    .unwrap();
    let (ok_eval, eval_err) = run_wefton(&data, &["library", "wiki", "eval"]);
    assert!(!ok_eval);
    assert_eq!(eval_err["error"]["reason"], "wiki_experiments_disabled");
    assert!(
        eval_err["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("enabled=false"),
        "{eval_err}"
    );

    let (ok_lint, lint_err) = run_wefton(&data, &["library", "wiki", "lint", "--wiki-id", "w"]);
    assert!(!ok_lint);
    assert_eq!(lint_err["error"]["reason"], "wiki_experiments_disabled");
}

#[test]
fn sr_pf_33_all_five_wiki_experiments_through_production_cli() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let src_dir = tmp.path().join("sources");
    let wiki_dir = tmp.path().join("wiki");
    fs::create_dir_all(data.join("config")).unwrap();
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&wiki_dir).unwrap();

    fs::write(
        data.join("config").join("wiki.json"),
        serde_json::json!({
            "enabled": true,
            "max_pages_per_batch": 3,
            "max_backfill_passages": 3,
            "spend_cap_usd": 1.0
        })
        .to_string(),
    )
    .unwrap();

    let doc_a = "# Latency Spec\nWarm vector p95 target is 100ms.\nExact identifier: REF-8842.\n";
    let doc_b = "# 繁體中文安全規範\n所有外部工具必須在沙盒內執行並驗證簽章。\n";
    fs::write(src_dir.join("spec.md"), doc_a).unwrap();
    fs::write(src_dir.join("security_zh.md"), doc_b).unwrap();
    let sha_a = sha256_hex(doc_a.as_bytes());
    let sha_b = sha256_hex(doc_b.as_bytes());

    let (ok, _) = run_wefton(
        &data,
        &[
            "library",
            "add",
            "--root",
            src_dir.to_str().unwrap(),
            "--id",
            "src1",
            "--scope",
            "global",
        ],
    );
    assert!(ok);
    let (ok, _) = run_wefton(
        &data,
        &[
            "library",
            "add",
            "--root",
            wiki_dir.to_str().unwrap(),
            "--id",
            "wiki1",
            "--scope",
            "global",
        ],
    );
    assert!(ok);
    let (ok, _) = run_wefton(&data, &["library", "index", "src1", "--no-embed"]);
    assert!(ok);

    let (ok, init_res) = run_wefton(
        &data,
        &[
            "library",
            "wiki",
            "init",
            "--wiki-id",
            "wiki1",
            "--topic",
            "architecture-decisions",
        ],
    );
    assert!(ok, "{init_res}");
    assert_eq!(init_res["status"], "initialized");

    let unapproved = tmp.path().join("unapproved.json");
    fs::write(
        &unapproved,
        serde_json::json!({
            "batch_id": "b0",
            "author_model": "codex",
            "approved": false,
            "proposals": []
        })
        .to_string(),
    )
    .unwrap();
    let (ok_unapp, unapp_err) = run_wefton(
        &data,
        &[
            "library",
            "wiki",
            "apply",
            "--wiki-id",
            "wiki1",
            "--batch-file",
            unapproved.to_str().unwrap(),
        ],
    );
    assert!(!ok_unapp);
    assert_eq!(unapp_err["error"]["reason"], "wiki_review_required");

    let batch_file = tmp.path().join("batch1.json");
    fs::write(
        &batch_file,
        serde_json::json!({
            "batch_id": "b1",
            "author_model": "codex-v1",
            "approved": true,
            "proposals": [
                {
                    "page_path": "index.md",
                    "title": "Architecture Index",
                    "body_markdown": "Links to latency and security synthesis.",
                    "citations": [{"library":"src1","path":"spec.md","line_start":1,"line_end":3,"source_sha256": sha_a}],
                    "links": ["latency.md"]
                },
                {
                    "page_path": "latency.md",
                    "title": "Latency and Sandbox Synthesis",
                    "body_markdown": "Combined summary of latency p95 100ms and sandbox signing policy (沙盒驗證簽章綜整).",
                    "citations": [
                        {"library":"src1","path":"spec.md","line_start":1,"line_end":3,"source_sha256": sha_a},
                        {"library":"src1","path":"security_zh.md","line_start":1,"line_end":2,"source_sha256": sha_b}
                    ],
                    "links": ["index.md"]
                },
                {
                    "page_path": "stale_reject.md",
                    "title": "Wrong Hash Proposal",
                    "body_markdown": "Should be rejected due to hash mismatch.",
                    "citations": [{"library":"src1","path":"spec.md","line_start":1,"line_end":2,"source_sha256": "deadbeef"}],
                    "links": []
                },
                {
                    "page_path": "fourth_overflow.md",
                    "title": "Deferred Fourth Page",
                    "body_markdown": "Overflow beyond 3-page batch cap.",
                    "citations": [{"library":"src1","path":"spec.md","line_start":1,"line_end":2,"source_sha256": sha_a}],
                    "links": []
                }
            ]
        })
        .to_string(),
    )
    .unwrap();

    let (ok, apply_res) = run_wefton(
        &data,
        &[
            "library",
            "wiki",
            "apply",
            "--wiki-id",
            "wiki1",
            "--batch-file",
            batch_file.to_str().unwrap(),
        ],
    );
    assert!(ok, "{apply_res}");
    assert_eq!(apply_res["applied_pages"].as_array().unwrap().len(), 2);
    assert_eq!(apply_res["rejected_pages"].as_array().unwrap().len(), 1);
    assert_eq!(
        apply_res["rejected_pages"][0]["reason"],
        "source_version_mismatch"
    );
    assert_eq!(
        apply_res["deferred_to_next_batch"].as_array().unwrap(),
        &[serde_json::json!("fourth_overflow.md")]
    );
    assert!(!wiki_dir.join("fourth_overflow.md").exists());
    assert!(!wiki_dir.join("stale_reject.md").exists());

    let (ok, _) = run_wefton(&data, &["library", "index", "wiki1", "--no-embed"]);
    assert!(ok);

    let (ok, exact_res) = run_wefton(
        &data,
        &[
            "library",
            "wiki",
            "find",
            "--wiki-id",
            "wiki1",
            "--source-id",
            "src1",
            "--query",
            "REF-8842",
            "--intent",
            "exact_fact",
        ],
    );
    assert!(ok, "{exact_res}");
    let exact_hits = exact_res["hits"].as_array().unwrap();
    assert!(!exact_hits.is_empty());
    assert!(exact_hits.iter().all(|h| h["origin"] == "source"));

    let (ok, syn_res) = run_wefton(
        &data,
        &[
            "library",
            "wiki",
            "find",
            "--wiki-id",
            "wiki1",
            "--source-id",
            "src1",
            "--query",
            "latency sandbox synthesis",
            "--intent",
            "synthesis",
            "--byte-budget",
            "4000",
        ],
    );
    assert!(ok, "{syn_res}");
    assert!(syn_res["backfilled_passages"].as_u64().unwrap() >= 1);
    assert_eq!(syn_res["fallback_to_source"], false);
    assert!(syn_res["bytes_used"].as_u64().unwrap() <= 4000);

    let answer_file = tmp.path().join("answer.json");
    fs::write(
        &answer_file,
        serde_json::json!({
            "page_path": "decisions/latency_decision.md",
            "title": "Latency Budget Comparison",
            "question": "What is our warm vector p95 target?",
            "answer_markdown": "The target is 100ms per spec.md.",
            "date": "2026-12-19",
            "author_model": "agy-v1",
            "supersedes": "decisions/latency_v0.md",
            "citations": [{"library":"src1","path":"spec.md","line_start":1,"line_end":3,"source_sha256": sha_a}]
        })
        .to_string(),
    )
    .unwrap();
    let (ok_save_src, save_src_err) = run_wefton(
        &data,
        &[
            "library",
            "wiki",
            "save",
            "--wiki-id",
            "src1",
            "--answer-file",
            answer_file.to_str().unwrap(),
        ],
    );
    assert!(!ok_save_src);
    assert_eq!(save_src_err["error"]["reason"], "wiki_library_required");

    let (ok, save_res) = run_wefton(
        &data,
        &[
            "library",
            "wiki",
            "save",
            "--wiki-id",
            "wiki1",
            "--answer-file",
            answer_file.to_str().unwrap(),
        ],
    );
    assert!(ok, "{save_res}");
    assert_eq!(save_res["derived"], true);
    assert_eq!(save_res["auto_promoted_to_rules"], false);
    assert_eq!(save_res["experience_table_active"], false);

    fs::write(
        src_dir.join("spec.md"),
        "# Latency Spec\nWarm vector p95 target updated to 75ms.\nExact identifier: REF-8842.\n",
    )
    .unwrap();
    let (ok, _) = run_wefton(&data, &["library", "index", "src1", "--no-embed"]);
    assert!(ok);

    let (ok, lint_res) = run_wefton(&data, &["library", "wiki", "lint", "--wiki-id", "wiki1"]);
    assert!(ok, "{lint_res}");
    assert_eq!(lint_res["pages_modified"], 0);
    assert_eq!(lint_res["model_calls"], 0);
    let findings = lint_res["findings"].as_array().unwrap();
    assert!(
        findings.iter().any(|f| f["kind"] == "stale_source"),
        "{lint_res}"
    );
    assert!(
        findings.iter().any(|f| f["kind"] == "orphan_page"),
        "{lint_res}"
    );

    let (ok, fallback_res) = run_wefton(
        &data,
        &[
            "library",
            "wiki",
            "find",
            "--wiki-id",
            "wiki1",
            "--source-id",
            "src1",
            "--query",
            "75ms latency",
            "--intent",
            "synthesis",
        ],
    );
    assert!(ok, "{fallback_res}");
    assert_eq!(fallback_res["fallback_to_source"], true);
    assert!(
        fallback_res["hits"].as_array().unwrap().iter().any(
            |h| h["origin"] == "source" && h["snippet"].as_str().unwrap_or("").contains("75ms")
        ),
        "{fallback_res}"
    );

    let (ok, eval_res) = run_wefton(&data, &["library", "wiki", "eval"]);
    assert!(ok, "{eval_res}");
    assert_eq!(eval_res["source_only"]["exact_hit_at_5"], 1.0);
    assert_eq!(eval_res["two_layer"]["exact_hit_at_5"], 1.0);
    assert_eq!(eval_res["two_layer"]["post_update_catch_rate"], 1.0);
    assert_eq!(eval_res["wiki_only"]["post_update_catch_rate"], 0.0);
    assert!(eval_res["lint_stale_detected"].as_u64().unwrap() >= 1);
    assert_eq!(eval_res["decisions"].as_array().unwrap().len(), 5);
}
