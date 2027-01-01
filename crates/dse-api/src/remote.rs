//! 다른 기기의 브라우저를 받는 리스너 (M4).
//!
//! 같은 API와 웹 UI를 쓰지만 입구가 다르다: 로컬 토큰은 통하지 않고 로그인한 세션만 받는다.
//!
//! - 원격 접속을 켰을 때만 포트를 연다. 끄거나 포트를 바꾸면 열린 연결까지 끊는다.
//! - 같은 네트워크·Tailscale: HTTP 그대로. Tailscale은 그 자체로 암호화한다.
//! - 인터넷: 허용했을 때만, 그것도 HTTPS만 받는다. 그냥 HTTP로 오면 HTTPS로 보낸다.
//!   인증서는 이 기기에서 만든 것이라 브라우저가 처음 한 번 경고한다.
//! - 로그인 전에는 로그인 화면(정적 파일)과 로그인 요청만 받는다. 연결 수와 머리말 시간을 제한한다.

use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Extension, Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, HeaderValue, Request, StatusCode, Uri, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::post,
};
use dse_core::{CoreError, CoreResult, Engine, LoginOutcome, Principal, RemoteListen, is_public};
use dse_core::network::{AddressKind, classify, host_addresses};
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    service::TowerToHyperService,
};
use rustls_pki_types::{CertificateDer, PrivatePkcs8KeyDer, pem::PemObject};
use serde::Deserialize;
use serde_json::json;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    task::JoinSet,
};
use tokio_rustls::{TlsAcceptor, rustls};

use crate::{ApiState, api_routes, auth, error::ApiResult, ui};

const MAX_CONNECTIONS: usize = 256;
const MAX_PER_ADDRESS: usize = 32;
/// 첫 글자, TLS 인사, 요청 머리말을 기다리는 시간
const GREETING: Duration = Duration::from_secs(10);
/// 포트를 열지 못했을 때 다시 해 보는 간격
const RETRY: Duration = Duration::from_secs(60);
/// TLS 연결의 첫 바이트 (handshake)
const TLS_HANDSHAKE: u8 = 0x16;

#[derive(Clone, Copy)]
struct Peer {
    ip: IpAddr,
}

/// 원격 입구의 라우터
pub(crate) fn router(engine: Arc<Engine>) -> Router {
    let state = ApiState::remote(engine);
    let api = api_routes(state.clone())
        .route("/auth/logout", post(logout).route_layer(middleware::from_fn_with_state(state.clone(), auth::require_token)))
        .route("/auth/login", post(login).layer(DefaultBodyLimit::max(4096)));
    Router::new()
        .nest("/api/v1", api)
        .fallback(ui::static_handler)
        .layer(middleware::from_fn(guard_headers))
        .with_state(state)
}

