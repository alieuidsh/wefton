use super::{
    ACCEPTED_UNVERIFIED_UPDATE, BINARY_CHANGED, BINARY_NOT_SUPPLIED, BINARY_SYMLINK,
    BINARY_UNREADABLE, BINARY_WINDOWS, CANDIDATE_ARGUMENT_INVALID, CANDIDATE_PROBE_FAILED,
    CANDIDATE_VERDICT_INVALID, CLEANUP_UNCONFIRMED, COMPAT_PROBE_UNAVAILABLE,
    CONFIRMATION_REQUIRED, HELPER_UNVERIFIED, LAUNCH_UNVERIFIED, LIST_BELOW_FLOOR,
    LIST_FILE_REQUIRED, LIST_OFFLINE, LIST_REJECTED, LOCAL_VERIFIED, MANIFEST_MISSING, NOT_OFFERED,
    PIN_UNKNOWN_RUNTIME, PIN_UNSUPPORTED, PLATFORM_UNREVIEWED, POLICY_PLATFORM_MISSING,
    PROBE_SEAL_FAILED, RELEASE_EVIDENCE_PENDING, SCHEMA_UNREVIEWED, SIGNED_ENTRY_MISSING,
    USER_CONFIRMED, VENDOR_ARCHIVE_UNBOUNDED, VENDOR_EVIDENCE_FAILED, VENDOR_EVIDENCE_UNREACHABLE,
    VERSION_DOWNGRADE, VERSION_FILE_UNREADABLE, VERSION_LINE_UNMATCHED, VERSION_REVOKED,
    VERSION_TIMEOUT, VERSION_UNREADABLE,
};

pub const REASONS: [&str; 39] = [
    LAUNCH_UNVERIFIED,
    PLATFORM_UNREVIEWED,
    SIGNED_ENTRY_MISSING,
    BINARY_CHANGED,
    BINARY_SYMLINK,
    SCHEMA_UNREVIEWED,
    CONFIRMATION_REQUIRED,
    USER_CONFIRMED,
    LOCAL_VERIFIED,
    BINARY_NOT_SUPPLIED,
    VERSION_DOWNGRADE,
    VERSION_REVOKED,
    VERSION_UNREADABLE,
    VERSION_LINE_UNMATCHED,
    VERSION_TIMEOUT,
    COMPAT_PROBE_UNAVAILABLE,
    HELPER_UNVERIFIED,
    LIST_OFFLINE,
    LIST_REJECTED,
    VENDOR_EVIDENCE_FAILED,
    NOT_OFFERED,
    BINARY_UNREADABLE,
    BINARY_WINDOWS,
    PIN_UNSUPPORTED,
    CLEANUP_UNCONFIRMED,
    CANDIDATE_ARGUMENT_INVALID,
    CANDIDATE_PROBE_FAILED,
    LIST_FILE_REQUIRED,
    PIN_UNKNOWN_RUNTIME,
    CANDIDATE_VERDICT_INVALID,
    MANIFEST_MISSING,
    RELEASE_EVIDENCE_PENDING,
    VENDOR_EVIDENCE_UNREACHABLE,
    POLICY_PLATFORM_MISSING,
    ACCEPTED_UNVERIFIED_UPDATE,
    VERSION_FILE_UNREADABLE,
    VENDOR_ARCHIVE_UNBOUNDED,
    LIST_BELOW_FLOOR,
    PROBE_SEAL_FAILED,
];

#[derive(Debug, Clone, Copy, Default)]
pub struct TextArgs<'a> {
    pub runtime_id: &'a str,
    pub version: &'a str,
    pub sha256: &'a str,
    pub min_version: &'a str,
    pub helper: &'a str,
    pub flag: &'a str,
    pub contract_digest: &'a str,
    pub detail: &'a str,
    /// The platform under admission (`linux`, `windows`): what the runtime
    /// will be able to read differs by platform sandbox.
    pub os: &'a str,
}

