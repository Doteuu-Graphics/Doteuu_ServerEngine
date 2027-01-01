//! 자바 서버의 데이터팩 켜고 끄기.
//!
//! 모드팩에는 나중에 직접 켜야 하는 팩이 있다(예: 다음 지방). 팩 안에 그 팩을 켜는 함수가 준비돼 있으면
//! (`setup:<이름>`) 그 함수가 정한 팩과 차례를 그대로 따른다.
//!
//! - 실행 중: 콘솔의 `datapack` 명령으로 바꾸고 바뀔 때까지 기다린다. 접속자를 끊지 않는다.
//! - 꺼져 있으면: `level.dat`의 목록만 고친다. 고치기 전 파일은 인스턴스 폴더에 남긴다.
//! - 지형·차원이 든 팩은 서버를 다시 시작해야 나타나므로, 켠 뒤 다시 시작하지 않았으면 알려 준다.

use std::time::{Duration, Instant};

use serde::Serialize;

use super::{Engine, players::is_live};
use crate::{
    CoreError, CoreResult, InstanceId, InstanceStatus, Principal,
    authz::{Access, authorize},
    instance::{JavaSoftware, SERVER_DIR},
    runtime::{InstanceRuntime, ServerReply},
    util::write_atomic,
    world::datapacks::{self, Enable, PackFile, PackPlace, PackSwitch, Selection, Spot},
};

const REPLY_TIMEOUT: Duration = Duration::from_secs(8);
/// 팩을 켜면 서버가 모든 데이터를 다시 읽는다. 큰 모드팩은 수십 초 걸린다.
const RELOAD_WAIT: Duration = Duration::from_secs(90);
const RELOAD_POLL: Duration = Duration::from_millis(700);
/// 고치기 전 `level.dat`을 남기는 이름
const LEVEL_BACKUP: &str = "level.dat.before-datapacks";

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DatapackEntry {
    /// 게임이 부르는 이름
    pub id: String,
    /// 보여 줄 이름 (파일 이름에서 `.zip`을 뺀 것)
    pub name: String,
    pub description: Option<String>,
    pub size: u64,
    /// 파일로 있는 자리. 모드 안에 든 팩이면 없다.
    pub place: Option<PackPlace>,
    pub enabled: bool,
    /// 모드가 늘 켜 두는 팩이라 끌 수 없다
    pub required: bool,
    /// 서버를 다시 시작해야 적용되는 내용이 있다
    pub needs_restart: bool,
    /// 이번 실행 중에 켜져서 다시 시작을 기다린다
    pub restart_pending: bool,
    /// 켤 때 함께 켜지는 팩
    pub together: Vec<String>,
    /// 팩이 준비해 둔 켜기 함수
    pub switch: Option<String>,
    /// 게임을 진행하면 저절로 켜지게 하는 함수
    pub unlocked_by: Vec<String>,
    /// 팩이 정해 둔 자리
    #[serde(skip)]
    spot: Spot,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DatapacksView {
    pub packs: Vec<DatapackEntry>,
    pub running: bool,
    /// 시작하거나 끝내는 중이라 지금은 바꿀 수 없다
    pub busy: bool,
    /// 월드가 아직 없어 켜진 목록을 모른다 (서버를 한 번 시작하면 생긴다)
    pub no_world: bool,
    pub restart_pending: bool,
}

/// 켜진 팩이 준비해 둔 켜기 함수. 여러 개면 가장 적게 켜는 것.
fn switch_for<'a>(files: &'a [PackFile], enabled: &[String], id: &str) -> Option<&'a PackSwitch> {
    files
        .iter()
        // 모드가 늘 켜 두는 팩은 저장된 목록에 이름이 없을 수 있다
        .filter(|f| f.required || enabled.contains(&f.id))
        .flat_map(|f| &f.switches)
        // 준비로 먼저 켜는 팩이 아니라 마지막에 켜는 팩이 그 함수의 대상이다
        .filter(|s| s.only_switches && s.enables.last().is_some_and(|e| e.id == id))
        .min_by_key(|s| s.enables.len())
}

