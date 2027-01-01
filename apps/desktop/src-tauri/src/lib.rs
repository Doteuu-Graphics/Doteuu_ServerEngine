//! 도트 서버 엔진 데스크톱 셸 (Tauri 2).
//!
//! 엔진 코어와 API 서버를 같은 프로세스에서 띄우고, 창(WebView)은 그 API 서버가 서빙하는
//! 웹 UI를 연다. 원격 브라우저와 완전히 같은 경로를 쓰므로 Tauri IPC는 사용하지 않는다. (D-009)
//!
//! 창·트레이 동작 (M1-7, ARCHITECTURE.md §4):
//! - 창을 닫을 때 실행 중인 서버가 있으면 앱은 트레이에 남고 **창(WebView)은 없앤다** → 메모리 반납.
//!   트레이 아이콘 클릭이나 "열기"로 창을 다시 만든다. 실행 중인 서버가 없으면 그대로 종료.
//! - 트레이 "종료"는 모든 서버를 정상 종료(저장)한 뒤 앱을 끝낸다.
//! - 앱을 두 번 실행하면 새로 띄우지 않고 기존 창을 연다.
//!
//! 창은 테두리가 없다(도트 런처 패밀리 룩, D-062). 웹 UI 위쪽 막대가 끌기 영역과 창 버튼을 그린다.
//! 그래서 이 UI 주소 하나에만 창 최소화·최대화·닫기·끌기 권한을 런타임에 열어 준다(그 밖의 IPC는 없다).

use std::{net::Ipv4Addr, sync::Arc};

use dse_api::ApiState;
use dse_core::{
    DataRoot, Engine, InstanceStatus, Principal, config::CloseAction, events::EngineEvent,
    runtime::recovery::RecoveryState,
};
use tauri::{
    AppHandle, Manager, RunEvent, Url, WebviewUrl, WebviewWindowBuilder,
    ipc::CapabilityBuilder,
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent},
};
use tokio::{net::TcpListener, sync::broadcast::error::RecvError};

/// 개발 빌드는 Vite 개발 서버의 프록시 대상(기본 포트)에 고정, 배포 빌드는 임의 포트.
/// (MCP/원격 접속을 켜면 고정 포트를 쓰게 된다 — M4/M5)
const API_PORT: u16 = if cfg!(debug_assertions) {
    dse_api::DEFAULT_PORT
} else {
    0
};
/// 개발 빌드에서 UI를 띄울 Vite 개발 서버 (tauri.conf.json의 devUrl과 같아야 함)
const DEV_UI_URL: &str = "http://127.0.0.1:5173";
const MAIN_WINDOW: &str = "main";
const TRAY_ID: &str = "main";

/// 셸 공용 상태
struct Shell {
    engine: Arc<Engine>,
    /// 창이 열 UI 주소 (토큰 포함)
    ui_url: Url,
    status_item: MenuItem<tauri::Wry>,
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tracing_subscriber::fmt().with_target(false).init();

