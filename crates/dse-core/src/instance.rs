//! 인스턴스 모델: `instances/<id>/instance.toml` (ARCHITECTURE.md §6)
//!
//! 실제 서버 파일은 `instances/<id>/server/`에 순정 구조 그대로 둔다.

use std::{fmt, path::Path};

use serde::{Deserialize, Serialize};

use crate::{
    CoreError, CoreResult,
    maintenance::MaintenancePlan,
    util::{is_ulid, new_ulid, now_rfc3339, write_atomic},
};

/// 인스턴스 메타데이터 파일 이름
pub const INSTANCE_FILE: &str = "instance.toml";
/// 실제 마인크래프트 서버 폴더 이름
pub const SERVER_DIR: &str = "server";
pub const INSTANCE_SCHEMA_VERSION: u32 = 1;
/// 서버 이름 최대 길이 (문자 수)
pub const MAX_NAME_CHARS: usize = 32;

/// 인스턴스 ID (ULID). 폴더 이름으로도 쓰이므로 형식을 엄격히 검사한다 (경로 조작 방지).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct InstanceId(String);

impl InstanceId {
    pub fn generate() -> Self {
        Self(new_ulid())
    }

    pub fn parse(s: &str) -> CoreResult<Self> {
        if is_ulid(s) {
            Ok(Self(s.to_owned()))
        } else {
            Err(CoreError::InvalidInput(format!("invalid instance id: {s:?}")))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for InstanceId {
    type Error = CoreError;
    fn try_from(s: String) -> CoreResult<Self> {
        Self::parse(&s)
    }
}

impl From<InstanceId> for String {
    fn from(id: InstanceId) -> Self {
        id.0
    }
}

impl fmt::Display for InstanceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ServerKind {
    Bedrock,
    Java,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceType {
    /// 공식 서버 자동 설치
    Vanilla,
    /// 사용자가 제공한 서버 파일 (Paper 등)
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Release,
    Preview,
}

/// 자바 서버 소프트웨어 (M6). 모두 공식 API에서 자동 설치한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JavaSoftware {
    /// Mojang 공식 서버
    Vanilla,
    /// PaperMC Paper (플러그인)
    Paper,
    /// PaperMC Velocity (프록시)
    Velocity,
    /// Fabric 모드 서버 (공식 설치 파일)
    Fabric,
    /// NeoForge 모드 서버 (공식 설치 파일)
    #[serde(rename = "neoforge")]
    NeoForge,
    /// Minecraft Forge 모드 서버 (공식 설치 파일)
    Forge,
}

impl JavaSoftware {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Vanilla => "vanilla",
            Self::Paper => "paper",
            Self::Velocity => "velocity",
            Self::Fabric => "fabric",
            Self::NeoForge => "neoforge",
            Self::Forge => "forge",
        }
    }

    /// 프록시는 월드·플레이어 데이터·EULA가 없다
    pub fn is_proxy(self) -> bool {
        self == Self::Velocity
    }

    /// 모드 로더 서버 — `mods/`를 쓰고, 공식 설치 파일로 설치한다.
    /// 이때 [`Source::build`]는 로더 버전이다 (`0.20.1`, `26.3.0.119`, `66.1.9`).
    pub fn is_mod_server(self) -> bool {
        matches!(self, Self::Fabric | Self::NeoForge | Self::Forge)
    }

    /// 플러그인·모드 폴더 (바닐라는 없다)
    pub fn addon_dir(self) -> Option<&'static str> {
        match self {
            Self::Vanilla => None,
            Self::Paper | Self::Velocity => Some("plugins"),
            Self::Fabric | Self::NeoForge | Self::Forge => Some("mods"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    #[serde(rename = "type")]
    pub source_type: SourceType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<Channel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// 자바 서버 소프트웨어 (베드락은 없음)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub software: Option<JavaSoftware>,
    /// Paper·Velocity 빌드 번호. 모드 서버는 로더 버전.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
}

impl Source {
    /// 베드락 공식 서버
    pub fn bedrock(channel: Channel) -> Self {
        Self {
            source_type: SourceType::Vanilla,
            channel: Some(channel),
            version: None,
            software: None,
            build: None,
        }
    }
}

/// 네트워크(Velocity 프록시 + 서버들)에서의 역할 (M6-d)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NetworkRole {
    Proxy,
    Server,
}

/// 이 인스턴스가 속한 네트워크 (M6 명세 §12)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkMember {
    /// 네트워크 ID (ULID)
    pub id: String,
    /// 네트워크 이름 (화면 표시)
    pub name: String,
    pub role: NetworkRole,
    /// 서버의 Velocity 이름 (`lobby` 등). 프록시는 없음.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

/// 자바 서버 실행 설정 (M6 명세 §4)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaConfig {
    /// 자바 메이저 버전 (`runtimes/java/<major>/`)
    pub major: u32,
    /// 힙 크기 (MiB). `-Xms`와 `-Xmx`에 같이 쓴다.
    pub memory_mb: u32,
    /// 생성할 때 받은 권장 JVM 플래그
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flags: Vec<String>,
    /// 사용자가 더한 JVM 인자
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_args: Vec<String>,
    /// 프록시(Velocity)의 bind 포트. 서버는 `server.properties`의 `server-port`를 쓴다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunConfig {
    #[serde(default)]
    pub auto_start: bool,
    #[serde(default = "default_true")]
    pub restart_on_crash: bool,
    #[serde(default = "default_max_restarts")]
    pub max_restarts: u32,
}

impl Default for RunConfig {
    fn default() -> Self {
        Self {
            auto_start: false,
            restart_on_crash: true,
            max_restarts: default_max_restarts(),
        }
    }
}

/// 사용자가 직접 EULA에 동의한 기록 (자동 동의 금지, 에이전트 대리 동의 불가)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EulaConsent {
    pub accepted: bool,
    pub accepted_at: String,
}

