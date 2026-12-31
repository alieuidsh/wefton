//! Where the person's sign-in for a runtime lies: the one function every
//! consumer asks.
//!
//! For each runtime the folder and the files come from the vendor's own
//! rule over the person's environment: the `XDG_CONFIG_HOME` /
//! `XDG_DATA_HOME` bases for Meta, the vendor's own variable otherwise,
//! else the default under the home. Exactly one place is right: when the
//! variable names a folder, the home default is not also used. The same
//! function serves the login masks, `wefton home open` and its refusal,
//! what is bound into a turn, and the health, doctor, setup and login
//! lookups, so they can never disagree about where a sign-in is.
//!
//! 一個函式說出使用者的登入資料在哪裡：每個運行環境依廠商自己的規則，
//! 從使用者的環境變數決定資料夾與檔案；所有取用者都問它，不會各說各話。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The person's folder variables that move a sign-in. Each is `None`
/// where unset, empty or relative: the home-joined default holds then,
/// as the vendors fall back themselves.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PersonVars {
    /// `XDG_CONFIG_HOME`: the Meta sign-in base.
    pub config_home: Option<PathBuf>,
    /// `XDG_DATA_HOME`: the Meta catalogue base.
    pub data_home: Option<PathBuf>,
    /// `CODEX_HOME`: the whole Codex login folder.
    pub codex_home: Option<PathBuf>,
    /// `GROK_HOME`: the whole Grok login folder.
    pub grok_home: Option<PathBuf>,
    /// `COPILOT_HOME`: the whole Copilot login folder.
    pub copilot_home: Option<PathBuf>,
    /// `GEMINI_HOME`: the Antigravity login folder itself.
    pub gemini_home: Option<PathBuf>,
    /// `CURSOR_CONFIG_DIR`: the Cursor config folder.
    pub cursor_config_dir: Option<PathBuf>,
}

impl PersonVars {
    /// No variable names a folder: every default under the home holds.
    /// A chosen failover account resolves with this, so nothing of the
    /// person's ambient environment is mixed into its login.
    pub const fn none() -> Self {
        Self {
            config_home: None,
            data_home: None,
            codex_home: None,
            grok_home: None,
            copilot_home: None,
            gemini_home: None,
            cursor_config_dir: None,
        }
    }

    fn folder(vars: &BTreeMap<String, String>, name: &str) -> Option<PathBuf> {
        vars.get(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    }

    /// The variables from an explicit environment map. The names come
    /// from the one daemon list, first seven in field order, so the
    /// daemon start and this reader can never disagree about what moves
    /// a sign-in (pinned by `constant_names_from_map_reads`).
    pub fn from_map(vars: &BTreeMap<String, String>) -> Self {
        use wefton_contracts::child_env::PERSON_FOLDER_VAR_NAMES as NAMES;
        Self {
            config_home: Self::folder(vars, NAMES[0]),
            data_home: Self::folder(vars, NAMES[1]),
            codex_home: Self::folder(vars, NAMES[2]),
            grok_home: Self::folder(vars, NAMES[3]),
            copilot_home: Self::folder(vars, NAMES[4]),
            gemini_home: Self::folder(vars, NAMES[5]),
            cursor_config_dir: Self::folder(vars, NAMES[6]),
        }
    }
}

/// One sign-in file of the person, or a sign-in folder like a model
/// catalogue. Only these are ever bound into a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignInPath {
    /// Absolute path of the file (or folder).
    pub path: PathBuf,
    /// Whether it is a folder rather than a file.
    pub directory: bool,
}

/// One folder that holds a runtime's sign-in for the person, and the
/// sign-in files in it. Masks cover the whole folder; binds carry only
/// the named files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonSignIn {
    /// Absolute path of the login folder.
    pub folder: PathBuf,
    /// The sign-in files (or folders) inside it.
    pub files: Vec<SignInPath>,
}

