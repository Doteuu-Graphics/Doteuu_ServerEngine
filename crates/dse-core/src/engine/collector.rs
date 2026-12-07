//! 활동 수집 애드온 설치·제거와 설정 (M2.6-2, D-030, D-043)
//!
//! 기본 꺼짐이고, 켜려면 사람이 업적 영향 안내를 확인해야 한다. 서버를 시작하기 직전에
//! 설정과 파일을 맞추므로 실행 중에 켜고 끈 내용은 다음 시작부터 적용된다.
//! 끄면 애드온, 월드의 팩 목록 항목, 콘솔 출력 설정을 원래대로 되돌린다.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Engine, InstanceRecord};
use crate::{
    CoreError, CoreResult, InstanceId, InstanceStatus, Principal,
    authz::{Access, authorize},
    instance::{CollectorConfig, INSTANCE_FILE, SERVER_DIR},
    provision::{properties, settings},
    util::{now_rfc3339, write_atomic},
};

const PACK_FOLDER: &str = "dse_collector";
const PACK_UUID: &str = "b6f1e2c4-7a3d-4c58-9e10-3d5f8a7c2b91";
const PACK_VERSION: [u32; 3] = [1, 0, 3];
const PACK_MANIFEST: &str = include_str!("../../assets/collector/manifest.json");
const PACK_SCRIPT: &str = include_str!("../../assets/collector/scripts/main.js");
const WORLD_PACKS_FILE: &str = "world_behavior_packs.json";
const CONSOLE_OUTPUT_KEY: &str = "content-log-console-output-enabled";

/// 분류와 기본 수집 여부. 많이 발생하는 분류는 기본으로 끈다.
const CATEGORIES: &[(&str, bool)] = &[
    ("player", true),
    ("movement", true),
    ("block", true),
    ("interaction", true),
    ("item", true),
    ("inventory", false),
    ("mob", true),
    ("spawn", false),
    ("combat", false),
    ("redstone", false),
    ("world", true),
];

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectorCategory {
    pub id: &'static str,
    pub default_on: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectorStatus {
    pub enabled: bool,
    pub categories: Vec<String>,
    pub catalog: Vec<CollectorCategory>,
    /// 애드온이 서버 폴더에 들어 있다
    pub installed: bool,
    /// 이번 실행에서 애드온이 응답했다
    pub active: bool,
    /// 켜고 끈 내용이 다음 시작부터 적용된다
    pub restart_required: bool,
    pub received: u64,
    pub rejected: u64,
    pub dropped: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCollector {
    pub enabled: bool,
    #[serde(default)]
    pub categories: Option<Vec<String>>,
    /// 켤 때 업적 영향 안내를 확인했다는 표시
    #[serde(default)]
    pub accept_risk: bool,
}

/// 알려진 분류만 받아 정해진 순서로 돌려준다
fn validate_categories(list: &[String]) -> CoreResult<Vec<String>> {
    if let Some(bad) = list.iter().find(|c| !CATEGORIES.iter().any(|(id, _)| id == c)) {
        return Err(CoreError::InvalidInput(format!("unknown collector category: {bad}")));
    }
    Ok(CATEGORIES
        .iter()
        .filter(|(id, _)| list.iter().any(|c| c == id))
        .map(|(id, _)| (*id).to_owned())
        .collect())
}

fn io_err(path: &Path) -> impl FnOnce(std::io::Error) -> CoreError + '_ {
    move |e| CoreError::io(path, e)
}

pub(super) fn read_world_packs(path: &Path) -> CoreResult<Vec<Value>> {
    match std::fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Ok(Vec::new()),
        Ok(text) => match serde_json::from_str(text.trim_start_matches('\u{feff}')) {
            Ok(Value::Array(items)) => Ok(items),
            _ => Err(CoreError::InvalidFile {
                path: path.to_owned(),
                message: "world pack list is not a JSON array".into(),
            }),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(CoreError::io(path, e)),
    }
}

fn is_our_pack(item: &Value) -> bool {
    item.get("pack_id").and_then(Value::as_str).is_some_and(|id| id.eq_ignore_ascii_case(PACK_UUID))
}

/// 파일 내용이 다를 때만 쓴다
fn write_if_changed(path: &Path, text: &str) -> CoreResult<()> {
    if std::fs::read(path).is_ok_and(|current| current == text.as_bytes()) {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(io_err(parent))?;
    }
    write_atomic(path, text.as_bytes()).map_err(io_err(path))
}

fn install_pack(server_dir: &Path, level: &str) -> CoreResult<()> {
    let pack = server_dir.join("behavior_packs").join(PACK_FOLDER);
    write_if_changed(&pack.join("manifest.json"), PACK_MANIFEST)?;
    write_if_changed(&pack.join("scripts").join("main.js"), PACK_SCRIPT)?;

    let world = server_dir.join("worlds").join(level);
    let list = world.join(WORLD_PACKS_FILE);
    let mut items = read_world_packs(&list)?;
    let entry = json!({ "pack_id": PACK_UUID, "version": PACK_VERSION });
    if items.iter().any(|i| is_our_pack(i) && *i == entry) {
        return Ok(());
    }
    items.retain(|i| !is_our_pack(i));
    items.push(entry);
    std::fs::create_dir_all(&world).map_err(io_err(&world))?;
    let text = serde_json::to_string_pretty(&items).expect("pack list serializes");
    write_atomic(&list, text.as_bytes()).map_err(io_err(&list))
}

/// 모든 월드의 목록에서 우리 항목만 빼고 애드온 폴더를 지운다. 다른 팩은 건드리지 않는다.
fn uninstall_pack(server_dir: &Path) -> CoreResult<()> {
    if let Ok(worlds) = std::fs::read_dir(server_dir.join("worlds")) {
        for world in worlds.flatten() {
            let list = world.path().join(WORLD_PACKS_FILE);
            if !list.is_file() {
                continue;
            }
            let mut items = read_world_packs(&list)?;
            let before = items.len();
            items.retain(|i| !is_our_pack(i));
            if items.len() == before {
                continue;
            }
            if items.is_empty() {
                std::fs::remove_file(&list).map_err(io_err(&list))?;
            } else {
                let text = serde_json::to_string_pretty(&items).expect("pack list serializes");
                write_atomic(&list, text.as_bytes()).map_err(io_err(&list))?;
            }
        }
    }
    let pack = server_dir.join("behavior_packs").join(PACK_FOLDER);
    match std::fs::remove_dir_all(&pack) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(CoreError::io(pack, e)),
        _ => Ok(()),
    }
}

