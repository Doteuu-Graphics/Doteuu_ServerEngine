//! 다른 기기의 웹 브라우저로 관리하기 (M4): 켜고 끄기, 관리자 비밀번호, 로그인 세션, 로그인 시도 제한.
//!
//! - 기본은 꺼짐. 켜고 끄기·포트·인터넷 허용·비밀번호는 **이 기기의 화면에서만** 바꾼다. 원격으로 들어온
//!   사람이 접속 범위를 넓히거나 비밀번호를 바꿔 주인을 내쫓지 못한다.
//! - 비밀번호는 Argon2id로 만든 확인 값만, 세션은 토큰의 SHA-256만 비밀값 저장소에 둔다.
//! - 세션 토큰은 `Authorization` 헤더로만 받는다(쿠키가 아니라 다른 사이트가 몰래 쓸 수 없다).
//! - 듣는 소켓은 API 계층(`dse-api`의 `remote.rs`)이 연다. 여기는 그 상태만 보관한다.

use std::{
    collections::HashMap,
    net::{IpAddr, Ipv6Addr},
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use ring::digest;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::watch;

use super::Engine;
use crate::{
    CoreError, CoreResult, Principal,
    authz::{Access, authorize},
    config::{DEFAULT_REMOTE_PORT, RemoteConfig},
    crypto::BackupKey,
    network::{AddressKind, classify, host_addresses},
    util::{format_rfc3339_utc, new_ulid},
};

const PASSWORD_KEY: &str = "remote.password";
const SESSIONS_KEY: &str = "remote.sessions";
const TLS_KEY: &str = "remote.tls";

pub const MIN_REMOTE_PASSWORD_CHARS: usize = 10;
const MAX_REMOTE_PASSWORD_BYTES: usize = 256;

const HOUR: u64 = 3600;
/// "로그인 유지"를 켠 기기: 쓰지 않은 지 이만큼 지나면 다시 로그인한다
const REMEMBERED: u64 = 30 * 24 * HOUR;
const SHORT: u64 = 12 * HOUR;
/// 마지막 사용 시각은 이 간격으로만 저장한다
const TOUCH: u64 = HOUR;
const MAX_SESSIONS: usize = 50;

/// 한 주소에서 이만큼 틀리면 잠깐 막는다. 그 뒤로는 틀릴 때마다 두 배씩 길어진다.
const FREE_FAILURES: u32 = 5;
const FIRST_LOCK: Duration = Duration::from_secs(60);
const LONGEST_LOCK: Duration = Duration::from_secs(3600);
const FORGET_FAILURES: Duration = Duration::from_secs(24 * 3600);
/// 여러 주소로 나눠 시도하는 경우: 인터넷에서 한 시간에 이만큼 틀리면 인터넷 로그인을 잠시 쉰다
const PUBLIC_FAILURES: usize = 30;
const PUBLIC_WINDOW: Duration = Duration::from_secs(3600);
const MAX_TRACKED: usize = 10_000;
/// 비밀번호 확인은 메모리를 많이 쓰므로 한 번에 하나씩, 줄은 이만큼까지만 세운다
const MAX_WAITING: usize = 8;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredSession {
    id: String,
    /// 토큰의 SHA-256 (16진수)
    hash: String,
    device: String,
    created: u64,
    last_used: u64,
    /// 로그인 유지
    remember: bool,
}

impl StoredSession {
    fn alive(&self, now: u64) -> bool {
        now.saturating_sub(self.last_used) < if self.remember { REMEMBERED } else { SHORT }
    }
}

#[derive(Debug, Default)]
struct Failures {
    count: u32,
    until: Option<Instant>,
    last: Option<Instant>,
}

#[derive(Debug, Default)]
struct Limiter {
    by_ip: HashMap<IpAddr, Failures>,
    public: Vec<Instant>,
}

/// IPv6는 한 집이 /64를 통째로 쓰므로 앞 64비트로 묶는다
fn bucket(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V4(v4) => IpAddr::V4(v4),
        IpAddr::V6(v6) => {
            let s = v6.segments();
            IpAddr::V6(Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0))
        }
    }
}