/// 자동 백업 예약과 보관 정책 (M3-3, D-053). 보관 정책은 예약 백업에만 적용한다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupPolicy {
    /// `off`, `hourly`(`every_hours`마다), `daily`(`at_minutes`), `weekly`(`weekday`의 `at_minutes`)
    #[serde(default = "default_schedule")]
    pub schedule: String,
    #[serde(default = "default_every_hours")]
    pub every_hours: u32,
    /// 하루 중 시각 (자정부터 분, `utc_offset_minutes` 기준 지역 시각)
    #[serde(default = "default_at_minutes")]
    pub at_minutes: u32,
    /// 0=월요일 … 6=일요일
    #[serde(default)]
    pub weekday: u8,
    /// 예약을 저장한 화면의 시간대 (분)
    #[serde(default)]
    pub utc_offset_minutes: i32,
    /// 예약 백업을 최근 몇 개까지 남길지
    #[serde(default = "default_keep_last")]
    pub keep_last: u32,
    /// 그 밖에 최근 N일은 하루에 하나씩 더 남긴다
    #[serde(default)]
    pub keep_daily: u32,
    /// 그 밖에 최근 N주는 한 주에 하나씩 더 남긴다
    #[serde(default)]
    pub keep_weekly: u32,
    /// 마지막 예약 백업 뒤 접속한 플레이어도 없고 월드 파일도 그대로면 건너뛴다
    #[serde(default = "default_true")]
    pub skip_unchanged: bool,
    /// 엔진이 꺼져 있어 놓친 예약은 다음 시작 때 한 번 실행한다
    #[serde(default = "default_true")]
    pub catch_up: bool,
    /// 서버 프로그램까지 넣는다
    #[serde(default)]
    pub include_server_software: bool,
    /// 예약 백업을 Google Drive에도 올린다 (암호화, D-056)
    #[serde(default)]
    pub cloud_upload: bool,
    /// Google Drive에 남길 예약 백업 수
    #[serde(default = "default_cloud_keep_last")]
    pub cloud_keep_last: u32,
    /// 예약을 켜거나 바꾼 시각 (유닉스 초) — 첫 실행 시각의 기준
    #[serde(default)]
    pub since: Option<u64>,
    /// 마지막 예약 실행 시각 (유닉스 초, 건너뜀 포함)
    #[serde(default)]
    pub last_run: Option<u64>,
    /// 마지막 예약 실행 결과: `ok`, `skipped`, `failed`
    #[serde(default)]
    pub last_result: Option<String>,
    /// 마지막 예약 백업 때 월드 파일 지문 (건너뛰기 판단)
    #[serde(default)]
    pub last_signature: Option<u64>,
}

