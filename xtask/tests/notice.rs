//! ACCEPTANCE: The shipped third-party set is derived from the.
//! cargo metadata closure of the release crates plus the vendored-asset
//! manifests; `check-notice` (wired into `check-src`) fails when NOTICE
//! misses one.
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

fn xtask(args: &[&str]) -> (i32, String) {
    xtask_env(args, &[])
}

fn xtask_env(args: &[&str], env: &[(&str, &str)]) -> (i32, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(args)
        .envs(env.iter().copied())
        .output()
        .unwrap();
    let mut text = String::from_utf8(output.stdout).unwrap();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    (output.status.code().unwrap_or(1), text)
}

/// Minimal cargo workspace the check can resolve: a `wefton` package with an
/// (empty) `pdf` feature so the release-feature metadata query succeeds, plus
/// optional extra members and vendored-manifest rows.
struct Fixture {
    root: wefton_testkit::TempDir,
}

impl Fixture {
    fn new(members: &[(&str, &str)], manifest_rows: &str) -> Self {
        let root = wefton_testkit::TempDir::new("wefton-check-notice-fixture");
        let mut workspace =
            "[workspace]\nresolver = \"2\"\nmembers = [\"crates/wefton\"".to_string();
        for (name, _) in members {
            workspace.push_str(&format!(",\n  \"crates/{name}\""));
        }
        workspace.push_str("]\n");
        std::fs::create_dir_all(root.join("crates/wefton")).unwrap();
        std::fs::write(root.join("Cargo.toml"), workspace).unwrap();
        let mut wefton = "[package]\nname = \"wefton\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\npdf = []\n"
            .to_string();
        if !members.is_empty() {
            wefton.push_str("\n[dependencies]\n");
            for (name, _) in members {
                wefton.push_str(&format!("{name} = {{ path = \"../{name}\" }}\n"));
            }
        }
        std::fs::write(root.join("crates/wefton/Cargo.toml"), wefton).unwrap();
        std::fs::create_dir_all(root.join("crates/wefton/src")).unwrap();
        std::fs::write(root.join("crates/wefton/src/main.rs"), "fn main() {}\n").unwrap();
        for (name, version) in members {
            let manifest = format!(
                "[package]\nname = \"{name}\"\nversion = \"{version}\"\nedition = \"2021\"\n"
            );
            std::fs::create_dir_all(root.join("crates").join(name)).unwrap();
            std::fs::write(root.join("crates").join(name).join("Cargo.toml"), manifest).unwrap();
            std::fs::create_dir_all(root.join("crates").join(name).join("src")).unwrap();
            std::fs::write(
                root.join("crates").join(name).join("src/lib.rs"),
                "pub fn mock() {}\n",
            )
            .unwrap();
        }
        std::fs::create_dir_all(root.join("crates/artifacts/data")).unwrap();
        std::fs::write(
            root.join("crates/artifacts/data/gateway_artifacts.json"),
            manifest_rows,
        )
        .unwrap();
        Self { root }
    }

    fn write(&self, name: &str, content: &str) {
        let path = self.root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
    }
}

