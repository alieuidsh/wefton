//! Language registry and tree-sitter queries (`TAGS_QUERY` + supplemental patterns)
//! for all 8 V1 languages.

use tree_sitter::Language;

/// Supported V1 language dialects backed by the 9 source-compiled grammar crates.
///
/// The 8 V1 languages are: Rust, Python, TypeScript/JavaScript (`TypeScript`, `Tsx`,
/// `JavaScript`), Go, Java, C, C++, and C#.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LangId {
    Rust,
    Python,
    TypeScript,
    Tsx,
    JavaScript,
    Go,
    Java,
    C,
    Cpp,
    CSharp,
}

impl LangId {
    pub const ALL: &'static [Self] = &[
        Self::Rust,
        Self::Python,
        Self::TypeScript,
        Self::Tsx,
        Self::JavaScript,
        Self::Go,
        Self::Java,
        Self::C,
        Self::Cpp,
        Self::CSharp,
    ];

    /// Detect the compiled grammar dialect from a repository-relative file path.
    /// Any other extension returns `None` (`structure: unsupported_language`).
    pub fn from_path(path: &str) -> Option<Self> {
        let file_name = path.rsplit(['/', '\\']).next().unwrap_or(path);
        let (_, ext) = file_name.rsplit_once('.')?;
        match ext.to_ascii_lowercase().as_str() {
            "rs" => Some(Self::Rust),
            "py" | "pyi" => Some(Self::Python),
            "ts" | "mts" | "cts" => Some(Self::TypeScript),
            "tsx" => Some(Self::Tsx),
            "js" | "mjs" | "cjs" | "jsx" => Some(Self::JavaScript),
            "go" => Some(Self::Go),
            "java" => Some(Self::Java),
            "c" | "h" => Some(Self::C),
            "cc" | "cpp" | "cxx" | "hh" | "hpp" | "hxx" => Some(Self::Cpp),
            "cs" => Some(Self::CSharp),
            _ => None,
        }
    }

    /// Canonical language label persisted in `files.language`.
    pub fn label(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Python => "python",
            Self::TypeScript | Self::Tsx => "typescript",
            Self::JavaScript => "javascript",
            Self::Go => "go",
            Self::Java => "java",
            Self::C => "c",
            Self::Cpp => "cpp",
            Self::CSharp => "csharp",
        }
    }

    /// Compiled tree-sitter `Language` grammar.
    pub fn language(self) -> Language {
        match self {
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
            Self::Python => tree_sitter_python::LANGUAGE.into(),
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Self::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Self::Go => tree_sitter_go::LANGUAGE.into(),
            Self::Java => tree_sitter_java::LANGUAGE.into(),
            Self::C => tree_sitter_c::LANGUAGE.into(),
            Self::Cpp => tree_sitter_cpp::LANGUAGE.into(),
            Self::CSharp => tree_sitter_c_sharp::LANGUAGE.into(),
        }
    }

    /// Upstream `queries/tags.scm` bundled inside each grammar crate.
    pub fn upstream_tags_query(self) -> &'static str {
        match self {
            Self::Rust => tree_sitter_rust::TAGS_QUERY,
            Self::Python => tree_sitter_python::TAGS_QUERY,
            Self::TypeScript | Self::Tsx => tree_sitter_typescript::TAGS_QUERY,
            Self::JavaScript => tree_sitter_javascript::TAGS_QUERY,
            Self::Go => tree_sitter_go::TAGS_QUERY,
            Self::Java => tree_sitter_java::TAGS_QUERY,
            Self::C => tree_sitter_c::TAGS_QUERY,
            Self::Cpp => tree_sitter_cpp::TAGS_QUERY,
            Self::CSharp => tree_sitter_c_sharp::TAGS_QUERY,
        }
    }

    /// Secondary upstream query (TypeScript/TSX inherit JavaScript's `tags.scm`).
    pub fn inherited_tags_query(self) -> Option<&'static str> {
        match self {
            Self::TypeScript | Self::Tsx => Some(tree_sitter_javascript::TAGS_QUERY),
            _ => None,
        }
    }

    /// Supplemental query filling the remaining 9 symbol kinds and 4 edge kinds
    /// (`call`, `type_use`, `implementation`, `import`) beyond upstream `tags.scm`.
    pub fn supplemental_query(self) -> &'static str {
        match self {
            Self::Rust => RUST_SUPPLEMENT,
            Self::Python => PYTHON_SUPPLEMENT,
            Self::TypeScript | Self::Tsx => TYPESCRIPT_SUPPLEMENT,
            Self::JavaScript => JAVASCRIPT_SUPPLEMENT,
            Self::Go => GO_SUPPLEMENT,
            Self::Java => JAVA_SUPPLEMENT,
            Self::C => C_SUPPLEMENT,
            Self::Cpp => CPP_SUPPLEMENT,
            Self::CSharp => CSHARP_SUPPLEMENT,
        }
    }
}

