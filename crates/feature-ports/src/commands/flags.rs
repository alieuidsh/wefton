#[derive(Clone, Copy)]
pub struct Flag {
    pub name: &'static str,
    pub value: Option<&'static str>,
    pub required: bool,
    pub path_handled: bool,
    /// A repeated option is refused unless the catalog says it repeats:
    /// only flags built with [`Flag::repeatable`] may be given twice.
    pub repeatable: bool,
}

impl Flag {
    pub(crate) const fn optional(name: &'static str, value: &'static str) -> Self {
        Self {
            name,
            value: Some(value),
            required: false,
            path_handled: false,
            repeatable: false,
        }
    }

    pub(crate) const fn required(name: &'static str, value: &'static str) -> Self {
        Self {
            name,
            value: Some(value),
            required: true,
            path_handled: false,
            repeatable: false,
        }
    }

    /// A valued option that may be given more than once; the handler reads
    /// every occurrence.
    pub(crate) const fn repeatable(name: &'static str, value: &'static str) -> Self {
        Self {
            name,
            value: Some(value),
            required: false,
            path_handled: false,
            repeatable: true,
        }
    }

    /// A path option that may be given more than once; the handler reads
    /// every occurrence.
    pub(crate) const fn repeatable_path(name: &'static str) -> Self {
        Self {
            name,
            value: Some("path"),
            required: false,
            repeatable: true,
            path_handled: true,
        }
    }

    /// A catalogue path whose CLI handling has been reviewed. Use only when
    /// the route translates the input or documents a deliberate exception.
    pub(crate) const fn optional_path(name: &'static str) -> Self {
        Self {
            name,
            value: Some("path"),
            required: false,
            repeatable: false,
            path_handled: true,
        }
    }

    pub(crate) const fn required_path(name: &'static str) -> Self {
        Self {
            name,
            value: Some("path"),
            required: true,
            repeatable: false,
            path_handled: true,
        }
    }

    pub(crate) const fn switch(name: &'static str) -> Self {
        Self {
            name,
            value: None,
            required: false,
            repeatable: false,
            path_handled: false,
        }
    }

    pub(crate) const fn required_switch(name: &'static str) -> Self {
        Self {
            name,
            value: None,
            required: true,
            repeatable: false,
            path_handled: false,
        }
    }
}

pub fn find(flags: &[Flag], name: &str) -> Option<Flag> {
    flags.iter().find(|flag| flag.name == name).copied()
}

pub fn missing_required(flags: &[Flag], present: impl Fn(&str) -> bool) -> Option<&'static str> {
    flags
        .iter()
        .find(|flag| flag.required && !present(flag.name))
        .map(|flag| flag.name)
}

pub(crate) const ACTOR: Flag = Flag::optional("actor", "actor");
pub(crate) const AGENT: Flag = Flag::required("agent", "agentId");
pub(crate) const DATA_DIR: Flag = Flag::optional_path("data-dir");
pub(crate) const PROJECT: Flag = Flag::optional("project", "id");

pub(crate) const KEY_FILE: Flag = Flag::required_path("key-file");

pub(crate) const JSON: Flag = Flag::switch("json");
pub(crate) const SCOPE: Flag = Flag::optional("scope", "scope");
pub(crate) const LIBRARY: Flag = Flag::optional("library", "id");
pub(crate) const ID: Flag = Flag::optional("id", "id");

pub use super::catalog::route_flags::*;

pub static INSTALLED_ROUTES: std::sync::LazyLock<Vec<(&str, &[Flag])>> =
    std::sync::LazyLock::new(|| {
        let mut routes: Vec<_> = super::catalog::GROUPS
            .iter()
            .flat_map(|group| group.routes)
            .map(|route| (route.route, route.flags))
            .collect();
        routes.sort_by_key(|(route, _)| *route);
        routes
    });

pub fn positional_synopsis(route: &str) -> Option<&'static str> {
    super::catalog::route(route).and_then(|spec| spec.positional)
}
