//! 설치된 자바 런타임 보기·정리
//!
//! 서버를 만들거나 업데이트할 때 엔진이 Temurin JRE를 `runtimes/java/<주 버전>`에 설치한다. 서버를 지우거나
//! 새 버전으로 옮기면 아무도 쓰지 않는 런타임이 남는다(하나에 수십~수백 MB). 쓰는 서버가 없는 것만 지운다.
//! 나중에 그 버전이 필요하면 서버 시작·복원·업데이트 때 엔진이 다시 받는다.

use std::path::Path;

use serde::Serialize;

use super::Engine;
use crate::{
    CoreError, CoreResult, Principal,
    authz::{Access, authorize},
    provision::java,
    util::BackgroundPriority,
};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledRuntime {
    /// 자바 주 버전 (21, 25 …)
    pub major: u32,
    /// 설치된 Temurin 버전
    pub version: Option<String>,
    /// 폴더 크기
    pub bytes: u64,
    /// 이 버전을 쓰는 서버 이름
    pub used_by: Vec<String>,
}

fn dir_size(path: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else { return 0 };
    entries
        .flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => dir_size(&e.path()),
            Ok(t) if t.is_file() => e.metadata().map(|m| m.len()).unwrap_or(0),
            _ => 0,
        })
        .sum()
}

impl Engine {
    fn runtime_users(&self, major: u32) -> Vec<String> {
        let instances = self.instances.read().expect("instances lock");
        let mut names: Vec<String> = instances
            .values()
            .filter(|r| r.manifest.java.as_ref().is_some_and(|j| j.major == major))
            .map(|r| r.manifest.name.clone())
            .collect();
        names.sort();
        names
    }

    /// `runtimes/java` 아래 설치를 마친 런타임들 (작은 버전부터)
    pub fn java_runtimes(&self, who: &Principal) -> CoreResult<Vec<InstalledRuntime>> {
        authorize(who, Access::Read)?;
        let root = self.data_root.java_runtimes_dir();
        let _low = BackgroundPriority::enter();
        let mut out: Vec<InstalledRuntime> = std::fs::read_dir(&root)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let major: u32 = e.file_name().to_str()?.parse().ok()?;
                let home = e.path();
                if !java::runtime_installed(&home) {
                    return None;
                }
                let version = std::fs::read(home.join(java::RUNTIME_MARKER))
                    .ok()
                    .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                    .and_then(|v| v["version"].as_str().map(str::to_owned));
                Some(InstalledRuntime { major, version, bytes: dir_size(&home), used_by: self.runtime_users(major) })
            })
            .collect();
        out.sort_by_key(|r| r.major);
        Ok(out)
    }

    /// 아무 서버도 쓰지 않는 런타임을 지운다. 사람만.
    pub fn remove_java_runtime(&self, who: &Principal, major: u32) -> CoreResult<Vec<InstalledRuntime>> {
        authorize(who, Access::Admin)?;
        if !who.is_human() {
            return Err(CoreError::PermissionDenied);
        }
        let users = self.runtime_users(major);
        if !users.is_empty() {
            return Err(CoreError::Conflict(format!("Java {major} is used by {}", users.join(", "))));
        }
        let home = java::java_home(&self.data_root.java_runtimes_dir(), major);
        if !home.is_dir() {
            return Err(CoreError::InvalidInput(format!("Java {major} is not installed")));
        }
        {
            let _low = BackgroundPriority::enter();
            std::fs::remove_dir_all(&home).map_err(|e| CoreError::io(&home, e))?;
        }
        tracing::info!("removed unused Java {major} runtime");
        self.java_runtimes(who)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::{
        DataRoot, DataRootMode,
        instance::{INSTANCE_FILE, InstanceManifest, JavaConfig, ServerKind, Source, SourceType},
    };

    #[test]
    fn only_unused_runtimes_are_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let root = DataRoot::at(tmp.path().join("dse"), DataRootMode::Custom);
        root.ensure_layout().unwrap();
        for major in [21u32, 25] {
            let home = java::java_home(&root.java_runtimes_dir(), major);
            std::fs::create_dir_all(home.join("bin")).unwrap();
            std::fs::write(home.join("bin").join(if cfg!(windows) { "java.exe" } else { "java" }), vec![0u8; 1000]).unwrap();
            std::fs::write(home.join(java::RUNTIME_MARKER), format!(r#"{{"version":"{major}.0.1+1"}}"#)).unwrap();
        }
        let source = Source { source_type: SourceType::Vanilla, channel: None, version: None, software: None, build: None };
        let mut m = InstanceManifest::new("lobby", ServerKind::Java, source).unwrap();
        m.java = Some(JavaConfig { major: 25, memory_mb: 2048, flags: Vec::new(), extra_args: Vec::new(), port: None });
        let dir = root.instances_dir().join(m.id.as_str());
        std::fs::create_dir_all(&dir).unwrap();
        m.save(&dir.join(INSTANCE_FILE)).unwrap();
        let engine = Arc::new(Engine::open(root).unwrap());
        let who = Principal::LocalUi;

        let list = engine.java_runtimes(&who).unwrap();
        assert_eq!(list.iter().map(|r| r.major).collect::<Vec<_>>(), [21, 25]);
        assert_eq!(list[1].used_by, ["lobby"]);
        assert!(list[0].bytes >= 1000);
        assert!(matches!(engine.remove_java_runtime(&who, 25), Err(CoreError::Conflict(_))));
        let left = engine.remove_java_runtime(&who, 21).unwrap();
        assert_eq!(left.iter().map(|r| r.major).collect::<Vec<_>>(), [25]);
        assert!(engine.remove_java_runtime(&who, 17).is_err());
    }
}
