//! 인스턴스 생성 (M1-3: 베드락 바닐라). 명세: docs/specs/M1_BEDROCK_QUICKSTART.md §3–4
//!
//! 흐름: resolve → download(캐시) → verify → install(스테이징 폴더에 해제) → configure → register(폴더 이름 변경)
//! 실패하면 스테이징 폴더를 지운다. 스테이징 폴더 이름은 ULID가 아니라서 스캔에서 무시된다.

use std::{collections::HashSet, path::Path, sync::Arc};

use serde::{Deserialize, Serialize};

use crate::provision::settings::validate_level_name;
use super::{Engine, InstanceRecord, external::ExternalAccess};
use crate::{
    CoreError, CoreResult, InstanceId, Principal,
    authz::{Access, authorize},
    instance::{
        Channel, EulaConsent, INSTANCE_FILE, InstanceManifest, SERVER_DIR, ServerKind, Source,
        SourceType, validate_name,
    },
    provision::{
        bedrock::{self, BedrockPlatform, BedrockRelease},
        download_to, http_client,
        allowlist,
        ports::{
            LOCAL_ONLY_BLOCK, PortBlock, find_free_pair, local_udp_ports, os_ports_in_use,
            pair_available,
        },
        properties,
    },
    task::{Progress, TaskInfo, TaskKind, TaskStep},
    util::{now_rfc3339, write_atomic},
};

/// 생성 중인 인스턴스의 임시 폴더 접두사 (`instances/.staging-<id>`)
pub(super) const STAGING_PREFIX: &str = ".staging-";
const DEFAULT_SERVER_NAME: &str = "내 베드락 서버";
const DEFAULT_LEVEL_NAME: &str = "Bedrock level";
const DEFAULT_MAX_PLAYERS: u32 = 10;
const MAX_PLAYERS_LIMIT: u32 = 100;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GameMode {
    #[default]
    Survival,
    Creative,
    Adventure,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Difficulty {
    Peaceful,
    Easy,
    #[default]
    Normal,
    Hard,
}

impl GameMode {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Survival => "survival",
            Self::Creative => "creative",
            Self::Adventure => "adventure",
        }
    }
}

impl Difficulty {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Peaceful => "peaceful",
            Self::Easy => "easy",
            Self::Normal => "normal",
            Self::Hard => "hard",
        }
    }
}

/// 베드락 서버 생성 요청 (생성 마법사 입력값)
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateBedrockRequest {
    pub name: String,
    #[serde(default = "default_channel")]
    pub channel: Channel,
    #[serde(default)]
    pub gamemode: GameMode,
    #[serde(default)]
    pub difficulty: Difficulty,
    #[serde(default = "default_max_players")]
    pub max_players: u32,
    /// 없으면 빈 포트 자동 선택
    pub port_v4: Option<u16>,
    pub port_v6: Option<u16>,
    pub level_name: Option<String>,
    /// 허용 목록(allowlist) 사용. BDS 1.26 기본값은 켜짐이라 목록이 비면 아무도 못 들어온다 →
    /// 빠른 시작을 위해 기본 꺼짐. 켜면 `allowlist add <이름>`으로 추가해야 접속 가능.
    #[serde(default)]
    pub allow_list: bool,
    /// 인터넷의 친구들에게 공개 (포트 묶음 안의 포트를 쓴다). 끄면 같은 네트워크 전용 포트를 쓴다.
    #[serde(default)]
    pub external: bool,
    /// 외부 공개 시 접속 범위 (기본: 허용 목록)
    #[serde(default)]
    pub access: Option<ExternalAccess>,
    /// 허용 목록에 넣을 게이머태그
    #[serde(default)]
    pub players: Vec<String>,
    /// 지정하면 최신 버전 조회 없이, 이미 받아 두었거나 직접 올린 이 버전의 서버 파일로 만든다
    /// ([`Engine::import_bedrock_archive`] 대체 경로)
    #[serde(default)]
    pub version: Option<String>,
    /// 사용자가 Minecraft EULA·개인정보 처리방침에 직접 동의했는지
    pub accept_eula: bool,
}

