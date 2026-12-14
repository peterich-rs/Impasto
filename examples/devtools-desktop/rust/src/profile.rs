use super::{Desktop, DesktopError, Hit, Row, RowSlice, Viewport, parse_id, projection};

#[expect(
    clippy::too_many_arguments,
    reason = "the viewport projection export takes canvas coordinates and selected records"
)]
pub(super) async fn hit_test_flamegraph(
    desktop: &Desktop,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    frame_id: Option<String>,
    zoom: u32,
    search: String,
    start: f64,
    end: f64,
) -> Result<Option<Hit>, DesktopError> {
    let tree = desktop
        .build_profile(frame_id.as_deref().map(parse_id).transpose()?)
        .await?;
    Ok(projection::flamegraph(
        &tree,
        Viewport {
            width,
            height,
            start,
            end,
        },
        zoom,
        &search,
        Some((x, y)),
    )
    .1)
}

pub(super) async fn profile_breadcrumbs(
    desktop: &Desktop,
    frame: Option<String>,
    identity: u32,
) -> Result<Vec<Row>, DesktopError> {
    let tree = desktop
        .build_profile(frame.as_deref().map(parse_id).transpose()?)
        .await?;
    Ok(tree
        .ancestors(identity)
        .into_iter()
        .map(|(id, symbol)| Row {
            id: id.to_string(),
            name: symbol.to_owned(),
            ..Row::default()
        })
        .collect())
}

pub(super) async fn search_profile(
    desktop: &Desktop,
    frame: Option<String>,
    search: String,
    after: u32,
    direction: i32,
) -> Result<Option<Hit>, DesktopError> {
    let tree = desktop
        .build_profile(frame.as_deref().map(parse_id).transpose()?)
        .await?;
    Ok(tree
        .search_node(&search, after, direction)
        .map(|(id, symbol)| Hit {
            id: id.to_string(),
            name: symbol.to_owned(),
            path: tree.path(id),
            detail: String::new(),
            fields: Vec::new(),
            highlight: None,
        }))
}

pub(super) async fn query_profile_table(
    desktop: &Desktop,
    mode: String,
    search: String,
    frame_id: Option<String>,
    offset: u32,
    limit: u32,
) -> Result<RowSlice, DesktopError> {
    let tree = desktop
        .build_profile(frame_id.as_deref().map(parse_id).transpose()?)
        .await?;
    Ok(tree.table(&mode, &search, offset, limit))
}
