//! 이벤트 메뉴 (M2.6-3)
//!
//! 수집 애드온의 플레이어 활동, 엔진이 만든 서버·접속 이벤트, 관리 작업을 하나의 흐름으로 보여 준다.
//! 분류마다 **기록**(내구 로그에 저장)과 **화면 표시**(이벤트 메뉴에 보임)를 따로 고른다.
//! 수집 애드온이 보내는 분류는 기록이나 화면 표시 중 하나라도 켠 분류다.
//! 실시간 전송은 이벤트 화면을 연 사람이 있을 때만 한다.

use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex, RwLock},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::broadcast;

use super::{Engine, InstanceRecord};
use crate::{
    CoreError, CoreResult, InstanceId, InstanceStatus, Principal,
    authz::{Access, authorize},
    events::EngineEvent,
    instance::{EventSettings, INSTANCE_FILE, InstanceManifest},
    logstore::{LogEntry, LogKind, LogTap},
    util::BackgroundPriority,
};

/// 이벤트가 어디서 오는지
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum EventSource {
    /// 엔진이 직접 만든다 (항상 받을 수 있음)
    Engine,
    /// 수집 애드온이 켜져 있어야 받는다
    Collector,
}

struct CategoryDef {
    id: &'static str,
    source: EventSource,
    record: bool,
    show: bool,
}

const fn def(id: &'static str, source: EventSource, record: bool, show: bool) -> CategoryDef {
    CategoryDef { id, source, record, show }
}

/// 분류와 기본값 (M2.6 명세 §3). 많이 생기는 분류는 기록만 하거나 끈다.
const CATEGORIES: &[CategoryDef] = &[
    def("server", EventSource::Engine, true, true),
    def("connection", EventSource::Engine, true, true),
    def("admin", EventSource::Engine, true, true),
    def("player", EventSource::Collector, true, true),
    def("movement", EventSource::Collector, true, true),
    def("block", EventSource::Collector, true, false),
    def("interaction", EventSource::Collector, true, false),
    def("item", EventSource::Collector, true, false),
    def("inventory", EventSource::Collector, false, false),
    def("mob", EventSource::Collector, true, true),
    def("spawn", EventSource::Collector, false, false),
    def("combat", EventSource::Collector, false, false),
    def("redstone", EventSource::Collector, false, false),
    def("world", EventSource::Collector, true, true),
];

/// 관리 기록은 감사용이라 끌 수 없다
const ALWAYS_RECORDED: &str = "admin";
const DEFAULT_PAGE: usize = 200;
const MAX_PLAYER_FILTER: usize = 32;

/// 저장된 기록이 어느 분류인지. 서버 출력은 이벤트가 아니다.
pub fn category_of(kind: LogKind, s: &str) -> Option<&'static str> {
    match kind {
        LogKind::Server => None,
        LogKind::Admin => Some("admin"),
        LogKind::Activity => Some(match s {
            "player.join" | "player.leave" | "ban.blocked" => "connection",
            "player.dimension" => "movement",
            "mob.spawn" => "spawn",
            _ => match s.split('.').next()? {
                "server" => "server",
                "player" => "player",
                "block" => "block",
                "interact" | "container" => "interaction",
                "item" => "item",
                "inventory" => "inventory",
                "mob" => "mob",
                "combat" => "combat",
                "redstone" => "redstone",
                "world" => "world",
                _ => return None,
            },
        }),
    }
}

/// 이 분류를 저장하는지, 화면에 보여 주는지
fn flags(manifest: &InstanceManifest, category: &str) -> (bool, bool) {
    let Some(def) = CATEGORIES.iter().find(|c| c.id == category) else {
        return (true, false);
    };
    match &manifest.events {
        Some(settings) => (
            category == ALWAYS_RECORDED || settings.record.iter().any(|c| c == category),
            settings.show.iter().any(|c| c == category),
        ),
        None => {
            // 이벤트 설정이 생기기 전에 수집 분류를 고른 서버는 그 선택을 기록 설정으로 이어받는다
            let legacy = &manifest.collector.categories;
            if def.source == EventSource::Collector && !legacy.is_empty() {
                let collected = legacy.iter().any(|c| c == category);
                (collected, collected && def.show)
            } else {
                (def.record, def.show)
            }
        }
    }
}

/// 디스코드로 보내는 분류인지 (켜져 있고 멈추지 않은 웹훅만)
fn sent_to_discord(manifest: &InstanceManifest, category: &str) -> bool {
    manifest
        .discord
        .iter()
        .any(|w| w.enabled && w.broken.is_none() && w.categories.iter().any(|c| c == category))
}

