use crate::App;
use axum::{
    Router,
    extract::Path,
    http::{HeaderMap, Method, StatusCode, Uri, header},
    response::{Html, IntoResponse, Response},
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
            "/favicon.ico",
            get(|| async {
                (
                    [
                        (header::CONTENT_TYPE, "image/x-icon"),
                        (header::CACHE_CONTROL, "public, max-age=86400"),
                    ],
                    include_bytes!("../../web/dist/favicon.ico").as_slice(),
                )
            }),
        )
        .route(
            "/favicon.svg",
            get(|| async {
                (
                    [
                        (header::CONTENT_TYPE, "image/svg+xml"),
                        (header::CACHE_CONTROL, "public, max-age=86400"),
                    ],
                    include_bytes!("../../web/dist/favicon.svg").as_slice(),
                )
            }),
        )
        .route(
            "/apple-touch-icon.png",
            get(|| async {
                (
                    [
                        (header::CONTENT_TYPE, "image/png"),
                        (header::CACHE_CONTROL, "public, max-age=86400"),
                    ],
                    include_bytes!("../../web/dist/apple-touch-icon.png").as_slice(),
                )
            }),
        )
        .route(
            "/rillpay.js",
            get(|| async {
                (
                    [
                        (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
                        (header::CACHE_CONTROL, "public, max-age=300"),
                    ],
                    include_str!("../../web/dist/rillpay.js"),
                )
            }),
        )
        .route("/assets/{*path}", get(asset))
        .fallback(not_found)
}

async fn index() -> impl IntoResponse {
    (
        [(header::CACHE_CONTROL, "no-store")],
        Html(include_str!("../../web/dist/index.html")),
    )
}

async fn not_found(method: Method, uri: Uri, headers: HeaderMap) -> Response {
    let path = uri.path();
    let reserved = path.starts_with("/api/")
        || path.starts_with("/assets/")
        || path.starts_with("/openapi/")
        || path == "/metrics"
        || path == "/health";
    let wants_html = headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|accept| accept.contains("text/html"));
    if (method == Method::GET || method == Method::HEAD) && !reserved && wants_html {
        return (
            StatusCode::NOT_FOUND,
            [(header::CACHE_CONTROL, "no-store")],
            Html(include_str!("../../web/dist/index.html")),
        )
            .into_response();
    }
    StatusCode::NOT_FOUND.into_response()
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
