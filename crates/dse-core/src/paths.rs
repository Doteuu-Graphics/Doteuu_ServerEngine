//! DataRoot: DSE 데이터 최상위 폴더 결정과 하위 경로. (ARCHITECTURE.md §5)

use std::{
    io,
    path::{Path, PathBuf},
};

use serde::Serialize;

/// 실행 파일 옆에 이 파일이 있으면 포터블 모드
pub const PORTABLE_MARKER: &str = "portable";
/// 포터블 모드의 데이터 폴더 이름 (실행 파일 옆). 이 폴더가 이미 있어도 포터블 모드
pub const PORTABLE_DATA_DIR: &str = "data";
/// 데이터 폴더를 강제로 지정하는 환경 변수 (개발·테스트·서비스 구성용)
pub const DATA_DIR_ENV: &str = "DSE_DATA_DIR";

const APP_DIR_NAME: &str = "DoteuuServerEngine";
#[cfg(all(unix, not(target_os = "macos")))]
const APP_DIR_NAME_XDG: &str = "doteuu-server-engine";

/// DataRoot가 결정된 방식
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DataRootMode {
    /// 실행 파일 옆 `data/`
    Portable,
    /// OS 표준 사용자 데이터 경로
    Installed,
    /// 인자 또는 환경 변수로 지정
    Custom,
}

/// DSE 데이터 최상위 폴더
#[derive(Debug, Clone)]
pub struct DataRoot {
    root: PathBuf,
    mode: DataRootMode,
}

impl DataRoot {
    pub fn at(root: impl Into<PathBuf>, mode: DataRootMode) -> Self {
        Self {
            root: root.into(),
            mode,
        }
    }

    /// 실행 환경에서 DataRoot를 결정한다.
    ///
    /// 우선순위: ① `explicit`(예: `--data-dir`) ② 환경 변수 `DSE_DATA_DIR`
    /// ③ 포터블(실행 파일 옆 `portable` 파일 또는 `data/` 폴더) ④ OS 표준 경로
    pub fn detect(explicit: Option<PathBuf>) -> io::Result<Self> {
        if let Some(dir) = explicit {
            return Ok(Self::at(dir, DataRootMode::Custom));
        }
        if let Some(dir) = std::env::var_os(DATA_DIR_ENV).filter(|v| !v.is_empty()) {
            return Ok(Self::at(dir, DataRootMode::Custom));
        }
        let exe = std::env::current_exe()?;
        Self::resolve(exe.parent(), os_data_dir())
    }

    /// ③④ 단계의 순수 판정 (테스트용으로 분리)
    pub fn resolve(exe_dir: Option<&Path>, os_dir: Option<PathBuf>) -> io::Result<Self> {
        if let Some(dir) = exe_dir
            && (dir.join(PORTABLE_MARKER).is_file() || dir.join(PORTABLE_DATA_DIR).is_dir())
        {
            return Ok(Self::at(dir.join(PORTABLE_DATA_DIR), DataRootMode::Portable));
        }
        os_dir
            .map(|dir| Self::at(dir, DataRootMode::Installed))
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("cannot determine the data directory; set {DATA_DIR_ENV}"),
                )
            })
    }

    pub fn path(&self) -> &Path {
        &self.root
    }

    pub fn mode(&self) -> DataRootMode {
        self.mode
    }

    pub fn config_file(&self) -> PathBuf {
        self.root.join("config.toml")
    }

    pub fn auth_file(&self) -> PathBuf {
        self.root.join("auth.toml")
    }

    pub fn instances_dir(&self) -> PathBuf {
        self.root.join("instances")
    }

    pub fn backups_dir(&self) -> PathBuf {
        self.root.join("backups")
    }

    pub fn downloads_dir(&self) -> PathBuf {
        self.root.join("cache").join("downloads")
    }

    /// 외부 서비스에서 받은 스킨 (다시 받을 수 있는 캐시)
    pub fn skins_cache_dir(&self) -> PathBuf {
        self.root.join("cache").join("skins")
    }

    pub fn java_runtimes_dir(&self) -> PathBuf {
        self.root.join("runtimes").join("java")
    }

    /// 공유 데이터베이스(MariaDB)의 데이터·설정·덤프
    pub fn database_dir(&self) -> PathBuf {
        self.root.join("database")
    }

    pub fn mariadb_runtimes_dir(&self) -> PathBuf {
        self.root.join("runtimes").join("mariadb")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }

    pub fn audit_dir(&self) -> PathBuf {
        self.root.join("audit")
    }

    /// 기본 폴더 구조 생성 (이미 있으면 그대로)
    pub fn ensure_layout(&self) -> io::Result<()> {
        for dir in [
            self.root.clone(),
            self.instances_dir(),
            self.backups_dir(),
            self.downloads_dir(),
            self.logs_dir(),
        ] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }
}

/// OS 표준 사용자 데이터 경로
fn os_data_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join(APP_DIR_NAME))
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").map(|h| {
            PathBuf::from(h)
                .join("Library")
                .join("Application Support")
                .join(APP_DIR_NAME)
        })
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("share")))
            .map(|base| base.join(APP_DIR_NAME_XDG))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_marker_file_selects_portable() {
        let exe = tempfile::tempdir().unwrap();
        std::fs::write(exe.path().join(PORTABLE_MARKER), "").unwrap();
        let root = DataRoot::resolve(Some(exe.path()), Some("/os".into())).unwrap();
        assert_eq!(root.mode(), DataRootMode::Portable);
        assert_eq!(root.path(), exe.path().join(PORTABLE_DATA_DIR));
    }

    #[test]
    fn existing_data_dir_selects_portable() {
        let exe = tempfile::tempdir().unwrap();
        std::fs::create_dir(exe.path().join(PORTABLE_DATA_DIR)).unwrap();
        let root = DataRoot::resolve(Some(exe.path()), Some("/os".into())).unwrap();
        assert_eq!(root.mode(), DataRootMode::Portable);
    }

    #[test]
    fn otherwise_os_dir_is_used() {
        let exe = tempfile::tempdir().unwrap();
        let root = DataRoot::resolve(Some(exe.path()), Some("/os/dse".into())).unwrap();
        assert_eq!(root.mode(), DataRootMode::Installed);
        assert_eq!(root.path(), Path::new("/os/dse"));
    }

    #[test]
    fn no_os_dir_is_an_error() {
        let exe = tempfile::tempdir().unwrap();
        assert!(DataRoot::resolve(Some(exe.path()), None).is_err());
    }

    #[test]
    fn ensure_layout_creates_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let root = DataRoot::at(tmp.path().join("dse"), DataRootMode::Custom);
        root.ensure_layout().unwrap();
        assert!(root.instances_dir().is_dir());
        assert!(root.downloads_dir().is_dir());
        assert!(root.backups_dir().is_dir());
    }
}