/// 월드 주기 초기화 예약 (야생 서버). 시각은 유닉스 초, 예약 시각은 `utc_offset_minutes` 기준 지역 시각.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct WorldResetPolicy {
    /// `off`, `weekly`(`every_weeks`주마다 `weekday`), `monthly`(매달 `day_of_month`)
    #[serde(default = "default_schedule")]
    pub schedule: String,
    /// 0=월요일 … 6=일요일
    #[serde(default)]
    pub weekday: u8,
    #[serde(default = "default_every_weeks")]
    pub every_weeks: u32,
    /// 1~28일 (모든 달에 있는 날)
    #[serde(default = "default_day_of_month")]
    pub day_of_month: u8,
    #[serde(default = "default_reset_at")]
    pub at_minutes: u32,
    #[serde(default)]
    pub utc_offset_minutes: i32,
    /// `random`(새 시드), `keep`(같은 시드로 새로 생성), `fixed`(`fixed_seed`)
    #[serde(default = "default_seed_mode")]
    pub seed: String,
    #[serde(default)]
    pub fixed_seed: String,
    /// 실행 중이면 초기화 몇 분 전에 게임 안에 알릴지 (큰 것부터)
    #[serde(default = "default_warn_minutes")]
    pub warn_minutes: Vec<u32>,
    /// 치운 예전 월드를 몇 개까지 남길지 (0이면 백업만 남기고 지운다)
    #[serde(default = "default_keep_old_worlds")]
    pub keep_old_worlds: u32,
    /// 예약을 켜거나 바꾼 시각 — 첫 실행의 기준
    #[serde(default)]
    pub since: Option<u64>,
    /// 마지막 초기화 시각 (예약·직접 실행 모두)
    #[serde(default)]
    pub last_run: Option<u64>,
    /// `ok`, `failed`
    #[serde(default)]
    pub last_result: Option<String>,
    /// 마지막 초기화에 쓴 시드
    #[serde(default)]
    pub last_seed: Option<String>,
}

fn default_every_weeks() -> u32 {
    1
}

fn default_day_of_month() -> u8 {
    1
}

fn default_reset_at() -> u32 {
    6 * 60
}

fn default_seed_mode() -> String {
    "random".into()
}

fn default_warn_minutes() -> Vec<u32> {
    vec![10, 5, 1]
}

fn default_keep_old_worlds() -> u32 {
    1
}

impl Default for WorldResetPolicy {
    fn default() -> Self {
        Self {
            schedule: default_schedule(),
            weekday: 0,
            every_weeks: default_every_weeks(),
            day_of_month: default_day_of_month(),
            at_minutes: default_reset_at(),
            utc_offset_minutes: 0,
            seed: default_seed_mode(),
            fixed_seed: String::new(),
            warn_minutes: default_warn_minutes(),
            keep_old_worlds: default_keep_old_worlds(),
            since: None,
            last_run: None,
            last_result: None,
            last_seed: None,
        }
    }
}

/// 예약 재시작. 실행 중일 때만 게임 안 예고 뒤 저장·정지·시작한다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct RestartSchedule {
    /// `off`, `daily`, `weekly`
    #[serde(default = "default_schedule")]
    pub schedule: String,
    #[serde(default)]
    pub weekday: u8,
    #[serde(default = "default_restart_at")]
    pub at_minutes: u32,
    #[serde(default)]
    pub utc_offset_minutes: i32,
    #[serde(default = "default_restart_warn")]
    pub warn_minutes: Vec<u32>,
    #[serde(default)]
    pub since: Option<u64>,
    #[serde(default)]
    pub last_run: Option<u64>,
    /// `ok`, `skipped`(꺼져 있었음), `failed`
    #[serde(default)]
    pub last_result: Option<String>,
}

fn default_restart_at() -> u32 {
    5 * 60
}

fn default_restart_warn() -> Vec<u32> {
    vec![5, 1]
}

impl Default for RestartSchedule {
    fn default() -> Self {
        Self {
            schedule: default_schedule(),
            weekday: 0,
            at_minutes: default_restart_at(),
            utc_offset_minutes: 0,
            warn_minutes: default_restart_warn(),
            since: None,
            last_run: None,
            last_result: None,
        }
    }
}

impl RestartSchedule {
    pub fn is_unused(&self) -> bool {
        *self == Self::default()
    }
}

impl WorldResetPolicy {
    /// 한 번도 쓰지 않았으면 `instance.toml`에 적지 않는다
    pub fn is_unused(&self) -> bool {
        *self == Self::default()
    }
}

