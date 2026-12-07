//! 자바 서버 생성 (M6-a): 바닐라·Paper·Velocity. 명세: docs/specs/M6_JAVA.md §5
//!
//! 흐름은 베드락과 같다: resolve → download(서버 jar, JRE) → verify → install → configure → register.

use std::{path::Path, sync::Arc};

use serde::{Deserialize, Serialize};

use super::{
    Engine, InstanceRecord,
    create::{Difficulty, GameMode, STAGING_PREFIX, blocking},
};
use crate::{
    CoreError, CoreResult, Principal,
    authz::{Access, authorize},
    instance::{
        EulaConsent, INSTANCE_FILE, InstanceManifest, JavaConfig, JavaSoftware, SERVER_DIR,
        ServerKind, Source, SourceType, validate_name,
    },
    provision::{
        download_to, http_client,
        java::{self, JavaRelease, JrePackage},
        mod_loader::{self, LoaderVersion},
        ports::{LOCAL_ONLY_BLOCK, PortBlock, find_free_pair},
    },
    task::{Progress, TaskInfo, TaskKind, TaskStep},
    util::{now_rfc3339, write_atomic},
};

const DEFAULT_SERVER_NAME: &str = "내 자바 서버";
const DEFAULT_PROXY_NAME: &str = "내 프록시";
/// 서버 기본 메모리 (MiB)
pub const DEFAULT_SERVER_MEMORY_MB: u32 = 2048;
/// 프록시 기본 메모리 (MiB)
pub const DEFAULT_PROXY_MEMORY_MB: u32 = 512;
pub const MIN_MEMORY_MB: u32 = 512;
pub const MAX_MEMORY_MB: u32 = 65_536;
const DEFAULT_MAX_PLAYERS: u32 = 20;
const MAX_PLAYERS_LIMIT: u32 = 500;

/// 같은 자바 런타임을 두 생성 작업이 동시에 설치하지 않게 한다
static JRE_INSTALL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// 자바 서버 생성 요청
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateJavaRequest {
    pub name: String,
    pub software: JavaSoftware,
    /// 없으면 최신 정식 버전
    #[serde(default)]
    pub version: Option<String>,
    /// 모드 서버의 로더 판. 없으면 권하는 판.
    #[serde(default)]
    pub loader: Option<String>,
    /// Fabric 서버에 Fabric API를 함께 넣는다 (기본 켬, 다른 종류는 무시)
    #[serde(default = "default_true")]
    pub with_fabric_api: bool,
    /// 없으면 종류별 기본값
    #[serde(default)]
    pub memory_mb: Option<u32>,
    /// 없으면 빈 포트 자동 선택
    #[serde(default)]
    pub port: Option<u16>,
    /// 인터넷에 공개 (포트 묶음 안의 포트)
    #[serde(default)]
    pub external: bool,
    #[serde(default)]
    pub gamemode: GameMode,
    #[serde(default)]
    pub difficulty: Difficulty,
    #[serde(default = "default_max_players")]
    pub max_players: u32,
    /// 화이트리스트 사용
    #[serde(default)]
    pub white_list: bool,
    /// 사용자가 Minecraft EULA에 직접 동의했는지 (Velocity는 해당 없음)
    #[serde(default)]
    pub accept_eula: bool,
}

fn default_max_players() -> u32 {
    DEFAULT_MAX_PLAYERS
}

fn default_true() -> bool {
    true
}

/// 자바 생성 마법사 기본값
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JavaDefaults {
    /// 이 기기에 자바 런타임을 자동 설치할 수 있는지
    pub supported: bool,
    pub name: &'static str,
    pub proxy_name: &'static str,
    pub memory_mb: u32,
    pub proxy_memory_mb: u32,
    pub min_memory_mb: u32,
    /// 이 PC에서 고를 수 있는 최대 메모리
    pub max_memory_mb: u32,
    pub gamemode: GameMode,
    pub difficulty: Difficulty,
    pub max_players: u32,
    pub port: Option<u16>,
    pub external_port: Option<u16>,
    pub port_block: PortBlock,
    pub block_forwarded: bool,
    pub local_block: PortBlock,
    pub eula_url: &'static str,
}

