//! 배포 연결·확인·적용 (M7). 명세: docs/specs/M7_MANIFEST.md, 결정 D-063
//!
//! 사람이 연결한 `distribution.json`에서 이 서버의 서버 명세를 찾아, 정지 상태에서 플러그인·설정 파일을
//! 명세대로 맞춘다. 받는 파일은 공식 출처가 아니어도 되지만 https·크기·해시를 모두 확인하고, 처음 보는 호스트는
//! 사람이 허락해야 하며, 적용 전에 자동 백업하고, 치운 파일은 지우지 않고 보관 폴더로 옮긴다.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Engine, backup::CreateBackup, logs::actor};
use crate::{
    CoreError, CoreResult, InstanceId, Principal,
    authz::{Access, authorize},
    backup::BackupReason,
    instance::{AppliedManifest, INSTANCE_FILE, JavaSoftware, PublisherLink, SERVER_DIR},
    provision::{
        http_client,
        manifest::{self, DistServer, FileEntry, Plan, Reference, ServerManifest, State},
    },
    task::{Progress, TaskInfo, TaskKind, TaskStep},
    util::now_rfc3339,
};

const STATE_FILE: &str = "manifest-state.json";
const REMOVED_DIR: &str = "manifest-removed";
/// `manifest-removed` keeps the files of this many applies (the safety backup holds the rest)
pub const KEEP_APPLIES: usize = 5;

/// 연결 요청 (화면에서 고른 서버·대상·채널)
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkRequest {
    pub distribution: String,
    pub server: String,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub channel: Option<String>,
}

