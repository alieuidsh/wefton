//! One set of situation pages for the installed command and file-reading hosts.
//! Topic names are looked up here, never interpreted as paths supplied by callers.
pub struct Page {
    pub topic: &'static str,
    pub file: &'static str,
    pub english: &'static str,
    pub traditional: &'static str,
}

macro_rules! pages {
    ($($name:literal),+ $(,)?) => {
        // Setup, CLI suggestions and topic lookup share both languages.
        pub static PAGES: &[Page] = &[$(Page {
            topic: $name,
            file: concat!($name, ".md"),
            english: include_str!(concat!(
                "../../../../assets/skills/wefton-leader/references/", $name, ".md"
            )),
            traditional: include_str!(concat!(
                "../../../../assets/locales/guide/", $name, ".md"
            )),
        }),+];
    };
}

pages!(
    "batch", "code", "index", "docs", "web", "desktop", "wait", "leave", "stuck", "help", "review",
    "budget", "resume", "memory", "limits", "backup", "setup", "assign", "dispatch", "messages",
    "promises", "runner", "lease", "checks", "ledger", "models", "skills", "access", "windows",
    "upkeep", "connect", "logout", "vendors", "routes", "tools",
);

pub const FIRST_RUN_ZH: &str = include_str!("../../../../assets/locales/guide/first.zh-TW.md");

pub fn page(topic: &str) -> Option<&'static Page> {
    PAGES.iter().find(|page| page.topic == topic)
}