fn save_collector(
    instances: &Arc<RwLock<BTreeMap<InstanceId, InstanceRecord>>>,
    id: &InstanceId,
    manifest_path: &Path,
    change: impl FnOnce(&mut CollectorConfig),
) -> CoreResult<CollectorConfig> {
    let mut guard = instances.write().expect("instances lock");
    let record = guard.get_mut(id).ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?;
    let mut manifest = record.manifest.clone();
    change(&mut manifest.collector);
    if manifest != record.manifest {
        manifest.save(manifest_path)?;
        record.manifest = manifest;
    }
    Ok(record.manifest.collector.clone())
}

/// 서버 시작 직전에 파일을 설정에 맞춘다. 켜져 있으면 수집할 분류를 돌려준다.
pub(super) fn prepare_collector(
    instances: &Arc<RwLock<BTreeMap<InstanceId, InstanceRecord>>>,
    id: &InstanceId,
    instance_dir: &Path,
) -> CoreResult<Option<String>> {
    let config = instances
        .read()
        .expect("instances lock")
        .get(id)
        .map(|r| r.manifest.collector.clone())
        .ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?;
    let server_dir = instance_dir.join(SERVER_DIR);
    let installed = server_dir.join("behavior_packs").join(PACK_FOLDER).is_dir();
    if !config.enabled && !installed && config.previous_console_output.is_none() {
        return Ok(None);
    }
    let props_path = server_dir.join("server.properties");
    let text = std::fs::read_to_string(&props_path).map_err(io_err(&props_path))?;
    let manifest_path = instance_dir.join(INSTANCE_FILE);

    if config.enabled {
        let level = settings::validate_level_name(properties::get(&text, "level-name").unwrap_or("Bedrock level"))?;
        install_pack(&server_dir, &level)?;
        let current = properties::get(&text, CONSOLE_OUTPUT_KEY).unwrap_or("false").to_owned();
        if current != "true" {
            if config.previous_console_output.is_none() {
                save_collector(instances, id, &manifest_path, |c| {
                    c.previous_console_output = Some(current);
                })?;
            }
            let next = properties::apply(&text, &[(CONSOLE_OUTPUT_KEY, "true".to_owned())]);
            write_atomic(&props_path, next.as_bytes()).map_err(io_err(&props_path))?;
        }
        return Ok(Some(config.categories.join(",")));
    }

    uninstall_pack(&server_dir)?;
    if let Some(previous) = &config.previous_console_output {
        if properties::get(&text, CONSOLE_OUTPUT_KEY) == Some("true") && previous != "true" {
            let next = properties::apply(&text, &[(CONSOLE_OUTPUT_KEY, previous.clone())]);
            write_atomic(&props_path, next.as_bytes()).map_err(io_err(&props_path))?;
        }
        save_collector(instances, id, &manifest_path, |c| c.previous_console_output = None)?;
    }
    Ok(None)
}

