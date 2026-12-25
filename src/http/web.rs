use crate::App;
use axum::{
    Router,
    extract::Path,
    http::{StatusCode, header},
    response::{Html, IntoResponse},
    routing::get,
};
use include_dir::{Dir, include_dir};

static ASSETS: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/web/dist/assets");

pub fn router() -> Router<App> {
    Router::new()
        .route("/", get(index))
        .route("/index.html", get(index))
        .route("/pay/{token}", get(index))
        .route("/widget/deposit", get(index))
        .route(
            "/rillpay.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../../web/public/rillpay.js"),
                )
            }),
        )
        .route("/assets/{*path}", get(asset))
}

async fn index() -> impl IntoResponse {
    (
        [(header::CACHE_CONTROL, "no-store")],
        Html(include_str!("../../web/dist/index.html")),
    )
}

async fn asset(Path(path): Path<String>) -> Result<impl IntoResponse, StatusCode> {
    let file = ASSETS.get_file(path).ok_or(StatusCode::NOT_FOUND)?;
    let mime = mime_guess::from_path(file.path())
        .first_raw()
        .unwrap_or("application/octet-stream");
    Ok((
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
        ],
        file.contents(),
    ))
}
