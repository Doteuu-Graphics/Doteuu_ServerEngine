//! 엔진 전역 설정 `config.toml`

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::{CoreError, CoreResult, util::write_atomic};

pub const CONFIG_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineConfig {
    #[serde(default = "schema_v1")]
    pub schema_version: u32,
    #[serde(default)]
    pub api: ApiConfig,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiConfig {
    /// 고정 포트. 없으면 셸 기본값 (데스크톱 배포: 임의 포트, Headless: 25580)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
}

fn schema_v1() -> u32 {
    CONFIG_SCHEMA_VERSION
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            api: ApiConfig::default(),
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
