use axum::{
    http::{StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use rust_embed::RustEmbed;

/// `apps/web` 빌드 결과(dist)를 바이너리에 포함한다.
/// 디버그 빌드에서는 디스크에서 직접 읽는다 (rust-embed 기본 동작).
#[derive(RustEmbed)]
#[folder = "../../apps/web/dist"]
struct WebAssets;

/// 정적 웹 UI 서빙. 없는 경로는 SPA 진입점(index.html)으로 보낸다.
pub async fn static_handler(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };

    if let Some(file) = WebAssets::get(path) {
        // Vite가 해시를 붙인 assets/* 는 오래 캐시, 그 외는 매번 확인
        let cache = if path.starts_with("assets/") {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        };
        return (
            [
                (header::CONTENT_TYPE, file.metadata.mimetype().to_owned()),
                (header::CACHE_CONTROL, cache.to_owned()),
            ],
            file.data,
        )
            .into_response();
    }

    match WebAssets::get("index.html") {
        Some(index) => (
            [
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                (header::CACHE_CONTROL, "no-cache"),
            ],
            index.data,
        )
            .into_response(),
        None => (
            StatusCode::SERVICE_UNAVAILABLE,
            "Web UI is not built. Run `npm run build` in apps/web.",
        )
            .into_response(),
    }
}
