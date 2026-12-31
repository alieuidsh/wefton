//! Gathers what the graph view of one query reads: the index layers without the rows that
//! no longer hold, and the structure of the changed worktree files.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use wefton_foundation::core_error::WeftonError;

use crate::graph_view::{FROM_BASE, FROM_OVERLAY, Layer, View, build_view};
use crate::query::{Deadline, FindRequest};
use crate::query_cursor::QueryStage;
use crate::query_exec::indexed_paths;
use crate::query_live::read_live_structure;
use crate::reader::OpenedGeneration;
use crate::structure::StructureExtractor;

pub(crate) struct ViewInputs<'a> {
    pub request: &'a FindRequest,
    pub base: Option<&'a OpenedGeneration>,
    pub overlay: Option<&'a OpenedGeneration>,
    /// Changed worktree files to parse.
    pub candidates: &'a [String],
    /// Changed and deleted paths: their indexed rows no longer hold.
    pub dirty: &'a BTreeSet<String>,
    pub extractor: &'a dyn StructureExtractor,
    pub started: Instant,
    pub deadline: Deadline<'a>,
}

/// `None` when the query deadline passed. Every file left out is given to `unscanned`.
pub(crate) fn view_of_tree(
    inputs: &ViewInputs<'_>,
    stage_hook: &mut dyn FnMut(QueryStage, &str),
    unscanned: &mut dyn FnMut(&str),
) -> Result<Option<View>, WeftonError> {
    let request = inputs.request;
    let mut live = Vec::new();
    if let Some(worktree) = request.worktree_root.as_deref() {
        let live_deadline = Deadline {
            at: inputs
                .deadline
                .at
                .min(inputs.started + Duration::from_millis(request.max_live_ms.max(1))),
            clock: inputs.deadline.clock,
        };
        for (index, rel) in inputs.candidates.iter().enumerate() {
            if index >= request.max_live_files.max(1) || live_deadline.expired() {
                unscanned(rel);
                break;
            }
            stage_hook(QueryStage::Execution, rel);
            match read_live_structure(worktree, rel, inputs.extractor, live_deadline)? {
                Some(Some(file)) => live.push(file),
                Some(None) => {}
                None => unscanned(rel),
            }
        }
    }
    let mut layers = Vec::new();
    if let Some(base) = inputs.base {
        let mut hidden = inputs.dirty.clone();
        if let Some(overlay) = inputs.overlay {
            hidden.extend(indexed_paths(&overlay.conn)?);
        }
        layers.push(Layer {
            conn: &base.conn,
            origin: FROM_BASE,
            hidden,
        });
    }
    if let Some(overlay) = inputs.overlay {
        layers.push(Layer {
            conn: &overlay.conn,
            origin: FROM_OVERLAY,
            hidden: inputs.dirty.clone(),
        });
    }
    build_view(
        request.subcommand,
        &request.query,
        &layers,
        &live,
        inputs.deadline,
    )
}
