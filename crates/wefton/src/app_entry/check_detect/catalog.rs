//! A marker never supplies command text. Every argv here goes through the
//! same validator, private copy and offline sandbox as a report.
use std::collections::BTreeMap;
use std::path::Path;
use wefton_foundation::core_error::JsonValue;
use wefton_plugin_rules::manifest::{ManifestFormat, parse_manifest_text};

#[derive(Default)]
pub(super) struct Folder {
    pub files: BTreeMap<String, String>,
    pub python: Python,
    pub workspace_manager: Option<&'static str>,
}

#[derive(Default)]
pub(super) struct Python {
    /// A test outside unittest discovery, even in a TestCase module.
    pub plain: bool,
    pub unittest: bool,
    pub under_tests: bool,
}

impl Folder {
    fn has(&self, name: &str) -> bool {
        self.files.contains_key(name)
    }

    fn any(&self, names: &[&str]) -> bool {
        names.iter().any(|name| self.has(name))
    }

    fn text(&self, name: &str) -> &str {
        self.files.get(name).map_or("", String::as_str)
    }

    fn has_test_script(&self, file: &str) -> bool {
        let Ok(pkg) = serde_json::from_str::<serde_json::Value>(self.text(file)) else {
            return false;
        };
        let real = |script: &str| {
            let script = script.trim();
            !script.is_empty() && !script.contains("no test specified")
        };
        let test = &pkg["scripts"]["test"];
        test.as_str().is_some_and(real)
            || (file == "composer.json"
                && test.as_array().is_some_and(|commands| {
                    commands.iter().any(|cmd| cmd.as_str().is_some_and(real))
                }))
    }

    fn target(&self, names: &[&str], just: bool) -> bool {
        names.iter().any(|name| {
            let mut recipe = false;
            for raw in self.text(name).lines() {
                let line = raw.split('#').next().unwrap_or_default().trim_end();
                if line.is_empty() {
                    continue;
                }
                // Make needs a tab. Just accepts either kind of indentation.
                if line.starts_with('\t') || just && line.starts_with(' ') {
                    if recipe {
                        return true;
                    }
                    continue;
                }
                recipe = false;
                let Some((targets, rest)) = line.split_once(':') else {
                    continue;
                };
                let targets = targets.trim();
                let body = rest.trim_start_matches(':').trim_start();
                if body.starts_with('=') || targets.contains(['=', '$']) {
                    continue;
                }
                recipe = if just {
                    targets.trim_start_matches('@') == "test"
                } else {
                    targets.split_whitespace().any(|word| word == "test")
                };
                if recipe && !body.trim_start_matches(';').trim().is_empty() {
                    return true;
                }
            }
            false
        })
    }

    fn gradle(&self) -> bool {
        self.any(&[
            "build.gradle",
            "build.gradle.kts",
            "settings.gradle",
            "settings.gradle.kts",
        ])
    }

    pub(super) fn lock_manager(&self) -> Option<&'static str> {
        if self.has("pnpm-lock.yaml") {
            Some("pnpm")
        } else if self.has("yarn.lock") {
            Some("yarn")
        } else if self.any(&["bun.lock", "bun.lockb"]) {
            Some("bun")
        } else if self.any(&["package-lock.json", "npm-shrinkwrap.json"]) {
            Some("npm")
        } else {
            None
        }
    }

    fn manager(&self) -> &'static str {
        self.lock_manager()
            .or(self.workspace_manager)
            .unwrap_or("npm")
    }

    fn tox(&self) -> bool {
        self.has("tox.ini") || self.text("pyproject.toml").contains("[tool.tox")
    }

    fn pytest(&self) -> bool {
        self.has("pytest.ini")
            || self.text("pyproject.toml").contains("[tool.pytest")
            || self.text("setup.cfg").contains("[tool:pytest]")
            || self.python.plain
    }
}

/// Match only folders already visited by the bounded scan. A shared lock
/// applies to workspace members, not to every project below the lock.
pub(super) struct Workspace {
    include: globset::GlobSet,
    exclude: globset::GlobSet,
}

impl Workspace {
    pub fn from_lock(folder: &Folder, manager: &str) -> Result<Option<Self>, ()> {
        let (file, format, key) = match manager {
            "pnpm" => ("pnpm-workspace.yaml", ManifestFormat::Yaml, "packages"),
            "yarn" | "bun" => ("package.json", ManifestFormat::Json, "workspaces"),
            _ => return Ok(None),
        };
        let Some(text) = folder.files.get(file) else {
            return Ok(None);
        };
        let manifest = parse_manifest_text(text, format).map_err(|_| ())?;
        let groups = match &manifest {
            JsonValue::Object(fields) => fields.get(key),
            JsonValue::Null if manager == "pnpm" => None,
            _ => return Err(()),
        };
        let groups = match groups {
            Some(JsonValue::Object(fields)) if manager != "pnpm" => fields.get("packages"),
            other => other,
        };
        let all = [JsonValue::String("**".into())];
        let patterns = match groups {
            Some(JsonValue::Array(items)) if items.len() <= 128 => items.as_slice(),
            None if manager == "pnpm" => &all,
            None => return Ok(None),
            _ => return Err(()),
        };
        let mut include = globset::GlobSetBuilder::new();
        let mut exclude = globset::GlobSetBuilder::new();
        for pattern in patterns {
            let JsonValue::String(pattern) = pattern else {
                return Err(());
            };
            if pattern.len() > 256 {
                return Err(());
            }
            let (set, pattern) = match pattern.strip_prefix('!') {
                Some(rest) => (&mut exclude, rest),
                None => (&mut include, pattern.as_str()),
            };
            let pattern = pattern
                .strip_prefix("./")
                .unwrap_or(pattern)
                .trim_end_matches('/');
            set.add(
                globset::GlobBuilder::new(pattern)
                    .literal_separator(true)
                    .build()
                    .map_err(|_| ())?,
            );
        }
        Ok(Some(Self {
            include: include.build().map_err(|_| ())?,
            exclude: exclude.build().map_err(|_| ())?,
        }))
    }

