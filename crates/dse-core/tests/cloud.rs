//! Google Drive 백업 통합 테스트 (M3-6): 가짜 Google 서버로 로그인(루프백·PKCE) → 암호화 업로드(끊김 뒤 이어 보내기)
//! → 목록 → 받기(복호화·검증) → 삭제 → 연결 해제

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use dse_core::{
    CoreError, CreateBackup, DataRoot, DataRootMode, DownloadCloudBackup, Engine, FinishGoogleLogin, InstanceId,
    Principal, SetBackupPassword,
    backup::verify_archive,
    cloud::google::{ClientCreds, Endpoints},
    instance::{Channel, INSTANCE_FILE, InstanceManifest, SERVER_DIR, ServerKind, Source, SourceType},
    task::{TaskInfo, TaskState},
};
use serde_json::{Value, json};

const WAIT: Duration = Duration::from_secs(20);

#[derive(Default)]
struct Fake {
    port: u16,
    files: HashMap<String, (Value, Vec<u8>)>,
    sessions: HashMap<String, (Value, Vec<u8>, u64)>,
    next: u32,
    /// 첫 업로드 조각을 한 번 실패시킨다 (이어 보내기 시험)
    fail_once: bool,
    revoked: Vec<String>,
    refreshes: u32,
}

type Shared = Arc<Mutex<Fake>>;

fn authorized(h: &HeaderMap) -> bool {
    h.get("authorization").and_then(|v| v.to_str().ok()).is_some_and(|v| v.starts_with("Bearer at"))
}

fn form(body: &[u8]) -> HashMap<String, String> {
    reqwest_url(&format!("http://x/?{}", String::from_utf8_lossy(body)))
}

fn reqwest_url(url: &str) -> HashMap<String, String> {
    let q = url.split_once('?').map(|(_, q)| q).unwrap_or_default();
    q.split('&')
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| (k.to_owned(), percent_decode(v)))
        .collect()
}