/// The person's sign-in places for `runtime` under `home` with `vars`,
/// by the vendor's own rule. Empty for a runtime without a person
/// login, or when no home can be named.
pub fn person_sign_ins(runtime: &str, home: &Path, vars: &PersonVars) -> Vec<PersonSignIn> {
    if !home.is_absolute() {
        return Vec::new();
    }
    let file = |folder: &Path, name: &str| SignInPath {
        path: folder.join(name),
        directory: false,
    };
    let folder = |parent: &Path, name: &str| SignInPath {
        path: parent.join(name),
        directory: true,
    };
    let at = |base: PathBuf, files: Vec<SignInPath>| PersonSignIn {
        folder: base,
        files,
    };
    let base = |named: &Option<PathBuf>, default: &Path| {
        named.clone().unwrap_or_else(|| home.join(default))
    };
    match wefton_contracts::runtime_list::aliases::canonical_runtime_id(runtime).as_str() {
        "openai.codex" => {
            let dir = base(&vars.codex_home, Path::new(".codex"));
            vec![at(dir.clone(), vec![file(&dir, "auth.json")])]
        }
        "meta.muse" => {
            let config = base(&vars.config_home, Path::new(".config")).join("muse");
            let data = base(&vars.data_home, Path::new(".local/share")).join("muse");
            vec![
                at(config.clone(), vec![file(&config, "auth.json")]),
                at(data.clone(), vec![folder(&data, "model-catalog")]),
            ]
        }
        "xai.grok" => {
            let dir = base(&vars.grok_home, Path::new(".grok"));
            vec![at(dir.clone(), vec![file(&dir, "auth.json")])]
        }
        "github.copilot" => {
            let dir = base(&vars.copilot_home, Path::new(".copilot"));
            vec![at(
                dir.clone(),
                ["config.json", "hosts.json", "apps.json"]
                    .into_iter()
                    .map(|name| file(&dir, name))
                    .collect(),
            )]
        }
        "google.agy" => {
            let dir = base(&vars.gemini_home, Path::new(".gemini/antigravity-cli"));
            vec![at(
                dir.clone(),
                [
                    "antigravity-oauth-token-unified",
                    "antigravity-oauth-token-unified-session",
                ]
                .into_iter()
                .map(|name| file(&dir, name))
                .collect(),
            )]
        }
        "cursor.cursor" => {
            let dir = base(&vars.cursor_config_dir, Path::new(".config/cursor"));
            vec![at(dir.clone(), vec![file(&dir, "auth.json")])]
        }
        _ => Vec::new(),
    }
}

/// The trailing two components of a runtime's sign-in files under the home
/// defaults, for recognizing a login bind whose base folder differs per
/// person (a custom XDG base or vendor variable keeps the tail: the Meta
/// tail is `muse/auth.json` under any base). Derived from
/// [`person_sign_ins`], so the matcher cannot drift from the declaration.
pub fn login_tails(runtime: &str) -> Vec<PathBuf> {
    let probe = Path::new("/login-tail-probe");
    person_sign_ins(runtime, probe, &PersonVars::none())
        .into_iter()
        .flat_map(|place| place.files)
        .filter_map(|file| {
            let mut parts: Vec<_> = file.path.components().rev().take(2).collect();
            if parts.len() != 2 {
                return None;
            }
            parts.reverse();
            Some(parts.into_iter().collect())
        })
        .collect()
}

/// Wefton's own sign-in store for one built-in runtime inside a data folder:
/// `<data_dir>/logins/<canonical_runtime>/`. Never touches the person's own
/// terminal sign-in or `$HOME`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WeftonLogin {
    /// `<data_dir>/logins/<canonical_runtime>/` (mode `0700`).
    pub dir: PathBuf,
    /// Sign-in files (and folders, e.g. Muse's `model-catalog`) inside `dir`.
    pub files: Vec<SignInPath>,
    /// Environment variables passed to the vendor CLI for login, logout,
    /// renewal, probes, and turns so credentials stay in `dir` and away from
    /// the system keyring.
    pub env: BTreeMap<String, String>,
}