/// 직접 올린 서버 파일 등록 결과
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedArchive {
    pub version: String,
    pub channel: Channel,
}

/// 서버 접속 안내
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionInfo {
    pub port_v4: Option<u16>,
    pub port_v6: Option<u16>,
    pub addresses: Vec<crate::network::HostAddress>,
}

/// 생성 마법사 기본값
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BedrockDefaults {
    pub supported: bool,
    pub platform: Option<BedrockPlatform>,
    pub name: &'static str,
    pub gamemode: GameMode,
    pub difficulty: Difficulty,
    pub max_players: u32,
    pub port_v4: Option<u16>,
    pub port_v6: Option<u16>,
    /// 외부 공개를 켰을 때 쓸 포트
    pub external_port_v4: Option<u16>,
    pub external_port_v6: Option<u16>,
    /// 외부 공개 서버의 포트 묶음
    pub port_block: PortBlock,
    /// 사용자가 공유기에 묶음을 포워딩했다고 확인했는지
    pub block_forwarded: bool,
    /// 비공개 서버의 포트 범위
    pub local_block: PortBlock,
    pub level_name: &'static str,
    pub allow_list: bool,
    pub eula_url: &'static str,
    pub privacy_url: &'static str,
}

/// 검증을 마친 생성 설정
#[derive(Debug, Clone)]
struct BedrockSettings {
    channel: Channel,
    server_name: String,
    gamemode: GameMode,
    difficulty: Difficulty,
    max_players: u32,
    ports: (u16, u16),
    level_name: String,
    allow_list: bool,
    /// 허용 목록에 넣을 게이머태그
    players: Vec<String>,
    /// 고정 버전 (없으면 최신 조회)
    version: Option<String>,
}

fn default_channel() -> Channel {
    Channel::Release
}
fn default_max_players() -> u32 {
    DEFAULT_MAX_PLAYERS
}

impl Engine {
    /// 생성 마법사 기본값 (빈 포트 포함)
    pub fn bedrock_defaults(&self, who: &Principal) -> CoreResult<BedrockDefaults> {
        authorize(who, Access::Read)?;
        let platform = BedrockPlatform::current();
        let port_block = self.port_block();
        let taken = self.ports_in_use();
        let ports = find_free_pair(LOCAL_ONLY_BLOCK, &taken);
        let external_ports = find_free_pair(port_block, &taken);
        let block_forwarded = self.config.read().expect("config lock").network.block_forwarded;
        Ok(BedrockDefaults {
            supported: platform.is_some(),
            platform,
            name: DEFAULT_SERVER_NAME,
            gamemode: GameMode::default(),
            difficulty: Difficulty::default(),
            max_players: DEFAULT_MAX_PLAYERS,
            port_v4: ports.map(|p| p.0),
            port_v6: ports.map(|p| p.1),
            external_port_v4: external_ports.map(|p| p.0),
            external_port_v6: external_ports.map(|p| p.1),
            port_block,
            block_forwarded,
            local_block: LOCAL_ONLY_BLOCK,
            level_name: DEFAULT_LEVEL_NAME,
            allow_list: false,
            eula_url: "https://www.minecraft.net/eula",
            privacy_url: "https://go.microsoft.com/fwlink/?LinkId=521839",
        })
    }

    /// 공식 최신 버전 조회 (네트워크)
    pub async fn bedrock_latest(
        &self,
        who: &Principal,
        channel: Channel,
    ) -> CoreResult<BedrockRelease> {
        authorize(who, Access::Read)?;
        let platform = current_platform()?;
        bedrock::resolve_latest(http_client()?, channel, platform).await
    }

