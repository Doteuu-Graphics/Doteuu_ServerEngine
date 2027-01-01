//! 배포 연결·확인·적용 (M7). 명세: docs/specs/M7_MANIFEST.md, 결정 D-063
//!
//! 사람이 연결한 `distribution.json`에서 이 서버의 서버 명세를 찾아, 정지 상태에서 플러그인·설정 파일을
//! 명세대로 맞춘다. Bedrock 서버는 팩 폴더를 풀고 지금 월드에서 팩을 켠다(M7-2, MANIFEST_V1 §5.2). 받는 파일은 공식 출처가 아니어도 되지만 https·크기·해시를 모두 확인하고, 처음 보는 호스트는
//! 사람이 허락해야 하며, 적용 전에 자동 백업하고, 치운 파일은 지우지 않고 보관 폴더로 옮긴다.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Engine, backup::CreateBackup, logs::actor, private_files::{self, PrivateRepo}};
use crate::{
    CoreError, CoreResult, InstanceId, Principal,
    authz::{Access, authorize},
    backup::BackupReason,
    instance::{AppliedManifest, INSTANCE_FILE, JavaSoftware, PublisherLink, SERVER_DIR, ServerKind},
    provision::{
        manifest::{self, BedrockPack, BedrockSettings, DistServer, FileEntry, PackKind, Plan, Reference, ServerManifest, SourceArchive, State, Target},
        properties, settings,
    },
    task::{Progress, TaskInfo, TaskKind, TaskStep},
    util::{BackgroundPriority, now_rfc3339, write_atomic},
};

