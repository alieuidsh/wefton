use super::{cosine_i8_f32, db_err, l2_normalize};
use rusqlite::Connection;
use std::collections::HashMap;
use wefton_foundation::core_error::WeftonError;

#[derive(Clone, Debug)]
pub struct MediaHit {
    pub chunk_id: i64,
    pub path: String,
    pub score: f32,
}

#[derive(Clone, Debug, Default)]
pub struct MediaIndex {
    entries: Vec<(i64, String, f32, Vec<u8>)>,
}

impl MediaIndex {
    pub fn load(conn: &Connection) -> Result<Self, WeftonError> {
        let has: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='media_vectors'",
                [],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        if has == 0 {
            return Ok(Self::default());
        }
        let mut stmt = conn
            .prepare(
                "SELECT mv.chunk_id, c.path, mv.scale, mv.data, mv.recipe \
                 FROM media_vectors mv JOIN chunks c ON c.id = mv.chunk_id \
                 ORDER BY mv.chunk_id ASC",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, f64>(2)? as f32,
                    r.get::<_, Vec<u8>>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })
            .map_err(db_err)?;
        let mut entries = Vec::new();
        for row in rows {
            let (chunk_id, path, scale, data, recipe) = row.map_err(db_err)?;
            // A vector made another way is in another space: never scored.
            if super::is_current(&path, &recipe) {
                entries.push((chunk_id, path, scale, data));
            }
        }
        Ok(Self { entries })
    }

    pub fn search(&self, query_vec: &[f32], k: usize) -> Vec<MediaHit> {
        if k == 0 || self.entries.is_empty() || query_vec.is_empty() {
            return Vec::new();
        }
        let mut q = query_vec.to_vec();
        if !l2_normalize(&mut q) {
            return Vec::new();
        }
        let mut best_per_file: HashMap<&str, MediaHit> = HashMap::new();
        for (chunk_id, path, scale, data) in &self.entries {
            if data.len() != q.len() {
                continue;
            }
            let score = cosine_i8_f32(*scale, data, &q);
            let replace = match best_per_file.get(path.as_str()) {
                None => true,
                Some(prev) => {
                    score > prev.score || (score == prev.score && *chunk_id < prev.chunk_id)
                }
            };
            if replace {
                best_per_file.insert(
                    path.as_str(),
                    MediaHit {
                        chunk_id: *chunk_id,
                        path: path.clone(),
                        score,
                    },
                );
            }
        }
        let mut hits: Vec<MediaHit> = best_per_file.into_values().collect();
        hits.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.path.cmp(&b.path))
                .then_with(|| a.chunk_id.cmp(&b.chunk_id))
        });
        hits.truncate(k);
        hits
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}