    tauri::Builder::default()
        // 반드시 첫 플러그인: 두 번째 실행은 기존 창을 연다
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            open_main_window(app);
        }))
        .setup(|app| {
            let engine = Arc::new(Engine::open(DataRoot::detect(None)?)?);
            // 경로는 엔진이 정한 서버 폴더뿐이고, 호출 권한은 코어가 검사한다
            engine.set_folder_opener(Box::new(|path| {
                tauri_plugin_opener::open_path(path, None::<&str>).map_err(std::io::Error::other)
            }));
            // 설정에 고정 포트가 있으면 사용 (개발 빌드는 항상 Vite 프록시 대상 포트)
            let port = if cfg!(debug_assertions) {
                API_PORT
            } else {
                engine.config().api.port.unwrap_or(API_PORT)
            };
            let token = dev_token_override().unwrap_or_else(dse_api::generate_token);
            let state = ApiState::new(Arc::clone(&engine), token.clone());

            let listener =
                tauri::async_runtime::block_on(TcpListener::bind((Ipv4Addr::LOCALHOST, port)))?;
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
            let ui_url: Url = format!("{base}/#token={token}").parse()?;
            // 테두리 없는 창의 버튼(최소화·최대화·닫기)과 끌기만, 이 UI 주소에서만 허용한다
            app.add_capability(
                CapabilityBuilder::new("window-controls")
                    // 개발 빌드의 Vite 주소(devUrl)는 앱 자신의 화면(local)으로, 배포 빌드의 API 주소는 remote로 본다
                    .local(true)
                    .remote(format!("{base}/*"))
                    .window(MAIN_WINDOW)
                    .permission("core:window:allow-minimize")
                    .permission("core:window:allow-toggle-maximize")
                    .permission("core:window:allow-internal-toggle-maximize")
                    .permission("core:window:allow-is-maximized")
                    .permission("core:window:allow-start-dragging")
                    .permission("core:window:allow-close"),
            )?;

            let status_item = build_tray(app.handle())?;
            app.manage(Shell {
                engine: Arc::clone(&engine),
                ui_url,
                status_item,
            });
            // 업데이트 설치: 받은 파일을 도우미에 넘긴 뒤 앱을 끝낸다 (Exit에서 서버를 저장·정상 종료)
            let handle = app.handle().clone();
            engine.set_app_exit(Box::new(move || handle.exit(0)));
            // 자동 백업 예약 (예약이 없으면 깨울 때까지 잠들어 있다)
            tauri::async_runtime::spawn(Arc::clone(&engine).run_backup_scheduler());
            // 다른 기기의 브라우저 접속 (켰을 때만 포트를 연다, M4)
            tauri::async_runtime::spawn(dse_api::run_remote(Arc::clone(&engine)));
            // 새 판 확인: 1분 뒤 한 번, 그 뒤 12시간마다 (설정에서 끌 수 있음)
            tauri::async_runtime::spawn(Arc::clone(&engine).run_update_checker());
            watch_server_status(app.handle().clone(), engine);
            open_main_window(app.handle());
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building Doteuu Server Engine")
        .run(|app, event| match event {
            // 마지막 창이 닫혀 앱이 끝나려 할 때(code 없음): 앱 설정의 "창을 닫으면"을 따른다 (M2-8)
            RunEvent::ExitRequested {
                code: None, api, ..
            } => {
                let action = app
                    .try_state::<Shell>()
                    .map(|s| s.engine.config().ui.close_action)
                    .unwrap_or_default();
                let stay = match action {
                    CloseAction::Tray => true,
                    // 다른 기기에서 들어올 수 있게 켜 두었으면 창을 닫아도 남는다
                    CloseAction::WhenRunning => running_servers(app) > 0 || remote_on(app),
                    // 끝낸다: 아래 Exit에서 실행 중인 서버를 저장·정상 종료한다
                    CloseAction::Quit => false,
                };
                if stay {
                    api.prevent_exit();
                    tracing::info!("window closed; staying in the tray ({action:?})");
                }
            }
            // 앱이 끝나기 전에 실행 중인 마인크래프트 서버를 저장·정상 종료시킨다
            RunEvent::Exit => {
                if let Some(shell) = app.try_state::<Shell>() {
                    tauri::async_runtime::block_on(shell.engine.shutdown());
                }
            }
            _ => {}
        });
}

/// 개발 빌드 전용: `DSE_DEV_TOKEN`(32자 이상)으로 로컬 토큰을 고정해 자동화 테스트가 API를 부를 수 있게 한다.
/// 배포 빌드에서는 항상 무시한다.
fn dev_token_override() -> Option<String> {
    if !cfg!(debug_assertions) {
        return None;
    }
    std::env::var("DSE_DEV_TOKEN")
        .ok()
        .filter(|t| t.len() >= 32 && t.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// 메인 창을 보여 준다. 없으면(트레이로 내려가며 없앴으면) 새로 만든다.
fn open_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN_WINDOW) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return;
    }
    let Some(shell) = app.try_state::<Shell>() else {
        return;
    };
    let result =
        WebviewWindowBuilder::new(app, MAIN_WINDOW, WebviewUrl::External(shell.ui_url.clone()))
            .title("도트 서버 엔진")
            .decorations(false)
            .shadow(true)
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
            // 로그 내보내기 같은 내려받기는 다운로드 폴더에 저장하고, 끝나면 탐색기로 파일 위치를 보여 준다
            .on_download(|_webview, event| {
                if let tauri::webview::DownloadEvent::Finished {
                    path: Some(path),
                    success: true,
                    ..
                } = event
                    && let Err(e) = tauri_plugin_opener::reveal_item_in_dir(&path)
                {
                    tracing::warn!("cannot show downloaded file: {e}");
                }
                true
            })
            .build();
    match result {
        Ok(window) => {
            let _ = window.set_focus();
        }
        Err(e) => tracing::error!("cannot open window: {e}"),
    }
}