/// Resolve wefton's own sign-in store for `runtime` inside `data_dir`.
///
/// Returns `None` when `data_dir` is relative or `runtime` is not one of the
/// five built-in vendors (`openai.codex`, `meta.muse`, `xai.grok`,
/// `github.copilot`, `google.agy`). Aliases are canonicalized first.
pub fn wefton_login(runtime: &str, data_dir: &Path) -> Option<WeftonLogin> {
    if !data_dir.is_absolute() {
        return None;
    }
    let canonical = wefton_contracts::runtime_list::aliases::canonical_runtime_id(runtime);
    let dir = data_dir.join("logins").join(&canonical);
    let file = |folder: &Path, name: &str| SignInPath {
        path: folder.join(name),
        directory: false,
    };
    let folder = |parent: &Path, name: &str| SignInPath {
        path: parent.join(name),
        directory: true,
    };
    let env_map = |pairs: &[(&str, String)]| -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect()
    };
    let dir_str = || dir.to_string_lossy().into_owned();
    match canonical.as_str() {
        "openai.codex" => Some(WeftonLogin {
            files: vec![file(&dir, "auth.json")],
            env: env_map(&[("CODEX_HOME", dir_str())]),
            dir,
        }),
        "meta.muse" => {
            let cfg = dir.join("muse");
            Some(WeftonLogin {
                files: vec![file(&cfg, "auth.json"), folder(&cfg, "model-catalog")],
                env: env_map(&[("XDG_CONFIG_HOME", dir_str()), ("XDG_DATA_HOME", dir_str())]),
                dir,
            })
        }
        "xai.grok" => Some(WeftonLogin {
            files: vec![file(&dir, "auth.json")],
            env: env_map(&[("GROK_HOME", dir_str())]),
            dir,
        }),
        "github.copilot" => Some(WeftonLogin {
            files: ["config.json", "hosts.json", "apps.json"]
                .into_iter()
                .map(|name| file(&dir, name))
                .collect(),
            env: env_map(&[("COPILOT_HOME", dir_str())]),
            dir,
        }),
        "google.agy" => Some(WeftonLogin {
            files: [
                "antigravity-oauth-token-unified",
                "antigravity-oauth-token-unified-session",
            ]
            .into_iter()
            .map(|name| file(&dir, name))
            .collect(),
            // Tried with the real 1.5.30: only the home folder decides.
            env: env_map(&[("HOME", dir.join("home").to_string_lossy().into_owned())]),
            dir,
        }),
        _ => None,
    }
}

/// Wefton's own sign-in folder for `runtime` inside `data_dir`.
pub fn wefton_login_dir(runtime: &str, data_dir: &Path) -> Option<PathBuf> {
    wefton_login(runtime, data_dir).map(|login| login.dir)
}

/// The non-directory sign-in files for `runtime` inside `data_dir`.
pub fn wefton_login_files(runtime: &str, data_dir: &Path) -> Vec<PathBuf> {
    wefton_login(runtime, data_dir)
        .into_iter()
        .flat_map(|login| login.files)
        .filter(|entry| !entry.directory)
        .map(|entry| entry.path)
        .collect()
}

/// The primary sign-in file for `runtime` inside `data_dir`.
pub fn wefton_login_primary_file(runtime: &str, data_dir: &Path) -> Option<PathBuf> {
    wefton_login_files(runtime, data_dir).into_iter().next()
}

/// How much home a host-side (unsandboxed) vendor-program start needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VendorHomeNeed {
    /// The start signs in, out, or renews: the vendor program reads
    /// and writes wefton's own `<data_dir>/logins/<vendor>/` store,
    /// with a home of its own (`<store>/home`, XDG bases below it)
    /// for what it writes besides its variable (agy: everything, via
    /// wefton's link; Grok's `runtime/`, Copilot's package cache).
    OwnSignIn,
    /// The start needs no sign-in (version, help, models without an
    /// account): an empty throw-away home, removed when the prepared
    /// environment drops. Nothing of the person's home is visible.
    Throwaway,
}