impl Default for BackupPolicy {
    fn default() -> Self {
        Self {
            schedule: default_schedule(),
            every_hours: default_every_hours(),
            at_minutes: default_at_minutes(),
            weekday: 0,
            utc_offset_minutes: 0,
            keep_last: default_keep_last(),
            keep_daily: 0,
            keep_weekly: 0,
            skip_unchanged: true,
            catch_up: true,
            include_server_software: false,
            cloud_upload: false,
            cloud_keep_last: default_cloud_keep_last(),
            since: None,
            last_run: None,
            last_result: None,
            last_signature: None,
        }
    }
}

/// 이 서버에 접속한 적 있는 플레이어. `permissions.json`은 XUID만 담아 이름을 보여 주려면 필요하다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownPlayer {
    pub name: String,
    pub xuid: String,
}

/// 엔진이 관리하는 밴 (BDS에는 밴 명령이 없다, D-032)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BanEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xuid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// 유닉스 시각 (초)
    pub banned_at: u64,
    /// 없으면 영구
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
}

/// 활동 수집 애드온 설정 (D-030)
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectorConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub categories: Vec<String>,
    /// 켜기 전의 콘솔 출력 설정. 끌 때 되돌린다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_console_output: Option<String>,
    /// 사람이 업적 영향 안내를 확인한 시각
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk_accepted_at: Option<String>,
}

impl CollectorConfig {
    fn is_unset(&self) -> bool {
        *self == Self::default()
    }
}

/// 디스코드 웹훅 하나 (M2.6-4). 주소는 비밀값이라 여기 두지 않고 `secrets.bin`에 둔다 (D-035).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscordWebhook {
    pub id: String,
    pub name: String,
    /// 보낼 이벤트 분류
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
    /// 디스코드가 웹훅을 찾지 못해 멈춘 이유 (주소를 다시 넣으면 풀린다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub broken: Option<String>,
    pub created_at: String,
}

fn enabled_by_default() -> bool {
    true
}

/// 이벤트 분류별 저장·화면 표시 (M2.6-3). 없으면 기본값을 쓴다.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventSettings {
    /// 내구 로그에 저장하는 분류
    #[serde(default)]
    pub record: Vec<String>,
    /// 이벤트 메뉴에 보여 주는 분류
    #[serde(default)]
    pub show: Vec<String>,
}

/// `instance.toml` 내용
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstanceManifest {
    #[serde(default = "schema_v1")]
    pub schema_version: u32,
    pub id: InstanceId,
    pub name: String,
    pub kind: ServerKind,
    pub created_at: String,
    pub source: Source,
    #[serde(default)]
    pub run: RunConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eula: Option<EulaConsent>,
    #[serde(default)]
    pub backup: BackupPolicy,
    /// 월드 주기 초기화 (야생 서버)
    #[serde(default, skip_serializing_if = "WorldResetPolicy::is_unused")]
    pub world_reset: WorldResetPolicy,
    /// 예약 재시작
    #[serde(default, skip_serializing_if = "RestartSchedule::is_unused")]
    pub restart_schedule: RestartSchedule,
    /// 점검 계획 (자바 서버)
    #[serde(default, skip_serializing_if = "MaintenancePlan::is_unused")]
    pub maintenance: MaintenancePlan,
    /// 공유 데이터베이스에 연결한 플러그인 (`luckperms` 등). 서버를 시작할 때마다 설정을 맞춘다.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub database_links: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub known_players: Vec<KnownPlayer>,
    #[serde(default, skip_serializing_if = "CollectorConfig::is_unset")]
    pub collector: CollectorConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<EventSettings>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub discord: Vec<DiscordWebhook>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bans: Vec<BanEntry>,
    /// 자바 실행 설정 (자바 인스턴스만)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub java: Option<JavaConfig>,
    /// 속한 네트워크 (M6-d)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<NetworkMember>,
    /// 연결한 배포 (M7, docs/specs/M7_MANIFEST.md §2)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher: Option<PublisherLink>,
}

/// 퍼블리셔(또는 아무) 배포의 이 서버 자리 (M7)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublisherLink {
    /// `distribution.json` 주소 (https)
    pub distribution: String,
    /// `servers[].id`
    pub server: String,
    /// 네트워크면 `channels[].targets[].id` (C-6)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// 없으면 기본 채널
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    /// 사람이 허락한 받을 곳 호스트 (MANIFEST_V1 §2.8)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trusted_hosts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied: Option<AppliedManifest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppliedManifest {
    /// 적용한 서버 명세 파일의 대표 해시
    pub key: String,
    pub version: String,
    pub at: String,
}