fn server_dir_has_pack(server_dir: &Path) -> bool {
    server_dir.join("behavior_packs").join(PACK_FOLDER).join("manifest.json").is_file()
}

impl Engine {
    pub fn collector_status(&self, who: &Principal, id: &InstanceId) -> CoreResult<CollectorStatus> {
        authorize(who, Access::Read)?;
        self.ensure_bedrock(id)?;
        let config = self
            .instances
            .read()
            .expect("instances lock")
            .get(id)
            .map(|r| (r.manifest.collector.clone(), super::events::collected_categories(&r.manifest)))
            .ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?;
        let (config, collected) = config;
        let runtime = self.runtime(id);
        let live = runtime.collector_snapshot();
        let running = runtime.is_active();
        let collecting_now = live.as_ref().is_some_and(|l| !l.ended);
        Ok(CollectorStatus {
            categories: collected,
            enabled: config.enabled,
            catalog: CATEGORIES
                .iter()
                .map(|(id, default_on)| CollectorCategory { id, default_on: *default_on })
                .collect(),
            installed: server_dir_has_pack(&self.instance_dir(id).join(SERVER_DIR)),
            active: live.as_ref().is_some_and(|l| l.ready && !l.ended),
            restart_required: running && config.enabled != collecting_now,
            received: live.as_ref().map_or(0, |l| l.received),
            rejected: live.as_ref().map_or(0, |l| l.rejected),
            dropped: live.as_ref().map_or(0, |l| l.dropped),
        })
    }

    /// 수집 켜기·끄기와 분류 변경. 켜는 것은 월드의 업적에 영향을 줄 수 있어 사람의 확인이 필요하다.
    pub async fn update_collector(
        &self,
        who: &Principal,
        id: &InstanceId,
        req: UpdateCollector,
    ) -> CoreResult<CollectorStatus> {
        authorize(who, Access::Manage)?;
        self.ensure_bedrock(id)?;
        let categories = req.categories.as_deref().map(validate_categories).transpose()?;
        if req.enabled && categories.as_ref().is_some_and(Vec::is_empty) {
            return Err(CoreError::InvalidInput("choose at least one category".into()));
        }

        let _guard = self.external_ops.lock().await;
        let runtime = self.runtime(id);
        let status = runtime.status();
        if matches!(status, InstanceStatus::Starting | InstanceStatus::Stopping) {
            return Err(CoreError::Conflict("server is starting or stopping; try again shortly".into()));
        }
        let (was_enabled, derived) = self
            .instances
            .read()
            .expect("instances lock")
            .get(id)
            .map(|r| {
                // 분류를 직접 고른 예전 요청은 이벤트 설정으로 옮겨 한 곳에서 관리한다
                let derived = categories
                    .as_ref()
                    .map(|list| super::events::settings_with_collected(&r.manifest, list));
                (r.manifest.collector.enabled, derived)
            })
            .ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?;
        if req.enabled && !was_enabled && (!req.accept_risk || !who.is_human()) {
            return Err(CoreError::PermissionDenied);
        }

        let manifest_path = self.instance_dir(id).join(INSTANCE_FILE);
        if let Some(settings) = derived {
            super::events::store_settings(&self.instances, id, &manifest_path, settings)?;
        }
        let config = save_collector(&self.instances, id, &manifest_path, |c| {
            if req.enabled && !was_enabled {
                c.risk_accepted_at = Some(now_rfc3339());
            }
            c.enabled = req.enabled;
        })?;
        let config = if req.enabled && config.categories.is_empty() && categories.is_none() {
            // 처음 켜면 이벤트 설정(또는 기본값)에서 수집 분류를 정한다
            let current = self.event_settings_snapshot(id)?;
            super::events::store_settings(&self.instances, id, &manifest_path, current)?;
            self.instances.read().expect("instances lock").get(id).map(|r| r.manifest.collector.clone()).unwrap_or(config)
        } else {
            config
        };
        if status == InstanceStatus::Running {
            // 이미 수집 중이면 분류는 바로 바꾼다. 켜고 끄기는 다음 시작부터 적용된다.
            if config.enabled {
                runtime.update_collector_categories(&config.categories.join(",")).await;
            }
        } else {
            prepare_collector(&self.instances, id, &self.instance_dir(id))?;
        }
        self.admin_log(
            who,
            id,
            "collector.update",
            json!({ "enabled": config.enabled, "categories": config.categories }),
        );
        self.collector_status(who, id)
    }