const RUST_SUPPLEMENT: &str = r#"
(const_item name: (identifier) @name) @definition.const
(static_item name: (identifier) @name) @definition.const
(field_declaration name: (field_identifier) @name) @definition.field
(function_signature_item name: (identifier) @name) @definition.method

(call_expression
  function: (scoped_identifier) @name) @reference.call
(call_expression
  function: (generic_function
    function: [
      (identifier)
      (scoped_identifier)
      (field_expression field: (field_identifier))
    ] @name)) @reference.call
(macro_invocation
  macro: (scoped_identifier) @name) @reference.call

(impl_item
  trait: (scoped_type_identifier) @name) @reference.implementation
(impl_item
  trait: (generic_type
    type: [(type_identifier) (scoped_type_identifier)] @name)) @reference.implementation
(impl_item
  type: (scoped_type_identifier) @name) @reference.implementation
(impl_item
  type: (generic_type
    type: [(type_identifier) (scoped_type_identifier)] @name)) @reference.implementation

(type_identifier) @name @reference.type_use
(scoped_type_identifier) @name @reference.type_use
(struct_expression
  name: [(type_identifier) (scoped_type_identifier)] @name) @reference.type_use

(use_declaration) @import_decl
"#;

const PYTHON_SUPPLEMENT: &str = r#"
(class_definition
  body: (block
    (expression_statement
      (assignment
        left: (identifier) @name)))) @definition.field

(class_definition
  superclasses: (argument_list
    [(identifier) (attribute)] @name)) @reference.implementation

(type (identifier) @name) @reference.type_use
(type (attribute) @name) @reference.type_use
(type (generic_type (identifier) @name)) @reference.type_use

(import_statement) @import_decl
(import_from_statement) @import_decl
"#;

const TYPESCRIPT_SUPPLEMENT: &str = r#"
(type_alias_declaration name: (type_identifier) @name) @definition.type
(enum_declaration name: (identifier) @name) @definition.type
(public_field_definition name: (property_identifier) @name) @definition.field
(property_signature name: (property_identifier) @name) @definition.field
(lexical_declaration
  (variable_declarator
    name: (identifier) @name)) @definition.const_candidate

(extends_clause
  value: [(identifier) (member_expression)] @name) @reference.implementation
(implements_clause
  [(type_identifier) (generic_type name: (type_identifier))] @name) @reference.implementation

(type_identifier) @name @reference.type_use

(import_statement) @import_decl
"#;

const JAVASCRIPT_SUPPLEMENT: &str = r#"
(field_definition property: (property_identifier) @name) @definition.field
(lexical_declaration
  (variable_declarator
    name: (identifier) @name)) @definition.const_candidate

(class_heritage
  [(identifier) (member_expression)] @name) @reference.implementation

(import_statement) @import_decl
"#;

const GO_SUPPLEMENT: &str = r#"
(package_clause (package_identifier) @name) @definition.module
(type_spec
  name: (type_identifier) @name
  type: (interface_type)) @definition.trait