fn percent_decode(s: &str) -> String {
    let s = s.replace('+', " ");
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

async fn token(State(s): State<Shared>, body: Bytes) -> Response {
    let f = form(&body);
    match f.get("grant_type").map(String::as_str) {
        Some("authorization_code") if f.get("code").map(String::as_str) == Some("good-code") && f.get("code_verifier").is_some_and(|v| v.len() >= 43) => {
            Json(json!({ "access_token": "at1", "expires_in": 3600, "refresh_token": "rt1" })).into_response()
        }
        Some("refresh_token") if f.get("refresh_token").map(String::as_str) == Some("rt1") => {
            s.lock().unwrap().refreshes += 1;
            Json(json!({ "access_token": "at2", "expires_in": 3600 })).into_response()
        }
        _ => (StatusCode::BAD_REQUEST, Json(json!({ "error": "invalid_grant" }))).into_response(),
    }
}

async fn revoke(State(s): State<Shared>, body: Bytes) -> StatusCode {
    let f = form(&body);
    s.lock().unwrap().revoked.push(f.get("token").cloned().unwrap_or_default());
    StatusCode::OK
}

async fn about(h: HeaderMap) -> Response {
    if !authorized(&h) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    Json(json!({ "user": { "emailAddress": "tester@example.com" } })).into_response()
}

/// `value='…'` 꼴의 값을 꺼낸다
fn value_after(q: &str, key: &str) -> Option<String> {
    let at = q.find(&format!("key='{key}' and value='"))? + key.len() + 18;
    Some(q[at..].split('\'').next()?.to_owned())
}

async fn list(State(s): State<Shared>, h: HeaderMap, Query(p): Query<HashMap<String, String>>) -> Response {
    if !authorized(&h) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let q = p.get("q").cloned().unwrap_or_default();
    let s = s.lock().unwrap();
    let files: Vec<Value> = s
        .files
        .values()
        .map(|(meta, _)| meta.clone())
        .filter(|meta| {
            if q.contains("dseRoot") {
                meta["appProperties"]["dseRoot"] == "1"
            } else if let Some(inst) = value_after(&q, "dseInstance") {
                meta["appProperties"]["dseInstance"] == inst.as_str()
            } else {
                false
            }
        })
        .collect();
    Json(json!({ "files": files })).into_response()
}

async fn create(State(s): State<Shared>, h: HeaderMap, Json(meta): Json<Value>) -> Response {
    if !authorized(&h) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let mut s = s.lock().unwrap();
    s.next += 1;
    let id = format!("folder{}", s.next);
    let mut meta = meta;
    meta["id"] = json!(id);
    s.files.insert(id.clone(), (meta, Vec::new()));
    Json(json!({ "id": id })).into_response()
}

async fn start_upload(State(s): State<Shared>, h: HeaderMap, Json(meta): Json<Value>) -> Response {
    if !authorized(&h) || h.get("x-upload-content-length").is_none() {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let total: u64 = h["x-upload-content-length"].to_str().unwrap().parse().unwrap();
    let mut s = s.lock().unwrap();
    s.next += 1;
    let session = format!("s{}", s.next);
    let port = s.port;
    s.sessions.insert(session.clone(), (meta, Vec::new(), total));
    (StatusCode::OK, [("location", format!("http://127.0.0.1:{port}/session/{session}"))]).into_response()
}

async fn chunk(State(s): State<Shared>, Path(session): Path<String>, h: HeaderMap, body: Bytes) -> Response {
    let mut s = s.lock().unwrap();
    let range = h.get("content-range").and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
    if range.starts_with("bytes */") {
        let got = s.sessions[&session].1.len();
        return if got == 0 {
            StatusCode::PERMANENT_REDIRECT.into_response()
        } else {
            (StatusCode::PERMANENT_REDIRECT, [("range", format!("bytes=0-{}", got - 1))]).into_response()
        };
    }
    if s.fail_once {
        s.fail_once = false;
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let start: usize = range.trim_start_matches("bytes ").split('-').next().unwrap().parse().unwrap();
    let entry = s.sessions.get_mut(&session).unwrap();
    assert_eq!(start, entry.1.len(), "chunks must continue where the server stopped");
    entry.1.extend_from_slice(&body);
    if (entry.1.len() as u64) < entry.2 {
        let got = entry.1.len();
        return (StatusCode::PERMANENT_REDIRECT, [("range", format!("bytes=0-{}", got - 1))]).into_response();
    }
    let (mut meta, data, _) = s.sessions.remove(&session).unwrap();
    s.next += 1;
    let id = format!("file{}", s.next);
    meta["id"] = json!(id);
    meta["size"] = json!(data.len().to_string());
    meta["createdTime"] = json!(format!("2026-11-28T00:00:{:02}Z", s.next));
    s.files.insert(id, (meta.clone(), data));
    Json(meta).into_response()
}

async fn file(State(s): State<Shared>, h: HeaderMap, Path(id): Path<String>) -> Response {
    if !authorized(&h) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    match s.lock().unwrap().files.get(&id) {
        Some((_, data)) => data.clone().into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn remove(State(s): State<Shared>, h: HeaderMap, Path(id): Path<String>) -> StatusCode {
    if !authorized(&h) {
        return StatusCode::UNAUTHORIZED;
    }
    match s.lock().unwrap().files.remove(&id) {
        Some(_) => StatusCode::NO_CONTENT,
        None => StatusCode::NOT_FOUND,
    }
}

async fn fake_google() -> (Shared, Endpoints) {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let shared: Shared = Arc::new(Mutex::new(Fake { port, fail_once: true, ..Fake::default() }));
    let app = Router::new()
        .route("/token", post(token))
        .route("/revoke", post(revoke))
        .route("/api/about", get(about))
        .route("/api/files", get(list).post(create))
        .route("/api/files/{id}", get(file).delete(remove))
        .route("/upload/files", post(start_upload))
        .route("/session/{id}", put(chunk))
        .with_state(Arc::clone(&shared));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let base = format!("http://127.0.0.1:{port}");
    let ep = Endpoints {
        auth: format!("{base}/auth"),
        token: format!("{base}/token"),
        revoke: format!("{base}/revoke"),
        api: format!("{base}/api"),
        upload: format!("{base}/upload"),
    };
    (shared, ep)
}

struct Fixture {
    _tmp: tempfile::TempDir,
    root: DataRoot,
    engine: Arc<Engine>,
    id: InstanceId,
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let root = DataRoot::at(tmp.path().join("dse"), DataRootMode::Custom);
    root.ensure_layout().unwrap();
    let manifest = InstanceManifest::new(
        "클라우드 서버",
        ServerKind::Bedrock,
        Source { source_type: SourceType::Custom, channel: Some(Channel::Release), version: Some("1.0.0".into()), software: None, build: None },
    )
    .unwrap();
    let dir = root.instances_dir().join(manifest.id.as_str());
    let world = dir.join(SERVER_DIR).join("worlds/W/db");
    std::fs::create_dir_all(&world).unwrap();
    manifest.save(&dir.join(INSTANCE_FILE)).unwrap();
    std::fs::write(dir.join(SERVER_DIR).join("server.properties"), "level-name=W\r\n").unwrap();
    // 압축이 잘 안 되는 내용 300KiB
    let noise: Vec<u8> = (0..300 * 1024u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
    std::fs::write(world.join("000005.ldb"), noise).unwrap();
    std::fs::write(dir.join(SERVER_DIR).join("worlds/W/level.dat"), b"secret level data").unwrap();
    let id = manifest.id.clone();
    Fixture { engine: Arc::new(Engine::open(root.clone()).unwrap()), root, _tmp: tmp, id }
}

impl Fixture {
    async fn finish(&self, task: &TaskInfo) -> TaskInfo {
        let end = tokio::time::Instant::now() + WAIT;
        loop {
            let now = self.engine.get_task(&Principal::LocalUi, &task.id).unwrap();
            if now.state != TaskState::Running {
                return now;
            }
            assert!(tokio::time::Instant::now() < end, "task did not finish");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

/// 연결을 끝낸 엔진 (브라우저 대신 루프백 주소를 직접 부른다)
async fn connect(f: &Fixture, ep: Endpoints) {
    let who = Principal::LocalUi;
    f.engine.use_google_endpoints_for_tests(ep);
    let creds = ClientCreds { client_id: "123-abc.apps.googleusercontent.com".into(), client_secret: "GOCSPX-test".into() };
    f.engine.set_google_client(&who, creds).await.unwrap();
    let login = f.engine.start_google_login(&who).await.unwrap();
    let p = reqwest_url(&login.auth_url);
    let back = format!("{}/?code=good-code&state={}", p["redirect_uri"], p["state"]);
    let done = FinishGoogleLogin { redirect_url: back };
    f.engine.finish_google_login(&who, done).await.unwrap();
    f.engine
        .set_backup_password(&who, SetBackupPassword { password: "cloud test pass".into() })
        .await
        .unwrap();
}

/// 예약 백업이 끝나면 Drive에도 올리고, Drive 쪽은 정한 개수만 남긴다
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scheduled_backups_are_uploaded_and_pruned() {
    let f = fixture();
    let (fake, ep) = fake_google().await;
    fake.lock().unwrap().fail_once = false;
    connect(&f, ep.clone()).await;
    let (root, id) = (f.root.clone(), f.id.clone());
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let scheduled_in_cloud = |fake: &Shared| {
        fake.lock().unwrap().files.values().filter(|(m, _)| m["appProperties"]["dseReason"] == "scheduled").count()
    };
    for round in 0..2u64 {
        // 엔진을 닫고 예약을 지난 시각으로 돌린 뒤 다시 연다 (매번 월드를 바꿔 건너뛰지 않게)
        let path = root.instances_dir().join(id.as_str()).join(INSTANCE_FILE);
        let mut m = InstanceManifest::load(&path).unwrap();
        m.backup.schedule = "hourly".into();
        m.backup.every_hours = 1;
        m.backup.cloud_upload = true;
        m.backup.cloud_keep_last = 1;
        m.backup.since = Some(now - 7200);
        m.backup.last_run = Some(now - 7200);
        m.save(&path).unwrap();
        std::fs::write(root.instances_dir().join(id.as_str()).join(format!("{SERVER_DIR}/worlds/W/db/00010{round}.ldb")), b"x").unwrap();
        let engine = Arc::new(Engine::open(root.clone()).unwrap());
        engine.use_google_endpoints_for_tests(ep.clone());
        let scheduler = tokio::spawn(Arc::clone(&engine).run_backup_scheduler());
        let end = tokio::time::Instant::now() + WAIT;
        let want = round as usize + 1;
        loop {
            let uploads = fake.lock().unwrap().files.values().filter(|(m, _)| m["appProperties"]["dseInstance"] == id.as_str()).count();
            let prunes = engine
                .read_logs(&Principal::LocalUi, &id, dse_core::ReadLogs::of(dse_core::logstore::LogKind::Admin))
                .await
                .unwrap()
                .entries
                .iter()
                .filter(|e| e.s == "cloud.upload")
                .count();
            if prunes >= 1 && uploads >= 1 && (round == 0 || scheduled_in_cloud(&fake) == 1 && fake_has_new(&fake, want)) {
                break;
            }
            assert!(tokio::time::Instant::now() < end, "scheduled upload did not happen (round {round})");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        scheduler.abort();
    }
    // 두 번 올렸지만 Drive에는 최근 하나만 남는다
    assert_eq!(scheduled_in_cloud(&fake), 1);
}

/// 만들어진 파일 번호가 `n`개 이상 쌓였는지 (지운 것 포함)
fn fake_has_new(fake: &Shared, n: usize) -> bool {
    fake.lock().unwrap().next as usize > n
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn google_drive_round_trip() {
    let f = fixture();
    let (fake, ep) = fake_google().await;
    let who = Principal::LocalUi;
    f.engine.use_google_endpoints_for_tests(ep);

    // 준비 전에는 올릴 수 없다
    let backup = f.finish(&f.engine.create_backup(&who, &f.id, CreateBackup::default()).unwrap()).await;
    assert_eq!(backup.state, TaskState::Succeeded, "{:?}", backup.error);
    let name = backup.detail.unwrap();
    assert!(matches!(f.engine.upload_backup(&who, &f.id, &name), Err(CoreError::Conflict(_))));
    // 공식 빌드처럼 클라이언트가 들어 있으면(.env·CI 시크릿) 바로 로그인을 시작할 수 있다
    if !f.engine.google_status(&who).unwrap().built_in_client {
        assert!(f.engine.start_google_login(&who).await.is_err(), "needs a client first");
    }

    // 클라이언트 검사 → 로그인(루프백)
    let bad = ClientCreds { client_id: "nope".into(), client_secret: "x".into() };
    assert!(f.engine.set_google_client(&who, bad).await.is_err());
    let creds = ClientCreds { client_id: "123-abc.apps.googleusercontent.com".into(), client_secret: "GOCSPX-test".into() };
    f.engine.set_google_client(&who, creds).await.unwrap();
    let login = f.engine.start_google_login(&who).await.unwrap();
    assert!(login.status.login_pending);
    let params = reqwest_url(&login.auth_url);
    assert_eq!(params["scope"], "https://www.googleapis.com/auth/drive.file");
    assert_eq!(params["code_challenge_method"], "S256");
    // 다른 시도의 주소는 거부
    let wrong = FinishGoogleLogin { redirect_url: format!("{}/?code=good-code&state=other", params["redirect_uri"]) };
    assert!(f.engine.finish_google_login(&who, wrong).await.is_err());
    // 브라우저가 돌아온다
    let back = format!("{}/?code=good-code&state={}&scope=x", params["redirect_uri"], params["state"]);
    let page = reqwest::get(&back).await.unwrap();
    assert!(page.status().is_success());
    let end = tokio::time::Instant::now() + WAIT;
    let status = loop {
        let s = f.engine.google_status(&who).unwrap();
        if s.connected {
            break s;
        }
        assert!(tokio::time::Instant::now() < end, "login did not complete");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(status.account.as_deref(), Some("tester@example.com"));
    assert!(!status.encryption_ready);
    // 토큰은 평문으로 남지 않는다 (Windows)
    if cfg!(windows) {
        let raw = std::fs::read(f.root.path().join("secrets.bin")).unwrap();
        assert!(!raw.windows(3).any(|w| w == b"rt1"));
    }

    // 백업 암호가 있어야 올린다
    assert!(matches!(f.engine.upload_backup(&who, &f.id, &name), Err(CoreError::Conflict(_))));
    f.engine
        .set_backup_password(&who, SetBackupPassword { password: "cloud test pass".into() })
        .await
        .unwrap();
    let up = f.finish(&f.engine.upload_backup(&who, &f.id, &name).unwrap()).await;
    assert_eq!(up.state, TaskState::Succeeded, "{:?}", up.error);
    {
        let fake = fake.lock().unwrap();
        let (meta, data) = fake.files.values().find(|(m, _)| m["appProperties"]["dseBackup"] == name.as_str()).unwrap();
        assert!(data.starts_with(b"DSEENC1\n"), "uploaded data must be encrypted");
        assert!(!data.windows(17).any(|w| w == b"secret level data"));
        assert_eq!(meta["appProperties"]["dseInstance"], f.id.as_str());
        assert!(fake.files.values().any(|(m, _)| m["appProperties"]["dseRoot"] == "1"), "folder created");
        assert!(fake.sessions.is_empty());
    }
    // 같은 백업을 다시 올리면 새로 만들지 않는다
    let again = f.finish(&f.engine.upload_backup(&who, &f.id, &name).unwrap()).await;
    assert_eq!(again.detail, up.detail);

    let list = f.engine.list_cloud_backups(&who, &f.id).await.unwrap();
    assert_eq!(list.len(), 1);
    assert!(list[0].local);
    let file_id = list[0].file_id.clone();

    // 로컬 백업을 지우고 Drive에서 다시 받는다
    f.engine.delete_backup(&who, &f.id, &name).await.unwrap();
    let down = f
        .finish(&f.engine.download_cloud_backup(&who, &f.id, &file_id, DownloadCloudBackup::default()).unwrap())
        .await;
    assert_eq!(down.state, TaskState::Succeeded, "{:?}", down.error);
    let local = f.root.backups_dir().join(f.id.as_str()).join(&name);
    verify_archive(&local, &mut |_| {}).unwrap();
    // 이미 있으면 다시 받지 않는다
    let dup = f
        .finish(&f.engine.download_cloud_backup(&who, &f.id, &file_id, DownloadCloudBackup::default()).unwrap())
        .await;
    assert_eq!(dup.state, TaskState::Failed);

    // 다른 암호로 바꾼 뒤에는 옛 암호를 입력해야 받을 수 있다
    f.engine.delete_backup(&who, &f.id, &name).await.unwrap();
    f.engine
        .set_backup_password(&who, SetBackupPassword { password: "another password".into() })
        .await
        .unwrap();
    let need = f
        .finish(&f.engine.download_cloud_backup(&who, &f.id, &file_id, DownloadCloudBackup::default()).unwrap())
        .await;
    assert_eq!(need.state, TaskState::Failed);
    let req = DownloadCloudBackup { password: Some("cloud test pass".into()) };
    let ok = f.finish(&f.engine.download_cloud_backup(&who, &f.id, &file_id, req).unwrap()).await;
    assert_eq!(ok.state, TaskState::Succeeded, "{:?}", ok.error);

    // 삭제와 권한
    let agent = Principal::Agent { token_id: "t".into() };
    assert!(f.engine.delete_cloud_backup(&agent, &f.id, &file_id).await.is_err());
    assert!(f.engine.start_google_login(&agent).await.is_err());
    f.engine.delete_cloud_backup(&who, &f.id, &file_id).await.unwrap();
    assert!(f.engine.list_cloud_backups(&who, &f.id).await.unwrap().is_empty());

    // 연결 해제: Google 쪽 권한도 거두고 토큰을 지운다
    let off = f.engine.disconnect_google(&who).await.unwrap();
    assert!(!off.connected && off.client_configured);
    assert_eq!(fake.lock().unwrap().revoked, ["rt1"]);
    assert!(f.engine.list_cloud_backups(&who, &f.id).await.is_err());
}