const STATE_FILE: &str = "manifest-state.json";
const REMOVED_DIR: &str = "manifest-removed";
/// `manifest-removed` keeps the files of this many applies (the safety backup holds the rest)
pub const KEEP_APPLIES: usize = 5;
/// 이 배포가 쓰지 않는 받은 파일을 남겨 두는 기간
const KEEP_DOWNLOADS: std::time::Duration = std::time::Duration::from_secs(14 * 24 * 60 * 60);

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
    /// 퍼블리셔로 보낸 뒤 서버에서 바뀌었는데 이번 적용이 덮을 설정 파일 (H-008)
    pub changed_after_sending: Vec<String>,
    /// 읽기 전용 토큰을 넣어야 받을 수 있는 비공개 저장소
    pub private_repos: Vec<String>,
    /// Bedrock: 지금 월드에서 켤 팩 (§5.2)
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub packs: Vec<BedrockPack>,
    /// Bedrock: `texturepack-required`로 둘 값
    #[serde(skip_serializing_if = "Option::is_none")]
    pub require_client_packs: Option<bool>,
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
async fn fetch_limited(url: &str, limit: u64, auth: Option<&PrivateRepo>) -> CoreResult<Vec<u8>> {
    // GitHub가 넘겨준 서명된 임시 주소가 기록에 남지 않게 주소는 우리가 아는 것만 적는다
    let net = |e: reqwest::Error| CoreError::Network(format!("{url}: {}", e.without_url()));
    let mut resp = private_files::get(url, auth)?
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
async fn fetch_ref(r: &Reference, auth: Option<&PrivateRepo>) -> CoreResult<Vec<u8>> {
    let bytes = fetch_limited(&r.url, r.size, auth).await?;
    if !r.matches(&bytes) {
        return Err(CoreError::Network(format!(
            "{}: size or hash does not match",
            r.url
        )));
    }
    Ok(bytes)
}

/// 받은 파일의 캐시 자리에 크기·해시가 맞는 파일이 있게 한다 (받을 곳을 차례로)
async fn fetch_cached(cache: &Path, r: &Reference, sources: &[String], auth: Option<&PrivateRepo>) -> CoreResult<()> {
    let path = cache.join(manifest::cache_name(r));
    if tokio::fs::read(&path).await.is_ok_and(|b| r.matches(&b)) {
        return Ok(());
    }
    let mut last = None;
    for url in sources {
        match fetch_ref(&Reference { url: url.clone(), ..r.clone() }, auth).await {
            Ok(bytes) => return tokio::fs::write(&path, &bytes).await.map_err(|e| CoreError::io(&path, e)),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or_else(|| CoreError::Network("no source".into())))
}

/// 놓을 파일마다 캐시에 있는 확인된 파일. 원본 ZIP 안의 것은 여기서 꺼내 확인한다 (§2.9)
fn collect_fetched(cache: &Path, archives: &[SourceArchive], fetch: Vec<FileEntry>) -> CoreResult<Vec<(FileEntry, PathBuf)>> {
    let mut open = std::collections::HashMap::new();
    let mut out = Vec::new();
    for f in fetch {
        let path = cache.join(manifest::cache_name(&f.reference));
        if !std::fs::read(&path).is_ok_and(|b| f.reference.matches(&b)) {
            let (id, _) = f.inside.as_ref().ok_or_else(|| CoreError::Network(format!("{}: not downloaded", f.path)))?;
            if !open.contains_key(id) {
                let a = archives.iter().find(|a| &a.id == id).ok_or_else(|| CoreError::InvalidInput(format!("unknown archive {id}")))?;
                let zip_path = cache.join(manifest::cache_name(&a.reference));
                // 수백 MB일 수 있어 통째로 메모리에 올리지 않는다
                let file = std::fs::File::open(&zip_path).map_err(|e| CoreError::io(&zip_path, e))?;
                let zip = zip::ZipArchive::new(std::io::BufReader::new(file)).map_err(|e| CoreError::InvalidInput(format!("{id}: not a ZIP ({e})")))?;
                open.insert(id.clone(), zip);
            }
            let bytes = manifest::take_from_archive(open.get_mut(id).expect("opened above"), &f)?;
            std::fs::write(&path, &bytes).map_err(|e| CoreError::io(&path, e))?;
        }
        out.push((f, path));
    }
    Ok(out)
}

/// 무엇을 바꿀지 정한다. 모드 jar를 모두 읽어 해시를 내므로 낮은 우선순위의 따로 도는 스레드에서 한다
async fn plan_low(server_dir: &Path, state: &State, m: &ServerManifest) -> CoreResult<Plan> {
    let (dir, state, m) = (server_dir.to_owned(), state.clone(), m.clone());
    tokio::task::spawn_blocking(move || {
        let _low = BackgroundPriority::enter();
        manifest::plan(&dir, &state, &m)
    })
    .await
    .map_err(|e| CoreError::Internal(e.to_string()))
}

/// 이 배포가 쓰지 않고 오래된 받은 파일을 지운다 (다른 서버가 쓰면 다시 받는다)
fn prune_downloads(cache: &Path, m: &ServerManifest, older_than: std::time::Duration) {
    let used: std::collections::HashSet<String> =
        m.files.iter().map(|f| &f.reference).chain(m.archives.iter().map(|a| &a.reference)).map(manifest::cache_name).collect();
    for e in std::fs::read_dir(cache).into_iter().flatten().flatten() {
        let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|age| age >= older_than));
        if old && e.file_type().is_ok_and(|t| t.is_file()) && !e.file_name().to_str().is_some_and(|n| used.contains(n)) {
            let _ = std::fs::remove_file(e.path());
        }
    }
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
    /// (명세를 적용할 서버, 게임 버전, 빌드 — 모드 서버는 로더 판)
    fn manifest_software(&self, id: &InstanceId) -> CoreResult<(Target, Option<String>, Option<String>)> {
        let instances = self.instances.read().expect("instances lock");
        let m = &instances
            .get(id)
            .ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?
            .manifest;
        let source = m.source.clone();
        let target = match m.kind {
            ServerKind::Java => Target::Java(source.software.unwrap_or(JavaSoftware::Vanilla)),
            _ => Target::Bedrock,
        };
        Ok((target, source.version, source.build))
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
        let bytes = fetch_limited(url, manifest::MAX_DISTRIBUTION, None).await?;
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
        let dist = fetch_limited(&link.distribution, manifest::MAX_DISTRIBUTION, None).await?;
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
        let bytes = fetch_ref(&r, None).await?;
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
        let p = plan_low(&server_dir, &state, &m).await?;
        let key = r.key();
        let auth = self.private_repo();
        Ok(ManifestCheck {
            up_to_date: link.applied.as_ref().is_some_and(|a| a.key == key)
                && p.fetch.is_empty()
                && p.remove.is_empty(),
            unknown_hosts: manifest::unknown_hosts(&p.fetch, &private_files::trusted(&link.trusted_hosts, auth.as_ref())),
            private_repos: private_files::missing(&p.fetch, auth.as_ref()),
            warnings: manifest::warnings(&m, version.as_deref(), build.as_deref(), software),
            changed_after_sending: self.changed_after_sending(id, &server_dir, &state, &p.fetch),
            packs: m.bedrock.as_ref().map(|b| b.packs.clone()).unwrap_or_default(),
            require_client_packs: m.bedrock.as_ref().and_then(|b| b.require_client_packs),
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
        let p = plan_low(&server_dir, &state, &m).await?;
        let auth = self.private_repo();
        let private = private_files::missing(&p.fetch, auth.as_ref());
        if !private.is_empty() {
            return Err(CoreError::Conflict(format!(
                "files from the private repository {} need its read-only token",
                private.join(", ")
            )));
        }
        let unknown = manifest::unknown_hosts(&p.fetch, &private_files::trusted(&link.trusted_hosts, auth.as_ref()));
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
        // 원본 ZIP(§2.9)은 거기서 꺼낼 파일이 있을 때만 받는다
        let archives: Vec<&SourceArchive> = m
            .archives
            .iter()
            .filter(|a| p.fetch.iter().any(|f| f.inside.as_ref().is_some_and(|(id, _)| *id == a.id)))
            .collect();
        let total: u64 = p.fetch.iter().filter(|f| f.direct).map(|f| f.reference.size).sum::<u64>()
            + archives.iter().map(|a| a.reference.size).sum::<u64>();
        let mut done = 0u64;
        let mut step = |size: u64| {
            done += size;
            self.tasks.update(task_id, |t| t.progress = Some(Progress { done, total: Some(total) }));
        };
        for a in archives {
            fetch_cached(&cache, &a.reference, &a.sources, auth.as_ref()).await?;
            step(a.reference.size);
        }
        for f in p.fetch.iter().filter(|f| f.direct) {
            match fetch_cached(&cache, &f.reference, &f.sources, auth.as_ref()).await {
                Err(e) if f.inside.is_none() => return Err(e),
                _ => step(f.reference.size),
            }
        }
        // ZIP에서 꺼낸 것도 받은 파일처럼 해시 이름으로 캐시에 둔다 (모두 확인한 뒤에 바꾸기 시작)
        let (fetch, sources, dir) = (p.fetch.clone(), m.archives.clone(), cache.clone());
        let fetched = tokio::task::spawn_blocking(move || {
            let _low = BackgroundPriority::enter();
            collect_fetched(&dir, &sources, fetch)
        })
            .await
            .map_err(|e| CoreError::Internal(e.to_string()))??;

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
        prune_downloads(&cache, &m, KEEP_DOWNLOADS);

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
    for (f, path) in fetched {
        if f.archive {
            let bytes = std::fs::read(path).map_err(io(path))?;
            let limit = f
                .unpacked_size
                .unwrap_or(manifest::MAX_UNPACKED)
                .min(manifest::MAX_UNPACKED);
            manifest::check_zip(&bytes, limit)
                .map_err(|msg| CoreError::InvalidInput(format!("{}: {msg}", f.path)))?;
        }
    }
    // Bedrock 팩: 풀어낸(또는 이미 놓인) 팩이 명세의 UUID·판과 같아야 한다 (§5.2). 아직 아무것도 바꾸지 않았다.
    let mut pack_versions = Vec::new();
    if let Some(b) = &m.bedrock {
        for pack in &b.packs {
            let fresh = fetched.iter().find(|(f, _)| f.archive && f.path.eq_ignore_ascii_case(&pack.path));
            let json = match fresh {
                Some((_, path)) => zip_entry(&std::fs::read(path).map_err(io(path))?, "manifest.json"),
                None => std::fs::read(server_dir.join(&pack.path).join("manifest.json")).ok(),
            };
            pack_versions.push(manifest::check_pack(pack, json.as_deref())?);
        }
        // 팩을 켤 때 고칠 파일을 읽을 수 있는지도 미리 본다
        let (_, world) = pack_world(server_dir)?;
        if !b.packs.is_empty() || !state.packs.is_empty() {
            for kind in [PackKind::Behavior, PackKind::Resource] {
                super::collector::read_world_packs(&world.join(kind.world_file()))?;
            }
        }
    }
    for rel in &p.remove {
        move_aside(server_dir, removed_dir, rel)?;
        state.files.remove(rel);
    }
    let mut placed = 0;
    for (f, path) in fetched {
        // 하나씩 읽는다: 모드팩은 수백 MB라 한꺼번에 메모리에 올리지 않는다
        let bytes = std::fs::read(path).map_err(io(path))?;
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
    if let Some(b) = &m.bedrock {
        enable_packs(server_dir, &mut state, b, &pack_versions)?;
    }
    // 상태: enforce·update만 기록 (initial은 그 뒤로 사람이 관리)
    let wanted: std::collections::HashSet<&str> = m.files.iter().map(|f| f.path.as_str()).collect();
    state
        .files
        .retain(|k, _| wanted.contains(k.as_str()) || p.left_changed.contains(k));
    let files = state.files.clone();
    state.meta.retain(|k, _| files.contains_key(k));
    for f in &m.files {
        if f.sync != manifest::SyncPolicy::Initial {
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

/// ZIP 안 파일 하나 (팩의 `manifest.json`)
fn zip_entry(bytes: &[u8], name: &str) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).ok()?;
    let entry = zip.by_name(name).ok()?;
    let mut out = Vec::new();
    entry.take(1024 * 1024).read_to_end(&mut out).ok()?;
    Some(out)
}

/// `server.properties` 내용과 지금 월드 폴더. 파일이 없으면 기본 월드이고, 있는데 읽지 못하면 오류다
/// (빈 내용으로 보면 다른 설정을 모두 지우고 엉뚱한 월드에 팩을 켠다).
fn pack_world(server_dir: &Path) -> CoreResult<(String, PathBuf)> {
    let props_path = server_dir.join("server.properties");
    let text = match std::fs::read_to_string(&props_path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(CoreError::io(&props_path, e)),
    };
    let level = settings::validate_level_name(properties::get(&text, "level-name").unwrap_or("Bedrock level"))?;
    Ok((text, server_dir.join("worlds").join(level)))
}

/// 지금 월드(`level-name`)에서 명세의 팩을 켜고, 예전에 엔진이 켰는데 빠진 팩은 끈다. 다른 팩은 건드리지 않는다.
/// `requireClientPacks`가 있으면 `texturepack-required`를 맞춘다 (§5.2).
fn enable_packs(server_dir: &Path, state: &mut State, b: &BedrockSettings, versions: &[[u64; 3]]) -> CoreResult<()> {
    let props_path = server_dir.join("server.properties");
    let (text, world) = pack_world(server_dir)?;
    for kind in [PackKind::Behavior, PackKind::Resource] {
        let wanted: Vec<(&BedrockPack, &[u64; 3])> =
            b.packs.iter().zip(versions).filter(|(p, _)| p.kind == kind).collect();
        let before: Vec<&String> = state.packs.iter().filter(|(_, k)| **k == kind).map(|(u, _)| u).collect();
        let list = world.join(kind.world_file());
        if wanted.is_empty() && (before.is_empty() || !list.is_file()) {
            continue;
        }
        let mut items = super::collector::read_world_packs(&list)?;
        let original = items.clone();
        items.retain(|i| {
            let id = i["pack_id"].as_str().unwrap_or("").to_ascii_lowercase();
            !before.contains(&&id) && !wanted.iter().any(|(p, _)| p.uuid == id)
        });
        for (p, v) in &wanted {
            items.push(json!({ "pack_id": p.uuid, "version": v }));
        }
        if items == original {
            continue;
        }
        std::fs::create_dir_all(&world).map_err(io(&world))?;
        let out = serde_json::to_string_pretty(&Value::Array(items)).expect("pack list serializes");
        write_atomic(&list, out.as_bytes()).map_err(io(&list))?;
    }
    if let Some(required) = b.require_client_packs {
        let value = if required { "true" } else { "false" };
        if properties::get(&text, "texturepack-required") != Some(value) {
            let next = properties::apply(&text, &[("texturepack-required", value.to_owned())]);
            write_atomic(&props_path, next.as_bytes()).map_err(io(&props_path))?;
        }
    }
    state.packs = b.packs.iter().map(|p| (p.uuid.clone(), p.kind)).collect();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha(b: &[u8]) -> String {
        manifest::hex(ring::digest::digest(&ring::digest::SHA256, b).as_ref())
    }

    #[test]
    fn old_downloads_of_other_versions_are_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let (used, unused) = (b"used".as_slice(), b"old version".as_slice());
        let text = json!({
            "format": "dot.server-manifest", "schemaVersion": 1, "id": "s", "version": "1",
            "minecraft": { "edition": "java", "version": "1.21.1" },
            "files": [{ "path": "config/a.txt", "size": used.len(), "hashes": { "sha256": sha(used) }, "sources": [{ "url": "https://example.com/a" }] }],
        });
        let base = Url::parse("https://example.com/m.json").unwrap();
        let m = manifest::parse_server_manifest(text.to_string().as_bytes(), &base, JavaSoftware::Vanilla).unwrap();
        for b in [used, unused] {
            std::fs::write(tmp.path().join(format!("sha256-{}", sha(b))), b).unwrap();
        }
        let left = || std::fs::read_dir(tmp.path()).unwrap().count();
        prune_downloads(tmp.path(), &m, KEEP_DOWNLOADS);
        assert_eq!(left(), 2, "still new");
        prune_downloads(tmp.path(), &m, std::time::Duration::ZERO);
        assert_eq!(left(), 1);
        assert!(tmp.path().join(manifest::cache_name(&m.files[0].reference)).is_file());
    }

    /// Applies a real server manifest to an empty folder, downloads included:
    /// `DOT_MANIFEST=<server-….json> DOT_OUT=<empty folder> cargo test -p dse-core --lib real_manifest -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn applies_a_real_manifest() {
        let bytes = std::fs::read(std::env::var("DOT_MANIFEST").expect("DOT_MANIFEST")).unwrap();
        let out = PathBuf::from(std::env::var("DOT_OUT").expect("DOT_OUT"));
        let base = Url::parse("https://example.com/d/distribution.json").unwrap();
        let m = manifest::parse_server_manifest(&bytes, &base, JavaSoftware::Fabric).unwrap();
        let (server, cache) = (out.join("server"), out.join("cache"));
        std::fs::create_dir_all(&server).unwrap();
        std::fs::create_dir_all(&cache).unwrap();
        let start = std::time::Instant::now();
        let p = manifest::plan(&server, &State::default(), &m);
        assert_eq!(p.fetch.len(), m.files.len());
        println!("hosts to allow: {:?}", manifest::unknown_hosts(&p.fetch, &[]));
        for a in &m.archives {
            fetch_cached(&cache, &a.reference, &a.sources, None).await.unwrap();
        }
        for f in p.fetch.iter().filter(|f| f.direct) {
            fetch_cached(&cache, &f.reference, &f.sources, None).await.unwrap();
        }
        let fetched = collect_fetched(&cache, &m.archives, p.fetch.clone()).unwrap();
        let state_path = out.join("state.json");
        let n = place(&server, &out.join("removed"), &state_path, State::default(), &m, &p, &fetched).unwrap();
        println!("placed {n} in {:?}", start.elapsed());
        let saved: State = serde_json::from_slice(&std::fs::read(&state_path).unwrap()).unwrap();
        let again = manifest::plan(&server, &saved, &m);
        assert!(again.fetch.is_empty() && again.remove.is_empty());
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

    fn pack_zip(uuid: &str, version: [u64; 3]) -> Vec<u8> {
        use std::io::Write;
        let mut out = std::io::Cursor::new(Vec::new());
        let mut zip = zip::ZipWriter::new(&mut out);
        let opts = zip::write::SimpleFileOptions::default();
        zip.start_file("manifest.json", opts).unwrap();
        let header = json!({"format_version": 2, "header": {"uuid": uuid, "version": version}, "modules": []});
        zip.write_all(header.to_string().as_bytes()).unwrap();
        zip.start_file("scripts/main.js", opts).unwrap();
        zip.write_all(b"// pack").unwrap();
        zip.finish().unwrap();
        out.into_inner()
    }

    #[test]
    fn bedrock_packs_are_unpacked_and_turned_on_in_the_world() {
        const BP: &str = "1f6a9c2e-1111-2222-3333-444455556666";
        const RP: &str = "8b3d0e47-1111-2222-3333-444455556666";
        const OTHER: &str = "11111111-2222-3333-4444-555555555555";
        let tmp = std::env::temp_dir().join(format!("dse-m7-bedrock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let server = tmp.join("server");
        let world = server.join("worlds/My World");
        std::fs::create_dir_all(&world).unwrap();
        std::fs::write(server.join("server.properties"), "level-name=My World\ntexturepack-required=false\n").unwrap();
        // 사람이 켠 팩은 그대로 남는다
        std::fs::write(world.join("world_behavior_packs.json"), json!([{"pack_id": OTHER, "version": [2, 0, 0]}]).to_string()).unwrap();
        let (bp, rp) = (pack_zip(BP, [1, 0, 0]), pack_zip(RP, [1, 2, 0]));
        let base = Url::parse("https://example.com/d/distribution.json").unwrap();
        let entry = |path: &str, bytes: &[u8]| {
            format!(
                r#"{{"path":"{path}","type":"archive","size":{},"hashes":{{"sha256":"{}"}},"sources":[{{"url":"{}"}}]}}"#,
                bytes.len(),
                sha(bytes),
                sha(bytes)
            )
        };
        let manifest_of = |files: String, packs: &str| {
            let json = format!(
                r#"{{"format":"dot.server-manifest","schemaVersion":1,"id":"be","version":"1","minecraft":{{"edition":"bedrock","version":"1.26.66"}},"files":[{files}],"bedrock":{{"packs":[{packs}],"requireClientPacks":true}}}}"#
            );
            manifest::parse_server_manifest(json.as_bytes(), &base, Target::Bedrock).unwrap()
        };
        let both = format!(
            r#"{{"type":"behavior","uuid":"{BP}","version":"1.0.0","path":"behavior_packs/dot_bp"}},{{"type":"resource","uuid":"{RP}","path":"resource_packs/dot_rp"}}"#
        );
        let m = manifest_of(format!("{},{}", entry("behavior_packs/dot_bp", &bp), entry("resource_packs/dot_rp", &rp)), &both);
        let cache = tmp.join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        let fetch = |m: &ServerManifest, state: &State| {
            let p = manifest::plan(&server, state, m);
            let mut fetched = Vec::new();
            for f in &p.fetch {
                let bytes = if f.path.starts_with("behavior") { &bp } else { &rp };
                let path = cache.join(manifest::cache_name(&f.reference));
                std::fs::write(&path, bytes).unwrap();
                fetched.push((f.clone(), path));
            }
            (p, fetched)
        };
        let state_path = tmp.join("state.json");
        let (p, fetched) = fetch(&m, &State::default());
        place(&server, &tmp.join("removed"), &state_path, State::default(), &m, &p, &fetched).unwrap();
        assert!(server.join("behavior_packs/dot_bp/scripts/main.js").is_file());
        let list = |name: &str| -> Vec<Value> {
            serde_json::from_slice(&std::fs::read(world.join(name)).unwrap()).unwrap()
        };
        let behavior = list("world_behavior_packs.json");
        assert_eq!(behavior, vec![json!({"pack_id": OTHER, "version": [2, 0, 0]}), json!({"pack_id": BP, "version": [1, 0, 0]})]);
        assert_eq!(list("world_resource_packs.json"), vec![json!({"pack_id": RP, "version": [1, 2, 0]})]);
        let props = std::fs::read_to_string(server.join("server.properties")).unwrap();
        assert!(props.contains("texturepack-required=true"));
        let saved: State = serde_json::from_slice(&std::fs::read(&state_path).unwrap()).unwrap();
        assert_eq!(saved.packs.len(), 2);

        // 명세에서 빠진 팩은 엔진이 켠 것만 끄고 폴더는 보관 폴더로 옮긴다
        let only_bp = format!(r#"{{"type":"behavior","uuid":"{BP}","path":"behavior_packs/dot_bp"}}"#);
        let m2 = manifest_of(entry("behavior_packs/dot_bp", &bp), &only_bp);
        let (p2, fetched2) = fetch(&m2, &saved);
        assert_eq!(p2.remove, vec!["resource_packs/dot_rp".to_string()]);
        place(&server, &tmp.join("removed2"), &state_path, saved, &m2, &p2, &fetched2).unwrap();
        assert!(!server.join("resource_packs/dot_rp").exists());
        assert!(list("world_resource_packs.json").is_empty());
        assert_eq!(list("world_behavior_packs.json").len(), 2);

        // 풀어낸 팩이 명세의 UUID와 다르면 아무것도 바꾸지 않는다
        let wrong = format!(r#"{{"type":"resource","uuid":"{OTHER}","path":"resource_packs/dot_rp"}}"#);
        let m3 = manifest_of(entry("resource_packs/dot_rp", &rp), &wrong);
        let saved: State = serde_json::from_slice(&std::fs::read(&state_path).unwrap()).unwrap();
        let (p3, fetched3) = fetch(&m3, &saved);
        assert!(place(&server, &tmp.join("removed3"), &state_path, saved, &m3, &p3, &fetched3).is_err());
        assert!(server.join("behavior_packs/dot_bp").is_dir(), "nothing moved");

        // server.properties나 월드 팩 목록을 읽을 수 없으면 덮어쓰지 않고, 아무것도 바꾸기 전에 멈춘다
        let props_path = server.join("server.properties");
        let good = std::fs::read(&props_path).unwrap();
        let bad: &[u8] = b"level-name=My World\nserver-name=\xb0\xa1\n";
        std::fs::write(&props_path, bad).unwrap();
        let saved = || serde_json::from_slice::<State>(&std::fs::read(&state_path).unwrap()).unwrap();
        let (p4, fetched4) = fetch(&m, &saved());
        assert!(!p4.fetch.is_empty());
        assert!(place(&server, &tmp.join("removed4"), &state_path, saved(), &m, &p4, &fetched4).is_err());
        assert_eq!(std::fs::read(&props_path).unwrap(), bad);
        assert!(!server.join("resource_packs/dot_rp").exists(), "nothing placed");
        std::fs::write(&props_path, good).unwrap();
        std::fs::write(world.join("world_resource_packs.json"), "{broken").unwrap();
        assert!(place(&server, &tmp.join("removed5"), &state_path, saved(), &m, &p4, &fetched4).is_err());
        assert!(!server.join("resource_packs/dot_rp").exists(), "nothing placed");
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