/// 검증을 마친 생성 설정
#[derive(Debug, Clone)]
pub(super) struct JavaSettings {
    pub(super) software: JavaSoftware,
    pub(super) version: Option<String>,
    pub(super) loader: Option<String>,
    with_fabric_api: bool,
    server_name: String,
    memory_mb: u32,
    pub(super) ports: (u16, u16),
    gamemode: GameMode,
    difficulty: Difficulty,
    max_players: u32,
    white_list: bool,
}

/// 이 PC에서 허용하는 최대 힙 (전체 메모리의 75%, 범위 안)
fn memory_limit_mb() -> u32 {
    let Ok(mut sys) = sysinfo::System::new() else {
        return MAX_MEMORY_MB.min(8192);
    };
    sys.refresh_memory();
    let total_mb = sys.total_memory() / (1024 * 1024);
    ((total_mb * 3 / 4) as u32).clamp(MIN_MEMORY_MB, MAX_MEMORY_MB)
}

impl Engine {
    /// 자바 생성 마법사 기본값
    pub fn java_defaults(&self, who: &Principal) -> CoreResult<JavaDefaults> {
        authorize(who, Access::Read)?;
        let port_block = self.port_block();
        let taken = self.ports_in_use();
        let block_forwarded = self.config.read().expect("config lock").network.block_forwarded;
        Ok(JavaDefaults {
            supported: java::jre_platform().is_some(),
            name: DEFAULT_SERVER_NAME,
            proxy_name: DEFAULT_PROXY_NAME,
            memory_mb: DEFAULT_SERVER_MEMORY_MB,
            proxy_memory_mb: DEFAULT_PROXY_MEMORY_MB,
            min_memory_mb: MIN_MEMORY_MB,
            max_memory_mb: memory_limit_mb(),
            gamemode: GameMode::default(),
            difficulty: Difficulty::default(),
            max_players: DEFAULT_MAX_PLAYERS,
            port: find_free_pair(LOCAL_ONLY_BLOCK, &taken).map(|p| p.0),
            external_port: find_free_pair(port_block, &taken).map(|p| p.0),
            port_block,
            block_forwarded,
            local_block: LOCAL_ONLY_BLOCK,
            eula_url: "https://www.minecraft.net/eula",
        })
    }

    /// 공식 최신 정식 버전 조회 (네트워크)
    pub async fn java_latest(&self, who: &Principal, software: JavaSoftware) -> CoreResult<JavaRelease> {
        authorize(who, Access::Read)?;
        java::resolve(http_client()?, software, None).await
    }

    /// 새 서버에서 고를 수 있는 정식 버전 (최신부터 30개). 모드 서버는 그 로더가 지원하는 게임 버전.
    pub async fn java_versions(&self, who: &Principal, software: JavaSoftware) -> CoreResult<Vec<String>> {
        authorize(who, Access::Read)?;
        java::stable_versions(http_client()?, software, 30).await
    }

    /// 모드 서버에서 이 게임 버전에 고를 수 있는 로더 판 (최신부터, 하나는 권하는 판)
    pub async fn mod_loader_versions(&self, who: &Principal, software: JavaSoftware, game: &str) -> CoreResult<Vec<LoaderVersion>> {
        authorize(who, Access::Read)?;
        if !software.is_mod_server() {
            return Err(CoreError::InvalidInput(format!("{} is not a mod loader", software.as_str())));
        }
        mod_loader::loader_versions(http_client()?, software, game).await
    }