    /// 베드락 바닐라 인스턴스 생성을 시작한다. 입력 검증 후 즉시 작업 정보를 반환하고,
    /// 실제 설치는 백그라운드에서 진행된다 ([`Engine::get_task`]로 조회).
    pub fn create_bedrock_instance(
        self: &Arc<Self>,
        who: &Principal,
        req: CreateBedrockRequest,
    ) -> CoreResult<TaskInfo> {
        authorize(who, Access::Manage)?;
        // EULA 동의는 사람만 할 수 있다 (에이전트 대리 동의 금지)
        if !who.is_human() {
            return Err(CoreError::PermissionDenied);
        }
        if !req.accept_eula {
            return Err(CoreError::InvalidInput(
                "the Minecraft EULA must be accepted by the user".into(),
            ));
        }
        let platform = current_platform()?;
        let name = validate_name(&req.name)?;
        if name.contains(';') {
            return Err(CoreError::InvalidInput("server name must not contain ';'".into()));
        }
        let level_name = validate_level_name(req.level_name.as_deref().unwrap_or(DEFAULT_LEVEL_NAME))?;
        if !(1..=MAX_PLAYERS_LIMIT).contains(&req.max_players) {
            return Err(CoreError::InvalidInput(format!(
                "max players must be 1-{MAX_PLAYERS_LIMIT}"
            )));
        }
        if let Some(v) = &req.version {
            if !bedrock::is_valid_version(v) {
                return Err(CoreError::InvalidInput(format!("invalid version: {v}")));
            }
            let cached = self.bedrock_cache_path(platform, req.channel, v);
            if !cached.is_file() {
                return Err(CoreError::InvalidInput(format!(
                    "no server archive for version {v}; upload it first"
                )));
            }
        }

        let players = req
            .players
            .iter()
            .map(|p| allowlist::validate_player_name(p))
            .collect::<CoreResult<Vec<_>>>()?;
        // 공개 서버는 포트 묶음, 비공개 서버는 묶음 밖의 내부 전용 범위
        let public_block = self.port_block();
        let block = if req.external { public_block } else { LOCAL_ONLY_BLOCK };
        if let Some(p) = req.port_v4
            && req.external != public_block.contains(p)
        {
            return Err(CoreError::InvalidInput(format!(
                "port {p} must be {} the public port block {}-{}",
                if req.external { "inside" } else { "outside" },
                public_block.start,
                public_block.end
            )));
        }
        let allow_list = if req.external {
            req.access.unwrap_or(ExternalAccess::Allowlist) == ExternalAccess::Allowlist
        } else {
            req.allow_list
        };
        let ports = self.reserve_ports(req.port_v4, req.port_v6, block)?;
        self.engine_admin_log(
            who,
            "instance.create",
            serde_json::json!({ "name": name, "external": req.external, "eulaAccepted": true }),
        );
        let settings = BedrockSettings {
            channel: req.channel,
            server_name: name.clone(),
            gamemode: req.gamemode,
            difficulty: req.difficulty,
            max_players: req.max_players,
            ports,
            level_name,
            allow_list,
            players,
            version: req.version.clone(),
        };
        let mut manifest = match InstanceManifest::new(
            &name,
            ServerKind::Bedrock,
            Source {
                source_type: SourceType::Vanilla,
                channel: Some(req.channel),
                version: None,
                software: None,
                build: None,
            },
        ) {
            Ok(m) => m,
            Err(e) => {
                self.release_ports(ports);
                return Err(e);
            }
        };
        // 동의 시각은 사용자가 요청한 시점으로 기록
        manifest.eula = Some(EulaConsent {
            accepted: true,
            accepted_at: now_rfc3339(),
        });

        let task = self
            .tasks
            .start(TaskKind::CreateInstance, Some(manifest.id.clone()));
        let engine = Arc::clone(self);
        let task_id = task.id.clone();
        tokio::spawn(async move { engine.run_create(task_id, manifest, settings, platform).await });
        Ok(task)
    }

    async fn run_create(
        self: Arc<Self>,
        task_id: String,
        mut manifest: InstanceManifest,
        settings: BedrockSettings,
        platform: BedrockPlatform,
    ) {
        let staging = self
            .data_root
            .instances_dir()
            .join(format!("{STAGING_PREFIX}{}", manifest.id));
        let result = self
            .create_steps(&task_id, &mut manifest, &settings, platform, &staging)
            .await;
        self.release_ports(settings.ports);
        match result {
            Ok(()) => {
                tracing::info!("created instance {} ({})", manifest.name, manifest.id);
                self.tasks.succeed(&task_id);
            }
            Err(e) => {
                tracing::warn!("creating instance {} failed: {e}", manifest.id);
                let _ = tokio::fs::remove_dir_all(&staging).await;
                self.tasks.fail(&task_id, &e);
            }
        }
    }