impl InstanceManifest {
    /// 새 인스턴스 메타데이터 (ID·생성 시각 자동). 이름은 [`validate_name`]으로 검사한다.
    pub fn new(name: &str, kind: ServerKind, source: Source) -> CoreResult<Self> {
        Ok(Self {
            schema_version: INSTANCE_SCHEMA_VERSION,
            id: InstanceId::generate(),
            name: validate_name(name)?,
            kind,
            created_at: now_rfc3339(),
            source,
            run: RunConfig::default(),
            eula: None,
            backup: BackupPolicy::default(),
            world_reset: WorldResetPolicy::default(),
            restart_schedule: RestartSchedule::default(),
            maintenance: MaintenancePlan::default(),
            database_links: Vec::new(),
            known_players: Vec::new(),
            collector: CollectorConfig::default(),
            events: None,
            discord: Vec::new(),
            bans: Vec::new(),
            java: None,
            network: None,
            publisher: None,
        })
    }

    pub fn load(path: &Path) -> CoreResult<Self> {
        let text = std::fs::read_to_string(path).map_err(|e| CoreError::io(path, e))?;
        toml::from_str(&text).map_err(|e| CoreError::InvalidFile {
            path: path.to_owned(),
            message: e.to_string(),
        })
    }

    pub fn save(&self, path: &Path) -> CoreResult<()> {
        let text = toml::to_string_pretty(self).expect("manifest serializes");
        write_atomic(path, text.as_bytes()).map_err(|e| CoreError::io(path, e))
    }
}

/// 서버 이름 검사: 앞뒤 공백 제거, 1~32자, 제어 문자 금지
pub fn validate_name(name: &str) -> CoreResult<String> {
    let name = name.trim();
    let chars = name.chars().count();
    if chars == 0 || chars > MAX_NAME_CHARS {
        return Err(CoreError::InvalidInput(format!(
            "server name must be 1-{MAX_NAME_CHARS} characters"
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(CoreError::InvalidInput(
            "server name must not contain control characters".into(),
        ));
    }
    Ok(name.to_owned())
}

fn schema_v1() -> u32 {
    INSTANCE_SCHEMA_VERSION
}
fn default_true() -> bool {
    true
}
fn default_max_restarts() -> u32 {
    3
}
fn default_schedule() -> String {
    "off".into()
}
fn default_keep_last() -> u32 {
    10
}
fn default_every_hours() -> u32 {
    6
}
fn default_at_minutes() -> u32 {
    4 * 60
}
fn default_cloud_keep_last() -> u32 {
    7
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bedrock_source() -> Source {
        Source {
            source_type: SourceType::Vanilla,
            channel: Some(Channel::Release),
            version: Some("1.21.120.4".into()),
            software: None,
            build: None,
        }
    }

    #[test]
    fn manifest_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(INSTANCE_FILE);
        let mut m = InstanceManifest::new("  친구서버 ", ServerKind::Bedrock, bedrock_source()).unwrap();
        m.eula = Some(EulaConsent {
            accepted: true,
            accepted_at: now_rfc3339(),
        });
        m.save(&path).unwrap();
        let loaded = InstanceManifest::load(&path).unwrap();
        assert_eq!(loaded, m);
        assert_eq!(loaded.name, "친구서버");
    }

    #[test]
    fn minimal_manifest_gets_defaults() {
        let text = r#"
            id = "01JD0000000000000000000000"
            name = "test"
            kind = "bedrock"
            created_at = "2026-11-19T00:00:00Z"
            [source]
            type = "vanilla"
        "#;
        let m: InstanceManifest = toml::from_str(text).unwrap();
        assert_eq!(m.run, RunConfig::default());
        assert_eq!(m.backup.schedule, "off");
        assert!(m.eula.is_none());
    }

    #[test]
    fn rejects_path_like_ids() {
        let text = r#"
            id = "../../evil"
            name = "x"
            kind = "java"
            created_at = "2026-11-19T00:00:00Z"
            [source]
            type = "custom"
        "#;
        assert!(toml::from_str::<InstanceManifest>(text).is_err());
        assert!(InstanceId::parse("..\\evil").is_err());
    }

    #[test]
    fn name_validation() {
        assert!(validate_name("").is_err());
        assert!(validate_name("   ").is_err());
        assert!(validate_name(&"가".repeat(33)).is_err());
        assert!(validate_name("a\nb").is_err());
        assert_eq!(validate_name(&"가".repeat(32)).unwrap().chars().count(), 32);
    }
}