/// Environment prepared by [`prepare_vendor_host_env`] for one host-side
/// vendor-program start. Every such start in every crate goes through
/// that one function; no place builds this environment by itself.
/// Dropping it removes a throw-away home.
///
/// The ports layer stays pure: the directory mechanics live in
/// `wefton-foundation`.
pub struct PreparedVendorHostEnv {
    /// Variables to set on the child's environment.
    pub env: BTreeMap<String, String>,
    /// Variables to remove from the child's environment first.
    pub remove: Vec<String>,
    // Only dropped, never read: dropping removes a throw-away home.
    #[allow(dead_code)]
    guard: Option<wefton_foundation::signin_home::ThrowawayHome>,
}

impl PreparedVendorHostEnv {
    /// Applies the overlay to a child environment map.
    pub fn apply_to_map(&self, map: &mut BTreeMap<String, String>) {
        for key in &self.remove {
            map.remove(key);
        }
        for (key, value) in &self.env {
            map.insert(key.clone(), value.clone());
        }
    }
}

/// Variables of the person that move a vendor's files: never
/// inherited by a host-side vendor start. The first ten are the one
/// daemon list ([`wefton_contracts::child_env::PERSON_FOLDER_VAR_NAMES`],
/// pinned by `remove_covers_the_daemon_list`); the last two move a
/// vendor's files too. `XDG_RUNTIME_DIR` stays out: no vendor start
/// has a named reason for the person's session socket directory.
pub const VENDOR_HOST_REMOVE: [&str; 12] = [
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "CODEX_HOME",
    "GROK_HOME",
    "COPILOT_HOME",
    "GEMINI_HOME",
    "CURSOR_CONFIG_DIR",
    "XDG_STATE_HOME",
    "XDG_CACHE_HOME",
    "XDG_RUNTIME_DIR",
    "PI_CODING_AGENT_DIR",
    "AGY_CLI_FORCE_FILE_TOKEN_STORAGE",
];

/// Vendor folder variables that must never leak the person's own
/// folders into a throw-away start: the same table every host-side
/// vendor start uses.
pub const THROWAWAY_REMOVE: [&str; 12] = VENDOR_HOST_REMOVE;

/// What a vendor program must never start itself: a browser under a
/// home of wefton's own would open an empty profile. Every host-side
/// vendor start points `BROWSER` here instead; wefton prints the link
/// line itself, so the person opens the real link in their browser.
pub const HARMLESS_BROWSER: &str = "/bin/true";

/// The XDG bases below a home of wefton's own, one table for every
/// vendor and both needs. Where the vendor's own store needs another
/// value (Muse's sign-in bases), that value wins over this table.
const OWN_XDG_BELOW_HOME: [(&str, &str); 4] = [
    ("XDG_CONFIG_HOME", ".config"),
    ("XDG_DATA_HOME", ".local/share"),
    ("XDG_CACHE_HOME", ".cache"),
    ("XDG_STATE_HOME", ".local/state"),
];

/// Symlinks a vendor's own home needs into its store, one table (no
/// per-vendor branch): (runtime, dir below the home, link, target).
/// Only agy: the real agy knows no folder variable and always reads
/// below `$HOME/.gemini/antigravity-cli`, so that path is wefton's
/// link into `<data_dir>/logins/google.agy/`.
const OWN_HOME_LINKS: [(&str, &str, &str, &str); 1] =
    [("google.agy", ".gemini", "antigravity-cli", "../..")];