    async fn create_steps(
        &self,
        task_id: &str,
        manifest: &mut InstanceManifest,
        s: &BedrockSettings,
        platform: BedrockPlatform,
        staging: &Path,
    ) -> CoreResult<()> {
        let client = http_client()?;

        // 1. resolve (버전을 지정했으면 네트워크 조회 생략 — 캐시 파일을 쓴다)
        self.tasks.set_step(task_id, TaskStep::Resolve);
        let release = match &s.version {
            Some(version) => BedrockRelease {
                version: version.clone(),
                url: String::new(),
                channel: s.channel,
                platform,
            },
            None => bedrock::resolve_latest(client, s.channel, platform).await?,
        };
        self.tasks
            .update(task_id, |t| t.detail = Some(release.version.clone()));
        manifest.source.version = Some(release.version.clone());

        // 2. download (캐시에 유효한 파일이 있으면 생략)
        self.tasks.set_step(task_id, TaskStep::Download);
        let zip_path = self.data_root.downloads_dir().join(release.cache_file_name());
        if zip_path.is_file() && !verify_cached(&zip_path, platform).await {
            tracing::warn!("discarding broken cache {}", zip_path.display());
            let _ = tokio::fs::remove_file(&zip_path).await;
        }
        let downloaded = if zip_path.is_file() {
            false
        } else if s.version.is_some() {
            return Err(CoreError::InvalidInput(format!(
                "server archive for version {} is missing or broken; upload it again",
                release.version
            )));
        } else {
            download_to(client, &release.url, &zip_path, task_id, |done, total| {
                self.tasks
                    .update(task_id, |t| t.progress = Some(Progress { done, total }));
            })
            .await?;
            true
        };

        // 3. verify
        self.tasks.set_step(task_id, TaskStep::Verify);
        if downloaded {
            let zp = zip_path.clone();
            if let Err(e) = blocking(move || bedrock::verify_zip(&zp, platform)).await {
                let _ = tokio::fs::remove_file(&zip_path).await;
                return Err(e);
            }
        }

        // 4. install
        self.tasks.set_step(task_id, TaskStep::Install);
        if staging.exists() {
            let _ = tokio::fs::remove_dir_all(staging).await;
        }
        let server_dir = staging.join(SERVER_DIR);
        {
            let (zp, sd) = (zip_path.clone(), server_dir.clone());
            blocking(move || {
                bedrock::extract_zip(&zp, &sd)?;
                bedrock::ensure_executable(&sd, platform)
            })
            .await?;
        }

        // 5. configure
        self.tasks.set_step(task_id, TaskStep::Configure);
        let props_path = server_dir.join("server.properties");
        let text = tokio::fs::read_to_string(&props_path)
            .await
            .map_err(|e| CoreError::io(&props_path, e))?;
        let updated = properties::apply(
            &text,
            &[
                ("server-name", s.server_name.clone()),
                ("gamemode", s.gamemode.as_str().into()),
                ("difficulty", s.difficulty.as_str().into()),
                ("max-players", s.max_players.to_string()),
                ("server-port", s.ports.0.to_string()),
                ("server-portv6", s.ports.1.to_string()),
                // nethernet의 플레이어 데이터 UDP 포트. 기본값이 19132로 고정이라 서버마다 바꿔야 한다.
                ("server-udp-ports", s.ports.0.to_string()),
                ("level-name", s.level_name.clone()),
                ("allow-list", s.allow_list.to_string()),
            ],
        );
        write_atomic(&props_path, updated.as_bytes()).map_err(|e| CoreError::io(&props_path, e))?;
        allowlist::add_names(&server_dir.join("allowlist.json"), &s.players)?;

        // 6. register
        self.tasks.set_step(task_id, TaskStep::Register);
        manifest.save(&staging.join(INSTANCE_FILE))?;
        let final_dir = self.instance_dir(&manifest.id);
        tokio::fs::rename(staging, &final_dir)
            .await
            .map_err(|e| CoreError::io(&final_dir, e))?;
        self.instances.write().expect("instances lock").insert(
            manifest.id.clone(),
            InstanceRecord {
                manifest: manifest.clone(),
            },
        );
        Ok(())
    }