/// What an unverified (community) runtime will be able to read and where it
/// wants to send data, in English then Traditional Chinese. Only states facts
/// the code knows: on Linux the sandbox shows the runtime its workspace
/// files and the login store; on Windows the runtime sees everything the
/// Users group can read. Admission is machine-wide and has no current
/// project, so the network half names the destinations the runtime declares
/// and then says reachability is decided per project. It does not enumerate
/// projects and does not pick one.
pub fn community_scope(os: &str) -> (String, String) {
    let (reads_en, reads_zh) = if os == "windows" {
        (
            "It will be able to read everything the Users group can read.",
            "它將可讀取 Users 群組可讀取的所有內容。",
        )
    } else {
        (
            "It will be able to read its workspace files and the login store.",
            "它將可讀取其工作區檔案和登入存放區。",
        )
    };
    let sends_en = "It declares it can send data anywhere on the network. Whether it can reach them is decided by each project's network setting (full or none); a project set to none blocks them.";
    let sends_zh = "它宣告可向網路上的任何地方傳送資料。是否可到達由各專案的網路設定（完整或無）決定；設為無的專案會阻擋它們。";
    (
        format!("{reads_en} {sends_en}"),
        format!("{reads_zh} {sends_zh}"),
    )
}

fn or<'a>(value: &'a str, fallback: &'a str) -> &'a str {
    if value.is_empty() { fallback } else { value }
}