    /// 자바 인스턴스 생성을 시작한다. 입력 검증 후 즉시 작업 정보를 반환한다.
    pub fn create_java_instance(
        self: &Arc<Self>,
        who: &Principal,
        req: CreateJavaRequest,
    ) -> CoreResult<TaskInfo> {
        let (manifest, settings) = self.prepare_java(who, req)?;
        let task = self.tasks.start(TaskKind::CreateInstance, Some(manifest.id.clone()));
        let engine = Arc::clone(self);
        let task_id = task.id.clone();
        tokio::spawn(async move {
            match engine.build_java(&task_id, manifest, settings).await {
                Ok(_) => engine.tasks.succeed(&task_id),
                Err(e) => engine.tasks.fail(&task_id, &e),
            }
        });
        Ok(task)
    }

    /// 입력을 검사하고 포트를 예약한다 (생성 작업 전 단계, 네트워크 생성도 쓴다)
    pub(super) fn prepare_java(&self, who: &Principal, req: CreateJavaRequest) -> CoreResult<(InstanceManifest, JavaSettings)> {
        authorize(who, Access::Manage)?;
        let needs_eula = !req.software.is_proxy();
        if needs_eula {
            // EULA 동의는 사람만 할 수 있다 (에이전트 대리 동의 금지)
            if !who.is_human() {
                return Err(CoreError::PermissionDenied);
            }
            if !req.accept_eula {
                return Err(CoreError::InvalidInput(
                    "the Minecraft EULA must be accepted by the user".into(),
                ));
            }
        }
        if java::jre_platform().is_none() {
            return Err(CoreError::Unsupported(
                "Java runtime cannot be installed automatically on this device".into(),
            ));
        }
        let name = validate_name(&req.name)?;
        for v in [&req.version, &req.loader].into_iter().flatten() {
            if !java::is_valid_version(v) {
                return Err(CoreError::InvalidInput(format!("invalid version: {v}")));
            }
        }
        let memory_mb = req.memory_mb.unwrap_or(if req.software.is_proxy() {
            DEFAULT_PROXY_MEMORY_MB
        } else {
            DEFAULT_SERVER_MEMORY_MB
        });
        let limit = memory_limit_mb();
        if !(MIN_MEMORY_MB..=limit).contains(&memory_mb) {
            return Err(CoreError::InvalidInput(format!("memory must be {MIN_MEMORY_MB}-{limit} MiB")));
        }
        if !(1..=MAX_PLAYERS_LIMIT).contains(&req.max_players) {
            return Err(CoreError::InvalidInput(format!("max players must be 1-{MAX_PLAYERS_LIMIT}")));
        }
        let public_block = self.port_block();
        let block = if req.external { public_block } else { LOCAL_ONLY_BLOCK };
        if let Some(p) = req.port
            && req.external != public_block.contains(p)
        {
            return Err(CoreError::InvalidInput(format!(
                "port {p} must be {} the public port block {}-{}",
                if req.external { "inside" } else { "outside" },
                public_block.start,
                public_block.end
            )));
        }
        // 두 칸을 잡고 앞 번호를 쓴다 — 뒤 칸은 비워 두고, 같은 번호의 UDP는 Geyser용 (명세 §5.1)
        let ports = self.reserve_ports(req.port, None, block)?;
        let mut manifest = match InstanceManifest::new(
            &name,
            ServerKind::Java,
            Source {
                source_type: SourceType::Vanilla,
                channel: None,
                version: None,
                software: Some(req.software),
                build: None,
            },
        ) {
            Ok(m) => m,
            Err(e) => {
                self.release_ports(ports);
                return Err(e);
            }
        };
        if needs_eula {
            manifest.eula = Some(EulaConsent { accepted: true, accepted_at: now_rfc3339() });
        }
        self.engine_admin_log(
            who,
            "instance.create",
            serde_json::json!({
                "name": name, "kind": "java", "software": req.software.as_str(),
                "external": req.external, "eulaAccepted": needs_eula,
            }),
        );
        let settings = JavaSettings {
            software: req.software,
            version: req.version.clone(),
            loader: req.loader.clone().filter(|_| req.software.is_mod_server()),
            with_fabric_api: req.with_fabric_api && req.software == JavaSoftware::Fabric,
            server_name: name,
            memory_mb,
            ports,
            gamemode: req.gamemode,
            difficulty: req.difficulty,
            max_players: req.max_players,
            white_list: req.white_list,
        };
        Ok((manifest, settings))
    }