impl Limiter {
    /// 지금 시도할 수 있는지. 막혔으면 남은 시간.
    fn blocked(&mut self, ip: IpAddr, now: Instant) -> Option<Duration> {
        self.by_ip.retain(|_, f| f.last.is_some_and(|l| now.duration_since(l) < FORGET_FAILURES));
        self.public.retain(|t| now.duration_since(*t) < PUBLIC_WINDOW);
        if let Some(until) = self.by_ip.get(&bucket(ip)).and_then(|f| f.until)
            && until > now
        {
            return Some(until - now);
        }
        (is_public(ip) && self.public.len() >= PUBLIC_FAILURES)
            .then(|| (self.public[0] + PUBLIC_WINDOW).saturating_duration_since(now).max(Duration::from_secs(1)))
    }

    fn failed(&mut self, ip: IpAddr, now: Instant) {
        if is_public(ip) {
            self.public.push(now);
        }
        if self.by_ip.len() >= MAX_TRACKED
            && let Some(oldest) = self.by_ip.iter().min_by_key(|(_, f)| f.last).map(|(ip, _)| *ip)
        {
            self.by_ip.remove(&oldest);
        }
        let f = self.by_ip.entry(bucket(ip)).or_default();
        f.count += 1;
        f.last = Some(now);
        if f.count >= FREE_FAILURES {
            let times = (f.count - FREE_FAILURES).min(16);
            f.until = Some(now + FIRST_LOCK.saturating_mul(1 << times).min(LONGEST_LOCK));
        }
    }

    fn succeeded(&mut self, ip: IpAddr) {
        self.by_ip.remove(&bucket(ip));
    }
}

/// 인터넷에서 온 주소인지 (같은 기기·같은 네트워크·Tailscale이 아니면 인터넷)
pub fn is_public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            !v4.is_link_local() && !matches!(classify(v4), Some(AddressKind::Loopback | AddressKind::Lan | AddressKind::Tailscale))
        }
        IpAddr::V6(v6) => !v6.is_loopback() && !v6.is_unique_local() && !v6.is_unicast_link_local(),
    }
}

/// 듣는 소켓의 상태 (API 계층이 알려 준다)
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteListen {
    pub port: Option<u16>,
    pub error: Option<String>,
}

#[derive(Debug)]
pub(super) struct RemoteState {
    sessions: Mutex<Option<Vec<StoredSession>>>,
    limiter: Mutex<Limiter>,
    listen: Mutex<RemoteListen>,
    hashing: tokio::sync::Mutex<()>,
    waiting: AtomicUsize,
    /// 설정이 바뀔 때마다 오른다 (리스너를 다시 연다)
    settings_rev: watch::Sender<u64>,
    /// 세션을 끊을 때마다 오른다 (열린 실시간 연결을 다시 확인한다)
    sessions_rev: watch::Sender<u64>,
}

impl Default for RemoteState {
    fn default() -> Self {
        Self {
            sessions: Mutex::default(),
            limiter: Mutex::default(),
            listen: Mutex::default(),
            hashing: tokio::sync::Mutex::default(),
            waiting: AtomicUsize::new(0),
            settings_rev: watch::channel(0).0,
            sessions_rev: watch::channel(0).0,
        }
    }
}

