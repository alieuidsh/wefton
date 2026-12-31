use std::path::PathBuf;

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
}

fn read_root(name: &str) -> String {
    let path = workspace_root().join(name);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

fn security_text() -> String {
    read_root("SECURITY.md")
}

#[test]
fn has_both_language_headings() {
    let text = security_text();
    assert!(
        text.lines().any(|line| line.trim() == "## EN"),
        "missing `## EN` heading in SECURITY.md"
    );
    assert!(
        text.lines()
            .any(|line| line.trim() == "## zh-TW（正體中文）"),
        "missing `## zh-TW（正體中文）` heading in SECURITY.md"
    );
}

#[test]
fn reporting_channel_is_private_with_exact_url() {
    let text = security_text();
    assert!(
        text.contains("https://github.com/alieuidsh/wefton/security/advisories/new"),
        "SECURITY.md must name the exact reporting URL \
         https://github.com/alieuidsh/wefton/security/advisories/new"
    );
    assert!(
        text.contains("Report a vulnerability"),
        "SECURITY.md must point at the Security tab \"Report a vulnerability\""
    );
    assert!(
        text.contains("private"),
        "EN section must say the report stays private"
    );
    assert!(
        text.contains("私下"),
        "zh-TW section must say the report stays 私下"
    );
}

#[test]
fn no_public_issue_or_secret_channel() {
    let text = security_text();
    for line in text.lines() {
        if line.contains("public issue") {
            assert!(
                ["Do not", "do not", "never", "not ", "n't ", "instead"]
                    .iter()
                    .any(|negation| line.contains(negation)),
                "line must not tell the reader to open a public issue: {line:?}"
            );
        }
        if line.contains("公開 issue") {
            assert!(
                ["請勿", "不要", "不可", "不得", "而非"]
                    .iter()
                    .any(|negation| line.contains(negation)),
                "line must not tell the reader to open a public issue: {line:?}"
            );
        }
        assert!(
            !line.contains('@'),
            "no e-mail address in SECURITY.md: {line:?}"
        );
    }
    assert!(
        !text.contains("signed"),
        "SECURITY.md must not promise signed binaries"
    );
    assert!(!text.contains("簽章"), "SECURITY.md must not promise 簽章");
}

#[test]
fn readmes_link_security() {
    for name in ["README.md", "README.zh-TW.md"] {
        let text = read_root(name);
        assert!(text.contains("SECURITY.md"), "{name} must link SECURITY.md");
    }
}

#[test]
fn independent_attestation_commands_pin_main_and_the_hosted_signer() {
    // (file, runtime list commands, release archive commands)
    for (name, lists, archives) in [
        ("README.md", 0, 0),
        ("README.zh-TW.md", 0, 0),
        ("INSTALL_FOR_AGENTS.md", 0, 0),
        ("SECURITY.md", 0, 0),
        ("docs/runtime-list-signing.md", 1, 0),
        ("docs/runtime-list-signing.zh-TW.md", 1, 0),
        ("docs/release-verification.md", 0, 1),
        ("docs/release-verification.zh-TW.md", 0, 1),
    ] {
        let text = read_root(name);
        let mut found = (0, 0);
        for (start, matched) in text.match_indices("gh attestation verify ") {
            let command = text[start..].split(['\n', '`']).next().unwrap();
            let subject = command[matched.len()..].split(' ').next().unwrap();
            // The list is signed on main. A release archive must come from the
            // version's tag: the workflow can also be run by hand on any branch.
            let (source, workflow) = match subject {
                "runtime-list.payload.json" => {
                    found.0 += 1;
                    ("refs/heads/main", "runtime-list.yml")
                }
                "wefton-<version>-x86_64-unknown-linux-gnu.tar.gz" => {
                    found.1 += 1;
                    ("refs/tags/v<version>", "release.yml")
                }
                "\"$F\"" => {
                    // Loop form: the fence iterates the three release files
                    // and pins the version's tag through $VERSION.
                    assert!(
                        text.contains("for F in \"$A\" install.sh runtime-list.json; do"),
                        "{name}: attestation loop must cover the archive, install.sh and runtime-list.json"
                    );
                    assert!(
                        text.contains("A=\"wefton-$VERSION-x86_64-unknown-linux-gnu.tar.gz\""),
                        "{name}: loop archive must be the versioned release name"
                    );
                    assert!(
                        text.contains("VERSION='<version>'"),
                        "{name}: loop version must be the placeholder the reader sets"
                    );
                    found.1 += 1;
                    ("\"refs/tags/v$VERSION\"", "release.yml")
                }
                other => panic!("{name}: nothing is known about {other}: {command}"),
            };
            for required in [
                "-R alieuidsh/wefton".to_string(),
                format!("--source-ref {source}"),
                "--deny-self-hosted-runners".to_string(),
                format!("--signer-workflow alieuidsh/wefton/.github/workflows/{workflow}"),
            ] {
                assert!(
                    format!(" {command} ").contains(&format!(" {required} ")),
                    "{name}: {command}"
                );
            }
            assert_eq!(
                command.matches("--source-ref").count(),
                1,
                "{name}: {command}"
            );
        }
        assert_eq!(found, (lists, archives), "{name}");
    }
}

#[test]
fn release_checklist_requires_upstream_trust_comparison() {
    let maintainers = read_root("docs/release-checklist.md");
    let checklist = maintainers.split_once("## Release checklist").unwrap().1;
    for required in [
        "network",
        "sigstore/root-signing",
        "targets/trusted_root.json",
        "upstream commit",
        "trust.rs",
        "Rekor log ID",
        "validity intervals",
    ] {
        assert!(checklist.contains(required), "{required}");
    }
    let source = read_root("crates/contracts/src/runtime_list/keyless/trust.rs");
    let provenance = source.split_once("\n\n").unwrap().0;
    for required in [
        "@sigstore/tuf 4.0.1",
        "trusted_root.json",
        "6494e21ea73fa7ee769f85f57d5a3e6a08725eae1e38c755fc3517c9e6bc0b66",
        "sigstore/root-signing",
    ] {
        assert!(provenance.contains(required), "{required}");
    }
}