    /// 업로드 파일을 받아 둘 임시 경로 (`*.part`는 엔진 시작 시 정리된다)
    pub fn upload_temp_path(&self) -> std::path::PathBuf {
        self.data_root
            .downloads_dir()
            .join(format!("upload-{}.part", crate::util::new_ulid()))
    }

    /// 사용자가 직접 받은 BDS zip 등록 (자동 다운로드가 안 될 때의 대체 경로).
    /// `file_name`(예: `bedrock-server-1.26.66.1.zip`)에서 버전을 읽고, 검증 후 다운로드 캐시로 옮긴다.
    /// 이후 [`CreateBedrockRequest::version`]에 그 버전을 넣어 생성한다.
    pub async fn import_bedrock_archive(
        &self,
        who: &Principal,
        file_name: &str,
        uploaded: &Path,
        channel: Channel,
    ) -> CoreResult<ImportedArchive> {
        let result = async {
            authorize(who, Access::Manage)?;
            let platform = current_platform()?;
            let version = bedrock::version_from_file_name(file_name).ok_or_else(|| {
                CoreError::InvalidInput(
                    "file name must look like bedrock-server-<version>.zip".into(),
                )
            })?;
            let up = uploaded.to_owned();
            blocking(move || bedrock::verify_zip(&up, platform)).await?;
            let dest = self.bedrock_cache_path(platform, channel, &version);
            tokio::fs::rename(uploaded, &dest)
                .await
                .map_err(|e| CoreError::io(&dest, e))?;
            tracing::info!("imported bedrock server archive {version}");
            Ok(ImportedArchive { version, channel })
        }
        .await;
        if result.is_err() {
            let _ = tokio::fs::remove_file(uploaded).await;
        }
        result
    }

    /// 접속 주소 안내: 포트(server.properties)와 이 기기의 주소들
    pub fn connection_info(&self, who: &Principal, id: &InstanceId) -> CoreResult<ConnectionInfo> {
        authorize(who, Access::Read)?;
        if !self.instances.read().expect("instances lock").contains_key(id) {
            return Err(CoreError::InstanceNotFound(id.to_string()));
        }
        let props = self.instance_dir(id).join(SERVER_DIR).join("server.properties");
        let text = std::fs::read_to_string(&props).unwrap_or_default();
        let port = |key| properties::get(&text, key).and_then(|v| v.parse().ok());
        // nethernet은 server-port 하나를 IPv4·IPv6 겸용으로 쓰고 server-portv6은 무시한다
        let nethernet = properties::get(&text, "transport") == Some("nethernet");
        Ok(ConnectionInfo {
            port_v4: port("server-port"),
            port_v6: if nethernet { None } else { port("server-portv6") },
            addresses: crate::network::host_addresses(),
        })
    }

    fn bedrock_cache_path(
        &self,
        platform: BedrockPlatform,
        channel: Channel,
        version: &str,
    ) -> std::path::PathBuf {
        let release = BedrockRelease {
            version: version.to_owned(),
            url: String::new(),
            channel,
            platform,
        };
        self.data_root.downloads_dir().join(release.cache_file_name())
    }

    /// 작업 상태 조회
    pub fn get_task(&self, who: &Principal, id: &str) -> CoreResult<TaskInfo> {
        authorize(who, Access::Read)?;
        self.tasks
            .get(id)
            .ok_or_else(|| CoreError::TaskNotFound(id.to_owned()))
    }

    /// 새 서버 포트를 고르는 묶음
    pub(super) fn port_block(&self) -> PortBlock {
        self.config.read().expect("config lock").network.port_block()
    }

