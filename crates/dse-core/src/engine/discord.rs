//! 디스코드 웹훅 (M2.6-4, D-035)
//!
//! 서버마다 웹훅을 여러 개 두고, 웹훅마다 보낼 이벤트 분류를 고른다. 주소는 `secrets.bin`에 암호화해
//! 두고 화면·로그에는 가린 값만 보여 준다. 이벤트는 백그라운드 전송기가 잠깐 모아 한 메시지로 보낸다.
//! - 모든 멘션을 막고(`allowed_mentions.parse = []`) 마크다운을 이스케이프한다.
//! - 디스코드의 제한 헤더(`X-RateLimit-*`, `Retry-After`)를 따른다.
//! - 404·401이면 그 웹훅을 멈추고 화면에 알린다.
//! - 전송 큐는 크기가 정해져 있고, 넘치면 다음 메시지에 "N건 생략"으로 남긴다.
//! - 전송 실패는 서버와 로그 저장에 영향을 주지 않는다.

use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock, RwLock},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{sync::mpsc, time::Instant};

use super::{Engine, InstanceRecord, events::EventItem};
use crate::{
    CoreError, CoreResult, InstanceId, Principal,
    authz::{Access, authorize},
    instance::{DiscordWebhook, INSTANCE_FILE, InstanceManifest},
    secrets::SecretStore,
    util::now_rfc3339,
};

/// 서버 하나에 둘 수 있는 웹훅 수
const MAX_WEBHOOKS: usize = 10;
/// 전송 대기 이벤트 수 (모든 웹훅 합계)
const QUEUE: usize = 1_000;
/// 이벤트를 모으는 시간. 디스코드 제한(웹훅당 2초에 5번 정도)을 넉넉히 지킨다.
const BATCH_WINDOW: Duration = Duration::from_secs(2);
const BATCH_MAX: usize = 400;
/// 디스코드 임베드 설명 한도는 4,096자, 메시지 전체 6,000자
const DESCRIPTION_LIMIT: usize = 3_800;
const FIELD_LIMIT: usize = 80;
const MAX_TRIES: u32 = 3;
const COLOR: u32 = 0x2E_7A_57;
const NAME_LIMIT: usize = 40;

fn secret_key(id: &InstanceId, webhook: &str) -> String {
    format!("discord/{id}/{webhook}")
}

fn secret_prefix(id: &InstanceId) -> String {
    format!("discord/{id}/")
}

/// `https://discord.com/api/webhooks/<숫자 ID>/<토큰>` 형식만 받는다. 정규화한 주소를 돌려준다.
pub fn validate_webhook_url(url: &str) -> CoreResult<String> {
    let bad = || CoreError::InvalidInput("not a Discord webhook URL".into());
    let url = url.trim();
    let rest = ["https://discord.com/api/webhooks/", "https://discordapp.com/api/webhooks/"]
        .iter()
        .find_map(|p| url.strip_prefix(p))
        .ok_or_else(bad)?;
    let (id, token) = rest.split_once('/').ok_or_else(bad)?;
    let token = token.trim_end_matches('/');
    let id_ok = (17..=20).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit());
    let token_ok = (40..=100).contains(&token.len())
        && token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if !id_ok || !token_ok {
        return Err(bad());
    }
    Ok(format!("https://discord.com/api/webhooks/{id}/{token}"))
}

/// 화면에 보여 줄 가린 주소: 웹훅 ID 끝 4자리만
fn mask(url: &str) -> String {
    let id = url
        .trim_start_matches("https://discord.com/api/webhooks/")
        .split('/')
        .next()
        .unwrap_or_default();
    let tail = &id[id.len().saturating_sub(4)..];
    format!("discord.com/api/webhooks/…{tail}/••••")
}

fn validate_name(name: &str) -> CoreResult<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > NAME_LIMIT || name.chars().any(char::is_control) {
        return Err(CoreError::InvalidInput("webhook name must be 1-40 characters".into()));
    }
    Ok(name.to_owned())
}