pub fn reason_text(reason: &str, args: &TextArgs<'_>) -> Option<(String, String)> {
    let runtime = or(args.runtime_id, "unknown");
    let version = or(args.version, "unknown");
    let zh_runtime = or(args.runtime_id, "未知");
    let zh_version = or(args.version, "未知");
    let sha = or(args.sha256, "unknown");
    let min = or(args.min_version, "unknown");
    let helper = or(args.helper, "unknown");
    let flag = or(args.flag, "unknown");
    let digest = or(args.contract_digest, "unknown");
    let detail = or(args.detail, "unknown");
    let zh_detail = or(args.detail, "未知");
    Some(match reason {
        LAUNCH_UNVERIFIED => {
            let setup = wefton_foundation::next_command::PrintedCommand::wefton(&["setup"])
                .flag("runtime", runtime);
            let setup_zh = wefton_foundation::next_command::PrintedCommand::wefton(&["setup"])
                .flag("runtime", zh_runtime);
            if !args.version.is_empty()
                && args
                    .detail
                    .split(',')
                    .any(|item| item.trim() == args.version)
            {
                (
                    format!(
                        "{runtime} {version} is a checked version, but this executable could not be verified. Run `{setup}` to fetch a checked copy. Your installed program is not touched."
                    ),
                    format!(
                        "{zh_runtime} {zh_version} 是已檢查版本，但無法驗證此執行檔。請執行 `{setup_zh}` 下載已檢查的副本。您安裝的程式不會被更動。"
                    ),
                )
            } else if !args.detail.is_empty() {
                (
                    format!(
                        "{runtime} {version} is not checked yet (checked versions: {detail}). wefton can use its own checked copy instead — fetch it with `{setup}`; your installed program is not touched. Or install a checked version ({detail})."
                    ),
                    format!(
                        "{zh_runtime} {zh_version} 尚未檢查（已檢查版本：{zh_detail}）。wefton 可改用自己的已檢查副本——請執行 `{setup_zh}` 下載；您安裝的程式不會被更動。或安裝已檢查版本（{zh_detail}）。"
                    ),
                )
            } else {
                (
                    format!(
                        "{runtime} {version}: the executable is not checked yet. wefton can use its own checked copy instead — fetch it with `{setup}`; your installed program is not touched."
                    ),
                    format!(
                        "{zh_runtime} {zh_version}：此執行檔尚未檢查。wefton 可改用自己的已檢查副本——請執行 `{setup_zh}` 下載；您安裝的程式不會被更動。"
                    ),
                )
            }
        }
        PLATFORM_UNREVIEWED => (
            format!("{runtime} {version} has no reviewed executable for this platform."),
            format!("{zh_runtime} {zh_version} 在此平台沒有已審核的執行檔。"),
        ),
        SIGNED_ENTRY_MISSING => (
            format!(
                "{runtime} {version}: the executable matches the reviewed table, but the signed \
                 runtime list has no entry for {runtime}, so it cannot be admitted yet. Update to \
                 a release whose signed runtime list includes it."
            ),
            format!(
                "{zh_runtime} {zh_version}：執行檔與已審核表相符，但已簽署的執行階段清單沒有 \
                 {zh_runtime} 的項目，因此還不能核准。請更新到簽署清單包含它的版本。"
            ),
        ),
        BINARY_CHANGED => (
            format!("{runtime}: the executable changed while it was being checked."),
            format!("{zh_runtime}：檢查期間執行檔已被變更。"),
        ),
        BINARY_SYMLINK => (
            format!(
                "{runtime}: the executable path is a symlink. Pass the resolved path {detail} instead."
            ),
            format!("{zh_runtime}：執行檔路徑是符號連結。請改用解析後的路徑 {detail}。"),
        ),
        SCHEMA_UNREVIEWED => (
            format!(
                "{runtime} {version} protocol does not match a reviewed schema. wefton will not run it."
            ),
            format!(
                "{zh_runtime} {zh_version} 的通訊協定不符合已審核的結構描述，wefton 不會執行它。"
            ),
        ),
        CONFIRMATION_REQUIRED => {
            let (scope_en, scope_zh) = community_scope(args.os);
            (
                format!(
                    "{runtime} {version} has no vendor checksum or signature. Pass --confirm-unsigned-runtime to admit this file only ({sha}) on this data dir. By default each new version asks again; after a first confirmation, --unverified-updates auto accepts later versions without asking, still labelled unverified. {scope_en}"
                ),
                format!(
                    "{zh_runtime} {zh_version} 沒有供應商的校驗碼或簽章。請加上 --confirm-unsigned-runtime，僅在此資料目錄核准這個檔案（{sha}）。預設每個新版本都會再次詢問；首次確認後，可用 --unverified-updates auto 自動接受之後的版本，但仍標示為未驗證。{scope_zh}"
                ),
            )
        }
        USER_CONFIRMED => {
            let (scope_en, scope_zh) = community_scope(args.os);
            (
                format!(
                    "Warning: {runtime} {version} is unverified: it is not on the signed list and its vendor publishes nothing wefton can verify. Admitted on this data dir only and shown as unverified. The protocol matches a reviewed schema; the sandbox still applies, with the project's network policy. {scope_en}"
                ),
                format!(
                    "警告：{zh_runtime} {zh_version} 未經驗證：不在已簽署清單上，且供應商未發布 wefton 可驗證的任何資料。僅在此資料目錄核准，並標示為未驗證。通訊協定符合已審核的結構描述；沙箱仍然適用，網路依專案的網路原則。{scope_zh}"
                ),
            )
        }
        LOCAL_VERIFIED => (
            format!(
                "{runtime} {version} is not on the signed list. The vendor's signature verified and the protocol matches {digest}. Admitted on this data dir on the vendor's signature."
            ),
            format!(
                "{zh_runtime} {zh_version} 不在已簽署清單上。供應商簽章已驗證，通訊協定符合 {digest}。已在此資料目錄依供應商簽章核准。"
            ),
        ),
        VERSION_DOWNGRADE => (
            format!("{runtime} {version} is below the reviewed minimum {min}."),
            format!("{zh_runtime} {zh_version} 低於已審核的最低版本 {min}。"),
        ),
        VERSION_REVOKED => (
            format!("{runtime} {version} has been revoked by the signed list."),
            format!("{zh_runtime} {zh_version} 已由簽署清單撤銷。"),
        ),
        HELPER_UNVERIFIED => (
            format!(
                "Helper {helper} for {runtime} {version} does not match the reviewed manifest."
            ),
            format!("{zh_runtime} {zh_version} 的輔助程式 {helper} 與已審核清單不符。"),
        ),
        LIST_OFFLINE => (
            format!(
                "Using the reviewed list shipped with this wefton. No newer signed list was loaded ({detail})."
            ),
            format!("使用此版 wefton 內建的已審核清單，未載入較新的已簽署清單（{zh_detail}）。"),
        ),
        LIST_REJECTED => (
            format!(
                "The downloaded reviewed list was refused and the previous list stays in use ({detail})."
            ),
            format!("下載的已審核清單遭拒絕，繼續使用先前的清單（{zh_detail}）。"),
        ),
        VENDOR_EVIDENCE_FAILED => (
            format!("{runtime} {version} failed the vendor checksum or signature check."),
            format!("{zh_runtime} {zh_version} 未通過供應商校驗碼或簽章檢查。"),
        ),
        VERSION_UNREADABLE => (
            format!("{runtime}: the version check ran but no readable version came back."),
            format!("{zh_runtime}：已執行版本檢查，但未取得可讀的版本。"),
        ),
        VERSION_LINE_UNMATCHED => (
            format!("{runtime}: the first version line did not match this runtime ({detail})."),
            format!("{zh_runtime}：版本的第一行與此執行階段不符（{zh_detail}）。"),
        ),
        VERSION_TIMEOUT => (
            format!("{runtime}: the version check timed out."),
            format!("{zh_runtime}：版本檢查逾時。"),
        ),
        PROBE_SEAL_FAILED => (
            format!("{runtime}: the sandbox could not be limited, so nothing was probed."),
            format!("{zh_runtime}：無法限制沙盒，因此沒有探測。"),
        ),
        COMPAT_PROBE_UNAVAILABLE if args.flag.is_empty() => (
            format!("{runtime} {version}: could not verify the protocol from the help output."),
            format!("{zh_runtime} {zh_version}：無法從說明輸出驗證通訊協定。"),
        ),
        COMPAT_PROBE_UNAVAILABLE => (
            format!(
                "{runtime} {version}: the help surface is missing required flag {flag}, so the protocol cannot be verified."
            ),
            format!("{zh_runtime} {zh_version} 的說明缺少必要旗標 {flag}，無法驗證通訊協定。"),
        ),
        BINARY_NOT_SUPPLIED => (
            format!("{runtime} {version}: no binary was supplied, so nothing was probed."),
            format!("{zh_runtime} {zh_version}：未提供執行檔，因此沒有探測。"),
        ),
        NOT_OFFERED => (
            "The requested runtime is not offered in this release.".to_owned(),
            "此版本未提供所要求的執行階段。".to_owned(),
        ),
        BINARY_UNREADABLE => (
            format!("{runtime}: the executable could not be read."),
            format!("{zh_runtime}：無法讀取執行檔。"),
        ),
        BINARY_WINDOWS => (
            format!(
                "{runtime}: {detail} is a Windows program, and this host would run it outside the sandbox. Install the Linux build inside WSL and pass that path instead."
            ),
            format!(
                "{zh_runtime}：{zh_detail} 是 Windows 程式，在此主機會於沙盒外執行。請在 WSL 內安裝 Linux 版本並改用該路徑。"
            ),
        ),
        PIN_UNSUPPORTED => (
            format!("{runtime}: this platform cannot pin the executable for checking."),
            format!("{zh_runtime}：此平台無法鎖定執行檔以供檢查。"),
        ),
        CLEANUP_UNCONFIRMED => (
            format!("{runtime}: the probe processes could not be confirmed stopped."),
            format!("{zh_runtime}：無法確認探查程序已停止。"),
        ),
        CANDIDATE_ARGUMENT_INVALID => (
            "The candidate probe arguments are invalid.".to_owned(),
            "候選探查的參數無效。".to_owned(),
        ),
        CANDIDATE_PROBE_FAILED => (
            "The candidate probe failed.".to_owned(),
            "候選探查失敗。".to_owned(),
        ),
        LIST_FILE_REQUIRED => (
            "A signed runtime list file is required.".to_owned(),
            "需要已簽署的執行階段清單檔案。".to_owned(),
        ),
        PIN_UNKNOWN_RUNTIME => (
            "The pin names an unknown runtime.".to_owned(),
            "釘選指定了未知的執行階段。".to_owned(),
        ),
        CANDIDATE_VERDICT_INVALID => (
            "The candidate verdict is invalid or inconsistent.".to_owned(),
            "候選探查結果無效或不一致。".to_owned(),
        ),
        MANIFEST_MISSING => (
            format!("{runtime}: the shipped registry has no manifest for this runtime."),
            format!("{zh_runtime}：隨附的註冊表沒有此執行階段的資訊清單。"),
        ),
        RELEASE_EVIDENCE_PENDING => (
            format!(
                "{runtime} file {sha}: the vendor publishes only checksums for this runtime, so wefton admits a release only with signed release evidence, and none covers this file yet. Nothing was run. Keep using an admitted version, or run setup again once the evidence is published."
            ),
            format!(
                "{zh_runtime} 檔案 {sha}：此執行階段的供應商只發布校驗碼，wefton 僅在有已簽署的發行證明時才核准新版本，而此檔案尚無證明。未執行任何程式。請繼續使用已核准的版本，或在證明發布後再次執行 setup。"
            ),
        ),
        VENDOR_EVIDENCE_UNREACHABLE => (
            format!(
                "{runtime} {version}: the vendor's signed release evidence could not be downloaded. Nothing was admitted; check the network and run setup again."
            ),
            format!(
                "{zh_runtime} {zh_version}：無法下載供應商已簽署的發行證明。未核准任何項目；請檢查網路後再次執行 setup。"
            ),
        ),
        POLICY_PLATFORM_MISSING => (
            format!(
                "{runtime} has no reviewed trust policy for this platform, so wefton cannot verify this executable."
            ),
            format!("{zh_runtime} 在此平台沒有已審核的信任政策，wefton 無法驗證此執行檔。"),
        ),
        VERSION_FILE_UNREADABLE => (
            format!(
                "{runtime} file {sha}: the installed package does not name its release in a readable {detail}, so the vendor's signature cannot be checked before it runs. Nothing was run. Reinstall it with the vendor's installer and run setup again."
            ),
            format!(
                "{zh_runtime} 檔案 {sha}：已安裝的套件沒有可讀取的 {zh_detail} 說明其版本，因此無法在執行前檢查供應商簽章。未執行任何程式。請以供應商的安裝程式重新安裝，再執行一次 setup。"
            ),
        ),
        VENDOR_ARCHIVE_UNBOUNDED => (
            format!(
                "{runtime} {version}: the vendor's package exceeds wefton's limits for checking it (size, number of entries or path depth). Nothing was run and nothing was admitted."
            ),
            format!(
                "{zh_runtime} {zh_version}：供應商的套件超出 wefton 檢查時的上限（大小、項目數量或路徑深度）。未執行任何程式，也未核准任何項目。"
            ),
        ),
        ACCEPTED_UNVERIFIED_UPDATE => (
            format!(
                "Warning: {runtime} {version} is unverified: it has no vendor evidence and was admitted automatically because you allowed unverified updates for this runtime. It stays shown as unverified. The protocol matches a reviewed schema; the sandbox still applies, with the project's network policy."
            ),
            format!(
                "警告：{zh_runtime} {zh_version} 未經驗證：沒有供應商證明，因您允許此執行階段的未驗證更新而自動核准，仍標示為未驗證。通訊協定符合已審核的結構描述；沙箱仍然適用，網路依專案的網路原則。"
            ),
        ),
        LIST_BELOW_FLOOR => (
            "Some signed rows were below the review floor and were not taken.".to_string(),
            "部分已簽署的列低於審核下限，未予採用。".to_string(),
        ),
        _ => return None,
    })
}

