//! 서버 로그와 관리 로그 (M2.6-1, M2.6-5, D-031)
//!
//! 서버 출력은 런타임이 저장소에 바로 넣는다. 여기서는 사람이나 에이전트가 엔진으로 한 작업을
//! 관리 로그에 남기고, 저장된 로그를 검색하고, 실시간으로 보내고, 파일로 내보낸다.
//! 서버가 없는 작업은 엔진 전체의 `logs/admin/`에 남긴다.

use std::{
    collections::HashMap,
    io,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc};

use super::Engine;
use crate::{
    CoreError, CoreResult, InstanceId, Principal,
    authz::{Access, authorize},
    events::EngineEvent,
    runtime::logline,
    logstore::{DEFAULT_SCAN_BUDGET, LogEntry, LogKind, LogPage, LogRange, LogScan, LogSink, LogWatch},
    util::BackgroundPriority,
};

/// 로그 조회 조건. 조회와 내보내기가 같이 쓴다.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadLogs {
    pub kind: LogKind,
    /// 이 시각(마이크로초)보다 오래된 기록을 읽는다
    #[serde(default)]
    pub before: Option<u64>,
    /// 이 시각 이후 기록만 (기간)
    #[serde(default)]
    pub since: Option<u64>,
    /// 이 시각 전 기록만 (내보내기 기간의 끝)
    #[serde(default)]
    pub until: Option<u64>,
    #[serde(default)]
    pub limit: Option<usize>,
    /// 검색어. 내용·종류·주체·상세 값에서 대소문자 없이 찾는다.
    #[serde(default)]
    pub q: Option<String>,
    /// 플레이어 이름. 활동·관리 로그는 그 플레이어의 기록, 서버 로그는 이름이 나온 줄.
    #[serde(default)]
    pub player: Option<String>,
    /// 쉼표로 구분한 종류(`block.break,item.`). 점으로 끝나면 그 이름으로 시작하는 종류 전부.
    #[serde(default)]
    pub action: Option<String>,
    /// 서버 로그 분류(쉼표로 구분): `chat`, `connection`, `death`, `command`, `advancement`, `server`, `problem`, `other`
    #[serde(default)]
    pub topic: Option<String>,
    /// 좌표 필터 (활동 로그). x·z를 중심으로 `radius` 블록 안.
    #[serde(default)]
    pub x: Option<i64>,
    #[serde(default)]
    pub z: Option<i64>,
    #[serde(default)]
    pub radius: Option<u32>,
}

impl ReadLogs {
    /// 조건 없이 최근 기록부터
    pub fn of(kind: LogKind) -> Self {
        Self {
            kind,
            before: None,
            since: None,
            until: None,
            limit: None,
            q: None,
            player: None,
            action: None,
            topic: None,
            x: None,
            z: None,
            radius: None,
        }
    }
}

const DEFAULT_PAGE: usize = 200;
const MAX_QUERY: usize = 200;
const MAX_ACTIONS: usize = 20;
const DEFAULT_RADIUS: u32 = 16;
const MAX_RADIUS: u32 = 100_000;

/// 미리 확인한 필터
struct Matcher {
    kind: LogKind,
    q: Option<String>,
    player: Option<String>,
    actions: Vec<String>,
    /// 서버 로그 분류
    topics: Vec<&'static str>,
    near: Option<(i64, i64, i64)>,
}

/// 원문 비교로 미리 걸러도 되는 글자만 있는지. JSON이 바꿔 쓰는 글자와 ASCII가 아닌 대소문자는 안 된다.
fn foldable(text: &str) -> bool {
    !text.is_empty()
        && text.chars().all(|c| {
            if c.is_ascii() {
                !c.is_ascii_control() && c != '"' && c != '\\'
            } else {
                c.to_lowercase().eq([c]) && c.to_uppercase().eq([c])
            }
        })
}

