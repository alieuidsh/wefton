//! Every new Git patch, projection, prompt and copy writer needs review.
//! Count matching lines per function as well, so adding a second write to
//! an already reviewed function is visible. Include metadata-only Git
//! calls and the low-level sinks, even when they do not deliver text.
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

const PATCH_OR_HANDOFF: &[&str] = &[
    ".create_file(",
    "setup_stage(",
    "publish_setup(",
    "\"diff\"",
    "\"diff-tree\"",
    "\"--remerge-diff\"",
    ".diff\"",
    "\"diffText\"",
    "filtered_diff(",
    "filtered_patch(",
    "unified_diff(",
    "write_diff(",
    "projected_instructions(",
    "copy_commit(",
    "read_brief_file(",
    "brief_files(",
    "MustRead {",
    ".create_file_from(",
    ".create_symlink(",
    "fs::copy(",
    "prompt.push_str(",
    "patch.push_str(",
    "diff.push_str(",
    "::packet(",
    "worker_repair(",
    "omit_cached_patches(",
    "project_task_view(",
    "write_task_view(",
    "review_round_preview(",
    "guarded_diff(",
    "turn_preview(",
    "\"round_diff\"",
    "\"roundDiffFile\"",
    "::copy_file(",
    "write_payloads_staged(",
    "::seal_diff(",
    "write_patch(",
    "diff_bytes",
    "patch.push(",
    "diff.extend(",
    "prompt.push(",
    "git diff ",
    "git show ",
    "git --no-pager diff ",
    "::write_diff(",
    "::write_patch(",
    "diff --git ",
    "::copy_file_to(",
    "materialize_windows_candidate(",
    "::write_file(",
    "patch.extend(",
];

const IO: &[&str] = &[
    ".write(",
    ".write_all(",
    "fs::write(",
    ".read_bounded(",
    "fs::read(",
    "fs::read_to_string(",
    "File::create(",
    ".write_file(",
    ".write_bytes(",
    ".copy_file(",
    ".copy_tree(",
    "::copy(",
    ".open_read(",
];

const CONTEXT: &[&str] = &[
    "review_copy",
    "review_assign",
    "review_record",
    "prompt",
    "brief",
    "role_pack",
    "pack_lists",
    "copy_",
    "_copy",
    "/review/packet",
    "reviewer",
    "patch.",
    "patch_",
    "_patch",
    "scratch",
    "diff",
    "destination",
    "inbox",
    "host_launch_inputs",
    "/turn_context",
    "/role/",
    "worker-review",
];

type Sites = BTreeMap<String, usize>;

fn inspect(file: &str, source: &str, sites: &mut Sites) {
    // Avoid scanning every line of an unrelated source file for every
    // operation in the inventory.
    let used = |words: &[&'static str]| {
        words
            .iter()
            .copied()
            .filter(|word| source.contains(word))
            .collect::<Vec<_>>()
    };
    let handoffs = used(PATCH_OR_HANDOFF);
    let io = used(IO);
    if handoffs.is_empty() && io.is_empty() {
        return;
    }
    let mut function = "module";
    let mut skip = None;
    let mut lines = source.lines().peekable();
    let in_context = |text: &str| CONTEXT.iter().any(|word| text.contains(word));
    let relevant = in_context(file);
    while let Some(raw) = lines.next() {
        let line = raw.trim_start();
        if let Some(indent) = skip {
            if line == "}" && raw.len() - line.len() == indent {
                skip = None;
            }
            continue;
        }
        if line.starts_with("//") {
            continue;
        }
        if line == "#[test]"
            || (line == "#[cfg(test)]"
                && lines.peek().is_some_and(|next| {
                    next.trim_start().starts_with("mod ") && next.ends_with('{')
                }))
        {
            skip = Some(raw.len() - line.len());
            continue;
        }
        if let Some((_, tail)) = line.split_once("fn ")
            && let Some(name) = tail
                .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .next()
            && !name.is_empty()
        {
            function = name;
        }
        if handoffs.iter().any(|word| line.contains(word))
            || (io.iter().any(|word| line.contains(word))
                && (relevant || in_context(function) || in_context(line)))
        {
            *sites.entry(format!("{file}:{function}")).or_default() += 1;
        }
    }
}