fn new_webhook_id() -> String {
    let mut bytes = [0u8; 4];
    getrandom::fill(&mut bytes).expect("OS random source unavailable");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// 디스코드 마크다운과 줄바꿈을 무력화하고 길이를 줄인다. 게임에서 온 값에 쓴다.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (count, c) in text.chars().enumerate() {
        if count >= FIELD_LIMIT {
            out.push('…');
            break;
        }
        match c {
            '\\' | '*' | '_' | '~' | '`' | '|' | '>' | '#' | '[' | ']' | '(' | ')' | '-' | ':' | '<' | '@' => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

fn short(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    Some(text.trim_start_matches("minecraft:").replace('_', " "))
}

fn number(value: Option<&Value>) -> Option<f64> {
    value?.as_f64().map(|n| (n * 10.0).round() / 10.0)
}

fn admin_label(kind: &str) -> &'static str {
    match kind {
        "server.start" => "서버 시작",
        "server.stop" => "서버 정지",
        "server.kill" => "서버 강제 종료",
        "server.restart" => "서버 재시작",
        "console.command" => "콘솔 명령",
        "tuning.apply" => "조정",
        "player.action" => "플레이어 조작",
        "player.permission" => "권한 변경",
        "player.allowlist" => "허용 목록 변경",
        "player.ban" => "밴",
        "player.unban" => "밴 해제",
        "settings.update" => "서버 설정 변경",
        "events.update" => "이벤트 분류 설정",
        "discord.update" => "디스코드 설정",
        "backup.create" => "백업",
        "backup.fail" => "⚠ 백업 실패",
        "backup.delete" => "백업 삭제",
        "backup.prune" => "오래된 예약 백업 정리",
        "backup.schedule" => "자동 백업 설정",
        "backup.restore" => "백업 복원",
        "backup.restoreFail" => "⚠ 복원 실패",
        "server.update" => "서버 버전 업데이트",
        "server.updateFail" => "⚠ 서버 업데이트 실패",
        "cloud.upload" => "Google Drive에 백업 올림",
        "cloud.uploadFail" => "⚠ Google Drive 업로드 실패",
        "world.reset" => "월드 초기화",
        "files.save" => "설정 파일 저장",
        "files.create" => "설정 파일 만들기",
        "plugin.install" => "플러그인 설치",
        "database.install" => "데이터베이스 설치",
        "database.start" => "데이터베이스 시작",
        "database.stop" => "데이터베이스 정지",
        "database.create" => "데이터베이스 만들기",
        "database.password" => "데이터베이스 비밀번호 바꾸기",
        "database.drop" => "데이터베이스 삭제",
        "database.query" => "데이터베이스 SQL 실행",
        "database.dump" => "데이터베이스 덤프",
        "database.restore" => "데이터베이스 되돌리기",
        "database.link" => "데이터베이스 연결",
        "server.restartFail" => "⚠ 예약 재시작 실패",
        "server.restartSchedule" => "예약 재시작 설정",
        "world.resetFail" => "⚠ 월드 초기화 실패",
        "world.resetSchedule" => "월드 초기화 예약 설정",
        _ => "관리 작업",
    }
}

/// 디스코드에 보낼 한 줄 (이스케이프 포함). 시각은 보는 사람의 시간대로 표시되는 디스코드 형식을 쓴다.
pub fn event_line(e: &EventItem) -> String {
    let d = e.detail.as_ref();
    let get = |k: &str| d.and_then(|d| d.get(k));
    let id = short(get("id"));
    let o = short(get("o"));
    let n = number(get("n"));
    let (action, target): (String, Option<String>) = if e.admin {
        let target = match e.kind.as_str() {
            "console.command" => get("command").and_then(Value::as_str).map(str::to_owned),
            "backup.fail" | "backup.restoreFail" | "server.updateFail" | "cloud.uploadFail" | "world.resetFail" | "server.restartFail" => get("error").and_then(Value::as_str).map(str::to_owned),
            "player.ban" | "player.unban" | "player.allowlist" => {
                get("name").or_else(|| get("xuid")).and_then(Value::as_str).map(str::to_owned)
            }
            _ => None,
        };
        (admin_label(&e.kind).to_owned(), target)
    } else {
        match e.kind.as_str() {
            "server.started" => ("서버 시작됨".into(), None),
            "server.stopped" => ("서버 종료됨".into(), n.map(|c| format!("종료 코드 {c}"))),
            "server.crashed" => ("⚠ 서버가 비정상 종료됨".into(), n.map(|c| format!("종료 코드 {c}"))),
            "player.join" => ("입장".into(), None),
            "player.leave" => ("퇴장".into(), None),
            "ban.blocked" => ("밴된 플레이어의 접속을 막음".into(), None),
            "player.spawn" => (if n == Some(1.0) { "접속 후 스폰" } else { "부활" }.into(), None),
            "player.death" => ("사망".into(), id.or(o)),
            "player.gamemode" => ("게임 모드 변경".into(), Some(format!("{} → {}", id.unwrap_or_default(), o.unwrap_or_default()))),
            "player.emote" => ("이모트".into(), None),
            "player.dimension" => ("차원 이동".into(), Some(format!("{} → {}", id.unwrap_or_default(), o.unwrap_or_default()))),
            "block.break" => ("블록 파괴".into(), id),
            "block.place" => ("블록 설치".into(), id),
            "interact.block" => ("블록 사용".into(), id),
            "interact.entity" => ("개체 상호작용".into(), id),
            "container.open" => ("보관함 열기".into(), id),
            "container.close" => ("보관함 닫기".into(), id),
            "item.use" => ("아이템 사용".into(), id),
            "item.pickup" => ("아이템 줍기".into(), id),
            "item.drop" => ("아이템 버리기".into(), id),
            "inventory.change" => ("인벤토리 변화".into(), id),
            "mob.tame" => ("길들이기".into(), id),
            "mob.kill" => ("처치".into(), id),
            "mob.spawn" => ("스폰".into(), id),
            "combat.hurt" => {
                let victim = get("id").and_then(Value::as_str) == Some("minecraft:player");
                let amount = n.map(|v| format!("피해 {v}")).unwrap_or_default();
                if victim {
                    ("피해를 입음".into(), Some(format!("{} {amount}", short(get("src")).or(o).unwrap_or_default())))
                } else {
                    ("피해를 줌".into(), Some(format!("{} {amount}", id.unwrap_or_default())))
                }
            }
            "combat.projectile" => ("투사체 명중".into(), id),
            "combat.explosion" => ("폭발".into(), n.map(|b| format!("블록 {b}개"))),
            "redstone.lever" => (if n == Some(1.0) { "레버 켜기" } else { "레버 끄기" }.into(), None),
            "redstone.button" => ("버튼 누르기".into(), id),
            "redstone.plate" => ("압력판 작동".into(), id),
            "redstone.tripwire" => ("인계철선 작동".into(), None),
            "redstone.piston" => (if n == Some(1.0) { "피스톤 늘어남" } else { "피스톤 줄어듦" }.into(), None),
            "world.weather" => ("날씨 변화".into(), Some(format!("{} → {}", o.unwrap_or_default(), id.unwrap_or_default()))),
            "world.rule" => ("게임 규칙 변경".into(), Some(format!("{} = {}", id.unwrap_or_default(), o.unwrap_or_default()))),
            other => (other.to_owned(), None),
        }
    };
    let mut line = format!("<t:{}:T> **{}**", e.t / 1_000_000, escape(&action));
    if let Some(target) = target.filter(|t| !t.trim().is_empty()) {
        line.push_str(" · ");
        line.push_str(&escape(target.trim()));
    }
    if let Some(by) = &e.by {
        let who = if e.admin {
            match by.as_str() {
                "local" => "이 기기".to_owned(),
                "remote" => "원격 접속".to_owned(),
                other => other.to_owned(),
            }
        } else {
            by.clone()
        };
        line.push_str(" · ");
        line.push_str(&escape(&who));
    }
    line
}

/// 한 웹훅에 보낼 메시지들. 줄이 많으면 여러 메시지로 나눈다.
pub fn build_messages(server: &str, lines: &[String], skipped: u64) -> Vec<Value> {
    let mut chunks: Vec<String> = Vec::new();
    let mut current = String::new();
    for line in lines {
        if !current.is_empty() && current.len() + line.len() + 1 > DESCRIPTION_LIMIT {
            chunks.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push('\n');
        }
        current.push_str(line);
    }
    if skipped > 0 {
        if !current.is_empty() {
            current.push('\n');
        }
        current.push_str(&format!("*전송 대기열이 넘쳐 {skipped}건을 생략했어요.*"));
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
        .into_iter()
        .map(|description| {
            json!({
                "username": "도트 서버 엔진",
                "allowed_mentions": { "parse": [] },
                "embeds": [{
                    "title": escape(server),
                    "description": description,
                    "color": COLOR,
                    "footer": { "text": "도트 서버 엔진" },
                }],
            })
        })
        .collect()
}

#[derive(Debug, Clone)]
struct Outgoing {
    instance: InstanceId,
    webhook: String,
    server: String,
    event: EventItem,
}

#[derive(Debug, Clone, Default)]
struct WebhookStats {
    sent: u64,
    dropped: u64,
    /// 다음 메시지에 알릴 생략 수
    pending_skip: u64,
    last_error: Option<String>,
}

/// 웹훅 전송기. 처음 보낼 일이 생길 때 백그라운드 작업을 만든다.
pub(super) struct DiscordHub {
    secrets: Arc<SecretStore>,
    instances: Arc<RwLock<BTreeMap<InstanceId, InstanceRecord>>>,
    instances_dir: PathBuf,
    tx: OnceLock<mpsc::Sender<Outgoing>>,
    stats: Mutex<HashMap<(InstanceId, String), WebhookStats>>,
    /// 복호화한 주소 (주소가 바뀌거나 지워지면 비운다)
    urls: Mutex<HashMap<(InstanceId, String), String>>,
    /// 시험용: 디스코드 대신 보낼 주소 (http://127.0.0.1:… 만)
    endpoint_override: OnceLock<String>,
}

/// 주소(비밀값)가 디버그 출력이나 로그에 섞이지 않게 직접 쓴다
impl std::fmt::Debug for DiscordHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiscordHub").field("started", &self.tx.get().is_some()).finish_non_exhaustive()
    }
}