    /// 등록된 인스턴스, 생성 중인 작업, 그리고 이 기기의 다른 프로그램이 쓰는 포트
    pub(super) fn ports_in_use(&self) -> HashSet<u16> {
        let mut used: HashSet<u16> = self.reserved_ports.lock().expect("ports lock").clone();
        used.extend(os_ports_in_use());
        let ids: Vec<InstanceId> = self
            .instances
            .read()
            .expect("instances lock")
            .keys()
            .cloned()
            .collect();
        for id in ids {
            let path = self.instance_dir(&id).join(SERVER_DIR).join("server.properties");
            if let Ok(text) = std::fs::read_to_string(path) {
                for key in ["server-port", "server-portv6"] {
                    if let Some(port) = properties::get(&text, key).and_then(|v| v.parse().ok()) {
                        used.insert(port);
                    }
                }
                if let Some(spec) = properties::get(&text, "server-udp-ports") {
                    used.extend(local_udp_ports(spec));
                }
            }
        }
        // 자바 서버·프록시는 게임 포트 다음 칸도 비워 둔다 (Geyser 등, M6 명세 §5.1)
        for record in self.instances.read().expect("instances lock").values() {
            if record.manifest.kind != ServerKind::Java {
                continue;
            }
            let path = self.instance_dir(&record.manifest.id).join(SERVER_DIR).join("server.properties");
            let from_props = std::fs::read_to_string(path)
                .ok()
                .and_then(|t| properties::get(&t, "server-port").and_then(|v| v.parse::<u16>().ok()));
            let java_port = record.manifest.java.as_ref().and_then(|j| j.port);
            for port in [from_props, java_port].into_iter().flatten() {
                used.insert(port);
                used.insert(port.saturating_add(1));
            }
        }
        used
    }

    /// 요청 포트 검증(또는 자동 선택) 후 생성이 끝날 때까지 예약
    pub(super) fn reserve_ports(
        &self,
        v4: Option<u16>,
        v6: Option<u16>,
        block: PortBlock,
    ) -> CoreResult<(u16, u16)> {
        let taken = self.ports_in_use();
        let pair = match (v4, v6) {
            (None, None) => find_free_pair(block, &taken).ok_or_else(|| {
                CoreError::InvalidInput("no free port in the server port block".into())
            })?,
            (Some(v4), v6) => {
                let v6 = v6.unwrap_or_else(|| v4.wrapping_add(1));
                if v4 < 1024 || v6 < 1024 {
                    return Err(CoreError::InvalidInput("ports must be 1024 or higher".into()));
                }
                if !pair_available(v4, v6, &taken) {
                    return Err(CoreError::InvalidInput(format!(
                        "port {v4}/{v6} is already in use"
                    )));
                }
                (v4, v6)
            }
            (None, Some(_)) => {
                return Err(CoreError::InvalidInput("IPv4 port is required when IPv6 port is set".into()));
            }
        };
        let mut reserved = self.reserved_ports.lock().expect("ports lock");
        if reserved.contains(&pair.0) || reserved.contains(&pair.1) {
            return Err(CoreError::InvalidInput("port is being used by another server being created".into()));
        }
        reserved.extend([pair.0, pair.1]);
        Ok(pair)
    }

    pub(super) fn release_ports(&self, ports: (u16, u16)) {
        let mut reserved = self.reserved_ports.lock().expect("ports lock");
        reserved.remove(&ports.0);
        reserved.remove(&ports.1);
    }
}

fn current_platform() -> CoreResult<BedrockPlatform> {
    BedrockPlatform::current().ok_or_else(|| {
        CoreError::Unsupported(
            "Bedrock Dedicated Server is only available for x86_64 Windows and Linux".into(),
        )
    })
}

async fn verify_cached(path: &Path, platform: BedrockPlatform) -> bool {
    let p = path.to_owned();
    bedrock::looks_like_zip(path) && blocking(move || bedrock::verify_zip(&p, platform)).await.is_ok()
}

