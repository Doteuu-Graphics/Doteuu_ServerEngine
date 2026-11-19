//! 도트 서버 엔진 데스크톱 셸 (Tauri 2).
//!
//! 엔진 코어와 API 서버를 같은 프로세스에서 띄우고, 창(WebView)은 그 API 서버가 서빙하는
//! 웹 UI를 연다. 원격 브라우저와 완전히 같은 경로를 쓰므로 Tauri IPC는 사용하지 않는다. (D-009)

use std::{net::Ipv4Addr, sync::Arc};

use dse_api::ApiState;
use dse_core::{DataRoot, Engine};
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};
use tokio::net::TcpListener;

/// 개발 빌드는 Vite 개발 서버의 프록시 대상(기본 포트)에 고정, 배포 빌드는 임의 포트.
/// (MCP/원격 접속을 켜면 고정 포트를 쓰게 된다 — M4/M5)
const API_PORT: u16 = if cfg!(debug_assertions) { dse_api::DEFAULT_PORT } else { 0 };
/// 개발 빌드에서 UI를 띄울 Vite 개발 서버 (tauri.conf.json의 devUrl과 같아야 함)
const DEV_UI_URL: &str = "http://127.0.0.1:5173";

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tracing_subscriber::fmt().with_target(false).init();

    tauri::Builder::default()
        .setup(|app| {
            let engine = Arc::new(Engine::open(DataRoot::detect(None)?)?);
            // 설정에 고정 포트가 있으면 사용 (개발 빌드는 항상 Vite 프록시 대상 포트)
            let port = if cfg!(debug_assertions) {
                API_PORT
            } else {
                engine.config().api.port.unwrap_or(API_PORT)
            };
            let token = dse_api::generate_token();
            app.manage(Arc::clone(&engine));
            let state = ApiState::new(engine, token.clone());

            let listener = tauri::async_runtime::block_on(TcpListener::bind((
                Ipv4Addr::LOCALHOST,
                port,
            )))?;
            let port = listener.local_addr()?.port();
            tracing::info!("local API listening on 127.0.0.1:{port}");

            tauri::async_runtime::spawn(async move {
                if let Err(e) = dse_api::serve(listener, state).await {
                    tracing::error!("API server stopped: {e}");
                }
            });

            // 토큰은 URL 조각(#)으로 전달: 서버로 전송되지 않고, UI가 읽은 뒤 주소창에서 지운다.
            let base = if cfg!(debug_assertions) {
                DEV_UI_URL.to_owned()
            } else {
                format!("http://127.0.0.1:{port}")
            };
            let url = format!("{base}/#token={token}").parse()?;

            WebviewWindowBuilder::new(app, "main", WebviewUrl::External(url))
                .title("도트 서버 엔진")
                .inner_size(1200.0, 780.0)
                .min_inner_size(820.0, 560.0)
                // 새 창으로 여는 링크(EULA 등)는 앱 안에 창을 띄우지 않고 기본 브라우저로 연다
                .on_new_window(|url, _features| {
                    if matches!(url.scheme(), "http" | "https")
                        && let Err(e) = tauri_plugin_opener::open_url(url.as_str(), None::<&str>)
                    {
                        tracing::warn!("cannot open {url} in browser: {e}");
                    }
                    tauri::webview::NewWindowResponse::Deny
                })
                .build()?;
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building Doteuu Server Engine")
        .run(|app, event| {
            // 앱이 끝나기 전에 실행 중인 마인크래프트 서버를 저장·정상 종료시킨다
            // (트레이 최소화 동작은 M1-7에서 추가)
            if let tauri::RunEvent::Exit = event
                && let Some(engine) = app.try_state::<Arc<Engine>>()
            {
                tauri::async_runtime::block_on(engine.shutdown());
            }
        });
}