/// 다른 기기에서 여는 주소
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RemoteAddress {
    pub url: String,
    pub kind: AddressKind,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RemoteSession {
    pub id: String,
    pub device: String,
    pub created_at: String,
    pub last_used_at: String,
    /// 지금 보고 있는 이 기기
    pub current: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteAccessView {
    pub enabled: bool,
    pub port: u16,
    pub internet: bool,
    pub password_set: bool,
    /// 지금 접속을 받고 있는지
    pub listening: bool,
    pub error: Option<String>,
    pub addresses: Vec<RemoteAddress>,
    pub sessions: Vec<RemoteSession>,
    /// 이 화면에서 설정을 바꿀 수 있는지 (이 기기의 화면만)
    pub can_change: bool,
    pub min_password_chars: usize,
}

/// 바꿀 항목만 보낸다
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateRemoteAccess {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub internet: Option<bool>,
    #[serde(default)]
    pub password: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginOutcome {
    Ok { token: String },
    Wrong,
    /// 이만큼 기다려야 한다 (초)
    Wait(u64),
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

fn stamp(secs: u64) -> String {
    format_rfc3339_utc(UNIX_EPOCH + Duration::from_secs(secs))
}

fn hash_token(token: &str) -> String {
    digest::digest(&digest::SHA256, token.as_bytes()).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn check_password(password: &str) -> CoreResult<()> {
    let bad = |m: &str| Err(CoreError::InvalidInput(m.into()));
    let chars: Vec<char> = password.chars().collect();
    if chars.len() < MIN_REMOTE_PASSWORD_CHARS {
        return bad("the password is too short");
    }
    if password.len() > MAX_REMOTE_PASSWORD_BYTES {
        return bad("the password is too long");
    }
    let mut kinds = chars.clone();
    kinds.sort_unstable();
    kinds.dedup();
    // 1234567890, aaaaaaaaaa, abcdefghij처럼 누구나 먼저 해 보는 것
    let steps = chars.windows(2).filter(|w| (w[1] as i64 - w[0] as i64).abs() <= 1).count();
    let lower = password.to_lowercase();
    if kinds.len() < 5 || steps * 10 >= (chars.len() - 1) * 8 || ["password", "qwertyuiop", "minecraft"].iter().any(|c| lower.replace(|x: char| !x.is_alphabetic(), "") == *c) {
        return bad("the password is too easy to guess");
    }
    Ok(())
}

/// 이 기기의 화면에서만
fn only_here(who: &Principal) -> CoreResult<()> {
    authorize(who, Access::Security)?;
    if *who == Principal::LocalUi { Ok(()) } else { Err(CoreError::PermissionDenied) }
}

impl Engine {
    fn remote_config(&self) -> RemoteConfig {
        self.config.read().expect("config lock").remote
    }

    pub fn remote_access(&self, who: &Principal) -> CoreResult<RemoteAccessView> {
        authorize(who, Access::Security)?;
        let config = self.remote_config();
        let listen = self.remote.listen.lock().expect("remote listen").clone();
        let now = now_secs();
        let mine = match who {
            Principal::RemoteUser { session_id } => Some(session_id.as_str()),
            _ => None,
        };
        let mut sessions: Vec<StoredSession> = self.with_sessions(|s| s.clone())?;
        sessions.retain(|s| s.alive(now));
        sessions.sort_by_key(|s| std::cmp::Reverse(s.last_used));
        Ok(RemoteAccessView {
            enabled: config.enabled,
            port: config.port,
            internet: config.internet,
            password_set: self.secrets.get(PASSWORD_KEY)?.is_some(),
            listening: listen.port == Some(config.port),
            error: listen.error,
            addresses: host_addresses()
                .into_iter()
                .filter(|a| matches!(a.kind, AddressKind::Lan | AddressKind::Tailscale))
                .map(|a| RemoteAddress { url: format!("http://{}:{}", a.ip, config.port), kind: a.kind })
                .collect(),
            sessions: sessions
                .into_iter()
                .map(|s| RemoteSession {
                    current: mine == Some(s.id.as_str()),
                    created_at: stamp(s.created),
                    last_used_at: stamp(s.last_used),
                    id: s.id,
                    device: s.device,
                })
                .collect(),
            can_change: *who == Principal::LocalUi,
            min_password_chars: MIN_REMOTE_PASSWORD_CHARS,
        })
    }

    /// 켜고 끄기·포트·인터넷 허용·비밀번호. 비밀번호를 바꾸면 로그인한 기기를 모두 내보낸다.
    pub async fn update_remote_access(&self, who: &Principal, req: UpdateRemoteAccess) -> CoreResult<RemoteAccessView> {
        only_here(who)?;
        if let Some(password) = &req.password {
            check_password(password)?;
            let password = password.clone();
            let key = tokio::task::spawn_blocking(move || BackupKey::create(&password))
                .await
                .map_err(|e| CoreError::Internal(e.to_string()))??;
            let stored = serde_json::to_string(&key).map_err(|e| CoreError::Internal(e.to_string()))?;
            self.secrets.set(PASSWORD_KEY, &stored)?;
            self.drop_sessions(|_| true)?;
            self.engine_admin_log(who, "remote.password", serde_json::Value::Null);
        }
        let mut next = self.remote_config();
        if let Some(enabled) = req.enabled {
            if enabled && self.secrets.get(PASSWORD_KEY)?.is_none() {
                return Err(CoreError::Conflict("set the admin password first".into()));
            }
            next.enabled = enabled;
        }
        if let Some(port) = req.port {
            if port < 1024 {
                return Err(CoreError::InvalidInput("the port must be 1024 or higher".into()));
            }
            next.port = port;
        }
        if let Some(internet) = req.internet {
            next.internet = internet;
        }
        if next != self.remote_config() {
            {
                let mut config = self.config.write().expect("config lock");
                let mut all = config.clone();
                all.remote = next;
                all.save(&self.data_root.config_file())?;
                *config = all;
            }
            self.engine_admin_log(who, "remote.settings", json!({ "enabled": next.enabled, "port": next.port, "internet": next.internet }));
            let mut listening = self.remote_listening();
            self.remote.settings_rev.send_modify(|v| *v += 1);
            // 소켓이 열리거나 실패할 때까지 잠깐 기다려 결과를 함께 알려 준다
            let want = next.enabled.then_some(next.port);
            let _ = tokio::time::timeout(Duration::from_secs(3), async {
                while listening.error.is_none() && listening.port != want {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    listening = self.remote_listening();
                }
            })
            .await;
        }
        self.remote_access(who)
    }

    // ---- 리스너 (API 계층이 쓴다) ----

    /// 지금 열어야 할 포트 (꺼져 있거나 비밀번호가 없으면 없음)와 인터넷 허용
    pub fn remote_listen_plan(&self) -> Option<RemoteConfig> {
        let config = self.remote_config();
        (config.enabled && self.secrets.get(PASSWORD_KEY).is_ok_and(|p| p.is_some())).then_some(config)
    }

    pub fn remote_settings_changes(&self) -> watch::Receiver<u64> {
        self.remote.settings_rev.subscribe()
    }

    pub fn remote_session_changes(&self) -> watch::Receiver<u64> {
        self.remote.sessions_rev.subscribe()
    }

    pub fn set_remote_listening(&self, listen: RemoteListen) {
        *self.remote.listen.lock().expect("remote listen") = listen;
    }

    fn remote_listening(&self) -> RemoteListen {
        self.remote.listen.lock().expect("remote listen").clone()
    }

    /// 인터넷 접속을 암호화하는 인증서와 키 (처음 쓸 때 만들어 계속 쓴다)
    pub fn remote_tls(&self, create: impl FnOnce() -> CoreResult<String>) -> CoreResult<String> {
        if let Some(saved) = self.secrets.get(TLS_KEY)? {
            return Ok(saved);
        }
        let made = create()?;
        self.secrets.set(TLS_KEY, &made)?;
        Ok(made)
    }

    // ---- 로그인 ----

    pub async fn remote_login(&self, ip: IpAddr, password: String, device: &str, remember: bool) -> CoreResult<LoginOutcome> {
        let state = &self.remote;
        let blocked = || {
            state.limiter.lock().expect("login limiter").blocked(ip, Instant::now()).map(|d| LoginOutcome::Wait(d.as_secs().max(1)))
        };
        if let Some(wait) = blocked() {
            return Ok(wait);
        }
        if password.len() > MAX_REMOTE_PASSWORD_BYTES {
            return Ok(LoginOutcome::Wrong);
        }
        struct Waiting<'a>(&'a AtomicUsize);
        impl Drop for Waiting<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::Relaxed);
            }
        }
        let line = state.waiting.fetch_add(1, Ordering::Relaxed);
        let _waiting = Waiting(&state.waiting);
        if line >= MAX_WAITING {
            return Ok(LoginOutcome::Wait(3));
        }
        let _one_at_a_time = state.hashing.lock().await;
        // 기다리는 사이에 같은 주소가 막혔을 수 있다 (한꺼번에 여러 번 보내는 시도)
        if let Some(wait) = blocked() {
            return Ok(wait);
        }
        let stored = self.secrets.get(PASSWORD_KEY)?.ok_or_else(|| CoreError::Conflict("remote access is off".into()))?;
        let stored: BackupKey = serde_json::from_str(&stored).map_err(|e| CoreError::Internal(e.to_string()))?;
        let right = tokio::task::spawn_blocking(move || {
            BackupKey::derive(&password, &stored.salt, stored.params).map(|k| k.matches(&stored))
        })
        .await
        .map_err(|e| CoreError::Internal(e.to_string()))??;
        if !right {
            state.limiter.lock().expect("login limiter").failed(ip, Instant::now());
            self.engine_admin_log_by("remote", "remote.loginFailed", json!({ "ip": ip.to_canonical().to_string(), "device": device }));
            return Ok(LoginOutcome::Wrong);
        }
        state.limiter.lock().expect("login limiter").succeeded(ip);
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|e| CoreError::Internal(e.to_string()))?;
        let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let now = now_secs();
        let session = StoredSession {
            id: new_ulid(),
            hash: hash_token(&token),
            device: device.chars().filter(|c| !c.is_control()).take(60).collect(),
            created: now,
            last_used: now,
            remember,
        };
        self.with_sessions(|list| {
            list.retain(|s| s.alive(now));
            list.push(session);
            if list.len() > MAX_SESSIONS {
                list.sort_by_key(|s| s.last_used);
                list.remove(0);
            }
        })?;
        self.save_sessions()?;
        self.engine_admin_log_by("remote", "remote.login", json!({ "ip": ip.to_canonical().to_string(), "device": device }));
        Ok(LoginOutcome::Ok { token })
    }

    /// 세션 토큰의 주인. 쓰지 않은 지 오래됐으면 없다.
    pub fn remote_principal(&self, token: &str) -> Option<Principal> {
        if !self.remote_config().enabled {
            return None;
        }
        let hash = hash_token(token);
        let now = now_secs();
        let (id, save) = self
            .with_sessions(|list| {
                let s = list.iter_mut().find(|s| same(&s.hash, &hash) && s.alive(now))?;
                let save = now.saturating_sub(s.last_used) >= TOUCH;
                if save {
                    s.last_used = now;
                }
                Some((s.id.clone(), save))
            })
            .ok()??;
        if save && let Err(e) = self.save_sessions() {
            tracing::warn!("remote sessions were not saved: {e}");
        }
        Some(Principal::RemoteUser { session_id: id })
    }

    /// 로그인한 기기를 내보낸다. `id`가 없으면 모두.
    pub fn end_remote_sessions(&self, who: &Principal, id: Option<&str>) -> CoreResult<RemoteAccessView> {
        authorize(who, Access::Security)?;
        self.drop_sessions(|s| id.is_none_or(|id| s.id == id))?;
        self.engine_admin_log(who, "remote.logout", json!({ "all": id.is_none() }));
        self.remote_access(who)
    }

    /// 지금 쓰는 세션을 끝낸다
    pub fn remote_logout(&self, who: &Principal) -> CoreResult<()> {
        let Principal::RemoteUser { session_id } = who else { return Err(CoreError::PermissionDenied) };
        self.drop_sessions(|s| s.id == *session_id)
    }

    fn drop_sessions(&self, which: impl Fn(&StoredSession) -> bool) -> CoreResult<()> {
        self.with_sessions(|list| list.retain(|s| !which(s)))?;
        self.save_sessions()?;
        self.remote.sessions_rev.send_modify(|v| *v += 1);
        Ok(())
    }

    fn with_sessions<T>(&self, f: impl FnOnce(&mut Vec<StoredSession>) -> T) -> CoreResult<T> {
        let mut guard = self.remote.sessions.lock().expect("remote sessions");
        if guard.is_none() {
            let saved = self.secrets.get(SESSIONS_KEY)?;
            *guard = Some(saved.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default());
        }
        Ok(f(guard.as_mut().expect("just loaded")))
    }

    fn save_sessions(&self) -> CoreResult<()> {
        let text = self.with_sessions(|list| serde_json::to_string(list))?.map_err(|e| CoreError::Internal(e.to_string()))?;
        self.secrets.set(SESSIONS_KEY, &text)
    }
}