/// 디스크·압축 작업은 비동기 작업자 스레드를 막지 않도록 별도 스레드에서
pub(super) async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> CoreResult<T> + Send + 'static,
) -> CoreResult<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| CoreError::Internal(format!("background job failed: {e}")))?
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

    fn request() -> CreateBedrockRequest {
        CreateBedrockRequest {
            name: "테스트".into(),
            channel: Channel::Release,
            gamemode: GameMode::Survival,
            difficulty: Difficulty::Normal,
            max_players: 10,
            port_v4: None,
            port_v6: None,
            level_name: None,
            allow_list: false,
            external: false,
            access: None,
            players: Vec::new(),
            version: None,
            accept_eula: true,
        }
    }

    #[tokio::test]
    async fn eula_and_input_are_validated_before_starting() {
        let (_tmp, engine) = engine();
        let who = Principal::LocalUi;

        let mut r = request();
        r.accept_eula = false;
        assert!(matches!(engine.create_bedrock_instance(&who, r), Err(CoreError::InvalidInput(_))));

        let mut r = request();
        r.name = "a;b".into();
        assert!(engine.create_bedrock_instance(&who, r).is_err());

        let mut r = request();
        r.max_players = 0;
        assert!(engine.create_bedrock_instance(&who, r).is_err());

        let mut r = request();
        r.level_name = Some("../world".into());
        assert!(engine.create_bedrock_instance(&who, r).is_err());

        let mut r = request();
        r.port_v6 = Some(30000);
        assert!(engine.create_bedrock_instance(&who, r).is_err());

        // 받아 둔 파일이 없는 버전 지정은 거부
        let mut r = request();
        r.version = Some("1.2.3".into());
        assert!(engine.create_bedrock_instance(&who, r).is_err());
        let mut r = request();
        r.version = Some("../x".into());
        assert!(engine.create_bedrock_instance(&who, r).is_err());

        // 공개 여부와 포트 범위가 맞지 않으면 거부
        let mut r = request();
        r.external = true;
        r.port_v4 = Some(19_450);
        assert!(engine.create_bedrock_instance(&who, r).is_err());
        let mut r = request();
        r.port_v4 = Some(19_140);
        assert!(engine.create_bedrock_instance(&who, r).is_err());
        let mut r = request();
        r.players = vec!["bad\"name".into()];
        assert!(engine.create_bedrock_instance(&who, r).is_err());

        // 실패한 검증은 포트를 예약한 채로 남기지 않는다
        assert!(engine.reserved_ports.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn agents_cannot_accept_eula() {
        let (_tmp, engine) = engine();
        let agent = Principal::Agent { token_id: "t".into() };
        assert!(matches!(
            engine.create_bedrock_instance(&agent, request()),
            Err(CoreError::PermissionDenied)
        ));
    }

    #[test]
    fn reserving_same_port_twice_fails() {
        let (_tmp, engine) = engine();
        let a = engine.reserve_ports(Some(43_132), Some(43_133), LOCAL_ONLY_BLOCK).unwrap();
        assert!(engine.reserve_ports(Some(43_132), Some(43_133), LOCAL_ONLY_BLOCK).is_err());
        engine.release_ports(a);
        assert!(engine.reserve_ports(Some(43_132), Some(43_133), LOCAL_ONLY_BLOCK).is_ok());
    }

    #[test]
    fn defaults_suggest_ports() {
        let (_tmp, engine) = engine();
        let d = engine.bedrock_defaults(&Principal::LocalUi).unwrap();
        assert_eq!(d.supported, BedrockPlatform::current().is_some());
        if d.supported {
            let (v4, v6) = (d.port_v4.unwrap(), d.port_v6.unwrap());
            assert_eq!(v6, v4 + 1);
        }
    }

    #[test]
    fn level_name_rules() {
        assert!(validate_level_name("Bedrock level").is_ok());
        assert!(validate_level_name("월드 1").is_ok());
        assert!(validate_level_name("").is_err());
        assert!(validate_level_name("a/b").is_err());
        assert!(validate_level_name(".hidden").is_err());
    }
}