fn trimmed(value: Option<&String>) -> Option<&str> {
    value.map(|s| s.trim()).filter(|s| !s.is_empty())
}

impl Matcher {
    fn new(req: &ReadLogs) -> CoreResult<Self> {
        let q = trimmed(req.q.as_ref());
        if q.is_some_and(|q| q.chars().count() > MAX_QUERY) {
            return Err(CoreError::InvalidInput(format!("search text is longer than {MAX_QUERY} characters")));
        }
        let player = trimmed(req.player.as_ref());
        if player.is_some_and(|p| p.chars().count() > 64) {
            return Err(CoreError::InvalidInput("player name is too long".into()));
        }
        let actions: Vec<String> = trimmed(req.action.as_ref())
            .map(|list| list.split(',').map(str::trim).filter(|a| !a.is_empty()).map(str::to_owned).collect())
            .unwrap_or_default();
        if actions.len() > MAX_ACTIONS || actions.iter().any(|a| a.len() > 64) {
            return Err(CoreError::InvalidInput("too many or too long actions".into()));
        }
        let mut topics = Vec::new();
        for topic in trimmed(req.topic.as_ref()).map(|list| list.split(',').map(str::trim)).into_iter().flatten() {
            if topic.is_empty() {
                continue;
            }
            match logline::TOPICS.iter().find(|t| **t == topic) {
                Some(t) => topics.push(*t),
                None => return Err(CoreError::InvalidInput(format!("unknown log topic: {topic}"))),
            }
        }
        let near = match (req.x, req.z) {
            (Some(x), Some(z)) => {
                let radius = req.radius.unwrap_or(DEFAULT_RADIUS);
                if radius > MAX_RADIUS {
                    return Err(CoreError::InvalidInput(format!("radius must be at most {MAX_RADIUS}")));
                }
                Some((x, z, i64::from(radius)))
            }
            (None, None) => None,
            _ => return Err(CoreError::InvalidInput("give both x and z".into())),
        };
        if let (Some(since), Some(until)) = (req.since, req.until)
            && since >= until
        {
            return Err(CoreError::InvalidInput("the period ends before it starts".into()));
        }
        Ok(Self {
            kind: req.kind,
            q: q.map(str::to_lowercase),
            player: player.map(str::to_lowercase),
            actions,
            topics,
            near,
        })
    }

    /// 원문에 반드시 들어 있어야 하는 바이트열
    fn needle(&self) -> Option<Vec<u8>> {
        [&self.q, &self.player]
            .into_iter()
            .flatten()
            .find(|text| foldable(text))
            .map(|text| text.to_ascii_lowercase().into_bytes())
    }

    fn keep(&self, entry: &LogEntry) -> bool {
        if !self.actions.is_empty()
            && !self.actions.iter().any(|a| entry.s == *a || (a.ends_with('.') && entry.s.starts_with(a.as_str())))
        {
            return false;
        }
        if !self.topics.is_empty() && self.kind == LogKind::Server {
            let topic = logline::read(&entry.s, entry.m.as_deref().unwrap_or("")).topic;
            if !self.topics.contains(&topic) {
                return false;
            }
        }
        if let Some((x, z, radius)) = self.near {
            let at = entry.d.as_ref().and_then(|d| d.get("at")).and_then(Value::as_array);
            let coord = |i: usize| at.and_then(|a| a.get(i)).and_then(Value::as_f64);
            let (Some(ex), Some(ez)) = (coord(0), coord(2)) else { return false };
            if (ex - x as f64).abs() > radius as f64 || (ez - z as f64).abs() > radius as f64 {
                return false;
            }
        }
        if let Some(player) = &self.player {
            let hit = match self.kind {
                LogKind::Server => entry.m.as_ref().is_some_and(|m| m.to_lowercase().contains(player.as_str())),
                LogKind::Activity | LogKind::Admin => {
                    entry.by.as_ref().is_some_and(|by| by.to_lowercase() == *player)
                        || entry.d.as_ref().is_some_and(|d| {
                            ["name", "player"].iter().any(|key| {
                                d.get(key).and_then(Value::as_str).is_some_and(|n| n.to_lowercase() == *player)
                            })
                        })
                }
            };
            if !hit {
                return false;
            }
        }
        if let Some(q) = &self.q {
            let found = [Some(&entry.s), entry.by.as_ref(), entry.m.as_ref()]
                .into_iter()
                .flatten()
                .any(|text| text.to_lowercase().contains(q.as_str()))
                || entry.d.as_ref().is_some_and(|d| d.to_string().to_lowercase().contains(q.as_str()));
            if !found {
                return false;
            }
        }
        true
    }
}

