use serde_json::Value;
use std::path::Path;

pub(super) fn read(graph: &Path, registry: &crate::state::Registry) -> Result<Vec<Value>, String> {
    let ids = registry
        .entries
        .iter()
        .filter_map(|entry| entry.node.clone())
        .collect();
    crate::graph_store::read_rows_where(
        graph,
        &crate::backlog::RowQuery {
            filter: crate::backlog::api::NodeFilter {
                id_in: Some(ids),
                ..Default::default()
            },
            fields: Some(
                [
                    "id",
                    "status",
                    "merge_status",
                    "superseded_by",
                    "sessions",
                    "parent",
                    "project",
                    "type",
                ]
                .map(str::to_string)
                .to_vec(),
            ),
            ..Default::default()
        },
    )
    .map_err(|error| error.to_string())
}