/// 팩이 정해 둔 자리 (먼저 읽혀야 하는 팩이 있다). 정한 적이 없으면 맨 뒤.
fn spot_for(files: &[PackFile], id: &str) -> Spot {
    let mut enables = files.iter().flat_map(|f| &f.switches).flat_map(|s| &s.enables);
    enables.find(|e| e.id == id && e.spot != Spot::Last).map_or(Spot::Last, |e| e.spot.clone())
}

fn display_name(id: &str) -> String {
    let id = id.strip_prefix("file/").unwrap_or(id);
    id.strip_suffix(".zip").unwrap_or(id).to_owned()
}

fn view(files: &[PackFile], selection: &Selection, off_at_start: &[String]) -> Vec<DatapackEntry> {
    let mut out: Vec<DatapackEntry> = files
        .iter()
        .map(|f| {
            let enabled = f.required || selection.enabled.contains(&f.id);
            let switch = switch_for(files, &selection.enabled, &f.id);
            DatapackEntry {
                name: display_name(&f.id),
                description: f.description.clone(),
                size: f.size,
                place: Some(f.place),
                enabled,
                required: f.required,
                needs_restart: f.needs_restart,
                restart_pending: enabled && f.needs_restart && off_at_start.contains(&f.id),
                together: switch
                    .into_iter()
                    .flat_map(|s| &s.enables)
                    .filter(|e| e.id != f.id && !selection.enabled.contains(&e.id))
                    .map(|e| display_name(&e.id))
                    .collect(),
                switch: switch.map(|s| s.function.clone()),
                unlocked_by: files
                    .iter()
                    .flat_map(|x| &x.switches)
                    .filter(|s| !s.only_switches && s.enables.iter().any(|e| e.id == f.id))
                    .map(|s| s.function.clone())
                    .collect(),
                spot: spot_for(files, &f.id),
                id: f.id.clone(),
            }
        })
        .collect();
    // 모드 안에 든 팩 (`<모드>:<이름>`). 바닐라·실험 기능은 켜고 끄는 대상이 아니라 뺀다.
    let built_in = |id: &&String| id.contains(':') && !files.iter().any(|f| f.id == **id);
    for (list, enabled) in [(&selection.enabled, true), (&selection.disabled, false)] {
        out.extend(list.iter().filter(built_in).map(|id| DatapackEntry {
            id: id.clone(),
            name: id.clone(),
            description: None,
            size: 0,
            place: None,
            enabled,
            required: false,
            needs_restart: false,
            restart_pending: false,
            together: Vec::new(),
            switch: None,
            unlocked_by: Vec::new(),
            spot: Spot::Last,
        }));
    }
    out
}

/// 실행 중인 서버에 지금 목록을 묻는다
async fn ask_selection(runtime: &InstanceRuntime) -> CoreResult<Selection> {
    let ask = async |command: &str, expect: fn(&str) -> bool| match runtime.ask(command, expect, true, REPLY_TIMEOUT).await? {
        ServerReply::Ok(m) => Ok(datapacks::parse_list(&m)),
        ServerReply::Error(m) => Err(CoreError::Conflict(m)),
        ServerReply::Timeout => Err(CoreError::Conflict("the server did not answer; try again shortly".into())),
    };
    Ok(Selection {
        enabled: ask("datapack list enabled", |m| m.starts_with("There are ") && m.contains(" enabled")).await?,
        disabled: ask("datapack list available", |m| m.starts_with("There are ") && m.contains(" available")).await?,
    })
}

impl Engine {
    fn datapack_server(&self, id: &InstanceId) -> CoreResult<std::path::PathBuf> {
        if self.java_software(id)? == JavaSoftware::Velocity {
            return Err(CoreError::Unsupported("a proxy has no data packs".into()));
        }
        Ok(self.instance_dir(id).join(SERVER_DIR))
    }