/// 세션 ID는 비밀값이라 남기지 않는다
pub(super) fn actor(who: &Principal) -> String {
    match who {
        Principal::LocalUi => "local".to_owned(),
        Principal::RemoteUser { .. } => "remote".to_owned(),
        Principal::Agent { token_id } => format!("agent:{token_id}"),
    }
}

fn detail_of(detail: Value) -> Option<Value> {
    (!detail.is_null()).then_some(detail)
}

/// 로그 실시간 구독. 버리면 해제된다.
#[derive(Debug)]
pub struct LogsGuard {
    watchers: Arc<Mutex<HashMap<InstanceId, usize>>>,
    id: InstanceId,
}

impl Drop for LogsGuard {
    fn drop(&mut self) {
        let mut watchers = self.watchers.lock().expect("log watchers");
        if let Some(count) = watchers.get_mut(&self.id) {
            *count -= 1;
            if *count == 0 {
                watchers.remove(&self.id);
            }
        }
    }
}

/// 내보내기 형식
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ExportFormat {
    /// 사람이 읽는 텍스트
    #[default]
    Text,
    /// 한 줄에 JSON 하나
    Jsonl,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportLogs {
    #[serde(flatten)]
    pub filter: ReadLogs,
    #[serde(default)]
    pub format: ExportFormat,
    /// 텍스트 시각의 시간대 (UTC와의 차이, 분). 한국은 540.
    #[serde(default)]
    pub offset_minutes: i32,
}

/// 내려받기 표. 한 번만 쓸 수 있고 잠깐만 유효하다.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportTicket {
    pub ticket: String,
    pub file_name: String,
}

#[derive(Debug)]
pub(super) struct PendingExport {
    id: InstanceId,
    req: ExportLogs,
    file_name: String,
    created: Instant,
}

/// 내려받는 중인 로그 파일. 조각은 백그라운드에서 읽어 채운다.
#[derive(Debug)]
pub struct LogDownload {
    pub file_name: String,
    pub content_type: &'static str,
    pub chunks: mpsc::Receiver<io::Result<Vec<u8>>>,
}

const EXPORT_TTL: Duration = Duration::from_secs(60);
const MAX_PENDING_EXPORTS: usize = 16;
const EXPORT_CHUNK: usize = 64 * 1024;

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_micros() as u64)
}

/// 유닉스 일수 → (년, 월, 일)
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

/// 마이크로초 → `2026-11-24 12:00:00.123`
fn format_time(t: u64, offset_minutes: i32) -> String {
    let micros = t as i64 + i64::from(offset_minutes) * 60_000_000;
    let secs = micros.div_euclid(1_000_000);
    let millis = micros.rem_euclid(1_000_000) / 1_000;
    let (year, month, day) = civil_from_days(secs.div_euclid(86_400));
    let rest = secs.rem_euclid(86_400);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}.{millis:03}",
        rest / 3_600,
        rest % 3_600 / 60,
        rest % 60
    )
}

fn offset_label(offset_minutes: i32) -> String {
    let sign = if offset_minutes < 0 { '-' } else { '+' };
    let abs = offset_minutes.unsigned_abs();
    format!("UTC{sign}{:02}:{:02}", abs / 60, abs % 60)
}

