//! 엔진 전역 설정 `config.toml`

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::{
    CoreError, CoreResult,
    provision::ports::{DEFAULT_PORT_BLOCK, PortBlock},
    util::write_atomic,
};

pub const CONFIG_SCHEMA_VERSION: u32 = 1;
/// 엔진 관리 API 기본 포트. 인터넷에 공개하면 안 된다.
pub const DEFAULT_API_PORT: u16 = 25580;
/// 다른 기기의 브라우저가 접속하는 포트 (원격 접속을 켰을 때만 연다)
pub const DEFAULT_REMOTE_PORT: u16 = 25581;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineConfig {
    #[serde(default = "schema_v1")]
    pub schema_version: u32,
    #[serde(default)]
    pub api: ApiConfig,
    #[serde(default)]
    pub network: NetworkConfig,
    #[serde(default)]
    pub ui: UiPreferences,
    #[serde(default)]
    pub skins: SkinConfig,
    #[serde(default)]
    pub update: UpdateConfig,
    #[serde(default)]
    pub remote: RemoteConfig,
}

/// 다른 기기의 브라우저로 관리하기 (M4). 기본은 꺼짐.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_remote_port")]
    pub port: u16,
    /// 같은 네트워크·Tailscale뿐 아니라 인터넷에서 온 접속도 받는다 (HTTPS만)
    #[serde(default)]
    pub internet: bool,
}

impl Default for RemoteConfig {
    fn default() -> Self {
        Self { enabled: false, port: DEFAULT_REMOTE_PORT, internet: false }
    }
}

fn default_remote_port() -> u16 {
    DEFAULT_REMOTE_PORT
}

/// 엔진 자체 업데이트 (GitHub 릴리스)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateConfig {
    /// 켜져 있는 동안 12시간마다 새 판을 확인한다
    #[serde(default = "default_true")]
    pub auto_check: bool,
    /// 시험판(pre-release)도 받는다
    #[serde(default)]
    pub prerelease: bool,
}

impl Default for UpdateConfig {
    fn default() -> Self {
        Self { auto_check: true, prerelease: false }
    }
}

fn default_true() -> bool {
    true
}

/// 스킨을 물어볼 외부 서비스. XUID를 제3자에게 보내므로 기본은 사용 안 함이다 (D-033, D-040).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SkinProvider {
    #[default]
    None,
    Geyser,
    McApi,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkinConfig {
    #[serde(default)]
    pub provider: SkinProvider,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiConfig {
    /// 고정 포트. 없으면 셸 기본값 (데스크톱 배포: 임의 포트, Headless: 25580)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
}

/// 화면 테마
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

/// 서버 목록 보기 방식
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ServerListView {
    #[default]
    List,
    Card,
    Icon,
}

/// 플레이어 목록 보기 방식
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlayerListView {
    #[default]
    List,
    Gallery,
    Table,
}

/// 데스크톱 앱 창을 닫았을 때 (M2-8)
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CloseAction {
    /// 서버가 실행 중일 때만 트레이에 남고, 아니면 앱을 끝낸다
    #[default]
    WhenRunning,
    /// 항상 트레이에 남는다 (예약 백업이 계속 돈다)
    Tray,
    /// 앱을 끝낸다 (실행 중인 서버는 저장·정상 종료)
    Quit,
}

/// 화면 환경설정
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiPreferences {
    #[serde(default)]
    pub theme: ThemePreference,
    #[serde(default)]
    pub server_view: ServerListView,
    #[serde(default)]
    pub player_view: PlayerListView,
    #[serde(default)]
    pub close_action: CloseAction,
}

/// 외부 접속 설정 (M1.5)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkConfig {
    /// 새 서버 포트를 고르는 묶음의 시작
    #[serde(default = "default_block_start")]
    pub port_block_start: u16,
    /// 묶음의 끝 (포함)
    #[serde(default = "default_block_end")]
    pub port_block_end: u16,
    /// 사용자가 공유기에 이 묶음을 포워딩했다고 확인함
    #[serde(default)]
    pub block_forwarded: bool,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            port_block_start: default_block_start(),
            port_block_end: default_block_end(),
            block_forwarded: false,
        }
    }
}

impl NetworkConfig {
    /// 설정된 포트 묶음. 값이 잘못되면 기본 묶음을 쓴다.
    pub fn port_block(&self) -> PortBlock {
        PortBlock::new(self.port_block_start, self.port_block_end).unwrap_or_else(|| {
            tracing::warn!(
                "invalid port block {}-{}; using the default",
                self.port_block_start,
                self.port_block_end
            );
            DEFAULT_PORT_BLOCK
        })
    }
}

fn default_block_start() -> u16 {
    DEFAULT_PORT_BLOCK.start
}

fn default_block_end() -> u16 {
    DEFAULT_PORT_BLOCK.end
}

fn schema_v1() -> u32 {
    CONFIG_SCHEMA_VERSION
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            api: ApiConfig::default(),
            network: NetworkConfig::default(),
            ui: UiPreferences::default(),
            skins: SkinConfig::default(),
            update: UpdateConfig::default(),
            remote: RemoteConfig::default(),
        }
    }
}

impl EngineConfig {
    /// 파일이 있으면 읽고, 없으면 기본값으로 만들어 저장한다.
    pub fn load_or_create(path: &Path) -> CoreResult<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).map_err(|e| CoreError::InvalidFile {
                path: path.to_owned(),
                message: e.to_string(),
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let config = Self::default();
                config.save(path)?;
                Ok(config)
            }
            Err(e) => Err(CoreError::io(path, e)),
        }
    }

    pub fn save(&self, path: &Path) -> CoreResult<()> {
        let text = toml::to_string_pretty(self).expect("config serializes");
        write_atomic(path, text.as_bytes()).map_err(|e| CoreError::io(path, e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_default_then_reads_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let created = EngineConfig::load_or_create(&path).unwrap();
        assert!(path.is_file());
        assert_eq!(EngineConfig::load_or_create(&path).unwrap(), created);
    }

    #[test]
    fn reads_port() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[api]\nport = 25581\n").unwrap();
        let config = EngineConfig::load_or_create(&path).unwrap();
        assert_eq!(config.api.port, Some(25581));
        assert_eq!(config.schema_version, CONFIG_SCHEMA_VERSION);
    }

    #[test]
    fn port_block_defaults_and_overrides() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        // 이전 버전 설정 파일에는 [network]가 없다
        std::fs::write(&path, "[api]\n").unwrap();
        let old = EngineConfig::load_or_create(&path).unwrap();
        assert_eq!(old.network.port_block(), DEFAULT_PORT_BLOCK);

        std::fs::write(&path, "[network]\nport_block_start = 20000\nport_block_end = 20009\n").unwrap();
        let custom = EngineConfig::load_or_create(&path).unwrap();
        assert_eq!(custom.network.port_block().capacity(), 5);

        std::fs::write(&path, "[network]\nport_block_start = 80\nport_block_end = 90\n").unwrap();
        let invalid = EngineConfig::load_or_create(&path).unwrap();
        assert_eq!(invalid.network.port_block(), DEFAULT_PORT_BLOCK);
    }

    #[test]
    fn broken_file_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "api = [[[").unwrap();
        assert!(matches!(
            EngineConfig::load_or_create(&path),
            Err(CoreError::InvalidFile { .. })
        ));
    }
}