impl DiscordHub {
    pub(super) fn new(
        secrets: Arc<SecretStore>,
        instances: Arc<RwLock<BTreeMap<InstanceId, InstanceRecord>>>,
        instances_dir: PathBuf,
    ) -> Self {
        Self {
            secrets,
            instances,
            instances_dir,
            tx: OnceLock::new(),
            stats: Mutex::default(),
            urls: Mutex::default(),
            endpoint_override: OnceLock::new(),
        }
    }

    /// 이 분류를 받는 웹훅들에 이벤트를 넣는다. 저장소 쓰기 훅에서 불리므로 기다리지 않는다.
    pub(super) fn route(self: &Arc<Self>, manifest: &InstanceManifest, category: &str, event: &EventItem) {
        let targets: Vec<&DiscordWebhook> = manifest
            .discord
            .iter()
            .filter(|w| w.enabled && w.broken.is_none() && w.categories.iter().any(|c| c == category))
            .collect();
        if targets.is_empty() {
            return;
        }
        let Some(tx) = self.sender() else {
            return;
        };
        for webhook in targets {
            let item = Outgoing {
                instance: manifest.id.clone(),
                webhook: webhook.id.clone(),
                server: manifest.name.clone(),
                event: event.clone(),
            };
            if tx.try_send(item).is_err() {
                let mut stats = self.stats.lock().expect("discord stats");
                let entry = stats.entry((manifest.id.clone(), webhook.id.clone())).or_default();
                entry.dropped += 1;
                entry.pending_skip += 1;
            }
        }
    }

