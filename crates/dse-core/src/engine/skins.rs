//! 플레이어 스킨 (M2.5-3, D-033, D-039)
//!
//! - 직접 올린 스킨: `instances/<id>/skins/` — 사용자 데이터라 인스턴스 백업에 포함된다.
//! - 외부 조회 스킨: `cache/skins/` — 다시 받을 수 있는 캐시. 조회를 끄면 함께 지운다.
//!
//! 외부 조회는 XUID를 제3자에게 보내므로 기본 꺼짐이고, 서비스 선택은 사람만 할 수 있다(`Security`).
//! 플레이어 화면을 열었을 때만 필요한 만큼 하나씩 묻고, 결과를 기억해 다시 묻지 않는다.

use std::{
    collections::{BTreeMap, HashMap},
    future::Future,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use super::Engine;
use crate::{
    CoreError, CoreResult, InstanceId, Principal,
    authz::{Access, authorize},
    config::SkinProvider,
    events::EngineEvent,
    provision::{http_client, permissions},
    skin::{
        ConvertedSkin, MAX_SKIN_BYTES, SkinModel, is_texture_id, parse_converted_skin, parse_mc_api_profile,
        sanitize_png, skin_version,
    },
    util::write_atomic,
};

const LOOKUP_URL: &str = "https://api.geysermc.org/v2/skin/";
const MC_API_URL: &str = "https://mc-api.io/profile/";
const TEXTURE_URL: &str = "https://textures.minecraft.net/texture/";
const MAX_LOOKUP_BYTES: usize = 64 * 1024;
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(10);
/// 한 번에 묻는 플레이어 수와 간격. 외부 서비스에 부담을 주지 않는다.
const MAX_LOOKUPS_PER_RUN: usize = 30;
const LOOKUP_GAP: Duration = Duration::from_millis(300);
/// mc-api.io 익명 제한은 분당 60회다
const MC_API_GAP: Duration = Duration::from_millis(1_100);
const RETRY_FOUND: u64 = 7 * 86_400;
const RETRY_MISSING: u64 = 86_400;
const RETRY_FAILED: u64 = 3_600;
const INDEX_FILE: &str = "index.json";
const UPLOAD_DIR: &str = "skins";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct SkinIndex {
    #[serde(default)]
    skins: BTreeMap<String, SkinRecord>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct SkinRecord {
    #[serde(default)]
    model: SkinModel,
    /// 이미지가 있으면 그 내용의 값
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    texture_id: Option<String>,
    /// 이 시각 전에는 외부 서비스에 다시 묻지 않는다
    #[serde(default)]
    retry_at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SkinSource {
    Upload,
    Geyser,
    McApi,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerSkin {
    pub source: SkinSource,
    pub model: SkinModel,
    pub version: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkinSettings {
    pub provider: SkinProvider,
}

/// 외부 조회 한 건의 결과
enum Lookup {
    Missing,
    /// 이미 받은 이미지와 같다
    Unchanged(SkinModel),
    Found { texture_id: String, model: SkinModel, png: Vec<u8> },
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn read_index(dir: &Path) -> SkinIndex {
    let path = dir.join(INDEX_FILE);
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| {
            tracing::warn!("ignoring damaged skin index {}: {e}", path.display());
            SkinIndex::default()
        }),
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!("cannot read skin index {}: {e}", path.display());
            }
            SkinIndex::default()
        }
    }
}

fn write_index(dir: &Path, index: &SkinIndex) -> CoreResult<()> {
    let path = dir.join(INDEX_FILE);
    let text = serde_json::to_vec(index).expect("skin index serializes");
    write_atomic(&path, &text).map_err(|e| CoreError::io(&path, e))
}

fn store_image(dir: &Path, xuid: &str, png: &[u8]) -> CoreResult<()> {
    std::fs::create_dir_all(dir).map_err(|e| CoreError::io(dir, e))?;
    let path = dir.join(format!("{xuid}.png"));
    write_atomic(&path, png).map_err(|e| CoreError::io(&path, e))
}

fn remove_image(dir: &Path, xuid: &str) {
    let path = dir.join(format!("{xuid}.png"));
    if let Err(e) = std::fs::remove_file(&path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!("cannot remove skin {}: {e}", path.display());
    }
}

/// 응답을 정해진 크기까지만 읽는다
async fn read_limited(mut response: reqwest::Response, limit: usize) -> CoreResult<Vec<u8>> {
    let mut out = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| CoreError::Network(format!("skin service read failed: {e}")))?
    {
        if out.len() + chunk.len() > limit {
            return Err(CoreError::Network("skin service response is too large".into()));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

async fn get_limited(url: &str, limit: usize) -> CoreResult<Vec<u8>> {
    let response = http_client()?
        .get(url)
        .timeout(LOOKUP_TIMEOUT)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| CoreError::Network(format!("skin service request failed: {}", e.without_url())))?;
    read_limited(response, limit).await
}

async fn fetch_texture(texture_id: &str) -> CoreResult<Vec<u8>> {
    if !is_texture_id(texture_id) {
        return Err(CoreError::Network("unexpected skin service response".into()));
    }
    let bytes = get_limited(&format!("{TEXTURE_URL}{texture_id}"), MAX_SKIN_BYTES).await?;
    sanitize_png(&bytes).map_err(|_| CoreError::Network("skin service sent an invalid image".into()))
}

/// mc-api.io는 모르는 플레이어에 404를 준다. 렌더 API는 기본 이미지와 구분되지 않아 쓰지 않는다.
async fn lookup_mc_api(xuid: &str) -> CoreResult<Option<ConvertedSkin>> {
    let response = http_client()?
        .get(format!("{MC_API_URL}{xuid}"))
        .timeout(LOOKUP_TIMEOUT)
        .send()
        .await
        .map_err(|e| CoreError::Network(format!("skin service request failed: {}", e.without_url())))?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let response = response
        .error_for_status()
        .map_err(|e| CoreError::Network(format!("skin service request failed: {}", e.without_url())))?;
    parse_mc_api_profile(&read_limited(response, MAX_LOOKUP_BYTES).await?, xuid)
}

async fn lookup_remote(provider: SkinProvider, xuid: String, known: Option<String>) -> CoreResult<Lookup> {
    let skin = match provider {
        SkinProvider::None => None,
        SkinProvider::Geyser => {
            parse_converted_skin(&get_limited(&format!("{LOOKUP_URL}{xuid}"), MAX_LOOKUP_BYTES).await?)?
        }
        SkinProvider::McApi => lookup_mc_api(&xuid).await?,
    };
    let Some(skin) = skin else {
        return Ok(Lookup::Missing);
    };
    if known.as_deref() == Some(skin.texture_id.as_str()) {
        return Ok(Lookup::Unchanged(skin.model));
    }
    let png = fetch_texture(&skin.texture_id).await?;
    Ok(Lookup::Found { texture_id: skin.texture_id, model: skin.model, png })
}

/// 지금 외부 서비스에 물어볼 플레이어
fn due_lookups(xuids: &[String], uploaded: &SkinIndex, cached: &SkinIndex, now: u64) -> Vec<String> {
    xuids
        .iter()
        .filter(|x| !uploaded.skins.get(*x).is_some_and(|r| r.version.is_some()))
        .filter(|x| cached.skins.get(*x).is_none_or(|r| r.retry_at <= now))
        .take(MAX_LOOKUPS_PER_RUN)
        .cloned()
        .collect()
}

impl Engine {
    fn upload_dir(&self, id: &InstanceId) -> PathBuf {
        self.instance_dir(id).join(UPLOAD_DIR)
    }

    fn skin_provider(&self) -> SkinProvider {
        self.config.read().expect("config lock").skins.provider
    }

    /// 플레이어별 스킨 정보. 직접 올린 스킨이 외부 스킨보다 먼저다.
    pub(super) fn player_skins(&self, id: &InstanceId) -> HashMap<String, PlayerSkin> {
        let mut out = HashMap::new();
        let mut collect = |index: SkinIndex, source: SkinSource| {
            for (xuid, record) in index.skins {
                if let Some(version) = record.version {
                    out.insert(xuid, PlayerSkin { source, model: record.model, version });
                }
            }
        };
        match self.skin_provider() {
            SkinProvider::None => {}
            SkinProvider::Geyser => collect(read_index(&self.data_root.skins_cache_dir()), SkinSource::Geyser),
            SkinProvider::McApi => collect(read_index(&self.data_root.skins_cache_dir()), SkinSource::McApi),
        }
        collect(read_index(&self.upload_dir(id)), SkinSource::Upload);
        out
    }

    pub(super) fn third_party_skins_enabled(&self) -> bool {
        self.skin_provider() != SkinProvider::None
    }

    /// 스킨 이미지. 없으면 `None`.
    pub fn player_skin_image(
        &self,
        who: &Principal,
        id: &InstanceId,
        xuid: &str,
    ) -> CoreResult<Option<Vec<u8>>> {
        authorize(who, Access::Read)?;
        self.ensure_bedrock(id)?;
        let xuid = permissions::validate_xuid(xuid)?;
        let Some(skin) = self.player_skins(id).remove(&xuid) else {
            return Ok(None);
        };
        let dir = match skin.source {
            SkinSource::Upload => self.upload_dir(id),
            SkinSource::Geyser | SkinSource::McApi => self.data_root.skins_cache_dir(),
        };
        match std::fs::read(dir.join(format!("{xuid}.png"))) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(CoreError::io(dir, e)),
        }
    }

    /// 스킨 올리기. 파일은 검사한 뒤 이미지 청크만 저장한다.
    pub async fn set_player_skin(
        &self,
        who: &Principal,
        id: &InstanceId,
        xuid: &str,
        model: SkinModel,
        png: &[u8],
    ) -> CoreResult<PlayerSkin> {
        authorize(who, Access::Manage)?;
        self.ensure_bedrock(id)?;
        let xuid = permissions::validate_xuid(xuid)?;
        let clean = sanitize_png(png)?;
        let version = skin_version(&clean);
        let _guard = self.skin_ops.lock().await;
        let dir = self.upload_dir(id);
        store_image(&dir, &xuid, &clean)?;
        let mut index = read_index(&dir);
        let logged = serde_json::json!({ "xuid": xuid, "model": model });
        index.skins.insert(
            xuid,
            SkinRecord { model, version: Some(version.clone()), ..SkinRecord::default() },
        );
        write_index(&dir, &index)?;
        self.admin_log(who, id, "skin.upload", logged);
        Ok(PlayerSkin { source: SkinSource::Upload, model, version })
    }

    /// 직접 올린 스킨의 팔 굵기 변경
    pub async fn set_player_skin_model(
        &self,
        who: &Principal,
        id: &InstanceId,
        xuid: &str,
        model: SkinModel,
    ) -> CoreResult<PlayerSkin> {
        authorize(who, Access::Manage)?;
        self.ensure_bedrock(id)?;
        let xuid = permissions::validate_xuid(xuid)?;
        let _guard = self.skin_ops.lock().await;
        let dir = self.upload_dir(id);
        let mut index = read_index(&dir);
        let record = index
            .skins
            .get_mut(&xuid)
            .filter(|r| r.version.is_some())
            .ok_or_else(|| CoreError::Conflict("player has no uploaded skin".into()))?;
        record.model = model;
        let version = record.version.clone().expect("checked above");
        write_index(&dir, &index)?;
        self.admin_log(who, id, "skin.model", serde_json::json!({ "xuid": xuid, "model": model }));
        Ok(PlayerSkin { source: SkinSource::Upload, model, version })
    }

    /// 직접 올린 스킨 지우기
    pub async fn remove_player_skin(&self, who: &Principal, id: &InstanceId, xuid: &str) -> CoreResult<()> {
        authorize(who, Access::Manage)?;
        self.ensure_bedrock(id)?;
        let xuid = permissions::validate_xuid(xuid)?;
        let _guard = self.skin_ops.lock().await;
        let dir = self.upload_dir(id);
        let mut index = read_index(&dir);
        if index.skins.remove(&xuid).is_some() {
            write_index(&dir, &index)?;
        }
        remove_image(&dir, &xuid);
        self.admin_log(who, id, "skin.remove", serde_json::json!({ "xuid": xuid }));
        Ok(())
    }

    pub fn skin_settings(&self, who: &Principal) -> CoreResult<SkinSettings> {
        authorize(who, Access::Read)?;
        Ok(SkinSettings { provider: self.skin_provider() })
    }

    /// 외부 조회 서비스 선택. 플레이어 식별자를 외부로 보내는 설정이라 사람만 바꾼다.
    /// 끄거나 다른 서비스로 바꾸면 받아 둔 외부 스킨과 조회 기록을 지운다.
    pub async fn update_skin_settings(
        &self,
        who: &Principal,
        update: SkinSettings,
    ) -> CoreResult<SkinSettings> {
        authorize(who, Access::Security)?;
        let _guard = self.skin_ops.lock().await;
        let changed = {
            let mut config = self.config.write().expect("config lock");
            let changed = config.skins.provider != update.provider;
            if changed {
                let mut next = config.clone();
                next.skins.provider = update.provider;
                next.save(&self.data_root.config_file())?;
                *config = next;
            }
            changed
        };
        if changed || update.provider == SkinProvider::None {
            let dir = self.data_root.skins_cache_dir();
            if let Err(e) = std::fs::remove_dir_all(&dir)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!("cannot clear skin cache: {e}");
            }
        }
        if changed {
            self.engine_admin_log(who, "skins.provider", serde_json::json!({ "provider": update.provider }));
        }
        Ok(update)
    }

    /// 필요한 외부 스킨을 백그라운드로 받는다. 시작했으면 true.
    pub fn sync_player_skins(self: &Arc<Self>, who: &Principal, id: &InstanceId) -> CoreResult<bool> {
        authorize(who, Access::Operate)?;
        self.ensure_bedrock(id)?;
        let provider = self.skin_provider();
        if provider == SkinProvider::None {
            return Ok(false);
        }
        let xuids: Vec<String> = self
            .players(who, id)?
            .players
            .into_iter()
            .filter_map(|p| p.xuid)
            .collect();
        let due = due_lookups(
            &xuids,
            &read_index(&self.upload_dir(id)),
            &read_index(&self.data_root.skins_cache_dir()),
            unix_now(),
        );
        if due.is_empty() || !self.skin_syncing.lock().expect("skin sync").insert(id.clone()) {
            return Ok(false);
        }
        let engine = Arc::clone(self);
        let id = id.clone();
        tokio::spawn(async move {
            // 서버가 여러 개여도 외부 서비스에는 한 줄로 묻는다
            let lane = engine.skin_lookup_lane.lock().await;
            let changed = engine
                .run_skin_lookups(due, move |xuid, known| lookup_remote(provider, xuid, known))
                .await;
            drop(lane);
            engine.skin_syncing.lock().expect("skin sync").remove(&id);
            if changed {
                let online = engine.runtime(&id).online_count();
                let _ = engine.events.send(EngineEvent::Players { instance_id: id, online });
            }
        });
        Ok(true)
    }

    /// 한 명씩 묻고 결과를 저장한다. 네트워크 오류가 나면 이번 실행을 멈춘다.
    async fn run_skin_lookups<F, Fut>(&self, xuids: Vec<String>, lookup: F) -> bool
    where
        F: Fn(String, Option<String>) -> Fut,
        Fut: Future<Output = CoreResult<Lookup>>,
    {
        let dir = self.data_root.skins_cache_dir();
        let provider = self.skin_provider();
        let gap = if provider == SkinProvider::McApi { MC_API_GAP } else { LOOKUP_GAP };
        let mut changed = false;
        for (position, xuid) in xuids.into_iter().enumerate() {
            if position > 0 {
                tokio::time::sleep(gap).await;
            }
            if provider == SkinProvider::None || self.skin_provider() != provider {
                break;
            }
            let known = read_index(&dir).skins.get(&xuid).and_then(|r| r.texture_id.clone());
            let outcome = lookup(xuid.clone(), known).await;

            let _guard = self.skin_ops.lock().await;
            // 응답을 기다리는 사이에 사용자가 조회를 끄거나 서비스를 바꿨다면 결과를 버린다
            if self.skin_provider() != provider {
                break;
            }
            let now = unix_now();
            let mut index = read_index(&dir);
            let record = index.skins.entry(xuid.clone()).or_default();
            let mut stop = false;
            match outcome {
                Ok(Lookup::Missing) => {
                    if record.version.take().is_some() {
                        remove_image(&dir, &xuid);
                        changed = true;
                    }
                    record.texture_id = None;
                    record.retry_at = now + RETRY_MISSING;
                }
                Ok(Lookup::Unchanged(model)) => {
                    changed |= record.model != model;
                    record.model = model;
                    record.retry_at = now + RETRY_FOUND;
                }
                Ok(Lookup::Found { texture_id, model, png }) => {
                    if let Err(e) = store_image(&dir, &xuid, &png) {
                        tracing::warn!("cannot store skin: {e}");
                        record.retry_at = now + RETRY_FAILED;
                        stop = true;
                    } else {
                        record.version = Some(skin_version(&png));
                        record.texture_id = Some(texture_id);
                        record.model = model;
                        record.retry_at = now + RETRY_FOUND;
                        changed = true;
                    }
                }
                Err(e) => {
                    tracing::warn!("skin lookup failed: {e}");
                    record.retry_at = now + RETRY_FAILED;
                    stop = true;
                }
            }
            let saved = std::fs::create_dir_all(&dir)
                .map_err(|e| CoreError::io(&dir, e))
                .and_then(|()| write_index(&dir, &index));
            if let Err(e) = saved {
                tracing::warn!("cannot save skin index: {e}");
                break;
            }
            if stop {
                break;
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::{
        DataRoot, DataRootMode,
        instance::{Channel, INSTANCE_FILE, InstanceManifest, SERVER_DIR, ServerKind, Source, SourceType},
        skin::tests::sample_png,
    };

    const XUID: &str = "2535400000000001";
    const OTHER: &str = "2535400000000002";

    fn fixture() -> (tempfile::TempDir, Arc<Engine>, InstanceId) {
        let tmp = tempfile::tempdir().unwrap();
        let root = DataRoot::at(tmp.path().join("dse"), DataRootMode::Custom);
        root.ensure_layout().unwrap();
        let manifest = InstanceManifest::new(
            "test",
            ServerKind::Bedrock,
            Source {
                source_type: SourceType::Vanilla,
                channel: Some(Channel::Release),
                version: Some("1.0.0".into()),
                software: None,
                build: None,
            },
        )
        .unwrap();
        let dir = root.instances_dir().join(manifest.id.as_str());
        std::fs::create_dir_all(dir.join(SERVER_DIR)).unwrap();
        manifest.save(&dir.join(INSTANCE_FILE)).unwrap();
        let id = manifest.id.clone();
        (tmp, Arc::new(Engine::open(root).unwrap()), id)
    }

    async fn enable(engine: &Engine) {
        engine
            .update_skin_settings(&Principal::LocalUi, SkinSettings { provider: SkinProvider::Geyser })
            .await
            .unwrap();
    }

    fn found(id: char) -> Lookup {
        Lookup::Found { texture_id: id.to_string().repeat(64), model: SkinModel::Slim, png: sample_png() }
    }

    #[tokio::test]
    async fn upload_replace_and_remove() {
        let (_tmp, engine, id) = fixture();
        let who = Principal::LocalUi;
        assert_eq!(engine.player_skin_image(&who, &id, XUID).unwrap(), None);

        let skin = engine.set_player_skin(&who, &id, XUID, SkinModel::Classic, &sample_png()).await.unwrap();
        assert_eq!(skin.source, SkinSource::Upload);
        assert_eq!(engine.player_skins(&id)[XUID], skin);
        assert_eq!(engine.player_skin_image(&who, &id, XUID).unwrap(), Some(sample_png()));

        let slim = engine.set_player_skin_model(&who, &id, XUID, SkinModel::Slim).await.unwrap();
        assert_eq!(slim.model, SkinModel::Slim);
        assert_eq!(engine.player_skins(&id)[XUID].model, SkinModel::Slim);

        engine.remove_player_skin(&who, &id, XUID).await.unwrap();
        assert!(engine.player_skins(&id).is_empty());
        assert_eq!(engine.player_skin_image(&who, &id, XUID).unwrap(), None);
        assert!(engine.set_player_skin_model(&who, &id, XUID, SkinModel::Slim).await.is_err());
    }

    #[tokio::test]
    async fn rejects_bad_input_and_agents() {
        let (_tmp, engine, id) = fixture();
        let who = Principal::LocalUi;
        assert!(engine.set_player_skin(&who, &id, XUID, SkinModel::Classic, b"nope").await.is_err());
        for xuid in ["", "..\\evil", "12x", "1/2"] {
            assert!(engine.set_player_skin(&who, &id, xuid, SkinModel::Classic, &sample_png()).await.is_err());
            assert!(engine.player_skin_image(&who, &id, xuid).is_err());
        }
        let agent = Principal::Agent { token_id: "t".into() };
        assert!(engine.set_player_skin(&agent, &id, XUID, SkinModel::Classic, &sample_png()).await.is_err());
        assert!(engine.player_skin_image(&agent, &id, XUID).is_err());
        assert!(matches!(
            engine.update_skin_settings(&agent, SkinSettings { provider: SkinProvider::McApi }).await,
            Err(CoreError::PermissionDenied)
        ));
        assert_eq!(engine.skin_settings(&who).unwrap().provider, SkinProvider::None);
    }

    #[tokio::test]
    async fn lookups_are_stored_and_upload_wins() {
        let (_tmp, engine, id) = fixture();
        enable(&engine).await;
        let changed = engine
            .run_skin_lookups(vec![XUID.into()], |_, _| async { Ok(found('a')) })
            .await;
        assert!(changed);
        assert_eq!(engine.player_skins(&id)[XUID].source, SkinSource::Geyser);
        assert_eq!(engine.player_skins(&id)[XUID].model, SkinModel::Slim);
        assert!(engine.player_skin_image(&Principal::LocalUi, &id, XUID).unwrap().is_some());

        engine
            .set_player_skin(&Principal::LocalUi, &id, XUID, SkinModel::Classic, &sample_png())
            .await
            .unwrap();
        assert_eq!(engine.player_skins(&id)[XUID].source, SkinSource::Upload);
    }

    #[tokio::test]
    async fn known_texture_is_not_downloaded_again() {
        let (_tmp, engine, _id) = fixture();
        enable(&engine).await;
        engine.run_skin_lookups(vec![XUID.into()], |_, _| async { Ok(found('a')) }).await;
        let seen = Mutex::new(None);
        let changed = engine
            .run_skin_lookups(vec![XUID.into()], |_, known| {
                *seen.lock().unwrap() = known;
                async { Ok(Lookup::Unchanged(SkinModel::Slim)) }
            })
            .await;
        assert!(!changed);
        assert_eq!(seen.lock().unwrap().as_deref(), Some("a".repeat(64).as_str()));
    }

    #[tokio::test]
    async fn missing_skin_is_removed_and_remembered() {
        let (_tmp, engine, id) = fixture();
        enable(&engine).await;
        engine.run_skin_lookups(vec![XUID.into()], |_, _| async { Ok(found('a')) }).await;
        assert!(engine.run_skin_lookups(vec![XUID.into()], |_, _| async { Ok(Lookup::Missing) }).await);
        assert!(engine.player_skins(&id).is_empty());
        let index = read_index(&engine.data_root.skins_cache_dir());
        assert!(index.skins[XUID].retry_at > unix_now());
        assert!(due_lookups(&[XUID.to_owned()], &SkinIndex::default(), &index, unix_now()).is_empty());
    }

    #[tokio::test]
    async fn network_failure_stops_the_run_and_keeps_old_skin() {
        let (_tmp, engine, id) = fixture();
        enable(&engine).await;
        engine.run_skin_lookups(vec![XUID.into()], |_, _| async { Ok(found('a')) }).await;
        let calls = Mutex::new(0);
        engine
            .run_skin_lookups(vec![XUID.into(), OTHER.into()], |_, _| {
                *calls.lock().unwrap() += 1;
                async { Err(CoreError::Network("down".into())) }
            })
            .await;
        assert_eq!(*calls.lock().unwrap(), 1);
        assert!(engine.player_skins(&id).contains_key(XUID));
    }

    #[tokio::test]
    async fn turning_off_deletes_cache_and_discards_pending_result() {
        let (_tmp, engine, id) = fixture();
        enable(&engine).await;
        engine.run_skin_lookups(vec![XUID.into()], |_, _| async { Ok(found('a')) }).await;
        let cache = engine.data_root.skins_cache_dir();
        assert!(cache.join(format!("{XUID}.png")).is_file());

        let during = Arc::clone(&engine);
        engine
            .run_skin_lookups(vec![OTHER.into()], move |_, _| {
                let engine = Arc::clone(&during);
                async move {
                    engine
                        .update_skin_settings(&Principal::LocalUi, SkinSettings { provider: SkinProvider::None })
                        .await
                        .unwrap();
                    Ok(found('b'))
                }
            })
            .await;
        assert!(!cache.exists());
        assert!(engine.player_skins(&id).is_empty());
        assert!(!engine.sync_player_skins(&Principal::LocalUi, &id).unwrap());
    }

    #[tokio::test]
    async fn switching_service_clears_old_results() {
        let (_tmp, engine, id) = fixture();
        enable(&engine).await;
        engine.run_skin_lookups(vec![XUID.into()], |_, _| async { Ok(found('a')) }).await;
        assert_eq!(engine.player_skins(&id)[XUID].source, SkinSource::Geyser);

        engine
            .update_skin_settings(&Principal::LocalUi, SkinSettings { provider: SkinProvider::McApi })
            .await
            .unwrap();
        assert!(engine.player_skins(&id).is_empty());
        assert!(!engine.data_root.skins_cache_dir().exists());

        engine.run_skin_lookups(vec![XUID.into()], |_, _| async { Ok(found('b')) }).await;
        assert_eq!(engine.player_skins(&id)[XUID].source, SkinSource::McApi);
        assert!(engine.player_skin_image(&Principal::LocalUi, &id, XUID).unwrap().is_some());
    }

    #[test]
    fn only_due_players_without_uploads_are_asked() {
        let now = 1_000;
        let mut uploaded = SkinIndex::default();
        uploaded.skins.insert("1".into(), SkinRecord { version: Some("v".into()), ..SkinRecord::default() });
        let mut cached = SkinIndex::default();
        cached.skins.insert("2".into(), SkinRecord { retry_at: now + 1, ..SkinRecord::default() });
        cached.skins.insert("3".into(), SkinRecord { retry_at: now, ..SkinRecord::default() });
        let xuids: Vec<String> = ["1", "2", "3", "4"].map(str::to_owned).to_vec();
        assert_eq!(due_lookups(&xuids, &uploaded, &cached, now), ["3", "4"]);

        let many: Vec<String> = (0..MAX_LOOKUPS_PER_RUN + 5).map(|i| i.to_string()).collect();
        assert_eq!(due_lookups(&many, &SkinIndex::default(), &SkinIndex::default(), now).len(), MAX_LOOKUPS_PER_RUN);
    }

    /// 공개 스킨 하나로 실제 이미지 경로를 확인한다. 파일로 저장하지 않고 플레이어 XUID를 보내지 않는다.
    #[tokio::test]
    #[ignore = "needs internet"]
    async fn live_public_texture_passes_validation() {
        let body = get_limited("https://api.geysermc.org/v2/skin/bedrock/recent", MAX_LOOKUP_BYTES).await.unwrap();
        let list: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let texture = list["data"][0]["texture_id"].as_str().unwrap();
        let png = fetch_texture(texture).await.unwrap();
        assert!(png.len() <= MAX_SKIN_BYTES);
        assert_eq!(&png[16..24], &[0, 0, 0, 64, 0, 0, 0, 64]);
        let none = get_limited(&format!("{LOOKUP_URL}1000000000000001"), MAX_LOOKUP_BYTES).await.unwrap();
        assert_eq!(parse_converted_skin(&none).unwrap(), None);
    }

    /// mc-api.io 공식 문서에 실린 예시 XUID와 없는 번호만 쓴다.
    #[tokio::test]
    #[ignore = "needs internet"]
    async fn live_mc_api_documented_example() {
        let found = lookup_remote(SkinProvider::McApi, "2535439361006376".into(), None).await.unwrap();
        let Lookup::Found { png, .. } = found else {
            panic!("documented example should have a skin");
        };
        assert_eq!(&png[16..20], &[0, 0, 0, 64]);
        let none = lookup_remote(SkinProvider::McApi, "1000000000000001".into(), None).await.unwrap();
        assert!(matches!(none, Lookup::Missing));
    }
}