    pub fn contains(&self, path: &Path) -> bool {
        self.include.is_match(path) && !self.exclude.is_match(path)
    }
}

pub(super) struct Rule {
    pub marker: &'static str,
    pub argv: &'static [&'static str],
    pub extra: &'static [&'static str],
    pub matches: fn(&Folder) -> bool,
}

macro_rules! rule {
    ($marker:literal, [$($word:literal),+], $matches:expr $(, $tool:literal)*) => {
        Rule { marker: $marker, argv: &[$($word),+], matches: $matches, extra: &[$($tool),*] }
    };
}

pub(super) const RULES: &[Rule] = &[
    rule!("package.json", ["npm", "test"], |f| f.manager() == "npm"
        && f.has_test_script("package.json")),
    rule!("pnpm-lock.yaml", ["pnpm", "test"], |f| f.manager()
        == "pnpm"
        && f.has_test_script("package.json")),
    rule!("yarn.lock", ["yarn", "test"], |f| f.manager() == "yarn"
        && f.has_test_script("package.json")),
    rule!("bun.lock", ["bun", "run", "test"], |f| f.manager() == "bun"
        && f.has_test_script("package.json")),
    rule!("test.sh", ["sh", "./test.sh"], |f| f.has("test.sh")),
    rule!("Cargo.toml", ["cargo", "test", "--offline"], |f| f
        .has("Cargo.toml")
        && !f.has("Cargo.lock")),
    rule!(
        "Cargo.lock",
        ["cargo", "test", "--offline", "--locked"],
        |f| f.has("Cargo.toml") && f.has("Cargo.lock")
    ),
    rule!("go.mod", ["go", "test", "./..."], |f| f.has("go.mod")),
    rule!(
        "mvnw",
        ["sh", "./mvnw", "--offline", "test"],
        |f| f.has("pom.xml") && f.has("mvnw"),
        "java"
    ),
    rule!("pom.xml", ["mvn", "--offline", "test"], |f| f
        .has("pom.xml")
        && !f.has("mvnw")),
    rule!(
        "gradlew",
        ["sh", "./gradlew", "--offline", "test"],
        |f| f.gradle() && f.has("gradlew"),
        "java"
    ),
    rule!("build.gradle", ["gradle", "--offline", "test"], |f| f
        .gradle()
        && !f.has("gradlew")),
    rule!("Makefile", ["make", "test"], |f| f
        .target(&["Makefile", "makefile", "GNUmakefile"], false)),
    rule!("justfile", ["just", "test"], |f| f
        .target(&["justfile", "Justfile", ".justfile"], true)),
    rule!(
        "CTestTestfile.cmake",
        ["ctest", "--output-on-failure", "--no-tests=error"],
        |f| f.has("CTestTestfile.cmake")
    ),
    rule!(
        "CMakeLists.txt",
        [
            "ctest",
            "--build-and-test",
            ".",
            ".wefton-build",
            "--build-generator",
            "Unix Makefiles",
            "--test-command",
            "ctest",
            "--output-on-failure",
            "--no-tests=error"
        ],
        |f| {
            !f.has("CTestTestfile.cmake")
                && f.text("CMakeLists.txt").lines().any(|line| {
                    let line = line.trim_start().to_ascii_lowercase();
                    ["add_test", "enable_testing", "include(ctest)"]
                        .iter()
                        .any(|m| line.starts_with(m))
                })
        },
        "cmake",
        "make"
    ),
    rule!(".NET", ["dotnet", "test", "--no-restore"], |f| f
        .files
        .iter()
        .any(|(name, body)| {
            name.ends_with(".sln")
                || name.ends_with(".slnx")
                || (name.ends_with(".csproj")
                    || name.ends_with(".fsproj")
                    || name.ends_with(".vbproj"))
                    && (body.contains("Microsoft.NET.Test.Sdk")
                        || body.contains("<IsTestProject>true"))
        })),
    rule!("composer.json", ["composer", "test"], |f| f
        .has_test_script("composer.json")),
    rule!("Gemfile", ["bundle", "exec", "rspec"], |f| f.has("Gemfile")
        && (f.has(".rspec") || f.has("spec/"))),
    rule!("RSpec", ["rspec"], |f| !f.has("Gemfile")
        && (f.has(".rspec") || f.has("spec/"))),
    rule!("Deno", ["deno", "test", "--cached-only"], |f| f.any(&[
        "deno.json",
        "deno.jsonc",
        "deno.lock"
    ]) || f
        .files
        .keys()
        .any(|name| ["_test.ts", "_test.js", ".test.ts", ".test.js"]
            .iter()
            .any(|suffix| name.ends_with(suffix))
            && f.text(name).contains("Deno.test("))),
    rule!("tox.ini", ["tox"], |f| f.tox()),
    rule!("pytest", ["pytest"], |f| !f.tox() && f.pytest()),
    rule!(
        "unittest",
        ["python3", "-m", "unittest", "discover"],
        |f| !f.tox() && f.python.unittest && !f.python.under_tests
    ),
    rule!(
        "tests/",
        ["python3", "-m", "unittest", "discover", "-s", "tests"],
        |f| !f.tox() && f.python.unittest && f.python.under_tests
    ),
];