#[test]
fn review_handoff_detects_new_writers_and_extra_writes() {
    let mut found = Sites::new();
    inspect(
        "new/src/other.rs",
        r#"fn new_patch() {
        git(&["diff", from, to])?;
    }
    fn new_writer() {
        dest.create_file_from(path, file, mode)?;
    }
    fn stage_files() {
        setup_stage(boundary, path, bytes)?;
        publish_setup(boundary, path, bytes, dest)?;
    }
    fn render_prompt() {
        prompt.push_str(&body);
        fs::write(name, bytes)?;
    }"#,
        &mut found,
    );
    assert_eq!(found["new/src/other.rs:new_patch"], 1);
    assert_eq!(found["new/src/other.rs:new_writer"], 1);
    assert_eq!(found["new/src/other.rs:stage_files"], 2);
    assert_eq!(found["new/src/other.rs:render_prompt"], 2);
}

#[test]
fn review_handoff_sites_are_reviewed() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut dirs = vec![root.to_owned()];
    let mut count = 0;
    let mut sites = Sites::new();
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            count += 1;
            assert!(count <= 30_000, "source tree size needs review");
            let entry = entry.unwrap();
            let path = entry.path();
            let kind = entry.file_type().unwrap();
            let file = path
                .strip_prefix(root)
                .unwrap()
                .to_str()
                .unwrap()
                .replace('\\', "/");
            if kind.is_dir() {
                if dir == root || file.ends_with("/src") || file.contains("/src/") {
                    dirs.push(path);
                }
            } else if kind.is_file()
                && file.contains("/src/")
                && file.ends_with(".rs")
                && !file.contains("/tests/")
                && !file.ends_with("_tests.rs")
                && !file.ends_with("/tests.rs")
            {
                const LIMIT: u64 = 4 * 1024 * 1024;
                let mut source = String::new();
                let bytes = std::fs::File::open(&path)
                    .unwrap()
                    .take(LIMIT + 1)
                    .read_to_string(&mut source)
                    .unwrap();
                assert!(bytes as u64 <= LIMIT, "{file} exceeds source review limit");
                inspect(&file, &source, &mut sites);
            }
        }
    }
    let reviewed: Sites = REVIEWED
        .iter()
        .map(|(path, count)| (path.to_string(), *count))
        .collect();
    let changed = |found: &Sites, expected: &Sites| {
        found
            .iter()
            .filter(|(name, count)| expected.get(*name) != Some(*count))
            .map(|(name, count)| (name.clone(), *count))
            .collect::<Sites>()
    };
    assert_eq!(
        changed(&sites, &reviewed),
        Sites::new(),
        "unreviewed projection sites or counts. Check current policy before adding them"
    );
    assert_eq!(
        changed(&reviewed, &sites),
        Sites::new(),
        "stale handoff entries"
    );
}