    fn sender(self: &Arc<Self>) -> Option<&mpsc::Sender<Outgoing>> {
        if let Some(tx) = self.tx.get() {
            return Some(tx);
        }
        // 비동기 실행기 안에서만 전송 작업을 만들 수 있다
        let handle = tokio::runtime::Handle::try_current().ok()?;
        let (tx, rx) = mpsc::channel(QUEUE);
        if self.tx.set(tx).is_ok() {
            handle.spawn(Arc::clone(self).run(rx));
        }
        self.tx.get()
    }

    fn forget(&self, id: &InstanceId, webhook: Option<&str>) {
        let mut urls = self.urls.lock().expect("discord urls");
        urls.retain(|(i, w), _| !(i == id && webhook.is_none_or(|x| x == w)));
    }

    fn url(&self, id: &InstanceId, webhook: &str) -> Option<String> {
        let key = (id.clone(), webhook.to_owned());
        if let Some(url) = self.urls.lock().expect("discord urls").get(&key) {
            return Some(url.clone());
        }
        let url = self.secrets.get(&secret_key(id, webhook)).ok().flatten()?;
        self.urls.lock().expect("discord urls").insert(key, url.clone());
        Some(url)
    }

    fn target(&self, url: &str) -> String {
        match self.endpoint_override.get() {
            // 시험 서버로 보낼 때도 웹훅 경로는 그대로 둔다
            Some(base) => format!("{base}{}", url.trim_start_matches("https://discord.com")),
            None => url.to_owned(),
        }
    }