    /// 준비한 인스턴스를 실제로 만든다. 예약한 포트는 끝나면 푼다.
    pub(super) async fn build_java(
        &self,
        task_id: &str,
        mut manifest: InstanceManifest,
        s: JavaSettings,
    ) -> CoreResult<InstanceManifest> {
        let staging = self
            .data_root
            .instances_dir()
            .join(format!("{STAGING_PREFIX}{}", manifest.id));
        let result = self.create_java_steps(task_id, &mut manifest, &s, &staging).await;
        self.release_ports(s.ports);
        match result {
            Ok(()) => {
                tracing::info!("created java instance {} ({})", manifest.name, manifest.id);
                Ok(manifest)
            }
            Err(e) => {
                tracing::warn!("creating java instance {} failed: {e}", manifest.id);
                let _ = tokio::fs::remove_dir_all(&staging).await;
                Err(e)
            }
        }
    }

    async fn create_java_steps(
        &self,
        task_id: &str,
        manifest: &mut InstanceManifest,
        s: &JavaSettings,
        staging: &Path,
    ) -> CoreResult<()> {
        let client = http_client()?;

        // 1. resolve
        self.tasks.set_step(task_id, TaskStep::Resolve);
        let release = if s.software.is_mod_server() {
            mod_loader::resolve(client, s.software, s.version.as_deref(), s.loader.as_deref()).await?
        } else {
            java::resolve(client, s.software, s.version.as_deref()).await?
        };
        self.tasks.update(task_id, |t| t.detail = Some(release.label()));
        manifest.source.version = Some(release.version.clone());
        manifest.source.build = release.build.clone();

        // 2–3. 서버 jar·로더 설치 파일 (캐시에 맞는 파일이 있으면 그대로)과 자바 런타임 (없을 때만 받아 설치)
        let files = self.server_files_for(task_id, &release).await?;
        self.tasks.update(task_id, |t| {
            t.detail = Some(release.label());
            t.progress = None;
        });

        // 4. install
        self.tasks.set_step(task_id, TaskStep::Install);
        if staging.exists() {
            let _ = tokio::fs::remove_dir_all(staging).await;
        }
        let server_dir = staging.join(SERVER_DIR);
        tokio::fs::create_dir_all(&server_dir)
            .await
            .map_err(|e| CoreError::io(&server_dir, e))?;
        self.put_server_files(task_id, &release, &files, &server_dir).await?;
        if s.with_fabric_api {
            // 맞는 판이 아직 없거나 Modrinth에 닿지 않아도 서버는 만든다 (모드 탭에서 넣을 수 있다)
            match super::plugin_store::add_fabric_api(&server_dir, &release.version).await {
                Ok(Some(file)) => tracing::info!("added {file} to the new Fabric server"),
                Ok(None) => tracing::info!("no Fabric API release for {} yet", release.version),
                Err(e) => tracing::warn!("Fabric API was not added: {e}"),
            }
        }

        // 5. configure
        self.tasks.set_step(task_id, TaskStep::Configure);
        let port = s.ports.0;
        manifest.java = Some(JavaConfig {
            major: release.java_major,
            memory_mb: s.memory_mb,
            flags: release.flags.clone(),
            extra_args: Vec::new(),
            port: s.software.is_proxy().then_some(port),
        });
        if !s.software.is_proxy() {
            let props = server_properties(s, port);
            let path = server_dir.join("server.properties");
            write_atomic(&path, props.as_bytes()).map_err(|e| CoreError::io(&path, e))?;
            // 사람이 동의했을 때만 (create_java_instance에서 확인) — EULA 자동 동의 금지
            if manifest.eula.as_ref().is_some_and(|c| c.accepted) {
                let path = server_dir.join("eula.txt");
                let text = format!(
                    "# Accepted by the user in Doteuu Server Engine at {}\n# https://aka.ms/MinecraftEULA\neula=true\n",
                    manifest.eula.as_ref().map(|c| c.accepted_at.as_str()).unwrap_or("")
                );
                write_atomic(&path, text.as_bytes()).map_err(|e| CoreError::io(&path, e))?;
            }
        }

        // 6. register
        self.tasks.set_step(task_id, TaskStep::Register);
        manifest.save(&staging.join(INSTANCE_FILE))?;
        let final_dir = self.instance_dir(&manifest.id);
        tokio::fs::rename(staging, &final_dir)
            .await
            .map_err(|e| CoreError::io(&final_dir, e))?;
        self.instances
            .write()
            .expect("instances lock")
            .insert(manifest.id.clone(), InstanceRecord { manifest: manifest.clone() });
        Ok(())
    }