pub fn validated_version(version: &str) -> &str {
    if version.is_empty() || version.len() > 64 {
        return "unverified";
    }
    match super::resolve::parse_version(version) {
        Ok(parsed) if parsed.to_string() == version => version,
        _ => "unverified",
    }
}

pub fn candidate_reason_text(reason: &str, args: &TextArgs<'_>) -> Option<(String, String)> {
    match reason {
        NOT_OFFERED => Some((
            "The requested runtime is not offered in this release.".to_owned(),
            "此版本未提供所要求的執行階段。".to_owned(),
        )),
        LIST_REJECTED | LIST_OFFLINE => Some((
            "A verified runtime list is unavailable.".to_owned(),
            "沒有可用且已驗證的執行階段清單。".to_owned(),
        )),
        VERSION_TIMEOUT => Some((
            "The candidate probe exceeded its deadline.".to_owned(),
            "候選探查已超過時限。".to_owned(),
        )),
        _ => {
            let safe = TextArgs {
                version: validated_version(args.version),
                ..*args
            };
            reason_text(reason, &safe)
        }
    }
}

pub fn sanitize_diagnostic(text: &str) -> String {
    let held = wefton_foundation::redact::held_value_registry();
    crate::outside_text::OutsideText::new(text).plain_for_person(
        &held,
        crate::outside_text::PersonStyle::OneLine,
        200,
    )
}

