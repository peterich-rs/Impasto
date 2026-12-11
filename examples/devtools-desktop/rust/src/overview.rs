use super::{Desktop, DetailField, Hit, ProjectedCanvas, Row, RowSlice, fields, json, projection};

use super::frame_inspection::json_fields;

pub(super) fn resource_detail(desktop: &Desktop) -> Vec<DetailField> {
    let state = desktop.read();
    state
        .data
        .resource_samples
        .back()
        .map(json_fields)
        .unwrap_or_default()
}

pub(super) fn project_bundle_treemap(
    desktop: &Desktop,
    width: f64,
    height: f64,
    path: Vec<String>,
    metric: String,
) -> ProjectedCanvas {
    desktop
        .read()
        .data
        .bundle
        .as_ref()
        .map(|bundle| projection::bundle(bundle, width, height, &path, &metric, None).0)
        .unwrap_or_default()
}

pub(super) fn hit_test_bundle_treemap(
    desktop: &Desktop,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    path: Vec<String>,
    metric: String,
) -> Option<Hit> {
    projection::bundle(
        desktop.read().data.bundle.as_ref()?,
        width,
        height,
        &path,
        &metric,
        Some((x, y)),
    )
    .1
}

pub(super) fn bundle_summary(desktop: &Desktop) -> Vec<DetailField> {
    let state = desktop.read();
    let Some(bundle) = state.data.bundle.as_ref() else {
        return Vec::new();
    };
    fields(
        &json!({"artifact_bytes": bundle.artifact_bytes, "startup_bytes": bundle.startup_bytes,
        "chunks": bundle.chunks.len(), "static_pool_dedup_saved_bytes": bundle.pools.values()
            .fold(0u64, |sum, pool| sum.saturating_add(pool.dedup_saved_bytes))}),
    )
}

pub(super) fn query_bundle_rows(
    desktop: &Desktop,
    assets: bool,
    offset: u32,
    limit: u32,
) -> RowSlice {
    let state = desktop.read();
    let Some(bundle) = state.data.bundle.as_ref() else {
        return RowSlice {
            total: 0,
            rows: Vec::new(),
        };
    };
    if assets {
        return RowSlice::page(&bundle.external_assets, offset, limit, |(path, bytes)| {
            Row {
                id: path.clone(),
                name: path.clone(),
                detail: format!("{bytes} bytes"),
                ..Row::default()
            }
        });
    }
    let mut modules: Vec<_> = bundle
        .chunks
        .values()
        .flat_map(|chunk| &chunk.modules)
        .collect();
    modules.sort_by_key(|module| {
        std::cmp::Reverse(
            module
                .apportioned_bytecode_bytes
                .unwrap_or(module.rendered_bytes),
        )
    });
    RowSlice::page(modules, offset, limit, |module| Row {
        id: module.path.clone(),
        name: module.path.clone(),
        kind: module.group.clone(),
        detail: format!(
            "{} bytes JS · {} bytes bytecode",
            module.rendered_bytes,
            module
                .apportioned_bytecode_bytes
                .map_or("—".to_owned(), |bytes| bytes.to_string())
        ),
        ..Row::default()
    })
}