/// 수집 애드온이 보낼 분류: 기록·화면 표시·디스코드 중 하나라도 켠 것
pub(super) fn collected_categories(manifest: &InstanceManifest) -> Vec<String> {
    CATEGORIES
        .iter()
        .filter(|c| c.source == EventSource::Collector)
        .filter(|c| {
            let (record, show) = flags(manifest, c.id);
            record || show || sent_to_discord(manifest, c.id)
        })
        .map(|c| c.id.to_owned())
        .collect()
}

/// 화면·API로 보내는 이벤트 하나
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventItem {
    /// 유닉스 마이크로초. 목록의 조회 위치로도 쓴다.
    pub t: u64,
    pub category: &'static str,
    /// 이벤트 종류 (`block.break`, `server.started`, 관리 작업 이름 등)
    pub kind: String,
    /// 플레이어 이름 또는 작업한 주체. 플레이어 이름은 신뢰할 수 없는 데이터다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<Value>,
    /// 관리 기록이면 true (`by`는 작업한 사람·에이전트)
    pub admin: bool,
}

impl EventItem {
    fn from_entry(category: &'static str, kind: LogKind, entry: &LogEntry) -> Self {
        Self {
            t: entry.t,
            category,
            kind: entry.s.clone(),
            by: entry.by.clone(),
            detail: entry.d.clone(),
            admin: kind == LogKind::Admin,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventCategoryState {
    pub id: &'static str,
    pub source: EventSource,
    pub record: bool,
    pub show: bool,
    /// 끌 수 없는 기록 (관리 작업)
    pub record_locked: bool,
    pub default_record: bool,
    pub default_show: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventSettingsView {
    pub categories: Vec<EventCategoryState>,
    /// 수집 애드온이 켜져 있다 (꺼져 있으면 애드온 분류는 받을 수 없다)
    pub collector_enabled: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateEventSettings {
    pub record: Vec<String>,
    pub show: Vec<String>,
}

/// 이벤트 목록 조회 조건
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadEvents {
    /// 이 시각(마이크로초)보다 오래된 이벤트를 읽는다
    #[serde(default)]
    pub before: Option<u64>,
    /// 이 시각(마이크로초) 이후만 읽는다
    #[serde(default)]
    pub since: Option<u64>,
    #[serde(default)]
    pub limit: Option<usize>,
    /// 쉼표로 구분한 분류. 없으면 화면 표시를 켠 분류 전부
    #[serde(default)]
    pub categories: Option<String>,
    /// 이 플레이어가 관련된 이벤트만
    #[serde(default)]
    pub player: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventPage {
    /// 오래된 것부터
    pub events: Vec<EventItem>,
    pub next_before: Option<u64>,
    /// 체크섬이 맞지 않아 건너뛴 줄 수
    pub damaged: u64,
}

/// 이벤트 실시간 구독. 버리면 해제된다.
#[derive(Debug)]
pub struct EventsGuard {
    watchers: Arc<Mutex<HashMap<InstanceId, usize>>>,
    id: InstanceId,
}

impl Drop for EventsGuard {
    fn drop(&mut self) {
        let mut watchers = self.watchers.lock().expect("event watchers");
        if let Some(count) = watchers.get_mut(&self.id) {
            *count -= 1;
            if *count == 0 {
                watchers.remove(&self.id);
            }
        }
    }
}

/// 관리 기록이 이 플레이어에 대한 것인지
fn admin_mentions(entry: &LogEntry, player: &str) -> bool {
    entry.d.as_ref().is_some_and(|d| {
        ["name", "player"]
            .iter()
            .any(|key| d.get(key).and_then(Value::as_str).is_some_and(|n| n.eq_ignore_ascii_case(player)))
    })
}

pub(super) fn validate_list(list: &[String]) -> CoreResult<Vec<String>> {
    if let Some(bad) = list.iter().find(|c| !CATEGORIES.iter().any(|d| d.id == c.as_str())) {
        return Err(CoreError::InvalidInput(format!("unknown event category: {bad}")));
    }
    Ok(CATEGORIES
        .iter()
        .filter(|d| list.iter().any(|c| c == d.id))
        .map(|d| d.id.to_owned())
        .collect())
}

/// 이벤트 설정과 수집 애드온 분류를 함께 저장한다
pub(super) fn store_settings(
    instances: &Arc<RwLock<BTreeMap<InstanceId, InstanceRecord>>>,
    id: &InstanceId,
    manifest_path: &std::path::Path,
    settings: EventSettings,
) -> CoreResult<InstanceManifest> {
    save_settings(instances, id, manifest_path, settings)
}

fn save_settings(
    instances: &Arc<RwLock<BTreeMap<InstanceId, InstanceRecord>>>,
    id: &InstanceId,
    manifest_path: &std::path::Path,
    settings: EventSettings,
) -> CoreResult<InstanceManifest> {
    let mut guard = instances.write().expect("instances lock");
    let record = guard.get_mut(id).ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?;
    let mut manifest = record.manifest.clone();
    manifest.events = Some(settings);
    manifest.collector.categories = collected_categories(&manifest);
    if manifest != record.manifest {
        manifest.save(manifest_path)?;
        record.manifest = manifest;
    }
    Ok(record.manifest.clone())
}

/// 지금 설정을 그대로 옮긴 값 (기본값이나 이전 수집 분류에서 만든다)
fn current_settings(manifest: &InstanceManifest) -> EventSettings {
    let mut settings = EventSettings::default();
    for def in CATEGORIES {
        let (record, show) = flags(manifest, def.id);
        if record {
            settings.record.push(def.id.to_owned());
        }
        if show {
            settings.show.push(def.id.to_owned());
        }
    }
    settings
}

/// 예전 API(수집 분류 직접 지정)를 이벤트 설정으로 옮긴다: 애드온 분류의 기록을 목록대로 맞추고,
/// 빠진 분류는 화면 표시도 끈다.
pub(super) fn settings_with_collected(manifest: &InstanceManifest, collected: &[String]) -> EventSettings {
    let current = current_settings(manifest);
    let is_collector = |c: &str| CATEGORIES.iter().any(|d| d.id == c && d.source == EventSource::Collector);
    let keep = |c: &String| !is_collector(c) || collected.contains(c);
    let mut record: Vec<String> = current.record.into_iter().filter(|c| !is_collector(c)).collect();
    record.extend(collected.iter().cloned());
    EventSettings {
        record: validate_list(&record).unwrap_or_default(),
        show: current.show.into_iter().filter(keep).collect(),
    }
}

impl Engine {
    /// 활동·관리 기록을 저장하기 전에 분류 설정을 보고, 화면을 연 사람이 있으면 바로 보낸다
    pub(super) fn event_tap(&self, id: &InstanceId) -> LogTap {
        let instances = Arc::clone(&self.instances);
        let watchers = Arc::clone(&self.event_watchers);
        let events: broadcast::Sender<EngineEvent> = self.events.clone();
        let discord = Arc::clone(&self.discord);
        let owner = id.clone();
        Arc::new(move |kind, entry| {
            let Some(category) = category_of(kind, &entry.s) else {
                return true;
            };
            let (record, show) = {
                let guard = instances.read().expect("instances lock");
                match guard.get(&owner) {
                    Some(r) => {
                        if !r.manifest.discord.is_empty() {
                            discord.route(&r.manifest, category, &EventItem::from_entry(category, kind, entry));
                        }
                        flags(&r.manifest, category)
                    }
                    None => (true, false),
                }
            };
            let watched = watchers.lock().expect("event watchers").get(&owner).is_some_and(|n| *n > 0);
            if show && watched {
                let _ = events.send(EngineEvent::Activity {
                    instance_id: owner.clone(),
                    event: EventItem::from_entry(category, kind, entry),
                });
            }
            record || kind == LogKind::Admin
        })
    }

    pub fn event_settings(&self, who: &Principal, id: &InstanceId) -> CoreResult<EventSettingsView> {
        authorize(who, Access::Read)?;
        let guard = self.instances.read().expect("instances lock");
        let record = guard.get(id).ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?;
        Ok(EventSettingsView {
            categories: CATEGORIES
                .iter()
                .map(|def| {
                    let (record, show) = flags(&record.manifest, def.id);
                    EventCategoryState {
                        id: def.id,
                        source: def.source,
                        record,
                        show,
                        record_locked: def.id == ALWAYS_RECORDED,
                        default_record: def.record,
                        default_show: def.show,
                    }
                })
                .collect(),
            collector_enabled: record.manifest.collector.enabled,
        })
    }

    /// 분류별 기록·화면 표시를 바꾼다. 수집 중이면 애드온이 보내는 분류도 바로 맞춘다.
    pub async fn update_event_settings(
        &self,
        who: &Principal,
        id: &InstanceId,
        req: UpdateEventSettings,
    ) -> CoreResult<EventSettingsView> {
        authorize(who, Access::Manage)?;
        let mut record = validate_list(&req.record)?;
        let show = validate_list(&req.show)?;
        if !record.iter().any(|c| c == ALWAYS_RECORDED) {
            record = validate_list(&[record, vec![ALWAYS_RECORDED.to_owned()]].concat())?;
        }
        let _guard = self.external_ops.lock().await;
        let before = self.collected_now(id)?;
        let settings = EventSettings { record: record.clone(), show: show.clone() };
        let manifest = save_settings(&self.instances, id, &self.instance_dir(id).join(INSTANCE_FILE), settings)?;
        let after = manifest.collector.categories.clone();
        let runtime = self.runtime(id);
        if manifest.collector.enabled && after != before && runtime.status() == InstanceStatus::Running {
            runtime.update_collector_categories(&after.join(",")).await;
        }
        self.admin_log(who, id, "events.update", json!({ "record": record, "show": show }));
        self.event_settings(who, id)
    }

    /// 지금 적용 중인 설정 (기본값이나 이전 수집 분류에서 만든 값 포함)
    pub(super) fn event_settings_snapshot(&self, id: &InstanceId) -> CoreResult<EventSettings> {
        self.instances
            .read()
            .expect("instances lock")
            .get(id)
            .map(|r| current_settings(&r.manifest))
            .ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))
    }

    /// 수집 분류가 바뀌었을 수 있을 때, 수집 중이면 애드온에 바로 알린다
    pub(super) async fn apply_collected(&self, id: &InstanceId) {
        let Some((enabled, list)) = self
            .instances
            .read()
            .expect("instances lock")
            .get(id)
            .map(|r| (r.manifest.collector.enabled, r.manifest.collector.categories.clone()))
        else {
            return;
        };
        let runtime = self.runtime(id);
        if enabled && runtime.status() == InstanceStatus::Running {
            runtime.update_collector_categories(&list.join(",")).await;
        }
    }

    fn collected_now(&self, id: &InstanceId) -> CoreResult<Vec<String>> {
        self.instances
            .read()
            .expect("instances lock")
            .get(id)
            .map(|r| r.manifest.collector.categories.clone())
            .ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))
    }

    /// 이벤트 목록을 최근 쪽부터 한 쪽씩 읽는다. 관리 기록과 활동 기록을 시각순으로 합친다.
    pub async fn read_events(&self, who: &Principal, id: &InstanceId, req: ReadEvents) -> CoreResult<EventPage> {
        authorize(who, Access::Read)?;
        let shown: Vec<&'static str> = {
            let guard = self.instances.read().expect("instances lock");
            let record = guard.get(id).ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?;
            CATEGORIES.iter().filter(|d| flags(&record.manifest, d.id).1).map(|d| d.id).collect()
        };
        let wanted: Vec<&'static str> = match req.categories.as_deref().filter(|c| !c.trim().is_empty()) {
            Some(list) => {
                let asked: Vec<String> = list.split(',').map(|c| c.trim().to_owned()).collect();
                let asked = validate_list(&asked)?;
                shown.into_iter().filter(|c| asked.iter().any(|a| a == c)).collect()
            }
            None => shown,
        };
        let player = req.player.as_deref().map(str::trim).filter(|p| !p.is_empty()).map(str::to_owned);
        if player.as_ref().is_some_and(|p| p.chars().count() > MAX_PLAYER_FILTER) {
            return Err(CoreError::InvalidInput("player name is too long".into()));
        }
        let limit = req.limit.unwrap_or(DEFAULT_PAGE).clamp(1, 1000);
        if wanted.is_empty() {
            return Ok(EventPage { events: Vec::new(), next_before: None, damaged: 0 });
        }

        let store = Arc::clone(&self.logs);
        let root = self.instance_dir(id).join("logs");
        let path = root.clone();
        let (before, since) = (req.before, req.since);
        tokio::task::spawn_blocking(move || -> std::io::Result<EventPage> {
            let _low = BackgroundPriority::enter();
            let matches_player = |e: &LogEntry| {
                player.as_deref().is_none_or(|p| e.by.as_deref().is_some_and(|b| b.eq_ignore_ascii_case(p)))
            };
            let activity_wanted = wanted.iter().any(|c| *c != "admin");
            let mut merged: Vec<EventItem> = Vec::new();
            let mut more = false;
            let mut damaged = 0;
            if activity_wanted {
                let keep = |e: &LogEntry| {
                    category_of(LogKind::Activity, &e.s).is_some_and(|c| wanted.contains(&c)) && matches_player(e)
                };
                let page = store.read_filtered(&root, LogKind::Activity, before, limit, since, &keep)?;
                more |= page.next_before.is_some();
                damaged += page.damaged;
                merged.extend(page.entries.iter().filter_map(|e| {
                    category_of(LogKind::Activity, &e.s).map(|c| EventItem::from_entry(c, LogKind::Activity, e))
                }));
            }
            if wanted.contains(&"admin") {
                let keep = |e: &LogEntry| player.as_deref().is_none_or(|p| admin_mentions(e, p));
                let page = store.read_filtered(&root, LogKind::Admin, before, limit, since, &keep)?;
                more |= page.next_before.is_some();
                damaged += page.damaged;
                merged.extend(page.entries.iter().map(|e| EventItem::from_entry("admin", LogKind::Admin, e)));
            }
            merged.sort_by_key(|e| e.t);
            if merged.len() > limit {
                more = true;
                merged.drain(..merged.len() - limit);
            }
            Ok(EventPage {
                next_before: if more { merged.first().map(|e| e.t) } else { None },
                events: merged,
                damaged,
            })
        })
        .await
        .map_err(|e| CoreError::Internal(format!("event read failed: {e}")))?
        .map_err(|e| CoreError::io(path, e))
    }