    pub async fn datapacks(&self, who: &Principal, id: &InstanceId) -> CoreResult<DatapacksView> {
        authorize(who, Access::Read)?;
        let dir = self.datapack_server(id)?;
        let runtime = self.runtime(id);
        let status = runtime.status();
        let busy = matches!(status, InstanceStatus::Starting | InstanceStatus::Stopping);
        let running = status == InstanceStatus::Running;
        let on_disk = || datapacks::level_dat(&dir).and_then(|p| std::fs::read(p).ok()).and_then(|b| datapacks::read_selection(&b));
        let selection = if running { Some(ask_selection(&runtime).await?) } else { on_disk() };
        let scan_dir = dir.clone();
        let files = tokio::task::spawn_blocking(move || datapacks::find(&scan_dir, &datapacks::level_name(&scan_dir)))
            .await
            .map_err(|e| CoreError::Internal(e.to_string()))?;
        let off_at_start = if running { runtime.packs_off_at_start() } else { Vec::new() };
        let packs = view(&files, selection.as_ref().unwrap_or(&Selection::default()), &off_at_start);
        Ok(DatapacksView {
            restart_pending: packs.iter().any(|p| p.restart_pending),
            packs,
            running,
            busy,
            no_world: selection.is_none(),
        })
    }

    /// 데이터팩을 켜거나 끈다
    pub async fn set_datapack(&self, who: &Principal, id: &InstanceId, pack: &str, enabled: bool) -> CoreResult<DatapacksView> {
        authorize(who, Access::Manage)?;
        let before = self.datapacks(who, id).await?;
        let Some(entry) = before.packs.iter().find(|p| p.id == pack) else {
            return Err(CoreError::InvalidInput(format!("no such data pack: {pack}")));
        };
        if entry.required {
            return Err(CoreError::Conflict("a mod keeps this data pack on".into()));
        }
        if entry.enabled == enabled {
            return Ok(before);
        }
        if before.no_world {
            return Err(CoreError::Conflict("start the server once to create the world".into()));
        }
        let name = datapacks::quote(pack).ok_or_else(|| CoreError::InvalidInput("bad data pack name".into()))?;
        let runtime = self.runtime(id);
        if is_live(&runtime)? {
            let command = match (&entry.switch, enabled) {
                (Some(function), true) => format!("function {function}"),
                (None, true) => {
                    // 기준이 되는 팩이 꺼져 있으면 명령이 실패하므로 맨 뒤에 넣는다
                    let on = |id: &String| before.packs.iter().any(|p| p.enabled && p.id == *id).then(|| datapacks::quote(id)).flatten();
                    let place = match &entry.spot {
                        Spot::First => " first".to_owned(),
                        Spot::Last => String::new(),
                        Spot::Before(a) => on(a).map(|a| format!(" before {a}")).unwrap_or_default(),
                        Spot::After(a) => on(a).map(|a| format!(" after {a}")).unwrap_or_default(),
                    };
                    format!("datapack enable {name}{place}")
                }
                (_, false) => format!("datapack disable {name}"),
            };
            let refused = |m: &str| m.starts_with("Unknown ") || m.starts_with("Pack '");
            // 함수는 아무 말 없이 끝날 수 있어 응답이 없어도 목록을 보고 판단한다
            let reply = runtime
                .ask(
                    &command,
                    |m| {
                        m.starts_with("Enabling data pack") || m.starts_with("Disabling data pack") || m.starts_with("Unknown ")
                            || m.starts_with("Pack '") || m.starts_with("Running function") || m.starts_with("Executed ")
                    },
                    false,
                    REPLY_TIMEOUT,
                )
                .await?;
            match reply {
                ServerReply::Error(m) => return Err(CoreError::Conflict(m)),
                ServerReply::Ok(m) if refused(&m) => return Err(CoreError::Conflict(m)),
                _ => {}
            }
            let deadline = Instant::now() + RELOAD_WAIT;
            loop {
                // 다시 읽는 동안은 답이 늦을 수 있다
                if ask_selection(&runtime).await.is_ok_and(|s| s.enabled.iter().any(|e| e == pack) == enabled) {
                    break;
                }
                if Instant::now() >= deadline {
                    return Err(CoreError::Conflict("the server did not finish changing the data pack; check the console".into()));
                }
                tokio::time::sleep(RELOAD_POLL).await;
            }
        } else {
            let scan_dir = self.datapack_server(id)?;
            let files = if enabled {
                tokio::task::spawn_blocking(move || datapacks::find(&scan_dir, &datapacks::level_name(&scan_dir)))
                    .await
                    .map_err(|e| CoreError::Internal(e.to_string()))?
            } else {
                Vec::new()
            };
            // 팩을 훑는 사이에 시작했거나 백업·복원이 시작됐으면 `level.dat`을 건드리지 않는다
            let busy = self.backups_running.lock().expect("backups lock");
            if busy.contains_key(id) {
                return Err(CoreError::Conflict("wait until the backup finishes".into()));
            }
            if runtime.lock_for_backup()? {
                return Err(CoreError::Conflict("the server has just started; try again".into()));
            }
            let written = self.write_datapack(id, entry, enabled, &files);
            runtime.unlock_after_backup();
            drop(busy);
            written?;
        }
        self.admin_log(who, id, "datapack.enabled", serde_json::json!({ "pack": pack, "enabled": enabled }));
        self.datapacks(who, id).await
    }