/// 텍스트 한 줄. 줄바꿈은 공백으로 바꿔 한 기록이 한 줄이 되게 한다.
fn text_line(entry: &LogEntry, offset_minutes: i32) -> String {
    let mut line = format!("{} [{}]", format_time(entry.t, offset_minutes), entry.s);
    for part in [entry.by.as_deref(), entry.m.as_deref()].into_iter().flatten() {
        line.push(' ');
        line.push_str(part);
    }
    if let Some(d) = &entry.d {
        line.push(' ');
        line.push_str(&d.to_string());
    }
    line.retain(|c| c != '\r');
    let mut line = line.replace('\n', " ");
    line.push('\n');
    line
}

fn kind_name(kind: LogKind) -> &'static str {
    match kind {
        LogKind::Server => "server",
        LogKind::Admin => "admin",
        LogKind::Activity => "activity",
    }
}

impl Engine {
    pub(super) fn instance_log(&self, id: &InstanceId) -> LogSink {
        LogSink::new(Arc::clone(&self.logs), self.instance_dir(id).join("logs"))
            .with_tap(self.event_tap(id))
            .with_watch(self.log_watch(id))
    }

    /// 로그 화면을 연 사람이 있을 때만 저장하는 기록을 실시간으로 보낸다
    fn log_watch(&self, id: &InstanceId) -> LogWatch {
        let watchers = Arc::clone(&self.log_watchers);
        let events: broadcast::Sender<EngineEvent> = self.events.clone();
        let owner = id.clone();
        Arc::new(move |kind, entry| {
            if watchers.lock().expect("log watchers").get(&owner).is_some_and(|n| *n > 0) {
                let _ = events.send(EngineEvent::Log { instance_id: owner.clone(), kind, entry: entry.clone() });
            }
        })
    }

    /// 서버 하나에 대한 작업을 남긴다. 디스크를 기다리지 않는다.
    pub(super) fn admin_log(&self, who: &Principal, id: &InstanceId, action: &str, detail: Value) {
        self.instance_log(id).admin(action, &actor(who), detail_of(detail));
    }

    /// 사람·에이전트가 아닌 주체(예: 예약 `schedule`)의 작업을 남긴다
    pub(super) fn admin_log_by(&self, by: &str, id: &InstanceId, action: &str, detail: Value) {
        self.instance_log(id).admin(action, by, detail_of(detail));
    }

    /// 특정 서버에 속하지 않는 작업을 사람·에이전트가 아닌 주체 이름으로 남긴다
    pub(super) fn engine_admin_log_by(&self, by: &str, action: &str, detail: Value) {
        LogSink::new(Arc::clone(&self.logs), self.data_root.logs_dir()).admin(action, by, detail_of(detail));
    }

    /// 특정 서버에 속하지 않는 작업을 남긴다
    pub(super) fn engine_admin_log(&self, who: &Principal, action: &str, detail: Value) {
        LogSink::new(Arc::clone(&self.logs), self.data_root.logs_dir()).admin(action, &actor(who), detail_of(detail));
    }

    /// 저장된 로그를 최근 쪽부터 한 쪽씩 읽는다. 조건이 있으면 한 번에 훑는 양을 제한하고 이어서 찾게 한다.
    pub async fn read_logs(&self, who: &Principal, id: &InstanceId, req: ReadLogs) -> CoreResult<LogPage> {
        authorize(who, Access::Read)?;
        self.get_instance(who, id)?;
        let matcher = Matcher::new(&req)?;
        let store = Arc::clone(&self.logs);
        let root = self.instance_dir(id).join("logs");
        let path = root.clone();
        tokio::task::spawn_blocking(move || {
            let _low = BackgroundPriority::enter();
            let needle = matcher.needle();
            let keep = |e: &LogEntry| req.until.is_none_or(|until| e.t < until) && matcher.keep(e);
            let scan = LogScan {
                before: match (req.before, req.until) {
                    (Some(before), Some(until)) => Some(before.min(until)),
                    (before, until) => before.or(until),
                },
                since: req.since,
                limit: req.limit.unwrap_or(DEFAULT_PAGE),
                keep: &keep,
                needle: needle.as_deref(),
                budget: DEFAULT_SCAN_BUDGET,
            };
            store.scan(&root, req.kind, &scan)
        })
        .await
        .map_err(|e| CoreError::Internal(format!("log read failed: {e}")))?
        .map_err(|e| CoreError::io(path, e))
    }