/// Prepares the environment of one host-side (unsandboxed) start of a
/// vendor program, from the vendor facts table ([`wefton_login`]).
/// `data_dir` must be absolute. Fails closed: an unknown runtime or a
/// relative `data_dir` is an error, never the person's home.
pub fn prepare_vendor_host_env(
    runtime: &str,
    data_dir: &Path,
    need: VendorHomeNeed,
) -> std::io::Result<PreparedVendorHostEnv> {
    if !data_dir.is_absolute() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "vendor host start needs an absolute data dir",
        ));
    }
    if need == VendorHomeNeed::Throwaway {
        let home = wefton_foundation::signin_home::make_throwaway_home(data_dir, "vendor-home")?;
        let env = vendor_home_env(home.path(), &BTreeMap::new());
        return Ok(PreparedVendorHostEnv {
            env,
            remove: VENDOR_HOST_REMOVE
                .iter()
                .map(|name| name.to_string())
                .collect(),
            guard: Some(home),
        });
    }
    let Some(own) = wefton_login(runtime, data_dir) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("no own sign-in store for runtime {runtime}"),
        ));
    };
    let home = own.dir.join("home");
    wefton_foundation::signin_home::ensure_private_dir(data_dir, &home)?;
    let canonical = wefton_contracts::runtime_list::aliases::canonical_runtime_id(runtime);
    for (row, below, link, target) in OWN_HOME_LINKS {
        if row == canonical {
            ensure_own_link(data_dir, &home.join(below), link, Path::new(target))?;
        }
    }
    Ok(PreparedVendorHostEnv {
        env: vendor_home_env(&home, &own.env),
        remove: VENDOR_HOST_REMOVE
            .iter()
            .map(|name| name.to_string())
            .collect(),
        guard: None,
    })
}

/// One rule for all five vendors and pi, both needs: `HOME` is a
/// folder of wefton's own, the XDG bases sit below it, the vendor's
/// own store values win where they name another folder (Muse's
/// sign-in bases), and no vendor program starts a browser itself.
fn vendor_home_env(home: &Path, store: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    env.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
    for (name, below) in OWN_XDG_BELOW_HOME {
        env.insert(
            name.to_owned(),
            home.join(below).to_string_lossy().into_owned(),
        );
    }
    env.insert("BROWSER".to_owned(), HARMLESS_BROWSER.to_owned());
    for (name, value) in store {
        env.insert(name.clone(), value.clone());
    }
    env
}

#[cfg(unix)]
fn ensure_own_link(
    data_dir: &Path,
    dir: &Path,
    link_name: &str,
    target: &Path,
) -> std::io::Result<()> {
    wefton_foundation::signin_home::ensure_dir_and_own_link(data_dir, dir, link_name, target)
}