(method_elem name: (field_identifier) @name) @definition.method
(field_declaration
  name: (field_identifier) @name) @definition.field
(const_spec name: (identifier) @name) @definition.const

(field_declaration
  !name
  type: [
    (type_identifier) @name
    (pointer_type (type_identifier) @name)
    (qualified_type) @name
  ]) @reference.implementation
(interface_type
  (type_elem
    (type_identifier) @name)) @reference.implementation

(qualified_type) @name @reference.type_use

(import_spec) @import_decl
"#;

const JAVA_SUPPLEMENT: &str = r#"
(package_declaration) @definition.module_decl
(enum_declaration name: (identifier) @name) @definition.type
(record_declaration name: (identifier) @name) @definition.type
(annotation_type_declaration name: (identifier) @name) @definition.type
(constructor_declaration name: (identifier) @name) @definition.method
(field_declaration
  declarator: (variable_declarator name: (identifier) @name)) @definition.field

(superclass (type_identifier) @name) @reference.implementation
(super_interfaces (type_list (type_identifier) @name)) @reference.implementation
(extends_interfaces (type_list (type_identifier) @name)) @reference.implementation

(type_identifier) @name @reference.type_use

(import_declaration) @import_decl
"#;

const C_SUPPLEMENT: &str = r#"
(preproc_def name: (identifier) @name) @definition.macro
(preproc_function_def name: (identifier) @name) @definition.macro
(field_declaration
  declarator: (field_identifier) @name) @definition.field
(enumerator name: (identifier) @name) @definition.const

(call_expression
  function: [
    (identifier) @name
    (field_expression field: (field_identifier) @name)
  ]) @reference.call

(type_identifier) @name @reference.type_use

(preproc_include) @import_decl
"#;

const CPP_SUPPLEMENT: &str = r#"
(namespace_definition name: (namespace_identifier) @name) @definition.module
(alias_declaration name: (type_identifier) @name) @definition.type
(preproc_def name: (identifier) @name) @definition.macro
(preproc_function_def name: (identifier) @name) @definition.macro
(field_declaration
  declarator: (field_identifier) @name) @definition.field
(enumerator name: (identifier) @name) @definition.const

(call_expression
  function: [
    (identifier) @name
    (qualified_identifier) @name
    (field_expression field: (field_identifier) @name)
  ]) @reference.call

(base_class_clause (type_identifier) @name) @reference.implementation
(base_class_clause (qualified_identifier) @name) @reference.implementation

(type_identifier) @name @reference.type_use

(preproc_include) @import_decl
"#;

const CSHARP_SUPPLEMENT: &str = r#"
(struct_declaration name: (identifier) @name) @definition.type
(enum_declaration name: (identifier) @name) @definition.type
(record_declaration name: (identifier) @name) @definition.type
(delegate_declaration name: (identifier) @name) @definition.type
(constructor_declaration name: (identifier) @name) @definition.method
(property_declaration name: (identifier) @name) @definition.field
(field_declaration
  (variable_declaration
    (variable_declarator name: (identifier) @name))) @definition.field

(invocation_expression
  function: (identifier) @name) @reference.call

(base_list (identifier) @name) @reference.implementation
(base_list (generic_name (identifier) @name)) @reference.implementation

(parameter type: (identifier) @name) @reference.type_use
(property_declaration type: (identifier) @name) @reference.type_use
(method_declaration returns: (identifier) @name) @reference.type_use
(field_declaration (variable_declaration type: (identifier) @name)) @reference.type_use

(using_directive) @import_decl
"#;