    /// 로그 실시간 구독. 가드를 버리면 해제되고, 구독자가 없으면 실시간 기록을 보내지 않는다.
    pub fn watch_instance_logs(&self, who: &Principal, id: &InstanceId) -> CoreResult<LogsGuard> {
        authorize(who, Access::Read)?;
        if !self.instances.read().expect("instances lock").contains_key(id) {
            return Err(CoreError::InstanceNotFound(id.to_string()));
        }
        *self.log_watchers.lock().expect("log watchers").entry(id.clone()).or_insert(0) += 1;
        Ok(LogsGuard { watchers: Arc::clone(&self.log_watchers), id: id.clone() })
    }

    /// 로그 내보내기를 준비하고 한 번만 쓰는 내려받기 표를 준다 (`Admin`).
    /// 브라우저가 헤더 없이 내려받을 수 있게 표 자체가 권한이 된다.
    pub fn prepare_log_export(&self, who: &Principal, id: &InstanceId, req: ExportLogs) -> CoreResult<ExportTicket> {
        authorize(who, Access::Admin)?;
        self.get_instance(who, id)?;
        let matcher = Matcher::new(&req.filter)?;
        if !(-14 * 60..=14 * 60).contains(&req.offset_minutes) {
            return Err(CoreError::InvalidInput("time zone offset is out of range".into()));
        }
        let stamp = format_time(unix_now(), req.offset_minutes);
        let file_name = format!(
            "dse-{}-{}{}{}-{}{}.{}",
            kind_name(req.filter.kind),
            &stamp[0..4],
            &stamp[5..7],
            &stamp[8..10],
            &stamp[11..13],
            &stamp[14..16],
            if req.format == ExportFormat::Text { "txt" } else { "jsonl" },
        );
        let mut bytes = [0u8; 24];
        getrandom::fill(&mut bytes).expect("OS random source unavailable");
        let ticket: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        {
            let mut pending = self.log_exports.lock().expect("log exports");
            pending.retain(|_, p| p.created.elapsed() < EXPORT_TTL);
            if pending.len() >= MAX_PENDING_EXPORTS {
                return Err(CoreError::Conflict("too many log exports are waiting".into()));
            }
            pending.insert(
                ticket.clone(),
                PendingExport { id: id.clone(), req: req.clone(), file_name: file_name.clone(), created: Instant::now() },
            );
        }
        self.admin_log(
            who,
            id,
            "logs.export",
            json!({
                "kind": kind_name(req.filter.kind),
                "format": if req.format == ExportFormat::Text { "text" } else { "jsonl" },
                "since": req.filter.since,
                "until": req.filter.until,
                "filtered": matcher.q.is_some() || matcher.player.is_some() || !matcher.actions.is_empty() || !matcher.topics.is_empty() || matcher.near.is_some(),
            }),
        );
        Ok(ExportTicket { ticket, file_name })
    }