    /// 꺼진 서버: `level.dat`의 목록을 고친다
    fn write_datapack(&self, id: &InstanceId, pack: &DatapackEntry, enabled: bool, files: &[datapacks::PackFile]) -> CoreResult<()> {
        let dir = self.datapack_server(id)?;
        let path = datapacks::level_dat(&dir).ok_or_else(|| CoreError::Conflict("start the server once to create the world".into()))?;
        let bytes = std::fs::read(&path).map_err(|e| CoreError::io(&path, e))?;
        let unreadable = || CoreError::InvalidFile { path: path.clone(), message: "cannot read level.dat".into() };
        let mut next = datapacks::read_selection(&bytes).ok_or_else(unreadable)?;
        if enabled {
            let prepared = pack.switch.as_ref().and_then(|f| files.iter().flat_map(|p| &p.switches).find(|s| s.function == *f));
            let list = prepared.map_or_else(|| vec![Enable { id: pack.id.clone(), spot: pack.spot.clone() }], |s| s.enables.clone());
            // 함수가 이미 없어진 팩을 적어 두었을 수도 있다
            for e in &list {
                if files.iter().any(|f| f.id == e.id) || next.disabled.contains(&e.id) {
                    next.enable(e);
                }
            }
        } else {
            next.disable(&pack.id);
        }
        let changed = datapacks::write_selection(&bytes, &next).ok_or_else(unreadable)?;
        let keep = self.instance_dir(id).join(LEVEL_BACKUP);
        write_atomic(&keep, &bytes).map_err(|e| CoreError::io(&keep, e))?;
        write_atomic(&path, &changed).map_err(|e| CoreError::io(&path, e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::datapacks::tests::{level, pack};
    use crate::{
        DataRoot, DataRootMode,
        instance::{InstanceManifest, ServerKind, Source, SourceType},
    };

    const META: &str = r#"{"pack":{"description":"x"}}"#;

    fn files(server: &std::path::Path) {
        pack(
            &server.join("datapacks/main.zip"),
            &[
                ("pack.mcmeta", META),
                ("data/setup/function/hoenn.mcfunction", "datapack enable Terrain.zip before \"m:x\"\ndatapack enable Hoenn.zip\n"),
                ("data/game/function/won.mcfunction", "give @s dirt\ndatapack enable Hoenn.zip\n"),
            ],
        );
        for f in ["Hoenn", "Terrain"] {
            pack(&server.join(format!("datapacks/extra/{f}.zip")), &[("pack.mcmeta", META), ("data/a/worldgen/biome/b.json", "{}")]);
        }
        std::fs::create_dir_all(server.join("config")).unwrap();
        std::fs::write(server.join("config/global_packs.toml"), "[datapacks]\nrequired=[\"datapacks/\"]\noptional=[\"datapacks/extra/\"]\n").unwrap();
    }

    #[test]
    fn a_pack_waits_for_a_restart_only_when_it_was_off_at_the_start() {
        let dir = tempfile::tempdir().unwrap();
        files(dir.path());
        let found = datapacks::find(dir.path(), "world");
        let on = Selection { enabled: vec!["vanilla".into(), "main.zip".into(), "m:x".into(), "Hoenn.zip".into()], disabled: vec!["Terrain.zip".into(), "m:y".into()] };
        let v = view(&found, &on, &["Hoenn.zip".into()]);
        let get = |id: &str| v.iter().find(|p| p.id == id).unwrap();
        assert!(get("Hoenn.zip").restart_pending && !get("Terrain.zip").restart_pending);
        assert_eq!(get("Hoenn.zip").together, ["Terrain"]);
        assert_eq!(get("Hoenn.zip").unlocked_by, ["game:won"]);
        assert!(get("main.zip").required);
        assert!(get("m:x").enabled && !get("m:y").enabled && get("m:y").place.is_none());
        assert!(!v.iter().any(|p| p.id == "vanilla"));
        // 늘 켜진 팩이 목록에 없어도 그 팩의 켜기 함수를 쓴다
        let bare = Selection { enabled: vec!["vanilla".into()], disabled: vec![] };
        let v = view(&found, &bare, &[]);
        assert_eq!(v.iter().find(|p| p.id == "Hoenn.zip").unwrap().together, ["Terrain"]);
        assert!(!view(&found, &on, &[]).iter().any(|p| p.restart_pending));
    }

    #[tokio::test]
    async fn a_stopped_server_gets_the_packs_its_own_switch_names() {
        let tmp = tempfile::tempdir().unwrap();
        let root = DataRoot::at(tmp.path().join("dse"), DataRootMode::Custom);
        root.ensure_layout().unwrap();
        let source = Source { source_type: SourceType::Vanilla, channel: None, version: Some("1.21.1".into()), software: Some(JavaSoftware::Fabric), build: None };
        let manifest = InstanceManifest::new("java", ServerKind::Java, source).unwrap();
        let id = manifest.id.clone();
        let dir = root.instances_dir().join(id.as_str());
        std::fs::create_dir_all(dir.join(SERVER_DIR).join("world")).unwrap();
        manifest.save(&dir.join(crate::instance::INSTANCE_FILE)).unwrap();
        files(&dir.join(SERVER_DIR));
        let engine = Engine::open(root).unwrap();
        let who = Principal::LocalUi;
        // 월드가 아직 없다
        assert!(engine.datapacks(&who, &id).await.unwrap().no_world);
        assert!(matches!(engine.set_datapack(&who, &id, "Hoenn.zip", true).await, Err(CoreError::Conflict(_))));

        let dat = dir.join(SERVER_DIR).join("world/level.dat");
        let original = level(Some((&["vanilla", "main.zip", "m:x"], &["Hoenn.zip", "Terrain.zip"])));
        std::fs::write(&dat, &original).unwrap();
        let v = engine.set_datapack(&who, &id, "Hoenn.zip", true).await.unwrap();
        assert!(v.packs.iter().filter(|p| p.place.is_some()).all(|p| p.enabled));
        let now = datapacks::read_selection(&std::fs::read(&dat).unwrap()).unwrap();
        assert_eq!(now.enabled, ["vanilla", "main.zip", "Terrain.zip", "m:x", "Hoenn.zip"]);
        assert_eq!(std::fs::read(dir.join(LEVEL_BACKUP)).unwrap(), original);

        engine.set_datapack(&who, &id, "Hoenn.zip", false).await.unwrap();
        assert_eq!(datapacks::read_selection(&std::fs::read(&dat).unwrap()).unwrap().disabled, ["Hoenn.zip"]);
        // 준비로 켜지는 팩만 켜면 그 팩만, 정해 둔 자리에 켜진다
        std::fs::write(&dat, &original).unwrap();
        let v = engine.set_datapack(&who, &id, "Terrain.zip", true).await.unwrap();
        assert!(!v.packs.iter().find(|p| p.id == "Hoenn.zip").unwrap().enabled);
        let now = datapacks::read_selection(&std::fs::read(&dat).unwrap()).unwrap();
        assert_eq!(now.enabled, ["vanilla", "main.zip", "Terrain.zip", "m:x"]);
        // 모드가 늘 켜 두는 팩, 없는 팩, 에이전트
        assert!(matches!(engine.set_datapack(&who, &id, "main.zip", false).await, Err(CoreError::Conflict(_))));
        assert!(matches!(engine.set_datapack(&who, &id, "nope.zip", true).await, Err(CoreError::InvalidInput(_))));
        let agent = Principal::Agent { token_id: "t".into() };
        assert!(matches!(engine.set_datapack(&agent, &id, "Hoenn.zip", true).await, Err(CoreError::PermissionDenied)));
    }
}