    /// 공식 jar를 다운로드 캐시(`downloads/java/`)에 준비한다. 캐시 파일도 해시가 맞을 때만 쓴다.
    pub(super) async fn java_jar(&self, task_id: &str, release: &JavaRelease) -> CoreResult<std::path::PathBuf> {
        let client = http_client()?;
        let cache_dir = self.data_root.downloads_dir().join("java");
        tokio::fs::create_dir_all(&cache_dir)
            .await
            .map_err(|e| CoreError::io(&cache_dir, e))?;
        let jar = cache_dir.join(release.cache_file_name());
        if self.verified(&jar, release).await? {
            return Ok(jar);
        }
        self.tasks.set_step(task_id, TaskStep::Download);
        self.tasks.update(task_id, |t| t.detail = Some(release.label()));
        download_to(client, &release.url, &jar, task_id, |done, total| {
            self.tasks.update(task_id, |t| t.progress = Some(Progress { done, total }));
        })
        .await?;
        self.tasks.set_step(task_id, TaskStep::Verify);
        if !self.verified(&jar, release).await? {
            let _ = tokio::fs::remove_file(&jar).await;
            return Err(CoreError::Network(
                "downloaded server file does not match the official checksum".into(),
            ));
        }
        Ok(jar)
    }

    /// 설치에 필요한 공식 파일을 캐시에 준비하고 자바 런타임을 설치한다 (서버 폴더는 건드리지 않는다)
    pub(super) async fn server_files_for(&self, task_id: &str, release: &JavaRelease) -> CoreResult<ServerFiles> {
        let main = self.java_jar(task_id, release).await?;
        let vanilla = match &release.vanilla {
            Some(v) => Some(self.java_jar(task_id, v).await?),
            None => None,
        };
        self.ensure_java_runtime(task_id, http_client()?, release.java_major).await?;
        Ok(ServerFiles { main, vanilla })
    }

    /// 준비한 파일로 서버 폴더에 서버 프로그램을 넣는다. 일반 서버는 `server.jar`를 바꿔 넣고,
    /// 모드 서버는 (Fabric이면 바닐라 `server.jar`를 넣은 뒤) 로더 설치 파일을 실행한다.
    pub(super) async fn put_server_files(
        &self,
        task_id: &str,
        release: &JavaRelease,
        files: &ServerFiles,
        server_dir: &Path,
    ) -> CoreResult<()> {
        let jar = if release.software.is_mod_server() { files.vanilla.as_ref() } else { Some(&files.main) };
        if let Some(jar) = jar {
            // 옆에 복사한 뒤 이름을 바꿔 중간 상태를 남기지 않는다
            let staged = server_dir.join("server.jar.new");
            let target = server_dir.join("server.jar");
            tokio::fs::copy(jar, &staged).await.map_err(|e| CoreError::io(&staged, e))?;
            if let Err(e) = tokio::fs::rename(&staged, &target).await {
                let _ = tokio::fs::remove_file(&staged).await;
                return Err(CoreError::Conflict(format!(
                    "server.jar is in use; close programs using it and try again ({e})"
                )));
            }
        }
        if !release.software.is_mod_server() {
            return Ok(());
        }
        self.tasks.update(task_id, |t| {
            t.detail = Some(release.label());
            t.progress = None;
        });
        let home = java::java_home(&self.data_root.java_runtimes_dir(), release.java_major);
        let loader = release.build.as_deref().unwrap_or_default();
        mod_loader::run_installer(&java::java_executable(&home), &files.main, server_dir, release.software, &release.version, loader)
            .await?;
        let mods = server_dir.join("mods");
        tokio::fs::create_dir_all(&mods).await.map_err(|e| CoreError::io(&mods, e))
    }