    fn client(&self) -> CoreResult<reqwest::Client> {
        if self.endpoint_override.get().is_some() {
            // 시험 서버는 http라 https 전용 공용 클라이언트를 쓸 수 없다
            static TEST_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
            if let Some(c) = TEST_CLIENT.get() {
                return Ok(c.clone());
            }
            let _ = rustls::crypto::ring::default_provider().install_default();
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .build()
                .map_err(|e| CoreError::Network(e.to_string()))?;
            return Ok(TEST_CLIENT.get_or_init(|| client).clone());
        }
        crate::provision::http_client().cloned()
    }

    async fn run(self: Arc<Self>, mut rx: mpsc::Receiver<Outgoing>) {
        let mut blocked_until: HashMap<(InstanceId, String), Instant> = HashMap::new();
        while let Some(first) = rx.recv().await {
            let mut batch = vec![first];
            let deadline = Instant::now() + BATCH_WINDOW;
            while batch.len() < BATCH_MAX {
                match tokio::time::timeout_at(deadline, rx.recv()).await {
                    Ok(Some(item)) => batch.push(item),
                    _ => break,
                }
            }
            // 웹훅별로 순서를 지켜 묶는다
            let mut groups: Vec<((InstanceId, String), String, Vec<String>)> = Vec::new();
            for item in batch {
                let key = (item.instance.clone(), item.webhook.clone());
                let line = event_line(&item.event);
                match groups.iter_mut().find(|(k, _, _)| *k == key) {
                    Some((_, _, lines)) => lines.push(line),
                    None => groups.push((key, item.server, vec![line])),
                }
            }
            for (key, server, lines) in groups {
                if let Some(until) = blocked_until.get(&key)
                    && *until > Instant::now()
                {
                    tokio::time::sleep_until(*until).await;
                }
                let skipped = {
                    let mut stats = self.stats.lock().expect("discord stats");
                    std::mem::take(&mut stats.entry(key.clone()).or_default().pending_skip)
                };
                for message in build_messages(&server, &lines, skipped) {
                    match self.deliver(&key, &message).await {
                        Delivery::Sent { wait } => {
                            if let Some(wait) = wait {
                                blocked_until.insert(key.clone(), Instant::now() + wait);
                                tokio::time::sleep(wait).await;
                            }
                        }
                        Delivery::Gone => break,
                        Delivery::Failed => {}
                    }
                }
            }
        }
    }

    /// 메시지 하나를 보낸다. 제한에 걸리면 기다렸다 다시 보낸다.
    async fn deliver(&self, key: &(InstanceId, String), message: &Value) -> Delivery {
        let Some(url) = self.url(&key.0, &key.1) else {
            self.note_error(key, "주소를 읽지 못했어요");
            return Delivery::Failed;
        };
        let client = match self.client() {
            Ok(c) => c,
            Err(e) => {
                self.note_error(key, &e.to_string());
                return Delivery::Failed;
            }
        };
        let target = self.target(&url);
        for attempt in 0..MAX_TRIES {
            let result = client.post(&target).json(message).send().await;
            let response = match result {
                Ok(r) => r,
                Err(_) => {
                    self.note_error(key, "디스코드에 연결하지 못했어요");
                    tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
                    continue;
                }
            };
            let status = response.status().as_u16();
            let reset_after = header_secs(response.headers(), "x-ratelimit-reset-after");
            let remaining = response
                .headers()
                .get("x-ratelimit-remaining")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u32>().ok());
            match status {
                200..=299 => {
                    let mut stats = self.stats.lock().expect("discord stats");
                    let entry = stats.entry(key.clone()).or_default();
                    entry.sent += 1;
                    entry.last_error = None;
                    let wait = (remaining == Some(0)).then_some(reset_after).flatten();
                    return Delivery::Sent { wait };
                }
                429 => {
                    let retry = header_secs(response.headers(), "retry-after")
                        .or(reset_after)
                        .unwrap_or(Duration::from_secs(2))
                        .min(Duration::from_secs(60));
                    self.note_error(key, "디스코드 전송 제한에 걸려 잠시 기다렸어요");
                    tokio::time::sleep(retry).await;
                }
                401 | 403 | 404 => {
                    self.mark_broken(&key.0, &key.1, if status == 404 { "notFound" } else { "unauthorized" });
                    return Delivery::Gone;
                }
                400..=499 => {
                    self.note_error(key, &format!("디스코드가 메시지를 거절했어요 ({status})"));
                    return Delivery::Failed;
                }
                _ => {
                    self.note_error(key, &format!("디스코드 서버 오류 ({status})"));
                    tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
                }
            }
        }
        let mut stats = self.stats.lock().expect("discord stats");
        stats.entry(key.clone()).or_default().dropped += 1;
        Delivery::Failed
    }

    fn note_error(&self, key: &(InstanceId, String), message: &str) {
        self.stats.lock().expect("discord stats").entry(key.clone()).or_default().last_error = Some(message.to_owned());
    }

    /// 디스코드가 웹훅을 찾지 못하면 멈춘다. 주소를 다시 넣으면 풀린다.
    fn mark_broken(&self, id: &InstanceId, webhook: &str, reason: &str) {
        let mut guard = self.instances.write().expect("instances lock");
        let Some(record) = guard.get_mut(id) else { return };
        let mut manifest = record.manifest.clone();
        let Some(entry) = manifest.discord.iter_mut().find(|w| w.id == webhook) else { return };
        entry.broken = Some(reason.to_owned());
        let path = self.instances_dir.join(id.as_str()).join(INSTANCE_FILE);
        if manifest.save(&path).is_ok() {
            record.manifest = manifest;
        }
        drop(guard);
        self.note_error(&(id.clone(), webhook.to_owned()), "디스코드에서 웹훅을 찾지 못해 멈췄어요");
        tracing::warn!("discord webhook {webhook} of {id} stopped: {reason}");
    }
}