#[cfg(test)]
mod text_tests {
    use super::*;

    #[test]
    fn every_reason_has_english_and_chinese_text_without_placeholders() {
        for args in [
            TextArgs::default(),
            TextArgs {
                runtime_id: "openai.codex",
                version: "0.171.0",
                sha256: "ab",
                min_version: "0.163.0",
                helper: "rg",
                flag: "--model",
                contract_digest: "sha256:00",
                detail: "no list source configured",
                os: "windows",
            },
        ] {
            for reason in REASONS {
                let (en, zh) = reason_text(reason, &args).expect(reason);
                assert!(!en.trim().is_empty() && !zh.trim().is_empty(), "{reason}");
                assert!(!zh.is_ascii(), "{reason}: {zh}");
                for placeholder in ["<", ">", "{", "}", "TODO", "TBD"] {
                    assert!(!zh.contains(placeholder), "{reason}: {zh}");
                    assert!(!en.contains(placeholder), "{reason}: {en}");
                }
            }
        }
        assert!(reason_text("runtime_probe_refused", &TextArgs::default()).is_none());
    }

    #[test]
    fn unsealed_probe_names_the_cause() {
        let (en, zh) = reason_text(
            PROBE_SEAL_FAILED,
            &TextArgs {
                runtime_id: "openai.codex",
                ..Default::default()
            },
        )
        .unwrap();
        assert!(en.contains("the sandbox could not be limited"), "{en}");
        assert!(zh.contains("無法限制沙盒"), "{zh}");
    }

