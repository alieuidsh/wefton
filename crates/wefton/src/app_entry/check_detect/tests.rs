use super::*;
use std::fs;
const NPM: &str = r#"{"scripts":{"test":"node --test"}}"#;
const UNIT: &str =
    "import unittest\nclass T(unittest.TestCase):\n    def test_ok(self): self.assertTrue(True)\n";

fn fixture(files: &[(&str, &str)], tools: impl Fn(&str) -> bool) -> scan::Scan {
    let root = tempfile::tempdir().unwrap();
    for (name, body) in files {
        let path = root.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap();
    let dir = pin_directory(&fs, &root.path().canonicalize().unwrap()).unwrap();
    let result = scan::find(dir.as_ref(), tools).unwrap();
    dir.close().unwrap();
    result
}

macro_rules! case {
    ($name:ident, $argv:expr, $( $file:literal => $body:expr ),+) => {
        #[test]
        fn $name() {
            let found=fixture(&[$(($file,$body)),+], |_|true);
            assert_eq!(found.definitions.len(),1);
            let JsonValue::Object(def)=&found.definitions["test"] else {panic!("no test")};
            let expected=JsonValue::Array($argv.iter().map(|w|JsonValue::String((*w).into())).collect());
            assert_eq!(def["argv"],expected);
            let tool=$argv[0];
            assert!(fixture(&[$(($file,$body)),+],|name|name!=tool).definitions.is_empty());
        }
    }
}
case!(npm,["npm","test"], "package.json"=>NPM);
case!(pnpm,["pnpm","test"], "package.json"=>NPM,"pnpm-lock.yaml"=>"lockfileVersion: '9.0'");
case!(yarn,["yarn","test"], "package.json"=>NPM,"yarn.lock"=>"");
case!(bun,["bun","run","test"], "package.json"=>NPM,"bun.lock"=>"{}");
case!(shell,["sh","./test.sh"], "test.sh"=>"test 1 = 1");
case!(cargo,["cargo","test","--offline"],"Cargo.toml"=>"[workspace]\n");
case!(cargo_locked,["cargo","test","--offline","--locked"], "Cargo.toml"=>"[workspace]\n","Cargo.lock"=>"version = 4");
case!(go,["go","test","./..."],"go.mod"=>"module example.com/local\n","main_test.go"=>"package main\nimport \"testing\"\nfunc TestOK(t *testing.T) {}");
case!(maven,["mvn","--offline","test"],"pom.xml"=>"<project><modelVersion>4.0.0</modelVersion><groupId>test</groupId><artifactId>demo</artifactId><version>1</version></project>");
case!(maven_wrapper,["sh","./mvnw","--offline","test"],"pom.xml"=>"<project><modelVersion>4.0.0</modelVersion><groupId>test</groupId><artifactId>demo</artifactId><version>1</version></project>","mvnw"=>"exec mvn \"$@\"");
case!(wrapper,["sh","./gradlew","--offline","test"],"build.gradle.kts"=>"plugins { java }","gradlew"=>"exec gradle \"$@\"");
case!(gradle,["gradle","--offline","test"],"build.gradle"=>"apply plugin: 'java'");
case!(make,["make","test"],"Makefile"=>".PHONY: test\ntest: input\n\tgrep ok input","input"=>"ok");
case!(just,["just","test"],"justfile"=>"test:\n    test 1 = 1");
case!(ctest,["ctest","--output-on-failure","--no-tests=error"],"CTestTestfile.cmake"=>"add_test(ok true)");
case!(cmake,["ctest","--build-and-test",".",".wefton-build","--build-generator","Unix Makefiles","--test-command","ctest","--output-on-failure","--no-tests=error"],"CMakeLists.txt"=>"cmake_minimum_required(VERSION 3.20)\nproject(ok NONE)\nenable_testing()\nadd_test(ok true)");
case!(dotnet,["dotnet","test","--no-restore"], "Test.csproj"=>r#"<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><IsTestProject>true</IsTestProject></PropertyGroup></Project>"#);
case!(composer,["composer","test"],"composer.json"=>r#"{"scripts":{"test":["php test.php"]}}"#,"test.php"=>"<?php exit(0);");
case!(bundler,["bundle","exec","rspec"], "Gemfile"=>"gem 'rspec'","spec/ok_spec.rb"=>"describe 'it' do\n it { expect(1).to eq(1) }\nend");
case!(rspec,["rspec"], "spec/ok_spec.rb"=>"describe 'it' do\n it { expect(1).to eq(1) }\nend");
case!(deno,["deno","test","--cached-only"],"deno.json"=>"{}","ok_test.ts"=>"Deno.test('ok', () => {});");
case!(tox,["tox"],"tox.ini"=>"[tox]\nenvlist = py\n[testenv]\ncommands = python -m unittest","test_sum.py"=>UNIT);
case!(pytest,["pytest"],"test_sum.py"=>"def test_sum(): assert 1+2 == 3");
case!(unittest,["python3","-m","unittest","discover"],"test_sum.py"=>UNIT);
case!(unittest_folder,["python3","-m","unittest","discover","-s","tests"],"tests/test_sum.py"=>UNIT);

const PLAIN: &str = "def test_sum(): assert 1+2 == 3\n";

fn only_argv(found: &scan::Scan, argv: &[&str]) {
    assert_eq!(found.definitions.len(), 1);
    let JsonValue::Object(definition) = &found.definitions["test"] else {
        panic!("no test check")
    };
    let expected = JsonValue::Array(
        argv.iter()
            .map(|word| JsonValue::String((*word).into()))
            .collect(),
    );
    assert_eq!(definition["argv"], expected);
}

#[test]
fn mixed_python_prefers_pytest() {
    let found = fixture(&[("test_plain.py", PLAIN), ("test_case.py", UNIT)], |_| {
        true
    });
    only_argv(&found, &["pytest"]);
}

#[test]
fn mixed_python_in_one_module_keeps_both_kinds() {
    let mixed = format!("{UNIT}def test_plain(): assert False\n");
    for (path, extra) in [
        ("test_mix.py", &[][..]),
        ("tests/test_mix.py", &["-s", "tests"][..]),
    ] {
        let files = [(path, mixed.as_str())];
        only_argv(&fixture(&files, |_| true), &["pytest"]);
        let fallback = fixture(&files, |name| name != "pytest");
        let mut command = vec!["python3", "-m", "unittest", "discover"];
        command.extend_from_slice(extra);
        only_argv(&fallback, &command);
        assert_eq!(fallback.missing, vec![("pytest", "pytest")]);
    }
}

#[test]
fn mixed_python_ignores_unittest_markers_without_methods() {
    let body = "\u{feff}async def  test_plain(): pass\n# unittest.TestCase";
    only_argv(&fixture(&[("test_async.py", body)], |_| true), &["pytest"]);
    assert!(
        fixture(&[("test_async.py", body)], |tool| tool != "pytest")
            .definitions
            .is_empty()
    );
}

#[test]
fn mixed_python_falls_back_to_unittest_without_pytest() {
    let found = fixture(
        &[("test_plain.py", PLAIN), ("test_case.py", UNIT)],
        |name| name != "pytest",
    );
    only_argv(&found, &["python3", "-m", "unittest", "discover"]);
    assert_eq!(found.missing, vec![("pytest", "pytest")]);
}

#[test]
fn no_invented_or_fallback_tests() {
    let found = fixture(
        &[
            (
                "Makefile",
                "test := nope\n# test:\ntest-all: test\n\ttest: no\ntest: # empty\n",
            ),
            ("justfile", "test := 'value'\ncheck: test\ntest:"),
            ("unit.test.ts", "test('test thing',()=>{})"),
            ("pyproject.toml", "[project]\nname = 'app'"),
            ("package.json", NPM),
            ("yarn.lock", ""),
            ("node_modules/unrelated/test.sh", "exit 0"),
            ("build/Makefile", "test:; true"),
            ("app.csproj", "<Project/>"),
        ],
        |t| t != "yarn",
    );
    assert!(found.definitions.is_empty());
    assert_eq!(found.missing, vec![("yarn.lock", "yarn")]);
}

/// Detection proposes a command and `checks set` accepts the same file: the
/// scan gate and the set gate agree tool by tool, on a machine that has the
/// tool. A case whose tool the host lacks is skipped, never failed.
#[test]
fn detected_rust_python_node_commands_are_accepted_by_checks_set() {
    // The Rust case needs the account's own toolchain: a test program
    // otherwise sees a made-up home without one.
    if wefton_testkit::made_up_home::rerun_in_account_home(
        "app_entry::check_detect::tests::detected_rust_python_node_commands_are_accepted_by_checks_set",
    ) {
        return;
    }
    // The gate detection scans with, written out so this test pins the
    // contract (proposed implies accepted) rather than the wiring.
    let available = |tool: &str| match tool {
        "cargo" => rust_toolchain_installed(),
        _ => image_provides(tool),
    };
    // Every command the catalog proposes for a Rust, Python or Node project,
    // each with the smallest fixture that proposes it.
    type ProjectCase<'a> = (&'a str, &'a [(&'a str, &'a str)], &'a str, &'a [&'a str]);
    let cases: &[ProjectCase<'_>] = &[
        (
            "rust",
            &[("Cargo.toml", "[workspace]\n")],
            "cargo",
            &["cargo", "test", "--offline"],
        ),
        (
            "rust-locked",
            &[
                ("Cargo.toml", "[workspace]\n"),
                ("Cargo.lock", "version = 4\n"),
            ],
            "cargo",
            &["cargo", "test", "--offline", "--locked"],
        ),
        (
            "python-tox",
            &[
                (
                    "tox.ini",
                    "[tox]\nenvlist = py\n[testenv]\ncommands = python -m unittest",
                ),
                ("test_sum.py", UNIT),
            ],
            "tox",
            &["tox"],
        ),
        (
            "python-pytest",
            &[("test_sum.py", PLAIN)],
            "pytest",
            &["pytest"],
        ),
        (
            "python-unittest",
            &[("test_sum.py", UNIT)],
            "python3",
            &["python3", "-m", "unittest", "discover"],
        ),
        (
            "python-tests-dir",
            &[("tests/test_sum.py", UNIT)],
            "python3",
            &["python3", "-m", "unittest", "discover", "-s", "tests"],
        ),
        (
            "node-npm",
            &[("package.json", NPM)],
            "npm",
            &["npm", "test"],
        ),
        (
            "node-pnpm",
            &[
                ("package.json", NPM),
                ("pnpm-lock.yaml", "lockfileVersion: '9.0'"),
            ],
            "pnpm",
            &["pnpm", "test"],
        ),
        (
            "node-yarn",
            &[("package.json", NPM), ("yarn.lock", "")],
            "yarn",
            &["yarn", "test"],
        ),
        (
            "node-bun",
            &[("package.json", NPM), ("bun.lock", "{}")],
            "bun",
            &["bun", "run", "test"],
        ),
    ];
    let mut ran = 0;
    for (tag, files, tool, command) in cases {
        if !available(tool) {
            eprintln!("skip {tag}: the host provides no {tool}");
            continue;
        }
        let found = fixture(files, available);
        assert_eq!(
            found.definitions.len(),
            1,
            "{tag}: detection proposes nothing although {tool} is available"
        );
        let JsonValue::Object(definition) = &found.definitions["test"] else {
            panic!("{tag}: detection wrote no object for the test check");
        };
        let expected = JsonValue::Array(
            command
                .iter()
                .map(|word| JsonValue::String((*word).into()))
                .collect(),
        );
        assert_eq!(definition["argv"], expected, "{tag}: wrong proposal");
        let mut entries = Vec::new();
        for (name, definition) in &found.definitions {
            let JsonValue::Object(definition) = definition else {
                panic!("{tag}: detection wrote no object for {name}");
            };
            let Some(JsonValue::Array(argv)) = definition.get("argv") else {
                panic!("{tag}: detection wrote no argv for {name}");
            };
            let words: Vec<String> = argv
                .iter()
                .map(|word| match word {
                    JsonValue::String(word) => format!("{word:?}"),
                    _ => panic!("{tag}: detection wrote a non-string word for {name}"),
                })
                .collect();
            entries.push(format!("{name:?}: {{\"argv\": [{}]}}", words.join(", ")));
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("checks.json");
        std::fs::write(&path, format!("{{{}}}", entries.join(", "))).unwrap();
        let mut policy = JsonValue::Object(BTreeMap::new());
        add_required_checks(&mut policy, &path).unwrap_or_else(|error| {
            panic!(
                "{tag}: checks set refused detection's file: {}",
                error.message
            )
        });
        ran += 1;
    }
    if ran == 0 {
        eprintln!("no case tool present; nothing to compare");
    }
}

#[test]
fn pnpm_workspace_without_packages_uses_documented_default() {
    let found = fixture(
        &[
            ("pnpm-lock.yaml", ""),
            ("pnpm-workspace.yaml", "catalog: {}"),
            ("app/package.json", NPM),
        ],
        |_| true,
    );
    let JsonValue::Object(definition) = &found.definitions["test-app"] else {
        panic!("expected a detected check");
    };
    assert_eq!(
        definition["argv"],
        JsonValue::Array(vec![
            JsonValue::String("pnpm".into()),
            JsonValue::String("test".into()),
        ])
    );
    assert!(
        include_str!("../../../../../docs/checks.md")
            .contains("Without a `packages` key, pnpm includes all scanned descendants.")
    );
}

#[test]
fn workspace_members_use_the_shared_lock_unless_they_have_their_own() {
    let files = [
        (
            "pnpm-workspace.yaml",
            "packages: ['packages/*', '!packages/legacy']",
        ),
        ("pnpm-lock.yaml", "lockfileVersion: '9.0'"),
        ("packages/app/package.json", NPM),
        ("packages/legacy/package.json", NPM),
        ("packages/other/package.json", NPM),
        ("packages/other/yarn.lock", ""),
        ("packages/separate/package.json", NPM),
        ("packages/separate/package-lock.json", ""),
        ("examples/app/package.json", NPM),
    ];
    let found = fixture(&files, |_| true);
    let tool = |name: &str| {
        let JsonValue::Object(def) = &found.definitions[name] else {
            panic!()
        };
        let JsonValue::Array(argv) = &def["argv"] else {
            panic!()
        };
        argv[0].clone()
    };
    assert_eq!(tool("test-packages-app"), JsonValue::String("pnpm".into()));
    assert_eq!(
        tool("test-packages-legacy"),
        JsonValue::String("npm".into())
    );
    assert_eq!(
        tool("test-packages-other"),
        JsonValue::String("yarn".into())
    );
    assert_eq!(
        tool("test-packages-separate"),
        JsonValue::String("npm".into())
    );
    assert_eq!(tool("test-examples-app"), JsonValue::String("npm".into()));
    let missing = fixture(&files, |name| name != "pnpm");
    assert!(!missing.definitions.contains_key("test-packages-app"));
    assert_eq!(missing.missing, vec![("pnpm-lock.yaml", "pnpm")]);
}

#[test]
fn nested_workspaces_respect_member_patterns_and_lock_boundaries() {
    for (lock, membership, tool) in [
        (
            "yarn.lock",
            r#"{"workspaces":{"packages":["./apps/*/"]}}"#,
            "yarn",
        ),
        ("bun.lock", r#"{"workspaces":["apps/*"]}"#, "bun"),
    ] {
        let found = fixture(
            &[
                ("pnpm-lock.yaml", ""),
                ("pnpm-workspace.yaml", "packages: ['**']"),
                (&format!("web/{lock}"), ""),
                ("web/package.json", membership),
                ("web/apps/ui/package.json", NPM),
                ("web/other/package.json", NPM),
            ],
            |name| name != tool,
        );
        assert_eq!(found.missing, vec![(lock, tool)]);
        assert_eq!(found.definitions.len(), 1);
        assert!(found.definitions.contains_key("test-web-other"));
    }
}

#[test]
fn workspace_globs_are_bounded_and_never_supply_command_text() {
    for yaml in [
        format!("packages: [{}]", "'*',".repeat(129)),
        format!("packages: ['{}']", "x".repeat(257)),
        "packages: ['[']".to_owned(),
    ] {
        let found = fixture(
            &[
                ("pnpm-lock.yaml", ""),
                ("pnpm-workspace.yaml", &yaml),
                ("app/package.json", NPM),
            ],
            |tool| tool == "pnpm",
        );
        assert!(found.incomplete);
        assert!(found.definitions.is_empty());
    }
}

#[test]
fn nested_collisions_and_check_limit() {
    let files: Vec<_> = (0..22).map(|i| format!("apps/ui {i}/test.sh")).collect();
    let mut cases: Vec<_> = files.iter().map(|s| (s.as_str(), "exit 0")).collect();
    cases.push(("apps/UI-1/test.sh", "exit 1"));
    let found = fixture(&cases, |_| true);
    assert_eq!(found.definitions.len(), 20);
    assert!(found.incomplete);
    assert!(found.definitions.contains_key("test-apps-ui-1-2"));
}
