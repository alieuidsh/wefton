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
