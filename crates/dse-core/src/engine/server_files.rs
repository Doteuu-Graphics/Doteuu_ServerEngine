//! 서버 설정 파일 편집기 (운영 로드맵 R2·R6)
//!
//! 플러그인·서버 설정(`plugins/…`, `config/…`, 서버 폴더 바로 아래 설정 파일) 가운데 **글자 파일만** 보여 주고 고친다.
//! - 비밀 파일(`*.pem`, `forwarding.secret` 등)은 목록에도 없다.
//! - `server.properties`는 서버 설정 화면이, `eula.txt`·권한·월드 파일은 다른 화면이 다룬다.
//! - 저장하기 전 파일을 `file-edits/<시각>/<경로>`에 남기고(최근 30번), 다른 곳에서 바뀌었으면 저장하지 않는다.
//! - 배포 연결이 놓는 파일(enforce)은 다음 적용 때 덮일 수 있어 따로 표시한다.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::Engine;
use crate::{
    CoreError, CoreResult, InstanceId, Principal,
    authz::{Access, authorize},
    backup::is_safe_relative,
    instance::SERVER_DIR,
    provision::{manifest, properties},
    util::{BackgroundPriority, now_rfc3339, write_atomic},
};

/// 고칠 수 있는 글자 파일의 확장자
const TEXT_EXTENSIONS: &[&str] = &["yml", "yaml", "json", "toml", "properties", "txt", "conf", "cfg", "ini", "json5", "hocon", "lang", "mcmeta"];
/// 다른 화면이 다루거나 손대면 안 되는 파일
const OTHER_SCREENS: &[&str] = &[
    "server.properties",
    "eula.txt",
    "ops.json",
    "whitelist.json",
    "allowlist.json",
    "permissions.json",
    "banned-players.json",
    "banned-ips.json",
    "usercache.json",
    "config/paper-global.yml",
    "velocity.toml",
];
const MAX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_FILES: usize = 2000;
const MAX_DEPTH: usize = 6;
const HISTORY_DIR: &str = "file-edits";
const KEEP_HISTORY: usize = 30;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerFileEntry {
    /// 서버 폴더 기준 경로 (`/` 구분)
    pub path: String,
    pub size: u64,
    /// 연결한 배포가 놓은 파일 (다음 적용 때 덮일 수 있음)
    pub managed: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerFile {
    pub path: String,
    pub text: String,
    pub revision: String,
    pub managed: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveServerFile {
    pub path: String,
    pub text: String,
    /// 읽었을 때의 `revision` (그 뒤 바뀌었으면 거부)
    pub revision: String,
}

/// 목록에 보여도 되는 경로인지 (비밀·다른 화면·글자 파일 아님 제외)
pub(super) fn editable(path: &str) -> bool {
    if !is_safe_relative(path) || path.len() > 512 {
        return false;
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    if manifest::is_secret_name(name) || name.starts_with('.') || OTHER_SCREENS.contains(&path) {
        return false;
    }
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    if !TEXT_EXTENSIONS.contains(&ext.as_str()) {
        return false;
    }
    let first = path.split('/').next().unwrap_or("");
    // 서버 폴더 바로 아래 파일, plugins·config 아래만 (월드·로그·라이브러리는 아니다)
    !path.contains('/') || matches!(first, "plugins" | "config") && !path.starts_with("plugins/.paper-remapped/")
}

fn walk(root: &Path, rel: &str, depth: usize, out: &mut Vec<(String, u64)>) {
    if depth > MAX_DEPTH || out.len() >= MAX_FILES {
        return;
    }
    let Ok(entries) = std::fs::read_dir(root.join(rel)) else { return };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let Ok(name) = e.file_name().into_string() else { continue };
        let path = if rel.is_empty() { name } else { format!("{rel}/{name}") };
        let Ok(kind) = e.file_type() else { continue };
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            let first = path.split('/').next().unwrap_or("");
            if matches!(first, "plugins" | "config") && !path.starts_with("plugins/.paper-remapped") {
                walk(root, &path, depth + 1, out);
            }
        } else if editable(&path)
            && let Ok(meta) = e.metadata()
            && meta.len() <= MAX_FILE_BYTES
        {
            out.push((path, meta.len()));
        }
    }
}

/// `file-edits/` 아래 오래된 기록을 지운다 (이름이 시각이라 정렬하면 오래된 것이 앞)
fn prune_history(dir: &Path) {
    let mut names: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    names.sort();
    while names.len() > KEEP_HISTORY {
        let old = names.remove(0);
        let _ = std::fs::remove_dir_all(old);
    }
}

impl Engine {
    fn managed_paths(&self, id: &InstanceId) -> Vec<String> {
        self.manifest_state_paths(id)
    }

    fn server_file_path(&self, id: &InstanceId, path: &str) -> CoreResult<PathBuf> {
        if !editable(path) {
            return Err(CoreError::InvalidInput(format!("{path} is not a settings file that can be edited here")));
        }
        let full = self.instance_dir(id).join(SERVER_DIR).join(path);
        // 링크로 서버 폴더 밖을 가리키지 않게
        if std::fs::symlink_metadata(&full).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(CoreError::InvalidInput("links are not edited".into()));
        }
        Ok(full)
    }

    pub fn server_files(&self, who: &Principal, id: &InstanceId) -> CoreResult<Vec<ServerFileEntry>> {
        authorize(who, Access::Admin)?;
        self.ensure_exists(id)?;
        let root = self.instance_dir(id).join(SERVER_DIR);
        let mut found = Vec::new();
        walk(&root, "", 0, &mut found);
        let managed = self.managed_paths(id);
        Ok(found
            .into_iter()
            .map(|(path, size)| ServerFileEntry { managed: managed.contains(&path), path, size })
            .collect())
    }

    pub fn server_file(&self, who: &Principal, id: &InstanceId, path: &str) -> CoreResult<ServerFile> {
        authorize(who, Access::Admin)?;
        self.ensure_exists(id)?;
        let full = self.server_file_path(id, path)?;
        let bytes = std::fs::read(&full).map_err(|e| CoreError::io(&full, e))?;
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Err(CoreError::InvalidInput("the file is larger than 1MB".into()));
        }
        let text = String::from_utf8(bytes.clone()).map_err(|_| CoreError::InvalidInput("not a UTF-8 text file".into()))?;
        Ok(ServerFile {
            path: path.to_owned(),
            text,
            revision: properties::revision(&bytes),
            managed: self.managed_paths(id).iter().any(|p| p == path),
        })
    }

    /// 저장한다. 사람만 (설정 파일에는 비밀번호·권한이 들어 있을 수 있다).
    pub fn save_server_file(&self, who: &Principal, id: &InstanceId, req: SaveServerFile) -> CoreResult<ServerFile> {
        authorize(who, Access::Admin)?;
        if !who.is_human() {
            return Err(CoreError::PermissionDenied);
        }
        self.ensure_exists(id)?;
        if req.text.len() as u64 > MAX_FILE_BYTES {
            return Err(CoreError::InvalidInput("the file is larger than 1MB".into()));
        }
        let full = self.server_file_path(id, &req.path)?;
        let current = std::fs::read(&full).map_err(|e| CoreError::io(&full, e))?;
        if properties::revision(&current) != req.revision {
            return Err(CoreError::Conflict("the file changed since it was opened; open it again".into()));
        }
        // 고치기 전 내용을 남긴다
        let history = self.instance_dir(id).join(HISTORY_DIR);
        let kept = history.join(now_rfc3339().replace(':', "-")).join(&req.path);
        if let Some(parent) = kept.parent() {
            std::fs::create_dir_all(parent).map_err(|e| CoreError::io(parent, e))?;
        }
        std::fs::write(&kept, &current).map_err(|e| CoreError::io(&kept, e))?;
        let text = properties::with_newlines_of(&req.text, &String::from_utf8_lossy(&current));
        write_atomic(&full, text.as_bytes()).map_err(|e| CoreError::io(&full, e))?;
        {
            let _low = BackgroundPriority::enter();
            prune_history(&history);
        }
        self.admin_log(who, id, "files.save", json!({ "path": req.path }));
        self.server_file(who, id, &req.path)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::{
        DataRoot, DataRootMode,
        instance::{INSTANCE_FILE, InstanceManifest, ServerKind, Source, SourceType},
    };

    #[test]
    fn saves_with_a_revision_check_and_keeps_the_old_text() {
        let tmp = tempfile::tempdir().unwrap();
        let root = DataRoot::at(tmp.path().join("dse"), DataRootMode::Custom);
        root.ensure_layout().unwrap();
        let source = Source { source_type: SourceType::Vanilla, channel: None, version: None, software: None, build: None };
        let m = InstanceManifest::new("t", ServerKind::Java, source).unwrap();
        let dir = root.instances_dir().join(m.id.as_str());
        let server = dir.join(SERVER_DIR);
        std::fs::create_dir_all(server.join("plugins/Shop")).unwrap();
        m.save(&dir.join(INSTANCE_FILE)).unwrap();
        std::fs::write(server.join("plugins/Shop/config.yml"), "price: 1\r\n").unwrap();
        std::fs::write(server.join("plugins/Shop/key.pem"), "secret").unwrap();
        let engine = Arc::new(Engine::open(root).unwrap());
        let who = Principal::LocalUi;

        let list = engine.server_files(&who, &m.id).unwrap();
        assert_eq!(list.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["plugins/Shop/config.yml"]);
        let file = engine.server_file(&who, &m.id, "plugins/Shop/config.yml").unwrap();
        let saved = engine
            .save_server_file(&who, &m.id, SaveServerFile { path: file.path.clone(), text: "price: 2\n".into(), revision: file.revision.clone() })
            .unwrap();
        // the file's own line endings are kept
        assert_eq!(saved.text, "price: 2\r\n");
        // an old revision is refused, and the old text was kept
        let stale = SaveServerFile { path: file.path.clone(), text: "price: 3\n".into(), revision: file.revision };
        assert!(matches!(engine.save_server_file(&who, &m.id, stale), Err(CoreError::Conflict(_))));
        let kept: Vec<_> = std::fs::read_dir(dir.join(HISTORY_DIR)).unwrap().collect();
        assert_eq!(kept.len(), 1);
        assert!(engine.server_file(&who, &m.id, "plugins/Shop/key.pem").is_err());
        let agent = Principal::Agent { token_id: "t".into() };
        let req = SaveServerFile { path: saved.path, text: "x".into(), revision: saved.revision };
        assert!(engine.save_server_file(&agent, &m.id, req).is_err());
    }

    #[test]
    fn only_settings_text_files_are_editable() {
        for ok in ["bukkit.yml", "plugins/LuckPerms/config.yml", "config/paper-world-defaults.yml", "plugins/Shop/shops.json"] {
            assert!(editable(ok), "{ok}");
        }
        for no in [
            "server.properties",
            "eula.txt",
            "ops.json",
            "velocity.toml",
            "config/paper-global.yml",
            "forwarding.secret",
            "plugins/floodgate/key.pem",
            "plugins/a.jar",
            "world/level.dat",
            "logs/latest.log",
            "plugins/../server.properties",
            "plugins/.paper-remapped/x.yml",
            ".env",
        ] {
            assert!(!editable(no), "{no}");
        }
    }
}