    pub(super) fn collector_hook(&self, id: &InstanceId) -> crate::runtime::CollectorHook {
        let instances = Arc::clone(&self.instances);
        let owner = id.clone();
        let dir: PathBuf = self.instance_dir(id);
        crate::runtime::CollectorHook(Arc::new(move || prepare_collector(&instances, &owner, &dir)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let server = tmp.path().join("server");
        std::fs::create_dir_all(server.join("worlds").join("My World")).unwrap();
        (tmp, server)
    }

    #[test]
    fn embedded_pack_matches_the_constants() {
        let manifest: Value = serde_json::from_str(PACK_MANIFEST).unwrap();
        assert_eq!(manifest["header"]["uuid"], PACK_UUID);
        assert_eq!(manifest["header"]["version"], json!(PACK_VERSION));
        assert_eq!(manifest["modules"][0]["entry"], "scripts/main.js");
        // 베타 API는 월드에 실험 기능 기록을 남기므로 쓰지 않는다
        let dependency = manifest["dependencies"][0]["version"].as_str().unwrap();
        assert!(!dependency.contains("beta"));
        assert!(!PACK_SCRIPT.contains("server-net"));
        assert!(!PACK_SCRIPT.contains("server-admin"));
    }

    #[test]
    fn install_keeps_other_packs_and_uninstall_restores_them() {
        let (_tmp, server) = fixture();
        let list = server.join("worlds").join("My World").join(WORLD_PACKS_FILE);
        let other = json!([{ "pack_id": "11111111-2222-3333-4444-555555555555", "version": [2, 0, 0] }]);
        std::fs::write(&list, other.to_string()).unwrap();

        install_pack(&server, "My World").unwrap();
        install_pack(&server, "My World").unwrap();
        let items = read_world_packs(&list).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0], other[0]);
        assert!(is_our_pack(&items[1]));
        assert!(server_dir_has_pack(&server));

        uninstall_pack(&server).unwrap();
        assert_eq!(read_world_packs(&list).unwrap(), other.as_array().unwrap().clone());
        assert!(!server.join("behavior_packs").join(PACK_FOLDER).exists());
    }

    #[test]
    fn uninstall_removes_a_list_it_created() {
        let (_tmp, server) = fixture();
        install_pack(&server, "My World").unwrap();
        let list = server.join("worlds").join("My World").join(WORLD_PACKS_FILE);
        assert!(list.is_file());
        uninstall_pack(&server).unwrap();
        assert!(!list.exists());
    }

    #[test]
    fn damaged_pack_list_is_not_overwritten() {
        let (_tmp, server) = fixture();
        let list = server.join("worlds").join("My World").join(WORLD_PACKS_FILE);
        std::fs::write(&list, "{broken").unwrap();
        assert!(install_pack(&server, "My World").is_err());
        assert_eq!(std::fs::read_to_string(&list).unwrap(), "{broken");
    }

    #[test]
    fn categories_are_checked_and_ordered() {
        let list = vec!["world".to_owned(), "block".to_owned()];
        assert_eq!(validate_categories(&list).unwrap(), ["block", "world"]);
        assert!(validate_categories(&["nope".to_owned()]).is_err());
    }
}