fn build_tray(app: &AppHandle) -> tauri::Result<MenuItem<tauri::Wry>> {
    let status = MenuItem::with_id(app, "status", "실행 중인 서버 없음", false, None::<&str>)?;
    let open = MenuItem::with_id(app, "open", "열기", true, None::<&str>)?;
    let quit = MenuItem::with_id(
        app,
        "quit",
        "종료 (실행 중인 서버 저장 후 정지)",
        true,
        None::<&str>,
    )?;
    let menu = Menu::with_items(
        app,
        &[&status, &PredefinedMenuItem::separator(app)?, &open, &quit],
    )?;
    let mut tray = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip("도트 서버 엔진")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => open_main_window(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray: &TrayIcon, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                open_main_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(status)
}

/// 실행 중(시작 중·종료 중 포함)인 서버 수
fn remote_on(app: &AppHandle) -> bool {
    app.try_state::<Shell>().is_some_and(|s| s.engine.remote_listen_plan().is_some())
}

fn running_servers(app: &AppHandle) -> usize {
    app.try_state::<Shell>()
        .and_then(|s| s.engine.list_instances(&Principal::LocalUi).ok())
        .map_or(0, |list| {
            list.iter()
                .filter(|i| {
                    matches!(
                        i.status,
                        InstanceStatus::Starting
                            | InstanceStatus::Running
                            | InstanceStatus::Stopping
                    ) || i
                        .recovery
                        .as_ref()
                        // 자동 재시작을 기다리는 서버가 있으면 창을 닫아도 앱이 남아 있어야 한다
                        .is_some_and(|r| r.state == RecoveryState::Waiting)
                })
                .count()
        })
}

/// 서버 상태가 바뀔 때마다 트레이 툴팁·메뉴 문구를 갱신한다 (이벤트 기반, 폴링 없음)
fn watch_server_status(app: AppHandle, engine: Arc<Engine>) {
    let mut events = engine.subscribe();
    tauri::async_runtime::spawn(async move {
        loop {
            match events.recv().await {
                Ok(EngineEvent::Status { .. } | EngineEvent::Recovery { .. })
                | Err(RecvError::Lagged(_)) => {
                    let n = running_servers(&app);
                    let text = if n == 0 {
                        "실행 중인 서버 없음".to_owned()
                    } else {
                        format!("실행 중인 서버 {n}개")
                    };
                    if let Some(shell) = app.try_state::<Shell>() {
                        let _ = shell.status_item.set_text(&text);
                    }
                    if let Some(tray) = app.tray_by_id(TRAY_ID) {
                        let _ = tray.set_tooltip(Some(format!("도트 서버 엔진 — {text}")));
                    }
                }
                Ok(_) => {}
                Err(RecvError::Closed) => break,
            }
        }
    });
}