    /// 이벤트 실시간 구독. 가드를 버리면 해제되고, 구독자가 없으면 이벤트를 보내지 않는다.
    pub fn watch_instance_events(&self, who: &Principal, id: &InstanceId) -> CoreResult<EventsGuard> {
        authorize(who, Access::Read)?;
        if !self.instances.read().expect("instances lock").contains_key(id) {
            return Err(CoreError::InstanceNotFound(id.to_string()));
        }
        *self.event_watchers.lock().expect("event watchers").entry(id.clone()).or_insert(0) += 1;
        Ok(EventsGuard { watchers: Arc::clone(&self.event_watchers), id: id.clone() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instance::{ServerKind, Source, SourceType};

    fn manifest() -> InstanceManifest {
        let source = Source { source_type: SourceType::Vanilla, channel: None, version: None, software: None, build: None };
        InstanceManifest::new("t", ServerKind::Bedrock, source).unwrap()
    }

    #[test]
    fn every_known_kind_has_a_category() {
        for kind in [
            "server.started", "player.join", "ban.blocked", "player.spawn", "player.death", "player.dimension",
            "block.break", "interact.block", "container.open", "item.drop", "inventory.change", "mob.kill",
            "mob.spawn", "combat.hurt", "redstone.lever", "world.rule",
        ] {
            assert!(category_of(LogKind::Activity, kind).is_some(), "{kind}");
        }
        assert_eq!(category_of(LogKind::Activity, "player.leave"), Some("connection"));
        assert_eq!(category_of(LogKind::Activity, "mob.spawn"), Some("spawn"));
        assert_eq!(category_of(LogKind::Admin, "server.start"), Some("admin"));
        assert_eq!(category_of(LogKind::Server, "stdout"), None);
        assert_eq!(category_of(LogKind::Activity, "unknown.thing"), None);
    }

    #[test]
    fn defaults_and_legacy_collector_choice() {
        let mut m = manifest();
        assert_eq!(flags(&m, "block"), (true, false));
        assert_eq!(flags(&m, "combat"), (false, false));
        assert_eq!(flags(&m, "server"), (true, true));
        // 이벤트 설정 전에 고른 수집 분류를 이어받는다
        m.collector.categories = vec!["player".into(), "combat".into()];
        assert_eq!(flags(&m, "combat"), (true, false));
        assert_eq!(flags(&m, "block"), (false, false));
        assert_eq!(flags(&m, "player"), (true, true));
        assert_eq!(flags(&m, "server"), (true, true));
        assert_eq!(collected_categories(&m), vec!["player", "combat"]);
    }

    #[test]
    fn collected_is_record_or_show() {
        let mut m = manifest();
        m.events = Some(EventSettings {
            record: vec!["admin".into(), "block".into()],
            show: vec!["combat".into(), "server".into()],
        });
        assert_eq!(collected_categories(&m), vec!["block", "combat"]);
        assert_eq!(flags(&m, "admin"), (true, false));
        assert_eq!(flags(&m, "combat"), (false, true));
    }

    #[test]
    fn legacy_category_list_becomes_settings() {
        let m = manifest();
        let s = settings_with_collected(&m, &["combat".into(), "world".into()]);
        assert!(s.record.contains(&"server".to_owned()));
        assert!(s.record.contains(&"combat".to_owned()));
        assert!(!s.record.contains(&"block".to_owned()));
        assert!(s.show.contains(&"world".to_owned()));
        assert!(!s.show.contains(&"player".to_owned()));
    }
}