enum Delivery {
    Sent { wait: Option<Duration> },
    Gone,
    Failed,
}

fn header_secs(headers: &reqwest::header::HeaderMap, name: &str) -> Option<Duration> {
    let value: f64 = headers.get(name)?.to_str().ok()?.trim().parse().ok()?;
    (value.is_finite() && value >= 0.0).then(|| Duration::from_secs_f64(value.min(3_600.0)))
}

// ---- 서비스 함수 ----

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscordWebhookView {
    pub id: String,
    pub name: String,
    /// 가린 주소 (전체 주소는 내보내지 않는다)
    pub url: String,
    pub categories: Vec<String>,
    pub enabled: bool,
    /// `notFound`·`unauthorized`면 멈춘 상태
    pub broken: Option<String>,
    /// 이번 실행에서 보낸 메시지 수
    pub sent: u64,
    pub dropped: u64,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddDiscordWebhook {
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub categories: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateDiscordWebhook {
    #[serde(default)]
    pub name: Option<String>,
    /// 새 주소 (바꿀 때만)
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub categories: Option<Vec<String>>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscordTestResult {
    pub ok: bool,
    pub message: Option<String>,
}

impl Engine {
    pub fn discord_webhooks(&self, who: &Principal, id: &InstanceId) -> CoreResult<Vec<DiscordWebhookView>> {
        authorize(who, Access::Read)?;
        let list = self
            .instances
            .read()
            .expect("instances lock")
            .get(id)
            .map(|r| r.manifest.discord.clone())
            .ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?;
        let stats = self.discord.stats.lock().expect("discord stats").clone();
        Ok(list
            .into_iter()
            .map(|w| {
                let s = stats.get(&(id.clone(), w.id.clone())).cloned().unwrap_or_default();
                let url = self
                    .secrets
                    .get(&secret_key(id, &w.id))
                    .ok()
                    .flatten()
                    .map_or_else(|| "주소를 읽지 못했어요".to_owned(), |u| mask(&u));
                DiscordWebhookView {
                    id: w.id,
                    name: w.name,
                    url,
                    categories: w.categories,
                    enabled: w.enabled,
                    broken: w.broken,
                    sent: s.sent,
                    dropped: s.dropped,
                    last_error: s.last_error,
                }
            })
            .collect())
    }

    /// 웹훅 추가. 주소는 비밀값이라 `Security` 권한이 필요하다 (D-035).
    pub async fn add_discord_webhook(
        &self,
        who: &Principal,
        id: &InstanceId,
        req: AddDiscordWebhook,
    ) -> CoreResult<Vec<DiscordWebhookView>> {
        authorize(who, Access::Security)?;
        let name = validate_name(&req.name)?;
        let url = validate_webhook_url(&req.url)?;
        let categories = super::events::validate_list(&req.categories)?;
        let _guard = self.external_ops.lock().await;
        let webhook = DiscordWebhook {
            id: new_webhook_id(),
            name: name.clone(),
            categories: categories.clone(),
            enabled: true,
            broken: None,
            created_at: now_rfc3339(),
        };
        if self.instances.read().expect("instances lock").get(id).is_some_and(|r| r.manifest.discord.len() >= MAX_WEBHOOKS) {
            return Err(CoreError::Conflict("too many webhooks".into()));
        }
        self.secrets.set(&secret_key(id, &webhook.id), &url)?;
        let webhook_id = webhook.id.clone();
        if let Err(e) = self.change_discord(id, |list| list.push(webhook)) {
            let _ = self.secrets.remove_prefix(&secret_key(id, &webhook_id));
            return Err(e);
        }
        self.admin_log(who, id, "discord.update", json!({ "action": "add", "id": webhook_id, "name": name, "categories": categories }));
        self.apply_collected(id).await;
        self.discord_webhooks(who, id)
    }

    pub async fn update_discord_webhook(
        &self,
        who: &Principal,
        id: &InstanceId,
        webhook: &str,
        req: UpdateDiscordWebhook,
    ) -> CoreResult<Vec<DiscordWebhookView>> {
        authorize(who, Access::Security)?;
        let name = req.name.as_deref().map(validate_name).transpose()?;
        let url = req.url.as_deref().map(validate_webhook_url).transpose()?;
        let categories = req.categories.as_deref().map(super::events::validate_list).transpose()?;
        let _guard = self.external_ops.lock().await;
        self.ensure_webhook(id, webhook)?;
        if let Some(url) = &url {
            self.secrets.set(&secret_key(id, webhook), url)?;
            self.discord.forget(id, Some(webhook));
        }
        self.change_discord(id, |list| {
            if let Some(w) = list.iter_mut().find(|w| w.id == webhook) {
                if let Some(name) = name.clone() {
                    w.name = name;
                }
                if let Some(list) = categories.clone() {
                    w.categories = list;
                }
                if let Some(on) = req.enabled {
                    w.enabled = on;
                }
                if url.is_some() {
                    w.broken = None;
                }
            }
        })?;
        self.admin_log(
            who,
            id,
            "discord.update",
            json!({ "action": "update", "id": webhook, "name": name, "categories": categories, "enabled": req.enabled, "urlChanged": url.is_some() }),
        );
        self.apply_collected(id).await;
        self.discord_webhooks(who, id)
    }

    pub async fn remove_discord_webhook(
        &self,
        who: &Principal,
        id: &InstanceId,
        webhook: &str,
    ) -> CoreResult<Vec<DiscordWebhookView>> {
        authorize(who, Access::Security)?;
        let _guard = self.external_ops.lock().await;
        self.ensure_webhook(id, webhook)?;
        self.change_discord(id, |list| list.retain(|w| w.id != webhook))?;
        self.secrets.remove_prefix(&secret_key(id, webhook))?;
        self.discord.forget(id, Some(webhook));
        self.admin_log(who, id, "discord.update", json!({ "action": "remove", "id": webhook }));
        self.apply_collected(id).await;
        self.discord_webhooks(who, id)
    }

    /// 시험 메시지를 바로 보낸다 (전송 대기열을 거치지 않는다)
    pub async fn test_discord_webhook(&self, who: &Principal, id: &InstanceId, webhook: &str) -> CoreResult<DiscordTestResult> {
        authorize(who, Access::Security)?;
        self.ensure_webhook(id, webhook)?;
        let server = self.get_instance(who, id)?.name;
        let line = format!("**시험 메시지** · 이 채널로 {} 서버의 이벤트를 보내요.", escape(&server));
        let message = build_messages(&server, &[line], 0).remove(0);
        let key = (id.clone(), webhook.to_owned());
        let result = match self.discord.deliver(&key, &message).await {
            Delivery::Sent { .. } => DiscordTestResult { ok: true, message: None },
            Delivery::Gone => DiscordTestResult { ok: false, message: Some("디스코드에서 웹훅을 찾지 못했어요. 주소를 확인해 주세요.".into()) },
            Delivery::Failed => DiscordTestResult {
                ok: false,
                message: self.discord.stats.lock().expect("discord stats").get(&key).and_then(|s| s.last_error.clone()),
            },
        };
        self.admin_log(who, id, "discord.update", json!({ "action": "test", "id": webhook, "ok": result.ok }));
        Ok(result)
    }

    /// 서버를 지울 때 웹훅 주소도 지운다
    pub(super) fn forget_discord(&self, id: &InstanceId) {
        self.discord.forget(id, None);
        if let Err(e) = self.secrets.remove_prefix(&secret_prefix(id)) {
            tracing::warn!("cannot remove webhook secrets of {id}: {e}");
        }
    }

    /// 시험용: 디스코드 대신 이 주소(`http://127.0.0.1:포트`)로 보낸다
    #[doc(hidden)]
    pub fn set_discord_endpoint_for_tests(&self, base: &str) {
        assert!(base.starts_with("http://127.0.0.1:"), "tests only");
        let _ = self.discord.endpoint_override.set(base.to_owned());
    }

    fn ensure_webhook(&self, id: &InstanceId, webhook: &str) -> CoreResult<()> {
        let guard = self.instances.read().expect("instances lock");
        let record = guard.get(id).ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?;
        if record.manifest.discord.iter().any(|w| w.id == webhook) {
            Ok(())
        } else {
            Err(CoreError::InvalidInput("unknown webhook".into()))
        }
    }

    fn change_discord(&self, id: &InstanceId, change: impl FnOnce(&mut Vec<DiscordWebhook>)) -> CoreResult<()> {
        let mut guard = self.instances.write().expect("instances lock");
        let record = guard.get_mut(id).ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?;
        let mut manifest = record.manifest.clone();
        change(&mut manifest.discord);
        manifest.collector.categories = super::events::collected_categories(&manifest);
        manifest.save(&self.instance_dir(id).join(INSTANCE_FILE))?;
        record.manifest = manifest;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-_abcd";

    #[test]
    fn only_discord_webhook_urls_are_accepted() {
        let good = format!("https://discord.com/api/webhooks/123456789012345678/{TOKEN}");
        assert_eq!(validate_webhook_url(&good).unwrap(), good);
        let legacy = format!("https://discordapp.com/api/webhooks/123456789012345678/{TOKEN}/");
        assert_eq!(validate_webhook_url(&legacy).unwrap(), good);
        for bad in [
            format!("http://discord.com/api/webhooks/123456789012345678/{TOKEN}"),
            format!("https://evil.com/api/webhooks/123456789012345678/{TOKEN}"),
            format!("https://discord.com.evil.com/api/webhooks/123456789012345678/{TOKEN}"),
            format!("https://discord.com/api/webhooks/12ab/{TOKEN}"),
            "https://discord.com/api/webhooks/123456789012345678/short".to_owned(),
            format!("https://discord.com/api/webhooks/123456789012345678/{TOKEN}?wait=true"),
        ] {
            assert!(validate_webhook_url(&bad).is_err(), "{bad}");
        }
        assert_eq!(mask(&good), "discord.com/api/webhooks/…5678/••••");
        assert!(!mask(&good).contains(TOKEN));
    }

    #[test]
    fn game_text_cannot_mention_or_format() {
        assert_eq!(escape("@everyone"), "\\@everyone");
        assert_eq!(escape("**bold** `code` <@123>"), "\\*\\*bold\\*\\* \\`code\\` \\<\\@123\\>");
        assert_eq!(escape("a\nb"), "a b");
        assert!(escape(&"x".repeat(200)).chars().count() <= FIELD_LIMIT + 1);
    }

    #[test]
    fn lines_are_split_under_the_embed_limit() {
        let e = EventItem {
            t: 1_795_504_370_000_000,
            category: "connection",
            kind: "player.join".into(),
            by: Some("Steve_*".into()),
            detail: None,
            admin: false,
        };
        let line = event_line(&e);
        assert_eq!(line, "<t:1795504370:T> **입장** · Steve\\_\\*");
        let lines = vec![line; 200];
        let messages = build_messages("내 서버", &lines, 3);
        assert!(messages.len() > 1);
        for m in &messages {
            let d = m["embeds"][0]["description"].as_str().unwrap();
            assert!(d.len() <= DESCRIPTION_LIMIT);
            assert_eq!(m["allowed_mentions"]["parse"], json!([]));
        }
        let last = messages.last().unwrap()["embeds"][0]["description"].as_str().unwrap();
        assert!(last.ends_with("3건을 생략했어요.*"));
    }

    #[test]
    fn hurt_line_names_the_attacker() {
        let e = EventItem {
            t: 1_000_000,
            category: "combat",
            kind: "combat.hurt".into(),
            by: Some("Alex".into()),
            detail: Some(json!({ "id": "minecraft:player", "o": "projectile", "n": 4.0, "src": "minecraft:skeleton" })),
            admin: false,
        };
        assert_eq!(event_line(&e), "<t:1:T> **피해를 입음** · skeleton 피해 4 · Alex");
    }
}