    /// 내려받기 표를 쓰고 파일 내용을 흘려보낸다. 표는 한 번 쓰면 사라진다. 없거나 지난 표는 `None`.
    pub fn take_log_export(&self, ticket: &str) -> CoreResult<Option<LogDownload>> {
        let pending = {
            let mut pending = self.log_exports.lock().expect("log exports");
            pending.retain(|_, p| p.created.elapsed() < EXPORT_TTL);
            pending.remove(ticket)
        };
        let Some(pending) = pending else { return Ok(None) };
        let name = self
            .instances
            .read()
            .expect("instances lock")
            .get(&pending.id)
            .map(|r| r.manifest.name.clone())
            .ok_or_else(|| CoreError::InstanceNotFound(pending.id.to_string()))?;
        let PendingExport { id, req, file_name, .. } = pending;
        let matcher = Matcher::new(&req.filter)?;
        let store = Arc::clone(&self.logs);
        let root = self.instance_dir(&id).join("logs");
        let (send, chunks) = mpsc::channel::<io::Result<Vec<u8>>>(4);
        tokio::task::spawn_blocking(move || {
            let _low = BackgroundPriority::enter();
            let needle = matcher.needle();
            let keep = |e: &LogEntry| matcher.keep(e);
            let mut buf = Vec::with_capacity(EXPORT_CHUNK + 1024);
            if req.format == ExportFormat::Text {
                let header = format!(
                    "# 도트 서버 엔진 로그 · 서버: {} · 종류: {} · 시간대: {}\n",
                    name.replace(['\r', '\n'], " "),
                    kind_name(req.filter.kind),
                    offset_label(req.offset_minutes)
                );
                buf.extend_from_slice(header.as_bytes());
            }
            let mut out = |entry: &LogEntry| -> io::Result<bool> {
                match req.format {
                    ExportFormat::Text => buf.extend_from_slice(text_line(entry, req.offset_minutes).as_bytes()),
                    ExportFormat::Jsonl => {
                        serde_json::to_writer(&mut buf, entry).map_err(io::Error::other)?;
                        buf.push(b'\n');
                    }
                }
                if buf.len() >= EXPORT_CHUNK {
                    // 받는 쪽이 끊으면 멈춘다
                    return Ok(send.blocking_send(Ok(std::mem::take(&mut buf))).is_ok());
                }
                Ok(true)
            };
            let range = LogRange { since: req.filter.since, until: req.filter.until, keep: &keep, needle: needle.as_deref() };
            let result = store.export(&root, req.filter.kind, &range, &mut out);
            match result {
                Ok(stats) => {
                    if req.format == ExportFormat::Text && stats.damaged > 0 {
                        buf.extend_from_slice(format!("# 손상된 기록 {}줄은 건너뛰었습니다\n", stats.damaged).as_bytes());
                    }
                    if !buf.is_empty() {
                        let _ = send.blocking_send(Ok(buf));
                    }
                }
                Err(e) => {
                    let _ = send.blocking_send(Err(e));
                }
            }
        });
        Ok(Some(LogDownload {
            file_name,
            content_type: match req.format {
                ExportFormat::Text => "text/plain; charset=utf-8",
                ExportFormat::Jsonl => "application/x-ndjson; charset=utf-8",
            },
            chunks,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(kind: LogKind) -> ReadLogs {
        ReadLogs::of(kind)
    }

    fn entry(s: &str, by: Option<&str>, m: Option<&str>, d: Option<Value>) -> LogEntry {
        LogEntry { t: 1, s: s.into(), by: by.map(Into::into), m: m.map(Into::into), d }
    }

    #[test]
    fn session_ids_are_not_logged() {
        assert_eq!(actor(&Principal::LocalUi), "local");
        assert_eq!(actor(&Principal::RemoteUser { session_id: "secret".into() }), "remote");
        assert_eq!(actor(&Principal::Agent { token_id: "t1".into() }), "agent:t1");
    }

    #[test]
    fn filters_match_text_player_action_and_place() {
        let mut r = req(LogKind::Activity);
        r.q = Some("  DIAMOND ".into());
        r.player = Some("alex kim".into());
        r.action = Some("block.,item.use".into());
        r.x = Some(100);
        r.z = Some(-50);
        r.radius = Some(10);
        let m = Matcher::new(&r).unwrap();
        let hit = entry("block.break", Some("Alex Kim"), None, Some(json!({ "id": "minecraft:diamond_ore", "at": [105, 12, -45] })));
        assert!(m.keep(&hit));
        assert!(!m.keep(&entry("block.break", Some("Steve"), None, hit.d.clone())));
        assert!(!m.keep(&entry("item.drop", Some("Alex Kim"), None, hit.d.clone())));
        let far = json!({ "id": "minecraft:diamond_ore", "at": [200, 12, -45] });
        assert!(!m.keep(&entry("block.break", Some("Alex Kim"), None, Some(far))));
        assert_eq!(m.needle().as_deref(), Some(&b"diamond"[..]));

        let mut s = req(LogKind::Server);
        s.player = Some("Alex".into());
        let m = Matcher::new(&s).unwrap();
        assert!(m.keep(&entry("stdout", None, Some("Player connected: ALEX, xuid: 1"), None)));
        assert!(!m.keep(&entry("stdout", None, Some("Server started."), None)));
    }

    #[test]
    fn server_lines_filter_by_topic() {
        let mut r = req(LogKind::Server);
        r.topic = Some("chat, death".into());
        let m = Matcher::new(&r).unwrap();
        assert!(m.keep(&entry("stdout", None, Some("[12:00:00 INFO]: <Steve> hi"), None)));
        assert!(m.keep(&entry("stdout", None, Some("[12:00:00 INFO]: Steve was slain by Zombie"), None)));
        assert!(!m.keep(&entry("stdout", None, Some("[12:00:00 INFO]: Steve joined the game"), None)));
        assert!(!m.keep(&entry("engine", None, Some("서버를 시작했어요"), None)));
        r.topic = Some("chat,nope".into());
        assert!(Matcher::new(&r).is_err());
    }

    #[test]
    fn only_safe_text_is_used_to_skip_lines_early() {
        assert!(foldable("player connected"));
        assert!(foldable("다이아몬드"));
        assert!(!foldable("say \"hi\""));
        assert!(!foldable("back\\slash"));
        assert!(!foldable("Ärger"));
        assert!(!foldable(""));
        let mut r = req(LogKind::Server);
        r.q = Some("Ärger".into());
        r.player = Some("Steve".into());
        assert_eq!(Matcher::new(&r).unwrap().needle().as_deref(), Some(&b"steve"[..]));
    }

    #[test]
    fn bad_filters_are_rejected() {
        let mut r = req(LogKind::Activity);
        r.x = Some(1);
        assert!(Matcher::new(&r).is_err());
        let mut r = req(LogKind::Activity);
        r.q = Some("x".repeat(MAX_QUERY + 1));
        assert!(Matcher::new(&r).is_err());
        let mut r = req(LogKind::Activity);
        r.since = Some(10);
        r.until = Some(10);
        assert!(Matcher::new(&r).is_err());
    }

    #[test]
    fn export_lines_use_the_viewers_clock() {
        // 2026-11-24 03:04:05.678 UTC
        let t = 1_795_489_445_678_000;
        assert_eq!(format_time(t, 0), "2026-11-24 03:04:05.678");
        assert_eq!(format_time(t, 540), "2026-11-24 12:04:05.678");
        assert_eq!(format_time(t, -300), "2026-11-23 22:04:05.678");
        assert_eq!(offset_label(540), "UTC+09:00");
        assert_eq!(offset_label(-330), "UTC-05:30");
        assert_eq!(format_time(0, 0), "1970-01-01 00:00:00.000");
        let line = text_line(&entry("stdout", None, Some("a\r\nb"), None), 0);
        assert_eq!(line, "1970-01-01 00:00:00.000 [stdout] a b\n");
        let line = text_line(&entry("player.ban", Some("local"), None, Some(json!({ "name": "Steve" }))), 0);
        assert!(line.ends_with("[player.ban] local {\"name\":\"Steve\"}\n"));
    }
}
