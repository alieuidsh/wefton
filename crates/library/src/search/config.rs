use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

fn bilingual(code: ErrorCode, reason: &str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code,
        message: format!("{en} / {zh}"),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.to_owned()))]),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FindMode {
    #[default]
    Hybrid,
    Keyword,
    Vector,
}

impl FindMode {
    pub fn parse(raw: &str) -> Result<Self, WeftonError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "hybrid" => Ok(Self::Hybrid),
            "keyword" => Ok(Self::Keyword),
            "vector" => Ok(Self::Vector),
            _ => Err(bilingual(
                ErrorCode::InvalidInput,
                "find_mode_invalid",
                "mode must be hybrid, keyword, or vector",
                "搜尋模式必須是 hybrid、keyword 或 vector",
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hybrid => "hybrid",
            Self::Keyword => "keyword",
            Self::Vector => "vector",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FindScope {
    #[default]
    Default,
    Project,
    Global,
    All,
}

impl FindScope {
    pub fn parse(raw: &str) -> Result<Self, WeftonError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "project" => Ok(Self::Project),
            "global" => Ok(Self::Global),
            "all" => Ok(Self::All),
            _ => Err(bilingual(
                ErrorCode::InvalidInput,
                "find_scope_invalid",
                "scope must be project, global, or all",
                "搜尋範圍必須是 project、global 或 all",
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Project => "project",
            Self::Global => "global",
            Self::All => "all",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KeywordBackendChoice {
    #[default]
    Auto,
    Fts5,
    Tantivy,
}

impl KeywordBackendChoice {
    pub fn parse(raw: &str) -> Result<Self, WeftonError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "fts5" => Ok(Self::Fts5),
            "tantivy" => Ok(Self::Tantivy),
            _ => Err(bilingual(
                ErrorCode::InvalidInput,
                "keyword_backend_invalid",
                "keyword_backend must be auto, fts5, or tantivy",
                "keyword_backend 必須是 auto、fts5 或 tantivy",
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Fts5 => "fts5",
            Self::Tantivy => "tantivy",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FindConfig {
    pub keyword_weight: f64,
    pub vector_weight: f64,
    pub keyword_backend: KeywordBackendChoice,
}

impl Default for FindConfig {
    fn default() -> Self {
        Self {
            keyword_weight: 0.5,
            vector_weight: 0.5,
            keyword_backend: KeywordBackendChoice::Auto,
        }
    }
}

impl FindConfig {
    pub fn load(data_dir: &Path) -> Result<Self, WeftonError> {
        let path = data_dir.join("config").join("find.json");
        if !path.is_file() {
            return Ok(Self::default());
        }
        let raw = std::fs::read_to_string(&path).map_err(|e| {
            bilingual(
                ErrorCode::InvalidInput,
                "find_config_read_failed",
                &format!("failed to read find.json: {e}"),
                &format!("無法讀取 find.json：{e}"),
            )
        })?;
        let val: Value = serde_json::from_str(&raw).map_err(|e| {
            bilingual(
                ErrorCode::InvalidInput,
                "find_config_invalid_json",
                &format!("invalid find.json: {e}"),
                &format!("find.json 格式無效：{e}"),
            )
        })?;
        let obj = val.as_object().ok_or_else(|| {
            bilingual(
                ErrorCode::InvalidInput,
                "find_config_invalid",
                "find.json must be a JSON object",
                "find.json 必須是 JSON 物件",
            )
        })?;
        let kw = match obj.get("keyword_weight") {
            None => 0.5,
            Some(v) => v.as_f64().ok_or_else(|| {
                bilingual(
                    ErrorCode::InvalidInput,
                    "find_weights_invalid",
                    "keyword_weight must be a number",
                    "keyword_weight 必須是數字",
                )
            })?,
        };
        let vw = match obj.get("vector_weight") {
            None => 0.5,
            Some(v) => v.as_f64().ok_or_else(|| {
                bilingual(
                    ErrorCode::InvalidInput,
                    "find_weights_invalid",
                    "vector_weight must be a number",
                    "vector_weight 必須是數字",
                )
            })?,
        };
        if !kw.is_finite() || !vw.is_finite() || kw < 0.0 || vw < 0.0 || (kw == 0.0 && vw == 0.0) {
            return Err(bilingual(
                ErrorCode::InvalidInput,
                "find_weights_invalid",
                "weights must be non-negative and not both zero",
                "搜尋權重不得為負數且不可同時為零",
            ));
        }
        let keyword_backend = match obj.get("keyword_backend") {
            None => KeywordBackendChoice::Auto,
            Some(v) => {
                let s = v.as_str().ok_or_else(|| {
                    bilingual(
                        ErrorCode::InvalidInput,
                        "keyword_backend_invalid",
                        "keyword_backend must be a string",
                        "keyword_backend 必須是字串",
                    )
                })?;
                KeywordBackendChoice::parse(s)?
            }
        };
        Ok(Self {
            keyword_weight: kw,
            vector_weight: vw,
            keyword_backend,
        })
    }
}