fn redacted_notice(deleted_prefix: &str) -> PathBuf {
    let root = workspace_root();
    let text = std::fs::read_to_string(root.join("NOTICE")).unwrap();
    let kept: Vec<&str> = text
        .lines()
        .filter(|line| !line.starts_with(deleted_prefix))
        .collect();
    assert!(
        kept.len() < text.lines().count(),
        "redaction removed nothing"
    );
    let path = std::env::temp_dir().join(format!(
        "wefton-check-notice-redacted-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&path, kept.join("\n") + "\n").unwrap();
    path
}

/// AWS documentation example key shape (AKIA + 16 uppercase/digits),
/// assembled from fragments so the source carries no
/// credential-shaped literal.
const KNOWN_SECRET: &str = concat!("AKIA", "IOSFODNN7EXAMPLE");

fn notice_with_line_replaced(prefix: &str, replacement: &str) -> PathBuf {
    let root = workspace_root();
    let text = std::fs::read_to_string(root.join("NOTICE")).unwrap();
    let mut replaced = false;
    let out: Vec<&str> = text
        .lines()
        .map(|line| {
            if !replaced && line.starts_with(prefix) {
                replaced = true;
                replacement
            } else {
                line
            }
        })
        .collect();
    assert!(replaced, "no NOTICE line starts with {prefix:?}");
    let path = std::env::temp_dir().join(format!(
        "wefton-check-notice-variant-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&path, out.join("\n") + "\n").unwrap();
    path
}

#[test]
fn notice_check_passes_on_tip() {
    let root = workspace_root();
    let (code, text) = xtask(&["check-notice", "--root", root.to_str().unwrap()]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("check-notice: PASS"), "{text}");
}

#[test]
fn check_notice_refuses_an_exclusion_without_a_reason() {
    let fixture = Fixture::new(&[], "[]");
    fixture.write("engine/Cargo.lock", "[[package]]\nname = \"eng-only\"\nversion = \"1.2.3\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n");
    for reason in ["", "   "] {
        fixture.write("engine/third-party-licenses.json", &format!(r#"{{"crates":[],"excluded":[{{"name":"eng-only","version":"1.2.3","reason":"{reason}"}}],"unshipped":[]}}"#));
        let (code, text) = xtask(&["check-notice", "--root", fixture.root.to_str().unwrap()]);
        assert_eq!(code, 1, "{text}");
        assert!(
            text.contains("excluded engine crate eng-only 1.2.3 names no reason"),
            "{text}"
        );
        assert!(text.contains("未說明原因"), "{text}");
    }
}

#[test]
fn notice_check_fails_when_one_entry_is_deleted() {
    let root = workspace_root();
    let redacted = redacted_notice("adler2 2.0.1 ");
    let (code, text) = xtask(&[
        "check-notice",
        "--root",
        root.to_str().unwrap(),
        "--notice",
        redacted.to_str().unwrap(),
    ]);
    let _ = std::fs::remove_file(&redacted);
    assert_eq!(code, 1, "{text}");
    assert!(
        text.contains("FAIL check-notice notice_entry_missing"),
        "{text}"
    );
    assert!(text.contains("adler2 2.0.1"), "{text}");
    assert!(text.contains("缺少"), "{text}");
}

#[test]
fn notice_requires_transitive_release_feature_deps() {
    let root = workspace_root();
    // Both shipped versions: the engine links its own ttf-parser beside the
    // release-feature one, so removing only one reports a version mismatch.
    let redacted = redacted_notice("ttf-parser ");
    let (code, text) = xtask(&[
        "check-notice",
        "--root",
        root.to_str().unwrap(),
        "--notice",
        redacted.to_str().unwrap(),
    ]);
    let _ = std::fs::remove_file(&redacted);
    assert_eq!(code, 1, "{text}");
    assert!(
        text.contains("FAIL check-notice notice_entry_missing"),
        "{text}"
    );
    assert!(text.contains("ttf-parser 0.25.1"), "{text}");
}

#[test]
fn check_src_wires_in_the_notice_gate() {
    // A small tree: the whole workspace has its own check-src step, and what
    // is proved here is only that check-src runs the notice check.
    let fixture = Fixture::new(&[("tree-sitter-mock", "0.1.0")], "[]");
    let map = workspace_root().join("architecture/crate-map.json");
    let (code, text) = xtask(&[
        "check-src",
        "--root",
        fixture.root.to_str().unwrap(),
        "--map",
        map.to_str().unwrap(),
    ]);
    assert_eq!(code, 1, "{text}");
    assert!(
        text.contains("FAIL check-notice notice_unregistered_family"),
        "{text}"
    );
}

#[test]
fn check_src_uses_the_notice_override() {
    let fixture = Fixture::new(&[], "[]");
    fixture.write("NOTICE", "default notice");
    let map = workspace_root().join("architecture/crate-map.json");
    let missing = fixture.root.join("missing-override-notice");
    let (code, text) = xtask(&[
        "check-src",
        "--root",
        fixture.root.to_str().unwrap(),
        "--map",
        map.to_str().unwrap(),
        "--notice",
        missing.to_str().unwrap(),
    ]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("notice_unreadable"), "{text}");
    assert!(text.contains("missing-override-notice"), "{text}");
}

#[test]
fn notice_rejects_unregistered_vendored_row() {
    let fixture = Fixture::new(
        &[],
        "[{\"name\":\"oxllm\",\"version\":\"0.1.33\"},{\"name\":\"unlisted-component\",\"version\":\"9.9.9\"}]",
    );
    fixture.write("crates/gateway/UPSTREAM.md", "Tag: v0.1.33\n");
    fixture.write(
        "crates/gateway/LICENSE",
        "Apache License\nVersion 2.0, January 2004\n",
    );
    fixture.write(
        "crates/gateway/NOTICE",
        "oxllm\nApache License, Version 2.0\n",
    );
    let (code, text) = xtask(&["check-notice", "--root", fixture.root.to_str().unwrap()]);
    assert_eq!(code, 1, "{text}");
    assert!(
        text.contains("FAIL check-notice notice_manifest_failed"),
        "{text}"
    );
    assert!(text.contains("unlisted-component"), "{text}");
    assert!(text.contains("register its license"), "{text}");
    assert!(text.contains("未登記"), "{text}");
}

#[test]
fn notice_requires_vendored_attribution_notice() {
    let fixture = Fixture::new(&[], "[{\"name\":\"oxllm\",\"version\":\"0.1.33\"}]");
    fixture.write("crates/gateway/UPSTREAM.md", "Tag: v0.1.33\n");
    fixture.write(
        "crates/gateway/LICENSE",
        "Apache License\nVersion 2.0, January 2004\n",
    );
    let (code, text) = xtask(&["check-notice", "--root", fixture.root.to_str().unwrap()]);
    assert_eq!(code, 1, "{text}");
    assert!(
        text.contains("FAIL check-notice notice_manifest_failed"),
        "{text}"
    );
    assert!(text.contains("crates/gateway/NOTICE"), "{text}");
    assert!(text.contains("cannot read"), "{text}");
    assert!(text.contains("無法讀取"), "{text}");
}

#[test]
fn notice_rejects_unregistered_component_family() {
    let fixture = Fixture::new(&[("tree-sitter-mock", "0.1.0")], "[]");
    let (code, text) = xtask(&["check-notice", "--root", fixture.root.to_str().unwrap()]);
    assert_eq!(code, 1, "{text}");
    assert!(
        text.contains("FAIL check-notice notice_unregistered_family"),
        "{text}"
    );
    assert!(text.contains("tree-sitter-mock"), "{text}");
    assert!(text.contains("vendored"), "{text}");
    assert!(text.contains("元件家族"), "{text}");
}

#[test]
fn notice_metadata_timeout_is_bounded() {
    let fixture = Fixture::new(&[], "[]");
    let fake = env!("CARGO_BIN_EXE_fake_cargo");
    let start = std::time::Instant::now();
    let (code, text) = xtask_env(
        &["check-notice", "--root", fixture.root.to_str().unwrap()],
        &[
            ("WEFTON_CHECK_NOTICE_CARGO", fake),
            ("WEFTON_FAKE_CARGO_MODE", "sleep"),
            ("WEFTON_CHECK_NOTICE_TIMEOUT_SECS", "2"),
        ],
    );
    let elapsed = start.elapsed();
    assert_eq!(code, 1, "{text}");
    assert!(
        text.contains("FAIL check-notice notice_metadata_timeout"),
        "{text}"
    );
    assert!(text.contains("timed out"), "{text}");
    assert!(text.contains("逾時"), "{text}");
    assert!(
        elapsed < std::time::Duration::from_secs(30),
        "metadata was not bounded: {elapsed:?}\n{text}"
    );
}

#[test]
fn notice_scrubs_secrets_from_cargo_errors() {
    let fixture = Fixture::new(&[], "[]");
    let fake = env!("CARGO_BIN_EXE_fake_cargo");
    let (code, text) = xtask_env(
        &["check-notice", "--root", fixture.root.to_str().unwrap()],
        &[
            ("WEFTON_CHECK_NOTICE_CARGO", fake),
            ("WEFTON_FAKE_CARGO_MODE", "secret"),
        ],
    );
    assert_eq!(code, 1, "{text}");
    assert!(
        text.contains("FAIL check-notice notice_metadata_failed"),
        "{text}"
    );
    assert!(!text.contains("AKI\x41IOSFODNN7EXAMPLE"), "{text}");
    assert!(text.contains("***"), "{text}");
    assert!(text.contains("cargo metadata failed"), "{text}");
    assert!(text.contains("失敗"), "{text}");
}

#[test]
fn notice_metadata_overflow_is_bounded() {
    let fixture = Fixture::new(&[], "[]");
    let fake = env!("CARGO_BIN_EXE_fake_cargo");
    let (code, text) = xtask_env(
        &["check-notice", "--root", fixture.root.to_str().unwrap()],
        &[
            ("WEFTON_CHECK_NOTICE_CARGO", fake),
            ("WEFTON_FAKE_CARGO_MODE", "flood"),
        ],
    );
    assert_eq!(code, 1, "{text}");
    assert!(
        text.contains("FAIL check-notice notice_metadata_overflow"),
        "{text}"
    );
    assert!(text.contains("exceeded"), "{text}");
    assert!(text.contains("上限"), "{text}");
}

#[test]
fn notice_metadata_spawn_failure_is_reported() {
    let fixture = Fixture::new(&[], "[]");
    let missing = fixture
        .root
        .join("no-such-dir")
        .join("no-such-cargo")
        .to_str()
        .unwrap()
        .to_string();
    let (code, text) = xtask_env(
        &["check-notice", "--root", fixture.root.to_str().unwrap()],
        &[("WEFTON_CHECK_NOTICE_CARGO", missing.as_str())],
    );
    assert_eq!(code, 1, "{text}");
    assert!(
        text.contains("FAIL check-notice notice_metadata_failed"),
        "{text}"
    );
    assert!(text.contains("failed to start"), "{text}");
    assert!(text.contains("啟動失敗"), "{text}");
}

#[test]
fn notice_metadata_parse_failure_is_reported() {
    let fixture = Fixture::new(&[], "[]");
    let fake = env!("CARGO_BIN_EXE_fake_cargo");
    let (code, text) = xtask_env(
        &["check-notice", "--root", fixture.root.to_str().unwrap()],
        &[
            ("WEFTON_CHECK_NOTICE_CARGO", fake),
            ("WEFTON_FAKE_CARGO_MODE", "garbage"),
        ],
    );
    assert_eq!(code, 1, "{text}");
    assert!(
        text.contains("FAIL check-notice notice_metadata_failed"),
        "{text}"
    );
    assert!(text.contains("cannot parse"), "{text}");
    assert!(text.contains("無法解析"), "{text}");
}

#[test]
fn notice_declares_unshipped_planned_components() {
    let text = std::fs::read_to_string(workspace_root().join("NOTICE")).unwrap();
    for marker in [
        "tree-sitter runtime & V1 grammars: shipped",
        "crates/code-index/LICENSE-TREE-SITTER",
        "crates/code-index/NOTICE",
        "OpenVINO runtime: not shipped",
        "ONNX Runtime (ORT): not shipped",
        "pdfium: not shipped",
        "browser component: the Obscura engine is built into the published program",
        "notice_unregistered_family",
        "xtask/src/notice.rs",
        "https://github.com/tree-sitter/tree-sitter",
        "https://github.com/openvinotoolkit/openvino",
        "https://github.com/microsoft/onnxruntime",
        "upstream license MIT",
        "upstream license Apache-2.0",
        "upstream license BSD-3-Clause",
        "Playwright (Apache-2.0)",
        "servo (MPL-2.0)",
    ] {
        assert!(text.contains(marker), "NOTICE lacks {marker:?}");
    }
}

#[test]
fn notice_check_fails_when_one_tree_sitter_grammar_entry_is_deleted() {
    let root = workspace_root();
    let redacted = redacted_notice("tree-sitter-rust ");
    let (code, text) = xtask(&[
        "check-notice",
        "--root",
        root.to_str().unwrap(),
        "--notice",
        redacted.to_str().unwrap(),
    ]);
    let _ = std::fs::remove_file(&redacted);
    assert_eq!(code, 1, "{text}");
    assert!(
        text.contains("FAIL check-notice notice_entry_missing"),
        "{text}"
    );
    assert!(text.contains("tree-sitter-rust"), "{text}");
}

#[test]
fn notice_cargo_lookup_skips_binaries_under_root() {
    let fixture = Fixture::new(&[], "[]");
    let probe = "wefton-notice-cargo-probe";
    let file = format!("{probe}{}", std::env::consts::EXE_SUFFIX);
    let bindir = wefton_testkit::TempDir::new("wefton-check-notice-bindir");
    let plantdir = fixture.root.join("bin");
    std::fs::create_dir_all(&plantdir).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_fake_cargo"), bindir.join(&file)).unwrap();
    let plant = plantdir.join(&file);
    std::fs::write(
        &plant,
        "echo planted-cargo-probe-should-never-run\nexit 3\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&plant, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let empty_home = wefton_testkit::TempDir::new("wefton-check-notice-emptyhome");
    let path = std::env::join_paths([plantdir.as_path(), &bindir]).unwrap();
    let (code, text) = xtask_env(
        &["check-notice", "--root", fixture.root.to_str().unwrap()],
        &[
            ("WEFTON_CHECK_NOTICE_CARGO", probe),
            ("WEFTON_FAKE_CARGO_MODE", "secret"),
            ("CARGO_HOME", empty_home.to_str().unwrap()),
            ("PATH", path.to_str().unwrap()),
        ],
    );
    assert_eq!(code, 1, "{text}");
    assert!(
        text.contains("FAIL check-notice notice_metadata_failed"),
        "{text}"
    );
    assert!(text.contains("cargo metadata failed"), "{text}");
    assert!(text.contains("失敗"), "{text}");
    assert!(!text.contains("[REDACTED]"), "{text}");
    assert!(text.contains("***"), "{text}");
}

#[test]
fn notice_write_restores_a_deleted_entry() {
    let root = workspace_root();
    let redacted = redacted_notice("adler2 2.0.1 ");
    let (code, text) = xtask(&[
        "check-notice",
        "--root",
        root.to_str().unwrap(),
        "--notice",
        redacted.to_str().unwrap(),
        "--write",
    ]);
    assert_eq!(code, 0, "{text}");
    let restored = std::fs::read_to_string(&redacted).unwrap();
    let _ = std::fs::remove_file(&redacted);
    assert!(
        restored
            .lines()
            .any(|line| line.starts_with("adler2 2.0.1 ")),
        "{text}"
    );
}

#[test]
fn notice_scrubs_secrets_from_notice_diagnostics() {
    let cases = [
        (KNOWN_SECRET.to_string(), "FAIL check-notice notice_format"),
        (
            format!("leaked key {KNOWN_SECRET} has no license paren"),
            "FAIL check-notice notice_format",
        ),
        (
            format!("evil-{KNOWN_SECRET} 9.9.9 (MIT)"),
            "FAIL check-notice notice_stale_entry",
        ),
    ];
    let root = workspace_root();
    for (line, reason) in &cases {
        let variant = notice_with_line_replaced("adler2 2.0.1 ", line);
        let (code, text) = xtask(&[
            "check-notice",
            "--root",
            root.to_str().unwrap(),
            "--notice",
            variant.to_str().unwrap(),
        ]);
        let _ = std::fs::remove_file(&variant);
        let shown = text.replace(KNOWN_SECRET, "***");
        let shown_line = line.replace(KNOWN_SECRET, "***");
        assert_eq!(code, 1, "{reason} for {shown_line:?}:\n{shown}");
        assert!(
            text.contains(reason),
            "{reason} for {shown_line:?}:\n{shown}"
        );
        assert!(
            !text.contains(KNOWN_SECRET),
            "diagnostic leaked the known secret for {shown_line:?}:\n{shown}"
        );
        assert!(
            text.contains("***"),
            "diagnostic shows no redaction marker for {shown_line:?}:\n{shown}"
        );
    }
}

#[test]
fn notice_rejects_unknown_flags_with_bilingual_usage_and_code() {
    for args in [
        &["check-notice", "--wat"][..],
        &["check-notice", "--root"][..],
        &["check-notice", "--notice"][..],
    ] {
        let (code, text) = xtask(args);
        assert_eq!(code, 2, "{text}");
        assert!(text.contains("notice_usage"), "{text}");
        assert!(text.contains("Usage: check-notice"), "{text}");
        assert!(text.contains("用法：check-notice"), "{text}");
    }
}

/// A fixture engine workspace beside the main one: `wefton-full` plus one
/// vendored path crate, a lock that also lists an unshipped registry row,
/// and the embedded-font texts the gate requires.
const ENGINE_MANIFEST: &str = "[package]\nname = \"wefton-full\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n\n[dependencies]\nobscura-fake = { path = \"../vendor/obscura/crates/obscura-fake\" }\n\n[dev-dependencies]\ndev-only-fake = { path = \"../vendor/dev-only-fake\" }\n";
const ENGINE_LOCK: &str = "[[package]]\nname = \"wefton-full\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"obscura-fake\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"dev-only-fake\"\nversion = \"0.3.0\"\n";
const OBSCURA_FAKE_MANIFEST: &str = "[package]\nname = \"obscura-fake\"\nversion = \"0.1.0\"\nedition = \"2021\"\nlicense = \"Apache-2.0\"\n";
const DEV_ONLY_FAKE_MANIFEST: &str = "[package]\nname = \"dev-only-fake\"\nversion = \"0.3.0\"\nedition = \"2021\"\nlicense = \"MIT\"\n";
const FONT_LINES: &[&str] = &[
    "DejaVu-Sans 2.37 (Bitstream-Vera); embedded browser font; license text: THIRD-PARTY/crates-LICENSES.txt",
    "Liberation-Fonts 2.1.5 (OFL-1.1); embedded browser font; license text: THIRD-PARTY/crates-LICENSES.txt",
    "Noto-Sans-TC 2.004 (OFL-1.1); embedded browser font; license text: THIRD-PARTY/crates-LICENSES.txt",
    "Noto-Color-Emoji 2.051 (OFL-1.1); embedded browser font; license text: THIRD-PARTY/crates-LICENSES.txt",
];
const NATIVE_LINES: &[&str] = &[
    "V8 15.0.245.2 (BSD-3-Clause); statically linked into the published program; license text: THIRD-PARTY/crates-LICENSES.txt",
    "ICU 77.1 (Unicode-3.0); statically linked into the published program; license text: THIRD-PARTY/crates-LICENSES.txt",
    "Abseil d16e32215c3a (Apache-2.0); statically linked into the published program; license text: THIRD-PARTY/crates-LICENSES.txt",
    "Highway 1.4.0 (Apache-2.0); statically linked into the published program; license text: THIRD-PARTY/crates-LICENSES.txt",
    "fast_float 8.2.5 (Apache-2.0 OR MIT); statically linked into the published program; license text: THIRD-PARTY/crates-LICENSES.txt",
    "FP16 3d2de1816307 (MIT); statically linked into the published program; license text not on file",
    "dragonbox beeeef91cf6f (Apache-2.0 WITH LLVM-exception); statically linked into the published program; license text: THIRD-PARTY/crates-LICENSES.txt",
    "LLVM-libc++ 23.0.0 (Apache-2.0 WITH LLVM-exception); statically linked into the published program; license text: THIRD-PARTY/crates-LICENSES.txt",
    "LLVM-libc++abi 23.0.0 (Apache-2.0 WITH LLVM-exception); statically linked into the published program; license text: THIRD-PARTY/crates-LICENSES.txt",
    "LLVM-libunwind 23.0.0 (Apache-2.0 WITH LLVM-exception); statically linked into the published program; license text: THIRD-PARTY/crates-LICENSES.txt",
    "LLVM-libc 23.0.0 (Apache-2.0 WITH LLVM-exception); statically linked into the published program; license text: THIRD-PARTY/crates-LICENSES.txt",
    "simdutf 7.7.0 (MIT); statically linked into the published program; license text: THIRD-PARTY/crates-LICENSES.txt",
    "SipHash reference (CC0-1.0); statically linked into the published program; license text: THIRD-PARTY/crates-LICENSES.txt",
    "glibc-math 985ff73ad29b (LGPL-2.1-or-later); statically linked into the published program; license text: THIRD-PARTY/crates-LICENSES.txt",
];
/// Whole contents for the fixture's static licence texts: marker lines
/// plus padding, shipped byte for byte. Each row is (part, version,
/// licence, file, marker); the table the fixture writes pins the padded
/// bytes by sha256.
const DEJAVU_MARKER: &str = "Bitstream Vera\nPermission is hereby granted\n";
const FP16_REASON: &str = "the FP16 licence text is not on file in this fixture";
const STATIC_PARTS: &[(&str, &str, &str, &str, &str)] = &[
    (
        "DejaVu-Sans",
        "2.37",
        "Bitstream-Vera",
        "engine/licenses/LICENSE-DEJAVU",
        DEJAVU_MARKER,
    ),
    (
        "Liberation-Fonts",
        "2.1.5",
        "OFL-1.1",
        "engine/licenses/LICENSE-LIBERATION",
        "SIL OPEN FONT LICENSE\nReserved Font Name Liberation\n",
    ),
    (
        "Noto-Sans-TC",
        "2.004",
        "OFL-1.1",
        "vendor/obscura/crates/obscura-render/assets/noto-sans-tc.OFL.txt",
        "SIL OPEN FONT LICENSE\n",
    ),
    (
        "Noto-Color-Emoji",
        "2.051",
        "OFL-1.1",
        "vendor/obscura/crates/obscura-render/assets/LICENSE-NOTO-COLOR-EMOJI.txt",
        "SIL OPEN FONT LICENSE\n",
    ),
    (
        "V8",
        "15.0.245.2",
        "BSD-3-Clause",
        "engine/licenses/LICENSE-V8",
        "Copyright 2014, the V8 project authors\nNeither the name of Google Inc.\nRedistribution and use in source and binary forms\n",
    ),
    (
        "ICU",
        "77.1",
        "Unicode-3.0",
        "engine/licenses/LICENSE-ICU",
        "UNICODE LICENSE V3\nCopyright © 2016-2025 Unicode, Inc.\nCOPYRIGHT AND PERMISSION NOTICE\n",
    ),
    (
        "Abseil",
        "d16e32215c3a",
        "Apache-2.0",
        "engine/licenses/LICENSE-ABSEIL",
        "Copyright 2017 The Abseil Authors\nApache License\nVersion 2.0\n",
    ),
    (
        "Highway",
        "1.4.0",
        "Apache-2.0",
        "engine/licenses/LICENSE-HIGHWAY",
        "Upstream-Name: highway\nCopyright: 2019-2022 Google LLC\nApache License\n",
    ),
    (
        "fast_float",
        "8.2.5",
        "Apache-2.0 OR MIT",
        "engine/licenses/LICENSE-FAST_FLOAT",
        "Copyright 2021 The fast_float authors\nApache License\nMIT License\n",
    ),
    (
        "dragonbox",
        "beeeef91cf6f",
        "Apache-2.0 WITH LLVM-exception",
        "engine/licenses/LICENSE-DRAGONBOX",
        "Copyright 2020-2025 Junekey Jeon\nApache License v2.0 with LLVM Exceptions\nLLVM Exceptions to the Apache 2.0 License\n",
    ),
    (
        "LLVM-libc++",
        "23.0.0",
        "Apache-2.0 WITH LLVM-exception",
        "engine/licenses/LICENSE-LLVM",
        "Upstream-Name: LLVM/Clang\nLLVM Exceptions to the Apache 2.0 License\nApache License\n",
    ),
    (
        "LLVM-libc++abi",
        "23.0.0",
        "Apache-2.0 WITH LLVM-exception",
        "engine/licenses/LICENSE-LLVM",
        "Upstream-Name: LLVM/Clang\nLLVM Exceptions to the Apache 2.0 License\nApache License\n",
    ),
    (
        "LLVM-libunwind",
        "23.0.0",
        "Apache-2.0 WITH LLVM-exception",
        "engine/licenses/LICENSE-LLVM",
        "Upstream-Name: LLVM/Clang\nLLVM Exceptions to the Apache 2.0 License\nApache License\n",
    ),
    (
        "LLVM-libc",
        "23.0.0",
        "Apache-2.0 WITH LLVM-exception",
        "engine/licenses/LICENSE-LLVM",
        "Upstream-Name: LLVM/Clang\nLLVM Exceptions to the Apache 2.0 License\nApache License\n",
    ),
    (
        "simdutf",
        "7.7.0",
        "MIT",
        "engine/licenses/LICENSE-SIMDUTF",
        "Copyright 2021 The simdutf authors\nPermission is hereby granted\n",
    ),
    (
        "SipHash",
        "reference",
        "CC0-1.0",
        "engine/licenses/LICENSE-SIPHASH",
        "SipHash reference C implementation\nCopyright (c) 2016 Jean-Philippe Aumasson\nreleased into the public domain\n",
    ),
    (
        "glibc-math",
        "985ff73ad29b",
        "LGPL-2.1-or-later",
        "engine/licenses/LICENSE-GLIBC-MATH",
        "IBM Accurate Mathematical Library\nCopyright (C) 2001-2022 Free Software Foundation, Inc.\nGNU Lesser General Public License\n",
    ),
];

fn long_text(marker: &str) -> String {
    let mut text = marker.to_string();
    while text.len() < 220 {
        text.push_str("pad pad pad pad pad pad pad pad pad pad\n");
    }
    text
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    let mut out = String::with_capacity(64);
    for byte in sha2::Sha256::digest(bytes) {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn engine_fixture() -> Fixture {
    let fixture = Fixture::new(&[], "[]");
    fixture.write("engine/Cargo.toml", ENGINE_MANIFEST);
    fixture.write("engine/src/main.rs", "fn main() {}\n");
    fixture.write("engine/Cargo.lock", ENGINE_LOCK);
    fixture.write(
        "engine/third-party-licenses.json",
        "{\"crates\": [], \"excluded\": [], \"unshipped\": []}\n",
    );
    fixture.write("vendor/obscura/LICENSE", "Apache License\nVersion 2.0\n");
    fixture.write(
        "vendor/obscura/crates/obscura-fake/Cargo.toml",
        OBSCURA_FAKE_MANIFEST,
    );
    fixture.write(
        "vendor/obscura/crates/obscura-fake/src/lib.rs",
        "pub fn fake() {}\n",
    );
    fixture.write("vendor/dev-only-fake/Cargo.toml", DEV_ONLY_FAKE_MANIFEST);
    fixture.write("vendor/dev-only-fake/src/lib.rs", "pub fn fake() {}\n");
    let mut rows = Vec::new();
    for (part, version, licence, file, marker) in STATIC_PARTS {
        let content = long_text(marker);
        fixture.write(file, &content);
        rows.push(serde_json::json!({
            "part": part,
            "version": version,
            "licence": licence,
            "source": format!("https://fixture.invalid/{part}"),
            "file": file,
            "sha256": sha256_hex(content.as_bytes()),
        }));
    }
    rows.push(serde_json::json!({
        "part": "FP16",
        "version": "3d2de1816307",
        "licence": "MIT",
        "source": "https://fixture.invalid/FP16",
        "reason": FP16_REASON,
    }));
    fixture.write(
        "engine/licenses/LICENSES.json",
        &serde_json::json!({"rows": rows}).to_string(),
    );
    let std_src =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../tools/release/license-texts");
    let std_dst = fixture.root.join("tools/release/license-texts");
    std::fs::create_dir_all(&std_dst).unwrap();
    for entry in std::fs::read_dir(&std_src).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), std_dst.join(entry.file_name())).unwrap();
    }
    fixture
}

fn engine_notice(rows: &[&str]) -> String {
    let mut text = String::from("Third-party components in this fixture binary\n");
    for line in FONT_LINES {
        text.push_str(line);
        text.push('\n');
    }
    for line in NATIVE_LINES {
        text.push_str(line);
        text.push('\n');
    }
    text.push_str("--- crates linked into the release binary (generated)\n");
    for row in rows {
        text.push_str(row);
        text.push('\n');
    }
    text.push_str("--- end generated\nDevelopment tools\nnone\n");
    text
}

/// The table writer derives the engine-only closure from the live resolve:
/// shipped path crates become rows, unshipped lock rows stay listed.
#[test]
fn notice_write_engine_table_derives_the_fixture_closure() {
    let fixture = engine_fixture();
    let root = fixture.root.join("");
    let (code, log) = xtask(&[
        "check-notice",
        "--root",
        root.to_str().unwrap(),
        "--write-engine-table",
    ]);
    assert_eq!(code, 0, "{log}");
    let table = root.join("engine/third-party-licenses.json");
    let first = std::fs::read_to_string(&table).unwrap();
    let json: serde_json::Value = serde_json::from_str(&first).unwrap();
    assert_eq!(json["crates"].as_array().unwrap().len(), 1, "{first}");
    let row = &json["crates"][0];
    assert_eq!(row["name"], "obscura-fake", "{first}");
    assert_eq!(row["version"], "0.1.0", "{first}");
    assert_eq!(row["license"], "Apache-2.0", "{first}");
    assert_eq!(row["dir"], "vendor/obscura/crates/obscura-fake", "{first}");
    assert_eq!(row["texts"][0], "vendor/obscura/LICENSE", "{first}");
    assert_eq!(
        row["text_sha256"]["vendor/obscura/LICENSE"],
        sha256_hex(b"Apache License\nVersion 2.0\n"),
        "{first}"
    );
    assert_eq!(json["unshipped"][0]["name"], "dev-only-fake", "{first}");
    assert_eq!(json["unshipped"][0]["version"], "0.3.0", "{first}");
    assert_eq!(json["excluded"].as_array().unwrap().len(), 0, "{first}");
    let (code, log) = xtask(&[
        "check-notice",
        "--root",
        root.to_str().unwrap(),
        "--write-engine-table",
    ]);
    assert_eq!(code, 0, "{log}");
    let second = std::fs::read_to_string(&table).unwrap();
    assert_eq!(first, second, "the writer is deterministic");
}

/// The gate enforces the engine rows and the font lines like any crate:
/// a deleted row fails, a broken font text fails, a lock row outside the
/// table fails as stale.
#[test]
fn notice_enforces_fixture_engine_and_font_entries() {
    let fixture = engine_fixture();
    let root = fixture.root.join("");
    let root_arg = root.to_str().unwrap();
    let (code, log) = xtask(&["check-notice", "--root", root_arg, "--write-engine-table"]);
    assert_eq!(code, 0, "{log}");
    let notice = root.join("NOTICE");
    std::fs::write(&notice, engine_notice(&["obscura-fake 0.1.0 (Apache-2.0)"])).unwrap();
    let notice_arg = notice.to_str().unwrap();
    let (code, log) = xtask(&["check-notice", "--root", root_arg, "--notice", notice_arg]);
    assert_eq!(code, 0, "{log}");

    std::fs::write(&notice, engine_notice(&[])).unwrap();
    let (code, log) = xtask(&["check-notice", "--root", root_arg, "--notice", notice_arg]);
    assert_eq!(code, 1, "{log}");
    assert!(log.contains("notice_entry_missing"), "{log}");
    assert!(log.contains("obscura-fake"), "{log}");

    let mut redacted = engine_notice(&["obscura-fake 0.1.0 (Apache-2.0)"]);
    redacted = redacted.replace(&format!("{}\n", FONT_LINES[0]), "");
    std::fs::write(&notice, &redacted).unwrap();
    let (code, log) = xtask(&["check-notice", "--root", root_arg, "--notice", notice_arg]);
    assert_eq!(code, 1, "{log}");
    assert!(log.contains("DejaVu-Sans"), "{log}");

    std::fs::write(&notice, engine_notice(&["obscura-fake 0.1.0 (Apache-2.0)"])).unwrap();
    fixture.write("engine/licenses/LICENSE-DEJAVU", "junk\n");
    let (code, log) = xtask(&["check-notice", "--root", root_arg, "--notice", notice_arg]);
    assert_eq!(code, 1, "{log}");
    assert!(log.contains("notice_attribution_missing"), "{log}");

    fixture.write("engine/licenses/LICENSE-DEJAVU", &long_text(DEJAVU_MARKER));
    fixture.write(
        "engine/Cargo.lock",
        &format!("{ENGINE_LOCK}\n[[package]]\nname = \"new-crate\"\nversion = \"3.0.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n"),
    );
    let (code, log) = xtask(&["check-notice", "--root", root_arg, "--notice", notice_arg]);
    assert_eq!(code, 1, "{log}");
    assert!(log.contains("notice_engine_table_stale"), "{log}");
    assert!(log.contains("new-crate 3.0.0"), "{log}");
}

/// An engine-only crate whose sources are absent from the host still gets
/// its labelled block, marked so the release packaging refuses it.
#[test]
fn notice_texts_placeholder_marks_sources_missing_from_the_host() {
    let fixture = engine_fixture();
    let root = fixture.root.join("");
    let root_arg = root.to_str().unwrap();
    let obs_sha = sha256_hex(b"Apache License\nVersion 2.0\n");
    std::fs::write(
        root.join("engine/third-party-licenses.json"),
        format!("{{\"crates\": [{{\"name\": \"obscura-fake\", \"version\": \"0.1.0\", \"license\": \"Apache-2.0\", \"authors\": \"\", \"dir\": \"vendor/obscura/crates/obscura-fake\", \"texts\": [\"vendor/obscura/LICENSE\"], \"text_sha256\": {{\"vendor/obscura/LICENSE\": \"{obs_sha}\"}}}}, {{\"name\": \"dev-only-fake\", \"version\": \"0.3.0\", \"license\": \"MIT\", \"authors\": \"\", \"dir\": null}}], \"excluded\": [], \"unshipped\": []}}"),
    )
    .unwrap();
    let notice = root.join("NOTICE");
    std::fs::write(
        &notice,
        engine_notice(&[
            "obscura-fake 0.1.0 (Apache-2.0)",
            "dev-only-fake 0.3.0 (MIT)",
        ]),
    )
    .unwrap();
    let out = root.join("texts.txt");
    let (code, log) = xtask(&[
        "check-notice",
        "--root",
        root_arg,
        "--texts",
        out.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{log}");
    let texts = std::fs::read_to_string(&out).unwrap();
    assert!(texts.contains("dev-only-fake 0.3.0 (MIT)"), "{texts}");
    assert!(texts.contains("WEFTON-LICENSE-SOURCE-MISSING"), "{texts}");
}

/// An entry without a text is an entry with a reason: the texts render the
/// reason and keep exiting zero, but verification names it and refuses.
#[test]
fn notice_verify_texts_refuses_entries_without_texts() {
    let fixture = engine_fixture();
    let root = fixture.root.join("");
    let root_arg = root.to_str().unwrap();
    let (code, log) = xtask(&["check-notice", "--root", root_arg, "--write-engine-table"]);
    assert_eq!(code, 0, "{log}");
    let out = root.join("texts.txt");
    let (code, log) = xtask(&[
        "check-notice",
        "--root",
        root_arg,
        "--texts",
        out.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{log}");
    let (code, log) = xtask(&[
        "check-notice",
        "--root",
        root_arg,
        "--verify-texts",
        out.to_str().unwrap(),
    ]);
    assert_eq!(code, 1, "{log}");
    assert!(log.contains("FP16 3d2de1816307 (MIT)"), "{log}");
    assert!(log.contains("notice_text_missing"), "{log}");
}

/// Verification compares bytes with a fresh render: a stale, truncated or
/// foreign file is refused even when every entry has its text.
#[test]
fn notice_verify_texts_refuses_stale_files() {
    let fixture = engine_fixture();
    let root = fixture.root.join("");
    let root_arg = root.to_str().unwrap();
    let (code, log) = xtask(&["check-notice", "--root", root_arg, "--write-engine-table"]);
    assert_eq!(code, 0, "{log}");
    let out = root.join("texts.txt");
    std::fs::write(&out, "licence texts\n").unwrap();
    let (code, log) = xtask(&[
        "check-notice",
        "--root",
        root_arg,
        "--verify-texts",
        out.to_str().unwrap(),
    ]);
    assert_eq!(code, 1, "{log}");
    assert!(log.contains("stale, truncated or foreign"), "{log}");
}

/// A placeholder block is not a real text, whatever words stand in it:
/// verification names the crate alongside any entry without a text.
#[test]
fn notice_verify_texts_refuses_placeholders() {
    let fixture = engine_fixture();
    let root = fixture.root.join("");
    let root_arg = root.to_str().unwrap();
    let obs_sha = sha256_hex(b"Apache License\nVersion 2.0\n");
    std::fs::write(
        root.join("engine/third-party-licenses.json"),
        format!("{{\"crates\": [{{\"name\": \"obscura-fake\", \"version\": \"0.1.0\", \"license\": \"Apache-2.0\", \"authors\": \"\", \"dir\": \"vendor/obscura/crates/obscura-fake\", \"texts\": [\"vendor/obscura/LICENSE\"], \"text_sha256\": {{\"vendor/obscura/LICENSE\": \"{obs_sha}\"}}}}, {{\"name\": \"dev-only-fake\", \"version\": \"0.3.0\", \"license\": \"MIT\", \"authors\": \"\", \"dir\": null}}], \"excluded\": [], \"unshipped\": []}}"),
    )
    .unwrap();
    let out = root.join("texts.txt");
    let (code, log) = xtask(&[
        "check-notice",
        "--root",
        root_arg,
        "--texts",
        out.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{log}");
    let (code, log) = xtask(&[
        "check-notice",
        "--root",
        root_arg,
        "--verify-texts",
        out.to_str().unwrap(),
    ]);
    assert_eq!(code, 1, "{log}");
    assert!(log.contains("dev-only-fake 0.3.0 (MIT)"), "{log}");
    assert!(log.contains("FP16 3d2de1816307 (MIT)"), "{log}");
}

/// A changed word (or short text with a mismatched hash) in a vendored
/// licence file is refused by the engine table hash check.
#[test]
fn notice_refuses_changed_vendored_license_text() {
    let fixture = engine_fixture();
    let root = fixture.root.join("");
    let root_arg = root.to_str().unwrap();
    let (code, log) = xtask(&["check-notice", "--root", root_arg, "--write-engine-table"]);
    assert_eq!(code, 0, "{log}");
    let notice = root.join("NOTICE");
    std::fs::write(&notice, engine_notice(&["obscura-fake 0.1.0 (Apache-2.0)"])).unwrap();
    fixture.write(
        "vendor/obscura/LICENSE",
        "short words, no licence marker at all\n",
    );
    let (code, log) = xtask(&[
        "check-notice",
        "--root",
        root_arg,
        "--notice",
        notice.to_str().unwrap(),
    ]);
    assert_eq!(code, 1, "{log}");
    assert!(log.contains("notice_attribution_missing"), "{log}");
    assert!(log.contains("vendor/obscura/LICENSE"), "{log}");
    assert!(log.contains("sha256 mismatch"), "{log}");
}

/// Every crate that NOTICE lists has its licence text in the generated file.
#[test]
fn notice_texts_cover_every_listed_crate() {
    let dir = wefton_testkit::TempDir::new("wefton-notice-texts");
    let out = dir.join("texts.txt");
    let (code, log) = xtask(&["check-notice", "--texts", out.to_str().unwrap()]);
    assert_eq!(code, 0, "{log}");
    let texts = std::fs::read_to_string(&out).unwrap();
    let listed = std::fs::read_to_string(workspace_root().join("NOTICE")).unwrap();
    let block: Vec<&str> = listed
        .lines()
        .skip_while(|l| !l.starts_with("--- crates linked"))
        .skip(1)
        .take_while(|l| !l.starts_with("--- end generated"))
        .collect();
    assert!(block.len() > 100, "{}", block.len());
    let labels: std::collections::BTreeSet<&str> = texts.lines().collect();
    for line in block {
        assert!(labels.contains(line), "no licence text for {line}");
    }
}

#[test]
fn notice_texts_preserve_published_files_and_add_required_standards() {
    let fixture = Fixture::new(&[], "[]");
    let demo = wefton_testkit::TempDir::new("wefton-notice-external-demo");
    let root = fixture.root.to_str().unwrap();
    let wefton_manifest = fixture.root.join("crates/wefton/Cargo.toml");
    let wefton = std::fs::read_to_string(&wefton_manifest).unwrap();
    let demo_path = serde_json::to_string(demo.to_str().unwrap()).unwrap();
    std::fs::write(
        wefton_manifest,
        format!("{wefton}\n[dependencies]\ndemo = {{ path = {demo_path} }}\n"),
    )
    .unwrap();
    std::fs::create_dir(demo.join("src")).unwrap();
    std::fs::write(demo.join("src/lib.rs"), "").unwrap();
    let licence_dir = "tools/release/license-texts";
    let bsd2 = include_str!("../../tools/release/license-texts/BSD-2-Clause.txt");
    let bsd3 = include_str!("../../tools/release/license-texts/BSD-3-Clause.txt");
    fixture.write(&format!("{licence_dir}/BSD-2-Clause.txt"), bsd2);
    fixture.write(&format!("{licence_dir}/BSD-3-Clause.txt"), bsd3);
    let manifest = |id| {
        std::fs::write(
            demo.join("Cargo.toml"),
            format!(
                "[package]\nname = \"demo\"\nversion = \"1.0.0\"\nedition = \"2021\"\nlicense = \"{id}\"\n"
            ),
        )
        .unwrap();
    };
    let out = fixture.root.join("texts.txt");
    let run = |mode| xtask(&["check-notice", "--root", root, mode, out.to_str().unwrap()]);

    manifest("BSD-2-Clause AND BSD-3-Clause");
    let published = bsd3.replace('\n', "\r\n") + " \r\n";
    std::fs::write(demo.join("LICENSE"), &published).unwrap();
    let copyright = b"Copyright (c) 2004 Andr\xe9\r\n";
    std::fs::write(demo.join("COPYRIGHT"), copyright).unwrap();
    let (code, log) = run("--texts");
    assert_eq!(code, 0, "{log}");
    let notice = std::fs::read(&out).unwrap();
    for (name, bytes) in [
        ("BSD-2 standard", bsd2.as_bytes()),
        ("BSD-3 published", published.as_bytes()),
        ("copyright file", copyright.as_slice()),
    ] {
        assert!(
            notice.windows(bytes.len()).any(|window| window == bytes),
            "missing {name}"
        );
    }
    assert!(
        !notice
            .windows(bsd3.len())
            .any(|window| window == bsd3.as_bytes())
    );
    let (code, log) = run("--verify-texts");
    assert_eq!(code, 0, "{log}");

    manifest("MPL-1.1");
    std::fs::write(
        demo.join("LICENSE"),
        "Mozilla Public License 1.1\nPublished fixture text.\n",
    )
    .unwrap();
    let (code, log) = run("--texts");
    assert_eq!(code, 0, "{log}");
    let notice = std::fs::read(&out).unwrap();
    let annotation = b"text as published by the component: MPL-1.1";
    assert!(
        notice
            .windows(annotation.len())
            .any(|window| window == annotation)
    );
    let (code, log) = run("--verify-texts");
    assert_eq!(code, 0, "{log}");

    std::fs::remove_file(demo.join("LICENSE")).unwrap();
    let (code, log) = run("--texts");
    assert_eq!(code, 1, "{log}");
    assert!(
        log.contains("demo 1.0.0") && log.contains("MPL-1.1"),
        "{log}"
    );
    assert_eq!(std::fs::read(out).unwrap(), notice);
}

#[test]
fn notice_entry_rejects_oversized_tree_sitter_attribution_files() {
    let fixture = Fixture::new(&[], "[]");
    fixture.write(
        "NOTICE",
        &std::fs::read_to_string(workspace_root().join("NOTICE")).unwrap(),
    );
    let external = wefton_testkit::TempDir::new("wefton-notice-external-tree-sitter");
    std::fs::create_dir_all(external.join("src")).unwrap();
    std::fs::write(
        external.join("Cargo.toml"),
        "[package]\nname='tree-sitter'\nversion='0.1.0'\nedition='2021'\nlicense='MIT'\n",
    )
    .unwrap();
    std::fs::write(external.join("src/lib.rs"), "pub fn fixture() {}\n").unwrap();
    let dep = serde_json::to_string(external.to_str().unwrap()).unwrap();
    let manifest = fixture.root.join("crates/wefton/Cargo.toml");
    let mut original = std::fs::read_to_string(&manifest).unwrap();
    original.push_str(&format!(
        "\n[dependencies]\ntree-sitter = {{ path = {dep} }}\n"
    ));
    std::fs::write(manifest, original).unwrap();
    let license = "The MIT License\nPermission is hereby granted, free of charge\n";
    let notice = "tree-sitter 0.1.0\n";
    for target in [
        "crates/code-index/LICENSE-TREE-SITTER",
        "crates/code-index/NOTICE",
    ] {
        fixture.write("crates/code-index/LICENSE-TREE-SITTER", license);
        fixture.write("crates/code-index/NOTICE", notice);
        let prefix = if target.ends_with("NOTICE") {
            notice
        } else {
            license
        };
        fixture.write(target, &(prefix.to_owned() + &"x".repeat(1024 * 1024)));
        let (code, text) = xtask_env(
            &["check-notice", "--root", fixture.root.to_str().unwrap()],
            &[("CARGO_NET_OFFLINE", "true")],
        );
        assert_eq!(code, 1, "{text}");
        assert!(
            text.contains("notice_attribution_missing")
                && text.contains("file exceeds the read cap")
                && text.contains(target),
            "{target}: {text}"
        );
    }
}