/// 다른 사이트 안에 끼워 넣지 못하게 하고, 이 화면의 코드만 실행하게 한다
async fn guard_headers(req: Request<Body>, next: Next) -> Response {
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    for (name, value) in [
        (header::CONTENT_SECURITY_POLICY, "script-src 'self'; object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'"),
        (header::X_FRAME_OPTIONS, "DENY"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
    ] {
        h.insert(name, HeaderValue::from_static(value));
    }
    res
}

#[derive(Deserialize)]
struct Login {
    password: String,
    #[serde(default)]
    remember: bool,
}

async fn login(
    State(state): State<ApiState>,
    Extension(peer): Extension<Peer>,
    headers: HeaderMap,
    Json(body): Json<Login>,
) -> ApiResult<Response> {
    let agent = headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or("");
    Ok(match state.engine.remote_login(peer.ip, body.password, &device_name(agent), body.remember).await? {
        LoginOutcome::Ok { token } => ([(header::CACHE_CONTROL, "no-store")], Json(json!({ "token": token }))).into_response(),
        LoginOutcome::Wrong => {
            (StatusCode::UNAUTHORIZED, Json(json!({ "error": "wrong_password", "message": "wrong password" }))).into_response()
        }
        LoginOutcome::Wait(secs) => (
            StatusCode::TOO_MANY_REQUESTS,
            [(header::RETRY_AFTER, secs.to_string())],
            Json(json!({ "error": "too_many_attempts", "message": "try again later", "retryAfterSecs": secs })),
        )
            .into_response(),
    })
}

async fn logout(State(state): State<ApiState>, Extension(who): Extension<Principal>) -> ApiResult<StatusCode> {
    state.engine.remote_logout(&who)?;
    Ok(StatusCode::NO_CONTENT)
}

/// 로그인한 기기 목록에 보일 이름. 사용자 에이전트에서 기기와 브라우저만 고른다.
fn device_name(agent: &str) -> String {
    let pick = |list: &[(&str, &'static str)]| list.iter().find(|(key, _)| agent.contains(key)).map(|(_, name)| *name);
    let os = pick(&[
        ("iPhone", "iPhone"),
        ("iPad", "iPad"),
        ("Android", "Android"),
        ("Windows", "Windows"),
        ("Macintosh", "Mac"),
        ("CrOS", "Chromebook"),
        ("Linux", "Linux"),
    ]);
    let browser = pick(&[
        ("SamsungBrowser", "Samsung Internet"),
        ("Whale", "Whale"),
        ("Edg", "Edge"),
        ("OPR", "Opera"),
        ("Firefox", "Firefox"),
        ("FxiOS", "Firefox"),
        ("CriOS", "Chrome"),
        ("Chrome", "Chrome"),
        ("Safari", "Safari"),
    ]);
    match (os, browser) {
        (Some(os), Some(b)) => format!("{os} · {b}"),
        (Some(x), None) | (None, Some(x)) => x.to_owned(),
        (None, None) => "알 수 없는 기기".to_owned(),
    }
}

// ---------------------------------------------------------------- 리스너

/// 리스너를 여는 주소. 개발 빌드의 시험은 `DSE_REMOTE_BIND`로 이 기기에만 연다(방화벽 물음이 뜨지 않게).
fn bind_address() -> IpAddr {
    if cfg!(debug_assertions)
        && let Some(ip) = std::env::var("DSE_REMOTE_BIND").ok().and_then(|v| v.parse().ok())
    {
        return ip;
    }
    IpAddr::V4(Ipv4Addr::UNSPECIFIED)
}

/// 원격 접속 설정을 따라 포트를 열고 닫는다 (엔진이 도는 동안 계속)
pub async fn run_remote(engine: Arc<Engine>) {
    run_on(engine, bind_address()).await;
}

async fn run_on(engine: Arc<Engine>, bind: IpAddr) {
    let mut changes = engine.remote_settings_changes();
    loop {
        changes.borrow_and_update();
        let Some(plan) = engine.remote_listen_plan() else {
            engine.set_remote_listening(RemoteListen::default());
            if changes.changed().await.is_err() {
                return;
            }
            continue;
        };
        match TcpListener::bind((bind, plan.port)).await {
            Ok(listener) => {
                tracing::info!("remote access listening on {bind}:{}", plan.port);
                engine.set_remote_listening(RemoteListen { port: Some(plan.port), error: None });
                tokio::select! {
                    () = accept_all(listener, Arc::clone(&engine), plan.internet, plan.port) => {}
                    changed = changes.changed() => if changed.is_err() { return },
                }
                engine.set_remote_listening(RemoteListen::default());
            }
            Err(e) => {
                tracing::warn!("remote access cannot listen on port {}: {e}", plan.port);
                let hint = crate::bind_error_hint(&e).map_or_else(|| e.to_string(), str::to_owned);
                engine.set_remote_listening(RemoteListen { port: None, error: Some(hint) });
                let _ = tokio::time::timeout(RETRY, changes.changed()).await;
            }
        }
    }
}

/// 주소마다 연결 수를 센다
#[derive(Default)]
struct PerAddress(Mutex<HashMap<IpAddr, usize>>);

struct Counted(Arc<PerAddress>, IpAddr);

impl PerAddress {
    fn enter(self: &Arc<Self>, ip: IpAddr) -> Option<Counted> {
        let mut all = self.0.lock().expect("connection counts");
        let n = all.entry(ip).or_default();
        if *n >= MAX_PER_ADDRESS {
            return None;
        }
        *n += 1;
        Some(Counted(Arc::clone(self), ip))
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        let mut all = self.0.0.lock().expect("connection counts");
        if let Some(n) = all.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                all.remove(&self.1);
            }
        }
    }
}

/// 이 함수가 버려지면 [`JoinSet`]과 함께 열린 연결도 모두 끊긴다
async fn accept_all(listener: TcpListener, engine: Arc<Engine>, internet: bool, port: u16) {
    let app = router(Arc::clone(&engine));
    let tls = match acceptor(&engine) {
        Ok(tls) => Some(tls),
        Err(e) => {
            tracing::error!("remote access has no HTTPS: {e}");
            None
        }
    };
    let room = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let counts = Arc::new(PerAddress::default());
    let mut open = JoinSet::new();
    loop {
        // 끝난 연결을 치운다
        while open.try_join_next().is_some() {}
        let (stream, addr) = match listener.accept().await {
            Ok(x) => x,
            Err(e) => {
                tracing::debug!("remote accept: {e}");
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        let ip = addr.ip().to_canonical();
        if from_internet(ip) && !internet {
            continue;
        }
        let (Ok(permit), Some(counted)) = (Arc::clone(&room).try_acquire_owned(), counts.enter(ip)) else { continue };
        let (app, tls) = (app.clone(), tls.clone());
        open.spawn(async move {
            let _keep = (permit, counted);
            serve_one(stream, addr, ip, app, tls, port).await;
        });
    }
}

async fn serve_one(stream: TcpStream, addr: SocketAddr, ip: IpAddr, app: Router, tls: Option<TlsAcceptor>, port: u16) {
    let _ = stream.set_nodelay(true);
    let mut first = [0u8; 1];
    let Ok(Ok(1)) = tokio::time::timeout(GREETING, stream.peek(&mut first)).await else { return };
    let app = app.layer(Extension(Peer { ip }));
    if first[0] == TLS_HANDSHAKE {
        let Some(tls) = tls else { return };
        match tokio::time::timeout(GREETING, tls.accept(stream)).await {
            Ok(Ok(stream)) => http(stream, app).await,
            Ok(Err(e)) => tracing::debug!("remote TLS with {addr}: {e}"),
            Err(_) => {}
        }
    } else if from_internet(ip) {
        // 비밀번호가 남의 망을 지나가므로 인터넷에서는 HTTPS만 받는다
        http(stream, Router::new().fallback(move |h: HeaderMap, uri: Uri| async move { to_https(&h, &uri, port) })).await;
    } else {
        http(stream, app).await;
    }
}

/// 100.64.0.0/10은 Tailscale 주소지만 통신사가 가입자끼리 나눠 쓰기도 한다.
/// 이 기기에 Tailscale 주소가 있을 때만 Tailscale로 본다.
fn from_internet(ip: IpAddr) -> bool {
    let shared = matches!(ip, IpAddr::V4(v4) if classify(v4) == Some(AddressKind::Tailscale));
    is_public(ip) || (shared && !host_addresses().iter().any(|a| a.kind == AddressKind::Tailscale))
}

fn to_https(headers: &HeaderMap, uri: &Uri, port: u16) -> Response {
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("");
    // 공유기가 다른 번호로 넘겼을 수 있어 브라우저가 쓴 주소를 그대로 따른다
    let ok = !host.is_empty() && host.chars().all(|c| c.is_ascii_alphanumeric() || ".-:[]".contains(c));
    if !ok {
        return (StatusCode::BAD_REQUEST, format!("use https:// (port {port})")).into_response();
    }
    let path = uri.path_and_query().map_or("/", |p| p.as_str());
    let path = if path.starts_with('/') { path } else { "/" };
    (StatusCode::TEMPORARY_REDIRECT, [(header::LOCATION, format!("https://{host}{path}"))]).into_response()
}

async fn http<S>(stream: S, app: Router)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let result = hyper::server::conn::http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(GREETING)
        .serve_connection(TokioIo::new(stream), TowerToHyperService::new(app))
        .with_upgrades()
        .await;
    if let Err(e) = result {
        tracing::debug!("remote connection: {e}");
    }
}

/// 이 기기에서 만든 인증서로 TLS를 준비한다
fn acceptor(engine: &Engine) -> CoreResult<TlsAcceptor> {
    let bad = |e: &dyn std::fmt::Display| CoreError::Internal(format!("certificate: {e}"));
    let pem = engine.remote_tls(|| {
        let made = rcgen::generate_simple_self_signed(vec!["localhost".to_owned(), "dot-server-engine".to_owned()]).map_err(|e| bad(&e))?;
        Ok(format!("{}{}", made.cert.pem(), made.signing_key.serialize_pem()))
    })?;
    let cert = CertificateDer::from_pem_slice(pem.as_bytes()).map_err(|e| bad(&e))?;
    let key = PrivatePkcs8KeyDer::from_pem_slice(pem.as_bytes()).map_err(|e| bad(&e))?;
    let mut config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| bad(&e))?
        .with_no_client_auth()
        .with_single_cert(vec![cert], key.into())
        .map_err(|e| bad(&e))?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(TlsAcceptor::from(Arc::new(config)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use dse_core::{DataRoot, DataRootMode, UpdateRemoteAccess};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tower::ServiceExt;

    const PASSWORD: &str = "correct horse 42";

    fn engine() -> (tempfile::TempDir, Arc<Engine>) {
        let tmp = tempfile::tempdir().unwrap();
        let engine = Engine::open(DataRoot::at(tmp.path().join("dse"), DataRootMode::Custom)).unwrap();
        (tmp, Arc::new(engine))
    }

    async fn free_port() -> u16 {
        TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap().local_addr().unwrap().port()
    }

    async fn turn_on(engine: &Engine, port: u16, internet: bool) -> dse_core::RemoteAccessView {
        let req = UpdateRemoteAccess { enabled: Some(true), port: Some(port), internet: Some(internet), password: Some(PASSWORD.into()) };
        engine.update_remote_access(&Principal::LocalUi, req).await.unwrap()
    }

    fn from(ip: &str, req: Request<Body>) -> Request<Body> {
        let mut req = req;
        req.extensions_mut().insert(Peer { ip: ip.parse().unwrap() });
        req
    }

    fn post_login(password: &str) -> Request<Body> {
        Request::post("/api/v1/auth/login")
            .header("content-type", "application/json")
            .header("user-agent", "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) Version/18.0 Mobile/15E148 Safari/604.1")
            .body(Body::from(json!({ "password": password, "remember": true }).to_string()))
            .unwrap()
    }

    async fn json_of(res: Response) -> serde_json::Value {
        serde_json::from_slice(&to_bytes(res.into_body(), 1 << 20).await.unwrap()).unwrap()
    }

    fn get_with(path: &str, token: &str) -> Request<Body> {
        Request::get(path).header("authorization", format!("Bearer {token}")).body(Body::empty()).unwrap()
    }

    #[tokio::test]
    async fn only_a_login_opens_the_api() {
        let (_tmp, engine) = engine();
        engine.set_remote_listening(RemoteListen { port: Some(40_000), error: None });
        turn_on(&engine, 40_000, false).await;
        let app = router(Arc::clone(&engine));
        let call = async |req| app.clone().oneshot(from("192.168.0.9", req)).await.unwrap();

        // 로그인 전: 화면과 상태만. 로컬 토큰의 자리에 무엇을 넣어도 들어오지 못한다.
        let health = json_of(call(Request::get("/api/v1/health").body(Body::empty()).unwrap()).await).await;
        assert_eq!(health["login"], true);
        assert_eq!(call(get_with("/api/v1/engine", "x")).await.status(), StatusCode::UNAUTHORIZED);
        let page = call(Request::get("/").body(Body::empty()).unwrap()).await;
        assert_eq!(page.headers()[header::X_FRAME_OPTIONS], "DENY");

        assert_eq!(call(post_login("wrong one")).await.status(), StatusCode::UNAUTHORIZED);
        let token = json_of(call(post_login(PASSWORD)).await).await["token"].as_str().unwrap().to_owned();
        let info = json_of(call(get_with("/api/v1/engine", &token)).await).await;
        assert_eq!((&info["remoteUser"], &info["canOpenFolder"]), (&json!(true), &json!(false)));
        let view = json_of(call(get_with("/api/v1/remote", &token)).await).await;
        assert_eq!(view["sessions"][0]["device"], "iPhone · Safari");
        // 원격에서는 접속 설정을 바꾸지 못한다
        let change = Request::put("/api/v1/remote")
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(r#"{"internet":true}"#))
            .unwrap();
        assert_eq!(call(change).await.status(), StatusCode::FORBIDDEN);

        let out = Request::post("/api/v1/auth/logout").header("authorization", format!("Bearer {token}")).body(Body::empty()).unwrap();
        assert_eq!(call(out).await.status(), StatusCode::NO_CONTENT);
        assert_eq!(call(get_with("/api/v1/engine", &token)).await.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn guessing_is_stopped_for_that_address_only() {
        let (_tmp, engine) = engine();
        engine.set_remote_listening(RemoteListen { port: Some(40_001), error: None });
        turn_on(&engine, 40_001, false).await;
        let app = router(engine);
        for _ in 0..5 {
            assert_eq!(app.clone().oneshot(from("192.168.0.9", post_login("nope nope"))).await.unwrap().status(), StatusCode::UNAUTHORIZED);
        }
        // 맞는 비밀번호여도 기다려야 한다
        let res = app.clone().oneshot(from("192.168.0.9", post_login(PASSWORD))).await.unwrap();
        assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(json_of(res).await["retryAfterSecs"].as_u64().unwrap() > 50);
        assert_eq!(app.oneshot(from("192.168.0.10", post_login(PASSWORD))).await.unwrap().status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn the_local_entrance_has_no_login_and_ignores_sessions() {
        let (_tmp, engine) = engine();
        engine.set_remote_listening(RemoteListen { port: Some(40_002), error: None });
        turn_on(&engine, 40_002, false).await;
        let LoginOutcome::Ok { token } = engine.remote_login("127.0.0.1".parse().unwrap(), PASSWORD.into(), "x", false).await.unwrap() else { panic!() };
        let local = crate::router(ApiState::new(engine, "local-token"));
        assert_eq!(local.clone().oneshot(get_with("/api/v1/engine", &token)).await.unwrap().status(), StatusCode::UNAUTHORIZED);
        assert_eq!(local.clone().oneshot(get_with("/api/v1/engine", "local-token")).await.unwrap().status(), StatusCode::OK);
        assert_eq!(local.oneshot(post_login(PASSWORD)).await.unwrap().status(), StatusCode::NOT_FOUND);
    }

    async fn raw(port: u16, text: &str) -> String {
        let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.unwrap();
        s.write_all(text.as_bytes()).await.unwrap();
        let mut out = String::new();
        let _ = tokio::time::timeout(Duration::from_secs(5), s.read_to_string(&mut out)).await;
        out
    }

    #[tokio::test]
    async fn the_port_follows_the_settings_and_speaks_both() {
        let (_tmp, engine) = engine();
        let port = free_port().await;
        tokio::spawn(run_on(Arc::clone(&engine), IpAddr::V4(Ipv4Addr::LOCALHOST)));
        let view = turn_on(&engine, port, false).await;
        assert!(view.listening, "{view:?}");
        let ask = "GET /api/v1/health HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n";
        assert!(raw(port, ask).await.starts_with("HTTP/1.1 200"));

        // 같은 포트에서 HTTPS도 받는다
        let _ = rustls::crypto::ring::default_provider().install_default();
        let pem = engine.remote_tls(|| unreachable!()).unwrap();
        let mut roots = rustls::RootCertStore::empty();
        roots.add(CertificateDer::from_pem_slice(pem.as_bytes()).unwrap()).unwrap();
        let client = rustls::ClientConfig::builder().with_root_certificates(roots).with_no_client_auth();
        let tcp = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.unwrap();
        let mut tls = tokio_rustls::TlsConnector::from(Arc::new(client)).connect("localhost".try_into().unwrap(), tcp).await.unwrap();
        tls.write_all(ask.as_bytes()).await.unwrap();
        let mut out = Vec::new();
        let _ = tls.read_to_end(&mut out).await;
        assert!(String::from_utf8_lossy(&out).starts_with("HTTP/1.1 200"));

        // 화면이 열어 둔 이벤트 연결
        let LoginOutcome::Ok { token } = engine.remote_login("127.0.0.1".parse().unwrap(), PASSWORD.into(), "x", false).await.unwrap() else { panic!() };
        let mut events = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.unwrap();
        let open = format!(
            "GET /api/v1/events HTTP/1.1\r\nhost: x\r\nconnection: upgrade\r\nupgrade: websocket\r\nsec-websocket-version: 13\r\nsec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==\r\nsec-websocket-protocol: dse.v1, auth.{token}\r\n\r\n"
        );
        events.write_all(open.as_bytes()).await.unwrap();
        let mut hello = [0u8; 12];
        events.read_exact(&mut hello).await.unwrap();
        assert_eq!(&hello, b"HTTP/1.1 101");

        // 끄면 열린 연결까지 끊긴다
        let mut idle = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.unwrap();
        idle.write_all(b"GET").await.unwrap();
        let off = UpdateRemoteAccess { enabled: Some(false), ..Default::default() };
        assert!(!engine.update_remote_access(&Principal::LocalUi, off).await.unwrap().listening);
        let mut b = [0u8; 1];
        let end = tokio::time::timeout(Duration::from_secs(3), idle.read(&mut b)).await.expect("closed");
        assert!(matches!(end, Ok(0) | Err(_)));
        let mut rest = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(3), events.read_to_end(&mut rest)).await.expect("events closed");
        assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.is_err());
    }

    #[tokio::test]
    async fn a_taken_port_is_reported() {
        let (_tmp, engine) = engine();
        let taken = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        tokio::spawn(run_on(Arc::clone(&engine), IpAddr::V4(Ipv4Addr::LOCALHOST)));
        let view = turn_on(&engine, taken.local_addr().unwrap().port(), false).await;
        assert!(!view.listening && view.error.is_some(), "{view:?}");
    }

    #[test]
    fn plain_http_from_the_internet_is_sent_to_https() {
        assert!(from_internet("203.0.113.7".parse().unwrap()) && !from_internet("192.168.0.2".parse().unwrap()));
        let tailscale = host_addresses().iter().any(|a| a.kind == AddressKind::Tailscale);
        assert_eq!(from_internet("100.100.1.1".parse().unwrap()), !tailscale);
        let mut h = HeaderMap::new();
        h.insert(header::HOST, "play.example.com:25581".parse().unwrap());
        let res = to_https(&h, &"/a?b=1".parse().unwrap(), 25581);
        assert_eq!(res.headers()[header::LOCATION], "https://play.example.com:25581/a?b=1");
        h.insert(header::HOST, "evil.example/@x".parse().unwrap());
        assert_eq!(to_https(&h, &"/".parse().unwrap(), 25581).status(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn names_devices() {
        assert_eq!(device_name("Mozilla/5.0 (Linux; Android 15) Chrome/130.0 Mobile Safari/537.36"), "Android · Chrome");
        assert_eq!(device_name("curl/8"), "알 수 없는 기기");
    }
}