    #[test]
    fn community_confirmation_states_reads_and_network_for_both_platforms() {
        // (os, reads_en, reads_zh)
        let cases = [
            (
                "linux",
                "read its workspace files and the login store",
                "工作區檔案和登入存放區",
            ),
            (
                "windows",
                "read everything the Users group can read",
                "Users 群組可讀取的所有內容",
            ),
        ];
        let sends_en = "It declares it can send data anywhere on the network. Whether it can reach them is decided by each project's network setting (full or none); a project set to none blocks them.";
        let sends_zh = "它宣告可向網路上的任何地方傳送資料。是否可到達由各專案的網路設定（完整或無）決定；設為無的專案會阻擋它們。";
        for (os, reads_en, reads_zh) in cases {
            for reason in [CONFIRMATION_REQUIRED, USER_CONFIRMED] {
                let args = TextArgs {
                    runtime_id: "community.tool",
                    version: "1.2.3",
                    sha256: "ab",
                    os,
                    ..Default::default()
                };
                let (en, zh) = reason_text(reason, &args).expect(reason);
                assert!(en.contains(reads_en), "{reason} {os}: {en}");
                assert!(zh.contains(reads_zh), "{reason} {os}: {zh}");
                assert!(en.contains(sends_en), "{reason} {os}: {en}");
                assert!(zh.contains(sends_zh), "{reason} {os}: {zh}");
                // One short block, one line each; it names no project.
                assert!(
                    !en.contains('\n') && !zh.contains('\n'),
                    "{reason}: not one line"
                );
                assert!(!zh.is_ascii(), "{reason} {os}: {zh}");
                for banned in ["Under the project's", "allowlist", "current project"] {
                    assert!(!en.contains(banned), "{reason} {os}: {en}");
                }
            }
        }
        let (en, zh) = community_scope("linux");
        assert!(en.contains(sends_en), "{en}");
        assert!(zh.contains(sends_zh), "{zh}");
        let (en, zh) = community_scope("windows");
        assert!(en.contains("Users group"), "{en}");
        assert!(zh.contains("Users 群組"), "{zh}");
        assert!(en.contains(sends_en), "{en}");
        assert!(zh.contains(sends_zh), "{zh}");
    }