/// Universal language keywords, stdlib prelude types, and collection/iterator helper
/// names skipped as bare unresolved references to prevent Rung-3 edge noise on large repos.
pub(crate) fn is_ignored_ref_name(name: &str) -> bool {
    const IGNORED: &[&str] = &[
        "",
        "self",
        "Self",
        "super",
        "crate",
        "this",
        "None",
        "Some",
        "Ok",
        "Err",
        "unwrap",
        "expect",
        "clone",
        "to_string",
        "to_owned",
        "as_str",
        "as_bytes",
        "as_ref",
        "as_deref",
        "as_slice",
        "as_mut",
        "as_path",
        "iter",
        "into_iter",
        "collect",
        "and_then",
        "ok_or",
        "ok_or_else",
        "unwrap_or",
        "unwrap_or_else",
        "unwrap_or_default",
        "is_some",
        "is_none",
        "is_ok",
        "is_err",
        "is_empty",
        "starts_with",
        "ends_with",
        "insert",
        "remove",
        "push",
        "pop",
        "extend",
        "clear",
        "retain",
        "len",
        "get",
        "get_mut",
        "contains",
        "contains_key",
        "entry",
        "or_default",
        "or_insert",
        "or_insert_with",
        "values",
        "keys",
        "trim",
        "trim_start",
        "trim_end",
        "strip_prefix",
        "strip_suffix",
        "split",
        "rsplit",
        "split_once",
        "rsplit_once",
        "split_whitespace",
        "join",
        "replace",
        "chars",
        "lines",
        "bytes",
        "map",
        "flat_map",
        "filter",
        "filter_map",
        "find",
        "find_map",
        "any",
        "all",
        "take",
        "skip",
        "enumerate",
        "copied",
        "cloned",
        "rev",
        "chain",
        "zip",
        "fold",
        "for_each",
        "sort",
        "sort_by",
        "sort_by_key",
        "dedup",
        "dedup_by",
        "truncate",
        "reverse",
        "next",
        "peek",
        "ok",
        "err",
        "into",
        "from",
        "to_path_buf",
        "to_str",
        "to_string_lossy",
        "into_owned",
        "into_string",
        "display",
        "parent",
        "file_name",
        "extension",
        "exists",
        "is_file",
        "is_dir",
        "with_capacity",
        "reserve",
        "fmt",
        "default",
        "eq",
        "cmp",
        "partial_cmp",
        "hash",
        "drop",
        "lock",
        "path",
        "arg",
        "args",
        "env",
        "envs",
        "current_dir",
        "output",
        "status",
        "spawn",
        "wait",
        "try_wait",
        "kill",
        "stdout",
        "stderr",
        "stdin",
        "as_millis",
        "as_secs",
        "elapsed",
        "now",
        "saturating_add",
        "saturating_sub",
        "saturating_mul",
        "checked_add",
        "checked_sub",
        "min",
        "max",
        "clamp",
        "abs",
        "to_ascii_lowercase",
        "to_lowercase",
        "to_uppercase",
        "is_ascii_digit",
        "is_ascii_alphanumeric",
        "is_alphabetic",
        "is_alphanumeric",
        "is_whitespace",
        "read_to_string",
        "read_to_end",
        "write_all",
        "flush",
        "json",
        "format",
        "vec",
        "assert",
        "assert_eq",
        "assert_ne",
        "println",
        "eprintln",
        "writeln",
        "panic",
        "unreachable",
        "todo",
        "matches",
        "dbg",
        "String",
        "Vec",
        "Option",
        "Result",
        "Box",
        "Arc",
        "Rc",
        "Path",
        "PathBuf",
        "BTreeMap",
        "BTreeSet",
        "HashMap",
        "HashSet",
        "Duration",
        "Instant",
        "OsStr",
        "OsString",
        "Cow",
        "Ordering",
        "Display",
        "Debug",
        "Clone",
        "Copy",
        "PartialEq",
        "Eq",
        "PartialOrd",
        "Ord",
        "Hash",
        "Send",
        "Sync",
        "Iterator",
        "IntoIterator",
        "TryFrom",
        "TryInto",
        "Deref",
        "Drop",
    ];
    IGNORED.contains(&name)
}