    async fn verified(&self, path: &Path, release: &JavaRelease) -> CoreResult<bool> {
        let (p, hash, size) = (path.to_owned(), release.hash.clone(), release.size);
        blocking(move || java::file_matches(&p, &hash, size)).await
    }

    /// `runtimes/java/<major>`이 없으면 Temurin JRE를 받아 설치한다
    pub(super) async fn ensure_java_runtime(
        &self,
        task_id: &str,
        client: &reqwest::Client,
        major: u32,
    ) -> CoreResult<()> {
        let runtimes = self.data_root.java_runtimes_dir();
        if java::runtime_installed(&java::java_home(&runtimes, major)) {
            return Ok(());
        }
        let _guard = JRE_INSTALL.lock().await;
        if java::runtime_installed(&java::java_home(&runtimes, major)) {
            return Ok(());
        }
        self.tasks.set_step(task_id, TaskStep::Download);
        let pkg: JrePackage = java::resolve_jre(client, major).await?;
        self.tasks.update(task_id, |t| {
            t.detail = Some(format!("Java {major} ({})", pkg.version));
            t.progress = None;
        });
        let cache_dir = self.data_root.downloads_dir().join("java");
        let archive = cache_dir.join(&pkg.name);
        let hash = java::FileHash::Sha256(pkg.sha256.clone());
        let matches = |p: std::path::PathBuf, h: java::FileHash, size: u64| {
            blocking(move || java::file_matches(&p, &h, Some(size)))
        };
        if !matches(archive.clone(), hash.clone(), pkg.size).await? {
            download_to(client, &pkg.url, &archive, task_id, |done, total| {
                self.tasks.update(task_id, |t| t.progress = Some(Progress { done, total }));
            })
            .await?;
            self.tasks.set_step(task_id, TaskStep::Verify);
            if !matches(archive.clone(), hash, pkg.size).await? {
                let _ = tokio::fs::remove_file(&archive).await;
                return Err(CoreError::Network(
                    "downloaded Java runtime does not match the official checksum".into(),
                ));
            }
        }
        self.tasks.set_step(task_id, TaskStep::Install);
        let (a, p, r) = (archive.clone(), pkg.clone(), runtimes.clone());
        blocking(move || java::install_jre(&a, &p, &r)).await?;
        tracing::info!("installed Java runtime {} ({})", major, pkg.version);
        Ok(())
    }
}

/// 캐시에 준비한 공식 파일
pub(super) struct ServerFiles {
    /// 서버 jar, 모드 서버는 로더 설치 파일
    main: std::path::PathBuf,
    /// 모드 서버(Fabric)가 함께 쓰는 바닐라 서버 jar
    vanilla: Option<std::path::PathBuf>,
}