/// 확인 결과 (미리 보기)
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestCheck {
    pub link: PublisherLink,
    pub manifest_id: String,
    pub manifest_version: String,
    pub manifest_key: String,
    /// 이미 이 명세를 적용했고 파일도 그대로
    pub up_to_date: bool,
    pub fetch: Vec<PlannedFile>,
    pub keep: usize,
    pub remove: Vec<String>,
    pub left_changed: Vec<String>,
    /// 이름·판으로 본 바뀜 (추가, 업데이트 v1 → v2, 다시 맞춤, 치움)
    pub changes: Vec<manifest::Change>,
    /// 치운 파일을 몇 번의 적용분까지 보관하는지
    pub kept_applies: usize,
    pub unknown_hosts: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedFile {
    pub path: String,
    pub name: Option<String>,
    pub size: u64,
    pub archive: bool,
    pub source: String,
}

fn planned(f: &FileEntry) -> PlannedFile {
    PlannedFile {
        path: f.path.clone(),
        name: f.name.clone(),
        size: f.reference.size,
        archive: f.archive,
        source: f.sources.first().cloned().unwrap_or_default(),
    }
}

/// 크기 한도 안에서 받는다 (넘으면 끊는다)
async fn fetch_limited(url: &str, limit: u64) -> CoreResult<Vec<u8>> {
    let net = |e: reqwest::Error| CoreError::Network(format!("{url}: {e}"));
    let mut resp = http_client()?
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(net)?;
    if resp.content_length().is_some_and(|n| n > limit) {
        return Err(CoreError::Network(format!("{url}: larger than expected")));
    }
    let mut out = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(net)? {
        out.extend_from_slice(&chunk);
        if out.len() as u64 > limit {
            return Err(CoreError::Network(format!("{url}: larger than expected")));
        }
    }
    Ok(out)
}

/// 참조를 받아 크기·해시를 확인한다
async fn fetch_ref(r: &Reference) -> CoreResult<Vec<u8>> {
    let bytes = fetch_limited(&r.url, r.size).await?;
    if !r.matches(&bytes) {
        return Err(CoreError::Network(format!(
            "{}: size or hash does not match",
            r.url
        )));
    }
    Ok(bytes)
}

fn check_https(url: &str) -> CoreResult<Url> {
    let u = Url::parse(url).map_err(|e| CoreError::InvalidInput(format!("bad address: {e}")))?;
    if u.scheme() != "https" {
        return Err(CoreError::InvalidInput(
            "the distribution address must start with https://".into(),
        ));
    }
    Ok(u)
}

impl Engine {
    /// (서버 종류, 게임 버전, 빌드 — 모드 서버는 로더 판)
    fn manifest_software(&self, id: &InstanceId) -> CoreResult<(JavaSoftware, Option<String>, Option<String>)> {
        let source = self.java_source(id).ok_or_else(|| {
            CoreError::Unsupported("Bedrock servers cannot apply manifests yet".into())
        })?;
        Ok((
            source.software.unwrap_or(JavaSoftware::Vanilla),
            source.version,
            source.build,
        ))
    }

    fn publisher_link(&self, id: &InstanceId) -> CoreResult<PublisherLink> {
        let instances = self.instances.read().expect("instances lock");
        let record = instances
            .get(id)
            .ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?;
        record.manifest.publisher.clone().ok_or_else(|| {
            CoreError::Conflict("connect this server to a distribution first".into())
        })
    }

    fn save_publisher(
        &self,
        id: &InstanceId,
        f: impl FnOnce(&mut Option<PublisherLink>),
    ) -> CoreResult<()> {
        let mut instances = self.instances.write().expect("instances lock");
        let record = instances
            .get_mut(id)
            .ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?;
        let mut m = record.manifest.clone();
        f(&mut m.publisher);
        m.save(&self.instance_dir(id).join(INSTANCE_FILE))?;
        record.manifest = m;
        Ok(())
    }

    /// 배포 파일을 읽어 서버·채널·대상 목록을 보여 준다 (연결 화면)
    pub async fn inspect_distribution(
        &self,
        who: &Principal,
        url: &str,
    ) -> CoreResult<Vec<DistServer>> {
        authorize(who, Access::Admin)?;
        let base = check_https(url)?;
        let bytes = fetch_limited(url, manifest::MAX_DISTRIBUTION).await?;
        manifest::parse_distribution(&bytes, &base)
    }

    /// 배포에 연결하거나(`Some`) 연결을 끊는다(`None`)
    pub async fn set_publisher_link(
        &self,
        who: &Principal,
        id: &InstanceId,
        req: Option<LinkRequest>,
    ) -> CoreResult<()> {
        authorize(who, Access::Admin)?;
        self.manifest_software(id)?;
        let Some(req) = req else {
            self.save_publisher(id, |p| *p = None)?;
            self.admin_log_by(&actor(who), id, "publisher.unlink", json!({}));
            return Ok(());
        };
        // 고른 자리에 서버 명세가 실제로 있는지 확인하고 저장한다
        let servers = self.inspect_distribution(who, &req.distribution).await?;
        manifest::find_server_manifest(
            &servers,
            &req.server,
            req.target.as_deref(),
            req.channel.as_deref(),
        )?;
        let keep = self.publisher_link(id).ok();
        let same = keep
            .as_ref()
            .is_some_and(|k| k.distribution == req.distribution);
        self.save_publisher(id, |p| {
            *p = Some(PublisherLink {
                distribution: req.distribution.clone(),
                server: req.server.clone(),
                target: req.target.clone(),
                channel: req.channel.clone(),
                // 같은 배포면 허락한 호스트와 적용 기록을 이어 간다
                trusted_hosts: if same {
                    keep.as_ref()
                        .map(|k| k.trusted_hosts.clone())
                        .unwrap_or_default()
                } else {
                    Vec::new()
                },
                applied: if same {
                    keep.and_then(|k| k.applied)
                } else {
                    None
                },
            })
        })?;
        self.admin_log_by(
            &actor(who),
            id,
            "publisher.link",
            json!({ "distribution": req.distribution, "server": req.server, "target": req.target }),
        );
        Ok(())
    }

    /// 지금 명세를 받아 검사하고, 적용하면 무엇이 바뀌는지 계산한다
    async fn load_manifest(
        &self,
        id: &InstanceId,
    ) -> CoreResult<(PublisherLink, ServerManifest, Reference)> {
        let link = self.publisher_link(id)?;
        let (software, _, _) = self.manifest_software(id)?;
        let base = check_https(&link.distribution)?;
        let dist = fetch_limited(&link.distribution, manifest::MAX_DISTRIBUTION).await?;
        let servers = manifest::parse_distribution(&dist, &base)?;
        let r = manifest::find_server_manifest(
            &servers,
            &link.server,
            link.target.as_deref(),
            link.channel.as_deref(),
        )?;
        if r.size > manifest::MAX_MANIFEST {
            return Err(CoreError::InvalidInput(
                "server manifest is too large".into(),
            ));
        }
        let bytes = fetch_ref(&r).await?;
        let m = manifest::parse_server_manifest(&bytes, &check_https(&r.url)?, software)?;
        Ok((link, m, r))
    }

    fn state_path(&self, id: &InstanceId) -> PathBuf {
        self.instance_dir(id).join(STATE_FILE)
    }

    /// 연결한 배포가 놓은 파일 경로 (설정 파일 편집기 표시용)
    pub(super) fn manifest_state_paths(&self, id: &InstanceId) -> Vec<String> {
        self.read_state(id).files.into_keys().collect()
    }

    fn read_state(&self, id: &InstanceId) -> State {
        std::fs::read(self.state_path(id))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub async fn check_publisher(
        &self,
        who: &Principal,
        id: &InstanceId,
    ) -> CoreResult<ManifestCheck> {
        authorize(who, Access::Admin)?;
        let (link, m, r) = self.load_manifest(id).await?;
        let (software, version, build) = self.manifest_software(id)?;
        let server_dir = self.instance_dir(id).join(SERVER_DIR);
        let state = self.read_state(id);
        let p: Plan = manifest::plan(&server_dir, &state, &m);
        let key = r.key();
        Ok(ManifestCheck {
            up_to_date: link.applied.as_ref().is_some_and(|a| a.key == key)
                && p.fetch.is_empty()
                && p.remove.is_empty(),
            unknown_hosts: manifest::unknown_hosts(&p.fetch, &link.trusted_hosts),
            warnings: manifest::warnings(&m, version.as_deref(), build.as_deref(), software),
            fetch: p.fetch.iter().map(planned).collect(),
            keep: p.keep,
            remove: p.remove,
            left_changed: p.left_changed,
            changes: p.changes,
            kept_applies: KEEP_APPLIES,
            manifest_id: m.id,
            manifest_version: m.version,
            manifest_key: key,
            link,
        })
    }

    /// 적용 작업을 시작한다. 정지 상태에서, 사람만.
    pub fn apply_publisher(
        self: &Arc<Self>,
        who: &Principal,
        id: &InstanceId,
        allow_hosts: Vec<String>,
    ) -> CoreResult<TaskInfo> {
        authorize(who, Access::Admin)?;
        // 서버 폴더의 플러그인을 바꾼다: 에이전트는 사람 승인(M5) 전까지 할 수 없다
        if !who.is_human() {
            return Err(CoreError::PermissionDenied);
        }
        self.manifest_software(id)?;
        self.publisher_link(id)?;
        let mut running = self.backups_running.lock().expect("backups lock");
        if running.contains_key(id) {
            return Err(CoreError::Conflict("wait until the backup finishes".into()));
        }
        let runtime = self.runtime(id);
        if runtime.lock_for_backup()? {
            return Err(CoreError::Conflict(
                "stop the server before applying the distribution".into(),
            ));
        }
        let task = self.tasks.start(TaskKind::ApplyManifest, Some(id.clone()));
        running.insert(id.clone(), task.id.clone());
        drop(running);

        let engine = Arc::clone(self);
        let (id, task_id, by) = (id.clone(), task.id.clone(), actor(who));
        tokio::spawn(async move {
            let result = engine.run_apply(&task_id, &id, &runtime, allow_hosts).await;
            runtime.unlock_after_backup();
            engine
                .backups_running
                .lock()
                .expect("backups lock")
                .remove(&id);
            match result {
                Ok(done) => {
                    engine
                        .tasks
                        .update(&task_id, |t| t.detail = Some(done.version.clone()));
                    engine.tasks.succeed(&task_id);
                    engine.admin_log_by(
                        &by,
                        &id,
                        "publisher.apply",
                        serde_json::to_value(&done).unwrap_or_default(),
                    );
                }
                Err(e) => {
                    tracing::warn!("applying the distribution to {id} failed: {e}");
                    engine.tasks.fail(&task_id, &e);
                    engine.admin_log_by(
                        &by,
                        &id,
                        "publisher.applyFail",
                        json!({ "error": e.to_string() }),
                    );
                }
            }
        });
        Ok(task)
    }

    async fn run_apply(
        &self,
        task_id: &str,
        id: &InstanceId,
        runtime: &Arc<crate::runtime::InstanceRuntime>,
        allow_hosts: Vec<String>,
    ) -> CoreResult<Applied> {
        // 1. 다시 받아 다시 검사 (확인과 적용 사이에 바뀌었을 수 있다)
        self.tasks.set_step(task_id, TaskStep::Resolve);
        let (link, m, r) = self.load_manifest(id).await?;
        let server_dir = self.instance_dir(id).join(SERVER_DIR);
        let state = self.read_state(id);
        let p = manifest::plan(&server_dir, &state, &m);
        let unknown = manifest::unknown_hosts(&p.fetch, &link.trusted_hosts);
        let refused: Vec<&String> = unknown
            .iter()
            .filter(|h| !allow_hosts.iter().any(|a| a.eq_ignore_ascii_case(h)))
            .collect();
        if !refused.is_empty() {
            return Err(CoreError::Conflict(format!(
                "allow these download hosts first: {}",
                refused
                    .iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }

        // 2. 지금 상태를 남긴다
        self.tasks.set_step(task_id, TaskStep::SafetyBackup);
        let (safety, _, _) = self
            .run_backup(
                "",
                id,
                runtime,
                false,
                &CreateBackup::default(),
                BackupReason::BeforeUpdate,
            )
            .await?;

        // 3. 받기 (캐시, 크기·해시 확인, 받을 곳을 차례로)
        self.tasks.set_step(task_id, TaskStep::Download);
        let cache = self.data_root.downloads_dir().join("manifest");
        tokio::fs::create_dir_all(&cache)
            .await
            .map_err(|e| CoreError::io(&cache, e))?;
        let total: u64 = p.fetch.iter().map(|f| f.reference.size).sum();
        let mut done = 0u64;
        let mut fetched: Vec<(FileEntry, PathBuf)> = Vec::new();
        for f in &p.fetch {
            let path = cache.join(manifest::cache_name(&f.reference));
            let cached = tokio::fs::read(&path)
                .await
                .ok()
                .filter(|b| f.reference.matches(b))
                .is_some();
            if !cached {
                let mut last = None;
                let mut ok = false;
                for url in &f.sources {
                    let r = Reference {
                        url: url.clone(),
                        ..f.reference.clone()
                    };
                    match fetch_ref(&r).await {
                        Ok(bytes) => {
                            tokio::fs::write(&path, &bytes)
                                .await
                                .map_err(|e| CoreError::io(&path, e))?;
                            ok = true;
                            break;
                        }
                        Err(e) => last = Some(e),
                    }
                }
                if !ok {
                    return Err(last
                        .unwrap_or_else(|| CoreError::Network(format!("{}: no source", f.path))));
                }
            }
            done += f.reference.size;
            self.tasks.update(task_id, |t| {
                t.progress = Some(Progress {
                    done,
                    total: Some(total),
                })
            });
            fetched.push((f.clone(), path));
        }

        // 4. 바꾸기 (옮겨 두고 놓기, 묶음은 폴더째)
        self.tasks.set_step(task_id, TaskStep::Install);
        let removed_root = self.instance_dir(id).join(REMOVED_DIR);
        let removed_dir = removed_root.join(now_rfc3339().replace(':', "-"));
        let state_path = self.state_path(id);
        let key = r.key();
        let (m2, p2) = (m.clone(), p.clone());
        let placed = tokio::task::spawn_blocking(move || {
            place(
                &server_dir,
                &removed_dir,
                &state_path,
                state,
                &m2,
                &p2,
                &fetched,
            )
        })
        .await
        .map_err(|e| CoreError::Internal(e.to_string()))??;
        prune_removed(&removed_root, KEEP_APPLIES);

        // 5. 기록 (허락한 호스트와 적용한 명세)
        self.tasks.set_step(task_id, TaskStep::Register);
        let applied = AppliedManifest {
            key,
            version: m.version.clone(),
            at: now_rfc3339(),
        };
        self.save_publisher(id, |link| {
            if let Some(l) = link {
                for h in unknown {
                    if !l.trusted_hosts.iter().any(|t| t.eq_ignore_ascii_case(&h)) {
                        l.trusted_hosts.push(h);
                    }
                }
                l.applied = Some(applied.clone());
            }
        })?;
        Ok(Applied {
            version: m.version,
            placed,
            removed: p.remove.len(),
            kept: p.keep,
            safety_backup: safety,
            changes: p.changes,
        })
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Applied {
    version: String,
    placed: usize,
    removed: usize,
    kept: usize,
    safety_backup: String,
    changes: Vec<manifest::Change>,
}

/// Keeps the newest `keep` folders of `manifest-removed` (names are times, so they sort)
fn prune_removed(root: &Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(root) else { return };
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    let extra = dirs.len().saturating_sub(keep);
    for old in dirs.into_iter().take(extra) {
        let _ = std::fs::remove_dir_all(old);
    }
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> CoreError + '_ {
    move |e| CoreError::io(path, e)
}

/// 옆으로 옮긴다 (같은 드라이브라 이름 바꾸기)
fn move_aside(server_dir: &Path, removed_dir: &Path, rel: &str) -> CoreResult<()> {
    let from = server_dir.join(rel);
    if !from.exists() {
        return Ok(());
    }
    let to = removed_dir.join(rel);
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(io(parent))?;
    }
    std::fs::rename(&from, &to).map_err(io(&from))
}

/// 받은 파일을 서버 폴더에 놓고 상태를 쓴다 (§4.1 4·5단계, §4.3)
fn place(
    server_dir: &Path,
    removed_dir: &Path,
    state_path: &Path,
    mut state: State,
    m: &ServerManifest,
    p: &Plan,
    fetched: &[(FileEntry, PathBuf)],
) -> CoreResult<usize> {
    // 먼저 모든 묶음을 검사한다 (하나라도 틀리면 아무것도 바꾸지 않는다)
    let mut loaded = Vec::new();
    for (f, path) in fetched {
        let bytes = std::fs::read(path).map_err(io(path))?;
        if f.archive {
            let limit = f
                .unpacked_size
                .unwrap_or(manifest::MAX_UNPACKED)
                .min(manifest::MAX_UNPACKED);
            manifest::check_zip(&bytes, limit)
                .map_err(|msg| CoreError::InvalidInput(format!("{}: {msg}", f.path)))?;
        }
        loaded.push((f, bytes));
    }
    for rel in &p.remove {
        move_aside(server_dir, removed_dir, rel)?;
        state.files.remove(rel);
    }
    let mut placed = 0;
    for (f, bytes) in loaded {
        let target = server_dir.join(&f.path);
        move_aside(server_dir, removed_dir, &f.path)?;
        if f.archive {
            manifest::extract_zip(&bytes, &target)?;
        } else {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(io(parent))?;
            }
            let tmp = target.with_extension("dse-part");
            std::fs::write(&tmp, &bytes).map_err(io(&tmp))?;
            std::fs::rename(&tmp, &target).map_err(io(&target))?;
        }
        placed += 1;
    }
    // 상태: enforce만 기록 (initial은 그 뒤로 사람이 관리)
    let wanted: std::collections::HashSet<&str> = m.files.iter().map(|f| f.path.as_str()).collect();
    state
        .files
        .retain(|k, _| wanted.contains(k.as_str()) || p.left_changed.contains(k));
    let files = state.files.clone();
    state.meta.retain(|k, _| files.contains_key(k));
    for f in &m.files {
        if f.sync == manifest::SyncPolicy::Enforce {
            state.meta.insert(f.path.clone(), manifest::FileMeta::of(f));
            let mark = if f.archive {
                manifest::ARCHIVE_MARK
            } else {
                ""
            };
            state
                .files
                .insert(f.path.clone(), format!("{mark}{}", f.reference.key()));
        }
    }
    let tmp = state_path.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&state).expect("state json"))
        .map_err(io(&tmp))?;
    std::fs::rename(&tmp, state_path).map_err(io(state_path))?;
    Ok(placed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha(b: &[u8]) -> String {
        manifest::hex(ring::digest::digest(&ring::digest::SHA256, b).as_ref())
    }

    #[test]
    fn places_files_and_moves_the_old_ones_aside() {
        let tmp = std::env::temp_dir().join(format!("dse-m7-place-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let server = tmp.join("server");
        std::fs::create_dir_all(server.join("plugins")).unwrap();
        std::fs::write(server.join("plugins/old.jar"), b"old").unwrap();
        std::fs::write(server.join("plugins/a.jar"), b"a-v1").unwrap();
        let mut state = State::default();
        state
            .files
            .insert("plugins/old.jar".into(), format!("sha256:{}", sha(b"old")));
        let json = format!(
            r#"{{"format":"dot.server-manifest","schemaVersion":1,"id":"x","version":"2","minecraft":{{"edition":"java","version":"26.3"}},"software":{{"name":"paper","version":"26.3"}},
            "files":[{{"path":"plugins/a.jar","size":4,"hashes":{{"sha256":"{}"}},"sources":[{{"url":"a.jar"}}]}},
                     {{"path":"plugins/A/config.yml","size":1,"sync":"initial","hashes":{{"sha256":"{}"}},"sources":[{{"url":"c.yml"}}]}}]}}"#,
            sha(b"a-v2"),
            sha(b"c")
        );
        let base = Url::parse("https://example.com/d/distribution.json").unwrap();
        let m =
            manifest::parse_server_manifest(json.as_bytes(), &base, JavaSoftware::Paper).unwrap();
        let p = manifest::plan(&server, &state, &m);
        assert_eq!(p.fetch.len(), 2);
        assert_eq!(p.remove, vec!["plugins/old.jar".to_string()]);
        let cache = tmp.join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        let mut fetched = Vec::new();
        for (f, bytes) in p.fetch.iter().zip([b"a-v2".as_slice(), b"c".as_slice()]) {
            let path = cache.join(manifest::cache_name(&f.reference));
            std::fs::write(&path, bytes).unwrap();
            fetched.push((f.clone(), path));
        }
        let removed = tmp.join("removed");
        let state_path = tmp.join("state.json");
        let n = place(&server, &removed, &state_path, state, &m, &p, &fetched).unwrap();
        assert_eq!(n, 2);
        assert_eq!(
            std::fs::read(server.join("plugins/a.jar")).unwrap(),
            b"a-v2"
        );
        assert_eq!(
            std::fs::read(removed.join("plugins/a.jar")).unwrap(),
            b"a-v1"
        );
        assert_eq!(
            std::fs::read(removed.join("plugins/old.jar")).unwrap(),
            b"old"
        );
        assert!(!server.join("plugins/old.jar").exists());
        let saved: State = serde_json::from_slice(&std::fs::read(&state_path).unwrap()).unwrap();
        assert_eq!(saved.files.len(), 1, "initial files are not recorded");
        // applying again changes nothing
        let p2 = manifest::plan(&server, &saved, &m);
        assert!(p2.fetch.is_empty() && p2.remove.is_empty() && p2.changes.is_empty());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn keeps_the_files_of_five_applies() {
        let tmp = std::env::temp_dir().join(format!("dse-m7-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        for i in 0..8 {
            let dir = tmp.join(format!("2026-11-30T10-0{i}-00Z"));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("old.jar"), b"x").unwrap();
        }
        prune_removed(&tmp, KEEP_APPLIES);
        let mut left: Vec<String> = std::fs::read_dir(&tmp)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left.len(), KEEP_APPLIES);
        assert_eq!(left[0], "2026-11-30T10-03-00Z", "the oldest go first");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