const _: () = assert!(DEFAULT_REMOTE_PORT >= 1024);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DataRoot, DataRootMode};

    const PASSWORD: &str = "correct horse 42";

    fn engine() -> (tempfile::TempDir, Engine) {
        let tmp = tempfile::tempdir().unwrap();
        let root = DataRoot::at(tmp.path().join("dse"), DataRootMode::Custom);
        let engine = Engine::open(root).unwrap();
        (tmp, engine)
    }

    fn lan() -> IpAddr {
        "192.168.0.5".parse().unwrap()
    }

    async fn turn_on(engine: &Engine) {
        // 시험에서는 소켓을 열지 않으므로 연 것처럼 알려 둔다
        engine.set_remote_listening(RemoteListen { port: Some(DEFAULT_REMOTE_PORT), error: None });
        engine
            .update_remote_access(&Principal::LocalUi, UpdateRemoteAccess { enabled: Some(true), password: Some(PASSWORD.into()), ..Default::default() })
            .await
            .unwrap();
    }

    async fn login(engine: &Engine, ip: IpAddr, password: &str) -> LoginOutcome {
        engine.remote_login(ip, password.into(), "test", true).await.unwrap()
    }

    #[tokio::test]
    async fn off_by_default_and_needs_a_password() {
        let (_tmp, engine) = engine();
        let who = Principal::LocalUi;
        let v = engine.remote_access(&who).unwrap();
        assert!(!v.enabled && !v.password_set && !v.internet);
        assert!(engine.remote_listen_plan().is_none());
        let on = UpdateRemoteAccess { enabled: Some(true), ..Default::default() };
        assert!(matches!(engine.update_remote_access(&who, on).await, Err(CoreError::Conflict(_))));
        for weak in ["short", "1234567890", "aaaaaaaaaaaa", "abcdefghijkl", "password123!", "0123456789012"] {
            let req = UpdateRemoteAccess { password: Some(weak.into()), ..Default::default() };
            assert!(matches!(engine.update_remote_access(&who, req).await, Err(CoreError::InvalidInput(_))), "{weak}");
        }
    }

    #[tokio::test]
    async fn sessions_work_survive_a_restart_and_end() {
        let (tmp, engine) = engine();
        turn_on(&engine).await;
        let LoginOutcome::Ok { token } = login(&engine, lan(), PASSWORD).await else { panic!() };
        let who = engine.remote_principal(&token).unwrap();
        assert!(matches!(who, Principal::RemoteUser { .. }));
        assert!(engine.remote_principal("nope").is_none());
        // 비밀값 파일에 비밀번호와 토큰이 그대로 있지 않다
        let all = format!("{:?}{:?}", engine.secrets.get(PASSWORD_KEY), engine.secrets.get(SESSIONS_KEY));
        assert!(!all.contains(PASSWORD) && !all.contains(&token));
        // 원격 사용자는 원격 설정을 바꿀 수 없고, 에이전트는 보지도 못한다
        let off = || UpdateRemoteAccess { enabled: Some(false), ..Default::default() };
        assert!(matches!(engine.update_remote_access(&who, off()).await, Err(CoreError::PermissionDenied)));
        let view = engine.remote_access(&who).unwrap();
        assert!(!view.can_change && view.sessions[0].current);
        assert!(engine.remote_access(&Principal::Agent { token_id: "t".into() }).is_err());

        drop(engine);
        let engine = Engine::open(DataRoot::at(tmp.path().join("dse"), DataRootMode::Custom)).unwrap();
        assert!(engine.remote_principal(&token).is_some());
        let changes = engine.remote_session_changes();
        engine.remote_logout(&who).unwrap();
        assert!(engine.remote_principal(&token).is_none() && changes.has_changed().unwrap());

        // 비밀번호를 바꾸면 모두 나간다. 꺼도 세션이 통하지 않는다.
        let LoginOutcome::Ok { token } = login(&engine, lan(), PASSWORD).await else { panic!() };
        engine
            .update_remote_access(&Principal::LocalUi, UpdateRemoteAccess { password: Some("another good one 7".into()), ..Default::default() })
            .await
            .unwrap();
        assert!(engine.remote_principal(&token).is_none());
        assert_eq!(login(&engine, lan(), PASSWORD).await, LoginOutcome::Wrong);
        let LoginOutcome::Ok { token } = login(&engine, lan(), "another good one 7").await else { panic!() };
        engine.update_remote_access(&Principal::LocalUi, off()).await.unwrap();
        assert!(engine.remote_principal(&token).is_none());
    }

    #[test]
    fn old_sessions_end() {
        let s = |remember, last_used| StoredSession { id: "a".into(), hash: String::new(), device: String::new(), created: 0, last_used, remember };
        assert!(s(true, 1000).alive(1000 + REMEMBERED - 1) && !s(true, 1000).alive(1000 + REMEMBERED));
        assert!(!s(false, 1000).alive(1000 + SHORT));
    }

    #[test]
    fn wrong_passwords_wait_longer_each_time() {
        let mut l = Limiter::default();
        let t = Instant::now();
        for _ in 0..FREE_FAILURES - 1 {
            l.failed(lan(), t);
        }
        assert!(l.blocked(lan(), t).is_none());
        l.failed(lan(), t);
        assert_eq!(l.blocked(lan(), t), Some(FIRST_LOCK));
        // 다른 기기는 그대로 들어온다
        assert!(l.blocked("192.168.0.6".parse().unwrap(), t).is_none());
        l.failed(lan(), t);
        assert_eq!(l.blocked(lan(), t), Some(FIRST_LOCK * 2));
        for _ in 0..40 {
            l.failed(lan(), t);
        }
        assert_eq!(l.blocked(lan(), t), Some(LONGEST_LOCK));
        l.succeeded(lan());
        assert!(l.blocked(lan(), t).is_none());
    }

    #[test]
    fn many_addresses_together_are_slowed_but_home_is_not() {
        let mut l = Limiter::default();
        let t = Instant::now();
        for i in 0..PUBLIC_FAILURES {
            l.failed(IpAddr::from([203, 0, 113, i as u8]), t);
        }
        assert!(l.blocked("198.51.100.1".parse().unwrap(), t).is_some());
        assert!(l.blocked(lan(), t).is_none());
        assert!(l.blocked("198.51.100.1".parse().unwrap(), t + PUBLIC_WINDOW).is_none());
        // IPv6는 /64로 묶는다
        assert_eq!(bucket("2001:db8:1:2:aaaa::1".parse().unwrap()), bucket("2001:db8:1:2:bbbb::2".parse().unwrap()));
    }

    #[test]
    fn knows_the_internet_from_home() {
        for home in ["127.0.0.1", "192.168.1.2", "10.0.0.3", "172.16.0.1", "100.100.1.1", "::1", "fe80::1", "fd00::1", "::ffff:192.168.0.2"] {
            assert!(!is_public(home.parse().unwrap()), "{home}");
        }
        for out in ["203.0.113.9", "100.128.0.1", "172.32.0.1", "2001:db8::1", "::ffff:203.0.113.9"] {
            assert!(is_public(out.parse().unwrap()), "{out}");
        }
    }
}
