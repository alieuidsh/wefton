//! The table model -> pool from the runtimes' data: which quota pool a
//! turn's model belongs to, for vendors with several pools. `usage` fills
//! bindings from it; pool holds match against the same rows. A live
//! reading's own model scope always wins over this table.
//!
//! The table ships beside usage data. The signed runtime catalog describes
//! only the launch profile.
use wefton_contracts::usage_records::PoolModelAssociation;

/// One row: the pool id, the vendor's display label, and its model scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelPool {
    pub pool: String,
    pub label: String,
    pub model_scope: String,
}

/// The table rows for a runtime, in file order.
pub fn pools_for_runtime(runtime: &str) -> Vec<ModelPool> {
    wefton_contracts::runtime_start::model_pools(runtime)
        .filter_map(|row| {
            let names: Vec<_> = row["models"]
                .as_array()?
                .iter()
                .take(128)
                .filter_map(|item| item.as_str())
                .filter(|name| !name.trim().is_empty() && name.len() <= 128)
                .map(|name| name.replace('|', " "))
                .collect();
            if names.is_empty() {
                return None;
            }
            Some(ModelPool {
                pool: row["pool"].as_str()?.to_owned(),
                label: row["label"].as_str()?.to_owned(),
                model_scope: names.join("|"),
            })
        })
        .collect()
}

/// The binding associations for a runtime: the table rows, or the one
/// default pool where there is no table.
pub fn associations_for_runtime(runtime: &str) -> Vec<PoolModelAssociation> {
    let rows = pools_for_runtime(runtime);
    if rows.is_empty() {
        return vec![PoolModelAssociation {
            pool: wefton_contracts::runtime_start::quota_pool(runtime, None)
                .unwrap_or("default")
                .into(),
            model_scope: None,
        }];
    }
    rows.into_iter()
        .map(|row| PoolModelAssociation {
            pool: row.pool,
            model_scope: Some(row.model_scope),
        })
        .collect()
}

/// The pool a model belongs to, by the table, when exactly one row
/// names it. `None` without a table, or when no row or several rows
/// name the model.
pub fn pool_for_model(runtime: &str, model: &str) -> Option<String> {
    wefton_contracts::runtime_start::model_pools(runtime).next()?;
    wefton_contracts::runtime_start::quota_pool(runtime, Some(model)).map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::{associations_for_runtime, pool_for_model, pools_for_runtime};

    #[test]
    fn agy_models_map_to_their_pools() {
        let rows = pools_for_runtime("google.agy");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].pool, "gemini");
        assert_eq!(rows[1].pool, "3p");
        for (model, pool) in [
            ("gemini-4-neon", "gemini"),
            ("Gemini Carbon", "gemini"),
            ("orchestrator-neon", "gemini"),
            ("claude-opus-5-5", "3p"),
            ("Claude Sonnet 5.5", "3p"),
        ] {
            assert_eq!(pool_for_model("google.agy", model).as_deref(), Some(pool));
        }
        assert_eq!(pool_for_model("google.agy", "gpt-oss-20b"), None);
        assert_eq!(pool_for_model("xai.grok", "grok-4.7"), None);
        assert!(pools_for_runtime("xai.grok").is_empty());
        let associations = associations_for_runtime("google.agy");
        assert_eq!(associations.len(), 2);
        assert!(associations.iter().all(|a| a.model_scope.is_some()));
        let single = associations_for_runtime("xai.grok");
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].pool, "default");
        assert_eq!(single[0].model_scope, None);
    }
}