/// 자바 서버의 런타임·메모리 상태 (관리 화면)
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JavaRuntimeStatus {
    pub major: u32,
    /// `runtimes/java/<major>`에 설치를 마쳤는지
    pub installed: bool,
    /// 설치된 Temurin 버전
    pub version: Option<String>,
    pub memory_mb: u32,
    pub min_memory_mb: u32,
    pub max_memory_mb: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateJavaRuntime {
    pub memory_mb: u32,
}

impl Engine {
    fn java_config(&self, id: &crate::InstanceId) -> CoreResult<JavaConfig> {
        let instances = self.instances.read().expect("instances lock");
        let record = instances.get(id).ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?;
        record
            .manifest
            .java
            .clone()
            .ok_or_else(|| CoreError::Unsupported("this is not a Java server".into()))
    }

    pub fn java_runtime(&self, who: &Principal, id: &crate::InstanceId) -> CoreResult<JavaRuntimeStatus> {
        authorize(who, Access::Read)?;
        let java = self.java_config(id)?;
        let home = java::java_home(&self.data_root.java_runtimes_dir(), java.major);
        let installed = java::runtime_installed(&home);
        let version = installed
            .then(|| std::fs::read(home.join(java::RUNTIME_MARKER)).ok())
            .flatten()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .and_then(|v| v["version"].as_str().map(str::to_owned));
        Ok(JavaRuntimeStatus {
            major: java.major,
            installed,
            version,
            memory_mb: java.memory_mb,
            min_memory_mb: MIN_MEMORY_MB,
            max_memory_mb: memory_limit_mb(),
        })
    }

    /// 메모리(힙) 크기를 바꾼다. 다음 시작부터 적용된다.
    pub fn update_java_runtime(
        &self,
        who: &Principal,
        id: &crate::InstanceId,
        req: UpdateJavaRuntime,
    ) -> CoreResult<JavaRuntimeStatus> {
        authorize(who, Access::Manage)?;
        let limit = memory_limit_mb();
        if !(MIN_MEMORY_MB..=limit).contains(&req.memory_mb) {
            return Err(CoreError::InvalidInput(format!("memory must be {MIN_MEMORY_MB}-{limit} MiB")));
        }
        {
            let mut instances = self.instances.write().expect("instances lock");
            let record = instances.get_mut(id).ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?;
            let mut manifest = record.manifest.clone();
            let java = manifest
                .java
                .as_mut()
                .ok_or_else(|| CoreError::Unsupported("this is not a Java server".into()))?;
            java.memory_mb = req.memory_mb;
            manifest.save(&self.instance_dir(id).join(INSTANCE_FILE))?;
            record.manifest = manifest;
        }
        self.admin_log(who, id, "server.memory", serde_json::json!({ "memoryMb": req.memory_mb }));
        self.java_runtime(who, id)
    }

    /// 이 서버가 쓰는 자바 런타임을 (다시) 설치한다 — 다른 PC로 옮겼거나 런타임 폴더를 지웠을 때
    pub fn install_java_runtime(self: &Arc<Self>, who: &Principal, id: &crate::InstanceId) -> CoreResult<TaskInfo> {
        authorize(who, Access::Manage)?;
        let java = self.java_config(id)?;
        let task = self.tasks.start(TaskKind::InstallRuntime, Some(id.clone()));
        let (engine, task_id, by) = (Arc::clone(self), task.id.clone(), super::logs::actor(who));
        let id = id.clone();
        tokio::spawn(async move {
            let result = async { engine.ensure_java_runtime(&task_id, http_client()?, java.major).await }.await;
            match result {
                Ok(()) => {
                    engine.tasks.succeed(&task_id);
                    engine.admin_log_by(&by, &id, "runtime.install", serde_json::json!({ "major": java.major }));
                }
                Err(e) => {
                    tracing::warn!("installing Java {} failed: {e}", java.major);
                    engine.tasks.fail(&task_id, &e);
                }
            }
        });
        Ok(task)
    }
}

/// 새 서버의 `server.properties`. 서버가 첫 실행 때 나머지 기본값을 채운다.
fn server_properties(s: &JavaSettings, port: u16) -> String {
    // motd는 서버 목록에 보이는 문구. 줄바꿈·제어 문자는 validate_name에서 걸렀다.
    let motd: String = s
        .server_name
        .chars()
        .flat_map(|c| match c {
            '\\' => vec!['\\', '\\'],
            c if c.is_ascii() => vec![c],
            // properties 파일은 비ASCII를 \uXXXX로 적는 것이 안전하다
            c => {
                let mut buf = [0u16; 2];
                c.encode_utf16(&mut buf)
                    .iter()
                    .flat_map(|u| format!("\\u{u:04x}").chars().collect::<Vec<_>>())
                    .collect()
            }
        })
        .collect();
    format!(
        "# Created by Doteuu Server Engine\n\
         server-port={port}\n\
         motd={motd}\n\
         gamemode={}\n\
         difficulty={}\n\
         max-players={}\n\
         white-list={wl}\n\
         enforce-whitelist={wl}\n\
         online-mode=true\n\
         enable-query=false\n\
         enable-rcon=false\n",
        s.gamemode.as_str(),
        s.difficulty.as_str(),
        s.max_players,
        wl = s.white_list,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DataRoot, DataRootMode};

    fn engine() -> (tempfile::TempDir, Arc<Engine>) {
        let tmp = tempfile::tempdir().unwrap();
        let root = DataRoot::at(tmp.path().join("dse"), DataRootMode::Custom);
        (tmp, Arc::new(Engine::open(root).unwrap()))
    }

    fn request(software: JavaSoftware) -> CreateJavaRequest {
        CreateJavaRequest {
            name: "자바".into(),
            software,
            version: None,
            loader: None,
            with_fabric_api: false,
            memory_mb: Some(1024),
            port: None,
            external: false,
            gamemode: GameMode::Survival,
            difficulty: Difficulty::Normal,
            max_players: 20,
            white_list: false,
            accept_eula: true,
        }
    }

    #[tokio::test]
    async fn eula_and_input_are_validated() {
        let (_tmp, engine) = engine();
        let who = Principal::LocalUi;
        let mut r = request(JavaSoftware::Paper);
        r.accept_eula = false;
        assert!(matches!(engine.create_java_instance(&who, r), Err(CoreError::InvalidInput(_))));
        let mut r = request(JavaSoftware::Paper);
        r.memory_mb = Some(100);
        assert!(engine.create_java_instance(&who, r).is_err());
        let mut r = request(JavaSoftware::Paper);
        r.version = Some("../x".into());
        assert!(engine.create_java_instance(&who, r).is_err());
        let mut r = request(JavaSoftware::Vanilla);
        r.external = true;
        r.port = Some(19_450);
        assert!(engine.create_java_instance(&who, r).is_err());
        assert!(engine.reserved_ports.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn agents_cannot_accept_eula_but_proxy_needs_none() {
        let (_tmp, engine) = engine();
        let agent = Principal::Agent { token_id: "t".into() };
        assert!(matches!(
            engine.create_java_instance(&agent, request(JavaSoftware::Paper)),
            Err(CoreError::PermissionDenied)
        ));
        // Velocity는 EULA가 없다 — 동의 없이도 검증을 통과한다 (권한 검사는 그대로)
        let mut r = request(JavaSoftware::Velocity);
        r.accept_eula = false;
        let result = engine.create_java_instance(&Principal::LocalUi, r);
        if java::jre_platform().is_some() {
            assert!(result.is_ok());
        }
    }

    #[test]
    fn properties_escape_non_ascii() {
        let s = JavaSettings {
            software: JavaSoftware::Paper,
            version: None,
            loader: None,
            with_fabric_api: false,
            server_name: "도트 a\\b".into(),
            memory_mb: 1024,
            ports: (19_400, 19_401),
            gamemode: GameMode::Creative,
            difficulty: Difficulty::Hard,
            max_players: 30,
            white_list: true,
        };
        let text = server_properties(&s, 19_400);
        assert!(text.contains("server-port=19400\n"));
        assert!(text.contains("motd=\\ub3c4\\ud2b8 a\\\\b\n"));
        assert!(text.contains("gamemode=creative\n"));
        assert!(text.contains("white-list=true\n"));
        assert!(text.is_ascii());
    }
}