/// Outside unix there is no symlink for agy's home: the own-sign-in
/// start is refused, never run with the person's home.
#[cfg(not(unix))]
fn ensure_own_link(
    _data_dir: &Path,
    _dir: &Path,
    _link_name: &str,
    _target: &Path,
) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "agy own home needs unix",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(pairs: &[(&str, &str)]) -> PersonVars {
        PersonVars::from_map(
            &pairs
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect(),
        )
    }

    #[test]
    fn every_runtime_has_exactly_one_place() {
        let home = Path::new("/test-home/u");
        // Defaults under the home.
        let empty = PersonVars::none();
        assert_eq!(
            person_sign_ins("openai.codex", home, &empty)[0].files[0].path,
            PathBuf::from("/test-home/u/.codex/auth.json")
        );
        assert_eq!(
            person_sign_ins("meta.muse", home, &empty)
                .iter()
                .flat_map(|place| place.files.iter().map(|file| file.path.clone()))
                .collect::<Vec<_>>(),
            vec![
                PathBuf::from("/test-home/u/.config/muse/auth.json"),
                PathBuf::from("/test-home/u/.local/share/muse/model-catalog"),
            ]
        );
        assert_eq!(
            person_sign_ins("xai.grok", home, &empty)[0].files[0].path,
            PathBuf::from("/test-home/u/.grok/auth.json")
        );
        assert_eq!(
            person_sign_ins("github.copilot", home, &empty)[0].files[0].path,
            PathBuf::from("/test-home/u/.copilot/config.json")
        );
        assert_eq!(
            person_sign_ins("google.agy", home, &empty)[0].folder,
            PathBuf::from("/test-home/u/.gemini/antigravity-cli")
        );
        assert_eq!(
            person_sign_ins("cursor.cursor", home, &empty)[0].files[0].path,
            PathBuf::from("/test-home/u/.config/cursor/auth.json")
        );
        // A set variable moves the place; the home default is not also used.
        let moved = vars(&[
            ("XDG_CONFIG_HOME", "/x/cfg"),
            ("XDG_DATA_HOME", "/x/data"),
            ("CODEX_HOME", "/x/codex"),
            ("GROK_HOME", "/x/grok"),
            ("COPILOT_HOME", "/x/copilot"),
            ("GEMINI_HOME", "/x/agy"),
            ("CURSOR_CONFIG_DIR", "/x/cursor"),
        ]);
        for (runtime, want) in [
            ("openai.codex", "/x/codex/auth.json"),
            ("meta.muse", "/x/cfg/muse/auth.json"),
            ("xai.grok", "/x/grok/auth.json"),
            ("github.copilot", "/x/copilot/config.json"),
            ("google.agy", "/x/agy/antigravity-oauth-token-unified"),
            ("cursor.cursor", "/x/cursor/auth.json"),
        ] {
            let paths: Vec<PathBuf> = person_sign_ins(runtime, home, &moved)
                .into_iter()
                .flat_map(|place| {
                    std::iter::once(place.folder)
                        .chain(place.files.into_iter().map(|file| file.path))
                })
                .collect();
            assert!(
                paths.iter().any(|path| path == &PathBuf::from(want)),
                "{runtime}: {paths:?}"
            );
            assert!(
                paths.iter().all(|path| !path.starts_with("/test-home/u")),
                "{runtime}: the home default must not also be used: {paths:?}"
            );
        }
        // Meta's catalogue follows the data base alone.
        assert_eq!(
            person_sign_ins("meta.muse", home, &moved)[1].files[0].path,
            PathBuf::from("/x/data/muse/model-catalog")
        );
    }

    #[test]
    fn relative_and_empty_values_fall_back_to_home() {
        let home = Path::new("/test-home/u");
        let odd = vars(&[
            ("XDG_CONFIG_HOME", "relative/cfg"),
            ("XDG_DATA_HOME", ""),
            ("CODEX_HOME", "."),
        ]);
        assert_eq!(odd.config_home, None);
        assert_eq!(odd.data_home, None);
        assert_eq!(odd.codex_home, None);
        assert_eq!(
            person_sign_ins("meta.muse", home, &odd)[0].files[0].path,
            PathBuf::from("/test-home/u/.config/muse/auth.json")
        );
        assert_eq!(
            person_sign_ins("openai.codex", home, &odd)[0].files[0].path,
            PathBuf::from("/test-home/u/.codex/auth.json")
        );
    }

    #[test]
    fn constant_names_from_map_reads() {
        use wefton_contracts::child_env::PERSON_FOLDER_VAR_NAMES as NAMES;
        // Each name alone: exactly the first seven move a field, each a
        // different one, in field order; the last three never do. The
        // daemon passes the whole list, this reader the first seven.
        let mut seen = [false; 7];
        for (at, name) in NAMES.iter().enumerate() {
            let got = vars(&[(*name, "/x/only")]);
            let fields = [
                &got.config_home,
                &got.data_home,
                &got.codex_home,
                &got.grok_home,
                &got.copilot_home,
                &got.gemini_home,
                &got.cursor_config_dir,
            ];
            let set: Vec<usize> = fields
                .iter()
                .enumerate()
                .filter(|(_, field)| field.is_some())
                .map(|(index, _)| index)
                .collect();
            if at < 7 {
                assert_eq!(set, [at], "{name} must move field {at} alone");
                seen[at] = true;
            } else {
                assert!(set.is_empty(), "{name} must move no field");
            }
        }
        assert!(seen.iter().all(|set| *set));
    }

    #[test]
    fn unknown_runtimes_and_relative_homes_have_no_place() {
        let home = Path::new("/test-home/u");
        assert!(person_sign_ins("pi.pi", home, &PersonVars::none()).is_empty());
        assert!(person_sign_ins("made.up", home, &PersonVars::none()).is_empty());
        assert!(
            person_sign_ins(
                "openai.codex",
                Path::new("relative/home"),
                &PersonVars::none()
            )
            .is_empty()
        );
    }

    #[test]
    fn wefton_login_isolates_all_five_vendors_per_data_dir() {
        let data_a = Path::new("/tmp/wefton-data-a");
        let data_b = Path::new("/tmp/wefton-data-b");
        for (alias, canonical, rel_primary, env_key, expected_val) in [
            (
                "codex",
                "openai.codex",
                "logins/openai.codex/auth.json",
                "CODEX_HOME",
                "/tmp/wefton-data-a/logins/openai.codex",
            ),
            (
                "muse",
                "meta.muse",
                "logins/meta.muse/muse/auth.json",
                "XDG_CONFIG_HOME",
                "/tmp/wefton-data-a/logins/meta.muse",
            ),
            (
                "grok",
                "xai.grok",
                "logins/xai.grok/auth.json",
                "GROK_HOME",
                "/tmp/wefton-data-a/logins/xai.grok",
            ),
            (
                "copilot",
                "github.copilot",
                "logins/github.copilot/config.json",
                "COPILOT_HOME",
                "/tmp/wefton-data-a/logins/github.copilot",
            ),
            (
                concat!("ag", "y"),
                "google.agy",
                "logins/google.agy/antigravity-oauth-token-unified",
                "HOME",
                "/tmp/wefton-data-a/logins/google.agy/home",
            ),
        ] {
            let a = wefton_login(alias, data_a).expect("alias resolves");
            let a_canon = wefton_login(canonical, data_a).expect("canonical resolves");
            let b = wefton_login(canonical, data_b).expect("data_b resolves");
            assert_eq!(a, a_canon);
            assert_eq!(a.dir, data_a.join("logins").join(canonical));
            assert_eq!(
                wefton_login_primary_file(alias, data_a),
                Some(data_a.join(rel_primary))
            );
            assert_eq!(a.env.get(env_key).map(String::as_str), Some(expected_val));
            assert_ne!(a.dir, b.dir, "two data dirs must have disjoint login dirs");
            assert_ne!(
                wefton_login_primary_file(canonical, data_a),
                wefton_login_primary_file(canonical, data_b)
            );
        }
        let muse = wefton_login("meta.muse", data_a).unwrap();
        assert_eq!(
            muse.env.get("XDG_DATA_HOME").map(String::as_str),
            Some("/tmp/wefton-data-a/logins/meta.muse")
        );
        assert_eq!(wefton_login_files("google.agy", data_a).len(), 2);
        assert!(wefton_login("openai.codex", Path::new("relative/data")).is_none());
        assert!(wefton_login("pi.pi", data_a).is_none());
        assert!(wefton_login("cursor.cursor", data_a).is_none());
    }

    #[test]
    fn remove_covers_the_daemon_list() {
        // Pure: the remove table starts with the one daemon list, in
        // order, so the daemon start and this reader never disagree
        // about what moves a vendor's files.
        use wefton_contracts::child_env::PERSON_FOLDER_VAR_NAMES as NAMES;
        assert_eq!(&VENDOR_HOST_REMOVE[..NAMES.len()], NAMES);
    }

    #[test]
    fn vendor_host_env_fails_closed() {
        // Pure: every refusal happens before any disk access.
        let data = Path::new("/tmp/wefton-data-ownjoin-never-created");
        assert!(
            prepare_vendor_host_env(
                "openai.codex",
                Path::new("relative/data"),
                VendorHomeNeed::OwnSignIn
            )
            .is_err()
        );
        assert!(
            prepare_vendor_host_env(
                "openai.codex",
                Path::new("relative/data"),
                VendorHomeNeed::Throwaway
            )
            .is_err()
        );
        assert!(prepare_vendor_host_env("pi.pi", data, VendorHomeNeed::OwnSignIn).is_err());
        assert!(prepare_vendor_host_env("made.up", data, VendorHomeNeed::OwnSignIn).is_err());
    }
}