    #[test]
    fn compat_refusal_names_the_missing_flag_in_both_languages() {
        let named = |flag: &'static str| {
            reason_text(
                COMPAT_PROBE_UNAVAILABLE,
                &TextArgs {
                    runtime_id: "meta.muse",
                    version: "1.4.14",
                    flag,
                    ..Default::default()
                },
            )
            .expect("compat text")
        };
        let (model_en, model_zh) = named("--model");
        assert!(model_en.contains("--model"), "{model_en}");
        assert!(model_zh.contains("--model"), "{model_zh}");
        assert!(!model_zh.is_ascii(), "{model_zh}");
        let (json_en, json_zh) = named("--json");
        assert!(json_en.contains("--json"), "{json_en}");
        assert!(json_zh.contains("--json"), "{json_zh}");
        assert_ne!(model_en, json_en);
        assert_ne!(model_zh, json_zh);
        let (en, zh) = named("");
        assert!(en.contains("could not verify"), "{en}");
        assert!(zh.contains("無法從說明輸出驗證"), "{zh}");
    }

    #[test]
    fn known_version_does_not_imply_a_verified_executable() {
        let mut args = TextArgs {
            runtime_id: "openai.codex",
            version: "0.171.0",
            detail: "0.163.0, 0.171.0",
            ..Default::default()
        };
        let (en, zh) = reason_text(LAUNCH_UNVERIFIED, &args).unwrap();
        assert!(en.contains("this executable could not be verified"), "{en}");
        assert!(zh.contains("無法驗證此執行檔"), "{zh}");
        assert!(en.contains("wefton setup") && zh.contains("wefton setup"));
        args.version = "0.171";
        assert!(
            reason_text(LAUNCH_UNVERIFIED, &args)
                .unwrap()
                .0
                .contains("not checked yet")
        );
    }

    #[test]
    fn launch_unverified_is_truthful_about_the_checked_copy() {
        // The vendor's updated program is not checked
        // yet; wefton can use its own checked copy (no copy is claimed
        // before one is fetched and admitted), and the installed
        // program is not touched.
        let args = TextArgs {
            runtime_id: "openai.codex",
            version: "0.999.0",
            detail: "0.163.0, 0.171.0",
            ..Default::default()
        };
        let (en, zh) = reason_text(LAUNCH_UNVERIFIED, &args).expect("unverified text");
        assert!(en.contains("0.999.0 is not checked yet"), "{en}");
        assert!(en.contains("can use its own checked copy"), "{en}");
        assert!(en.contains("wefton setup"), "{en}");
        assert!(en.contains("not touched"), "{en}");
        assert!(zh.contains("尚未檢查"), "{zh}");
        assert!(zh.contains("可改用自己的已檢查副本"), "{zh}");
        assert!(zh.contains("不會被更動"), "{zh}");
        assert!(!zh.is_ascii(), "{zh}");
        let bare = TextArgs {
            runtime_id: "openai.codex",
            version: "0.999.0",
            ..Default::default()
        };
        let (en, zh) = reason_text(LAUNCH_UNVERIFIED, &bare).expect("unverified text");
        assert!(en.contains("not checked yet"), "{en}");
        assert!(en.contains("not touched"), "{en}");
        assert!(zh.contains("尚未檢查"), "{zh}");
        assert!(zh.contains("不會被更動"), "{zh}");
    }

    #[test]
    fn candidate_text_never_echoes_child_marker() {
        let marker = "MARKER-printable-123";
        let hostile = format!("1.2.3 {marker}");
        for token in [hostile.as_str(), marker] {
            for reason in REASONS {
                let Some((en, zh)) = candidate_reason_text(
                    reason,
                    &TextArgs {
                        runtime_id: "openai.codex",
                        version: token,
                        ..Default::default()
                    },
                ) else {
                    continue;
                };
                assert!(!en.contains(marker), "{reason}: {en}");
                assert!(!zh.contains(marker), "{reason}: {zh}");
            }
        }
        assert_eq!(validated_version("1.5.30"), "1.5.30");
        assert_eq!(validated_version("1.4.14-R7309.1"), "1.4.14-R7309.1");
        assert_eq!(validated_version(&hostile), "unverified");
        assert_eq!(validated_version(marker), "unverified");
        assert_eq!(validated_version(""), "unverified");
    }
}