const REVIEWED: &[(&str, usize)] = &[
    // Names of changed files only, kept on the host: the answer is yes or no.
    ("maintenance/src/ops_copy_keep.rs:index_only_work", 1),
    // The diff becomes a hash on the host. No content leaves the function.
    ("wefton/src/project_main.rs:request_folder_mark", 1),
    // Acceptance runs on check_snapshot, which excludes protected names before reading blobs.
    ("review/src/verify_checks/acceptance.rs:run_one", 1),
    ("agents/src/agent_lock.rs:acquire_agent_lock", 1),
    ("artifacts/src/http_transfer/transfer_io.rs:copy_stream", 1),
    (
        "artifacts/src/native_release/install.rs:move_verified_candidate",
        1,
    ),
    // Dispatch writes catalog help, including usage for off-platform groups.
    ("cli/src/cli_dispatch.rs:dispatch", 3),
    // Local guide hint state contains no review packet.
    ("wefton/src/guide_hint.rs:record", 1),
    // Git supplies changed names for comparison on the host.
    ("wefton/src/project_main.rs:matching_changes", 1),
    ("code-index/src/git_objects.rs:diff_commits_with_timeout", 1),
    ("code-index/src/git_objects.rs:parse_diff_name_status_z", 7),
    ("contracts/src/guarded_cases.rs:git", 1),
    ("execution-ports/src/join_scope.rs:derive_join", 2),
    ("execution-ports/src/join_scope.rs:derive_join_with", 2),
    (
        "host-state/src/fs_boundary/authorized.rs:create_file_from",
        1,
    ),
    ("host-state/src/fs_boundary_copy.rs:copy_dir", 1),
    (
        "host-state/src/l1_instruction_dir.rs:ensure_project_marker_in_boundary",
        1,
    ),
    (
        "host-state/src/l1_instruction_file.rs:write_atomic_in_prepared",
        1,
    ),
    ("host-state/src/l1_recovery.rs:open", 1),
    ("host-state/src/l1_recovery.rs:write_record", 1),
    ("host-state/src/scratch.rs:mounted_in", 1),
    ("host-state/src/scratch.rs:note_left", 1),
    ("isolation-backends/src/home_view.rs:build_row_copy", 1),
    ("isolation-backends/src/home_view.rs:copy_bytes", 3),
    ("isolation-backends/src/home_view.rs:newest_copy_bytes", 1),
    ("isolation-backends/src/home_view.rs:read_copy_record", 1),
    ("isolation-backends/src/home_view.rs:remove_old_copy", 1),
    // An unaccepted renewal is streamed to a bounded
    // `.wefton-kept-*` file beside the holder (0600, 1 MiB cap, pruned to 2),
    // never back into the holder; the join only records the site.
    (
        "isolation-backends/src/login_holder.rs:stream_copy_kept_beside",
        2,
    ),
    ("isolation-backends/src/runtime_prepared.rs:copy_dir", 1),
    ("isolation-backends/src/runtime_prepared.rs:copy_mtime", 1),
    // `sign_in_copy.rs` (read_record, seed_file, write_person_file)
    // is deleted by the per-seat design; `login_holder.rs` replaces it and
    // introduces no new handoff site (verified: no unreviewed-site diff).
    (
        "isolation-backends/src/test_scratch.rs:release_own_slice",
        1,
    ),
    ("isolation-backends/src/win_image_cache.rs:stage_copy", 2),
    (
        "isolation-backends/src/win_mxc_plan_space.rs:image_digest",
        1,
    ),
    (
        "isolation-backends/src/win_rt_acl_ops/install_setup.rs:ensure_leader_key",
        1,
    ),
    ("isolation/src/launch.rs:start_host_lease", 1),
    ("library/src/parts/mod.rs:set_meaning_portable_with_hook", 1),
    ("messages/src/msg_failures.rs:write_record", 1),
    ("messages/src/reply_evidence.rs:publish_reply", 1),
    (
        "messages/src/task_lifecycle/brief_scope.rs:full_changed_names",
        1,
    ),
    (
        "messages/src/task_lifecycle/brief_scope.rs:full_list_command",
        1,
    ),
    (
        "messages/src/task_lifecycle/dead_ends_forget.rs:forget_dead_end",
        1,
    ),
    ("messages/src/task_lifecycle/dispatch.rs:finish", 1),
    ("messages/src/task_lifecycle/dispatch.rs:finish_move", 1),
    (
        "messages/src/task_lifecycle/dispatch.rs:leader_return_task",
        1,
    ),
    ("messages/src/task_lifecycle/flow.rs:handover_task", 1),
    ("messages/src/task_lifecycle/flow.rs:set_task_blocked", 1),
    (
        "messages/src/task_lifecycle/flow/report.rs:report_attempt",
        1,
    ),
    ("messages/src/task_lifecycle/leader_plan.rs:plan", 1),
    (
        "messages/src/task_lifecycle/report_guard/hidden.rs:refused",
        1,
    ),
    (
        "messages/src/task_lifecycle/restack.rs:build_linear_scope",
        1,
    ),
    (
        "messages/src/task_lifecycle/restack.rs:request_restack_inner",
        1,
    ),
    ("models/src/models_catalog.rs:write_state_file", 1),
    ("plugins/src/n01_registry_file.rs:save", 1),
    ("plugins/src/n01_runtime_list_store.rs:write", 1),
    ("plugins/src/n01_runtime_list_store.rs:write_at", 1),
    // Git subcommand and driver names used for refusal before launch.
    // None of these sites projects a review copy into a handoff.
    ("execution-ports/src/process.rs:direct_git_diff_family", 1),
    ("process/src/git_drivers.rs:match_allowed_command", 2),
    ("process/src/git_drivers.rs:build_neutralization", 3),
    ("process/src/host_git/workspace.rs:confine", 2),
    ("process/src/worktree_git.rs:changed_files_inner", 1),
    ("projects/src/worker_git_copy.rs:checkout", 1),
    ("projects/src/worker_git_copy.rs:copy_objects", 1),
    ("projects/src/worker_git_copy.rs:read", 1),
    ("projects/src/worktree_alloc/linux_copy_journal.rs:begin", 2),
    (
        "projects/src/worktree_alloc/linux_copy_journal.rs:clear_interrupted",
        1,
    ),
    (
        "projects/src/worktree_alloc/linux_copy_journal.rs:publish",
        1,
    ),
    ("projects/src/worktree_alloc/win_allocate.rs:initialize", 1),
    ("review-rules/src/converge.rs:from_diff", 1),
    ("review/src/review/packet.rs:packet_payload_files", 1),
    ("review/src/review/packet.rs:publish_staged", 1),
    ("review/src/review/packet.rs:seal_diff", 7),
    ("review/src/review/packet.rs:write_payloads_staged", 2),
    ("review/src/review/packet_retention.rs:module", 1),
    ("review/src/review_assign.rs:read_focus_file", 1),
    ("review/src/review_assign.rs:returned_patch", 2),
    (
        "review/src/review_assign/assign_partition.rs:partition_scope",
        1,
    ),
    ("review/src/review_assign/assign_request.rs:assign_inner", 2),
    (
        "review/src/review_assign/assign_request.rs:assigned_view",
        2,
    ),
    (
        "review/src/review_assign/changed_files.rs:all_changed_files",
        1,
    ),
    (
        "review/src/review_assign/changed_files.rs:committed_diff_text",
        2,
    ),
    ("review/src/review_assign/changed_files.rs:filtered_diff", 3),
    (
        "review/src/review_assign/changed_files.rs:filtered_patch",
        2,
    ),
    ("review/src/review_assign/changed_files.rs:merge_patches", 2),
    (
        "review/src/review_assign/changed_files.rs:prepare_for_assignment",
        1,
    ),
    (
        "review/src/review_assign/changed_files.rs:review_diff_text",
        2,
    ),
    ("review/src/review_assign/changed_files.rs:update_task", 2),
    ("review/src/review_assign/converge.rs:git_diff", 1),
    ("review/src/review_assign/converge.rs:guarded_diff", 2),
    ("review/src/review_assign/converge.rs:request_part", 3),
    ("review/src/review_assign/converge.rs:turn_preview", 2),
    ("review/src/review_assign/instruction_files.rs:diff_head", 1),
    ("review/src/review_assign/instruction_files.rs:pinned", 2),
    ("review/src/review_assign/lifecycle.rs:wire", 1),
    ("review/src/review_assign/repair_apply.rs:commit_repair", 2),
    ("review/src/review_copy.rs:omit_cached_patches", 3),
    ("review/src/review_copy.rs:omit_parts", 1),
    ("review/src/review_copy.rs:validate_descriptor_file", 1),
    ("review/src/review_copy/archive_copy.rs:check_snapshot", 1),
    ("review/src/review_copy/archive_copy.rs:create_copy", 3),
    ("review/src/review_copy/archive_copy.rs:export_head", 1),
    ("review/src/review_copy/archive_tree.rs:materialize", 1),
    (
        "review/src/review_copy/archive_tree.rs:materialize_windows_candidate",
        2,
    ),
    (
        "review/src/review_copy/base_manifest.rs:read_base_manifest",
        1,
    ),
    ("review/src/review_copy/base_manifest.rs:read_copied", 1),
    (
        "review/src/review_copy/base_manifest.rs:write_base_manifest",
        1,
    ),
    ("review/src/review_copy/binding.rs:projection_current", 1),
    ("review/src/review_copy/binding.rs:verify_copy_binding", 1),
    // Check copies stand a worker-hidden file by name with a read-only
    // empty file; the extra create_file writes no hidden bytes.
    ("review/src/review_copy/from_git.rs:copy_commit", 2),
    ("review/src/review_copy/from_git.rs:make_links", 1),
    ("review/src/review_copy/from_git.rs:write_item", 1),
    ("review/src/review_copy/instructions.rs:bounded_output", 2),
    ("review/src/review_copy/instructions.rs:changes", 1),
    ("review/src/review_copy/instructions.rs:diff_args", 1),
    ("review/src/review_copy/instructions.rs:files", 1),
    ("review/src/review_copy/instructions.rs:held_diff_extra", 1),
    ("review/src/review_copy/instructions.rs:install", 1),
    ("review/src/review_copy/instructions.rs:packet_args", 1),
    (
        "review/src/review_copy/instructions.rs:projected_instructions",
        1,
    ),
    // The empty attribute tree form of Git diff uses the same bounded capture.
    ("review/src/review_copy/instructions.rs:run", 4),
    ("review/src/review_copy/instructions.rs:write_diff", 5),
    ("review/src/review_copy/restart.rs:apply", 3),
    ("review/src/review_copy/restart.rs:capture", 2),
    ("review/src/review_copy/restart.rs:project_task_view", 4),
    ("review/src/review_copy/restart.rs:review_round_preview", 2),
    ("review/src/review_copy/scratch.rs:reset", 1),
    ("review/src/review_copy/windows_candidate.rs:run_git", 1),
    ("review/src/review_copy_sweep.rs:measure_retained_tree", 1),
    ("review/src/review_copy_sweep.rs:sweep_envelope", 1),
    ("review/src/review_history.rs:reconstruct", 3),
    (
        "review/src/review_history/fingerprint.rs:artifact_fingerprint",
        2,
    ),
    ("review/src/review_record.rs:route_fail", 1),
    ("review/src/review_record.rs:worker_repair", 2),
    ("review/src/review_record/line_diff.rs:unified_diff", 1),
    ("review/src/review_record/record_impl.rs:record_checked", 3),
    ("review/src/review_record/repair.rs:base", 1),
    ("review/src/review_record/repair.rs:descriptor_commits", 1),
    ("review/src/review_record/repair.rs:diff_changed", 2),
    ("review/src/review_record/repair.rs:diff_files", 2),
    ("review/src/review_record/repair.rs:note_changed", 1),
    ("review/src/review_record/repair.rs:read_base", 1),
    ("review/src/review_record/repair.rs:repair_json", 1),
    ("review/src/review_record/repair.rs:stored_patch", 2),
    ("review/src/review_record/repair.rs:verify_base_file", 1),
    ("review/src/review_record/repair/parts.rs:aggregate", 3),
    (
        "review/src/review_record/settle.rs:record_under_review_lock",
        1,
    ),
    ("review/src/review_record/settle.rs:retry_part_export", 1),
    ("review/src/review_repo.rs:changed", 1),
    ("review/src/review_repo.rs:drop", 1),
    ("review/src/review_repo.rs:fill", 3),
    ("review/src/verify_exec.rs:commit_artifact", 1),
    ("service/src/call_policy.rs:write_call_policy_record", 1),
    ("session-rules/src/role_context.rs:as_str", 2),
    ("sessions/src/retained_plan.rs:review_round_preview", 1),
    ("sessions/src/retained_plan.rs:worker_repair", 1),
    ("sessions/src/session_command/host_admission.rs:admit", 1),
    (
        "sessions/src/session_command/host_launch_inputs.rs:write_dispatch_turn",
        2,
    ),
    ("sessions/src/session_command/host_turn.rs:run", 2),
    ("sessions/src/session_command/pack_lists.rs:brief_files", 1),
    (
        "sessions/src/session_command/pack_lists.rs:read_brief_file",
        2,
    ),
    ("sessions/src/session_command/prompt_file.rs:fit_turn", 4),
    ("sessions/src/session_command/prompt_file.rs:folder", 2),
    // Rotation reads the owned file only to verify its hash before removal.
    ("sessions/src/session_command/prompt_file.rs:remove", 1),
    ("sessions/src/session_command/prompt_file.rs:store_file", 2),
    ("sessions/src/session_command/prompt_file.rs:write", 1),
    (
        "sessions/src/session_command/research_report.rs:save_report_file",
        1,
    ),
    (
        "sessions/src/session_command/research_report/continuation.rs:worktree",
        1,
    ),
    (
        "sessions/src/session_command/research_report/intent.rs:write_file",
        1,
    ),
    ("sessions/src/session_command/role_pack.rs:build", 14),
    (
        "sessions/src/session_command/role_pack.rs:recent_work_folders",
        1,
    ),
    ("sessions/src/session_command/role_pack.rs:tier_files", 5),
    (
        "sessions/src/session_command/terminal_notice.rs:collect_worktree_evidence",
        1,
    ),
    ("setup/src/install.rs:create_file", 1),
    ("setup/src/install.rs:put", 1),
    ("setup/src/install/install_stage.rs:apply_payload", 1),
    ("setup/src/install/install_stage.rs:file", 1),
    ("setup/src/install/todo_setup_failure.rs:persist", 1),
    ("setup/src/n01_front.rs:commit_inner", 1),
    ("setup/src/setup_skills/copy.rs:publish_file", 1),
    ("setup/src/setup_skills/embedded.rs:materialize_bundle", 1),
    ("setup/src/setup_skills/embedded.rs:publish", 1),
    ("sign-in/src/signin_record.rs:record_signin_text", 1),
    ("state-ports/src/filesystem.rs:create_file_from", 1),
    ("state-ports/src/filesystem.rs:publish_setup", 2),
    ("state-ports/src/filesystem.rs:setup_stage", 2),
    (
        "storage/src/st_backup.rs:restore_backup_with_space_check",
        4,
    ),
    ("storage/src/st_backup/publish.rs:copy_verified", 2),
    ("storage/src/st_backup/publish.rs:publish_streaming_with", 2),
    ("testkit/src/exec_fixture.rs:copy_executable", 1),
    ("testkit/src/preload.rs:stage_preload_library", 1),
    ("usage/src/resources.rs:write_marker", 1),
    ("wefton/src/app_entry/n01_check_image.rs:create", 1),
    ("wefton/src/app_entry/n01_checks.rs:run_check", 1),
    ("wefton/src/app_entry/n01_project.rs:edit_approved_roots", 1),
    (
        "wefton/src/app_entry/retained_plan.rs:review_round_preview",
        2,
    ),
    ("wefton/src/app_entry/retained_plan.rs:worker_repair", 2),
    ("wefton/src/app_entry/runtime_snapshot.rs:write_copy", 3),
    // A failed replay returns only unmerged names to the writer, screened
    // as outside text and limited to 2048 characters by hand_back.
    ("wefton/src/app_entry/seat_refresh.rs:stand_inner", 1),
    ("wefton/src/app_entry/seat_refresh.rs:unlanded", 2),
    ("wefton/src/app_entry/setup_sandbox_init.rs:write", 1),
    (
        "wefton/src/app_entry/setup_sandbox_init.rs:write_evidence",
        2,
    ),
    (
        "wefton/src/app_entry/win_candidate/admin.rs:prepare_candidate_admin",
        4,
    ),
    (
        "wefton/src/app_entry/win_candidate/admin.rs:transfer_objects",
        1,
    ),
    ("wefton/src/app_entry/win_candidate/quarantine.rs:stage", 1),
    ("wefton/src/bin/wefton_fake_acp.rs:answer_prompt", 1),
    // The test runtime checks only the staged README status on retry.
    ("wefton/src/bin/wefton_fake_acp.rs:commit_word", 3),
    // Assemble only the incoming ACP text blocks for the fake worker.
    ("wefton/src/bin/wefton_fake_acp.rs:work_text", 2),
    ("wefton/src/browser_bin.rs:copy_tree", 1),
    ("wefton/src/dispatch_command/journal.rs:append_to", 1),
    ("wefton/src/dispatch_command/journal.rs:read", 1),
    ("wefton/src/dispatch_command/retention.rs:load", 1),
    ("wefton/src/dispatch_command/telemetry.rs:observe", 2),
    ("wefton/src/n01_integrate_plan.rs:measure_range", 1),
    ("wefton/src/n01_integrate_selection.rs:op_plan", 1),
    ("wefton/src/n01_integrate_stack.rs:merged_by_git", 1),
    ("wefton/src/n01_integrate_stack.rs:verify_tree", 1),
    ("wefton/src/n01_integrate_unchecked.rs:same_files", 1),
    ("wefton/src/n01_review_checkout.rs:changed_paths", 1),
    // Snapshot names only between two commits, without rename detection.
    (
        "wefton/src/n01_review_checkout.rs:snapshot_changed_paths",
        1,
    ),
    ("wefton/src/n01_review_checkout.rs:tree_matches", 2),
    // Quiet index and worktree comparisons after a person-approved merge.
    (
        "wefton/src/n01_review_checkout.rs:tree_matches_after_person_merge",
        2,
    ),
    ("wefton/src/n01_review_import.rs:deliver_target", 2),
    ("wefton/src/runtime_community_login.rs:sign_in", 1),
    ("wefton/src/task_close.rs:dispatch_inner", 3),
    ("wefton/src/task_handover_carry.rs:read_state_note", 1),
    ("wefton/src/task_settlement.rs:write_task", 2),
    ("wefton/src/task_settlement.rs:write_task_view", 1),
    ("wefton/src/test_seams.rs:pause_after_dispatch_stage", 1),
    ("wefton/src/windows_candidate_repo.rs:capture", 1),
    ("wefton/src/windows_candidate_repo.rs:diff_exact", 1),
    ("wefton/src/windows_candidate_repo.rs:instruction_git", 4),
    ("wefton/src/windows_report_git.rs:collect", 2),
    ("wefton/src/worker_host.rs:dispatch_host", 1),
];
