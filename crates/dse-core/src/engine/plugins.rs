//! 자바 서버의 플러그인 목록 (Paper·Velocity `plugins/`): 이름·판·만든 사람, 켜고 끄기, 치우기.
//!
//! - 이름과 판은 jar 안의 `paper-plugin.yml`·`plugin.yml`·`velocity-plugin.json`에서 읽는다.
//! - 끄기는 파일 이름 끝에 `.disabled`를 붙인다(서버는 `.jar`만 읽는다). 켜기는 떼어 낸다.
//! - 치우기는 지우지 않고 인스턴스 폴더의 `plugins-removed/<시각>/`로 옮긴다.
//! - 실행 중인 서버의 jar는 잠겨 있고, 바꿔도 재시작해야 적용되므로 정지 상태에서만 바꾼다.
//! - 배포 연결로 들어온 플러그인(`manifest-state.json`)은 표시한다: 끄거나 치워도 다음 적용 때 다시 놓인다.

use std::{
    io::Read,
    path::{Path, PathBuf},
};

use serde::Serialize;

use super::Engine;
use crate::{
    CoreError, CoreResult, InstanceId, InstanceStatus, Principal,
    authz::{Access, authorize},
    instance::SERVER_DIR,
    util::now_rfc3339,
};

const DISABLED: &str = ".disabled";
const REMOVED_DIR: &str = "plugins-removed";
/// jar 안에서 읽을 설명 파일의 최대 크기
const MAX_DESCRIPTOR: u64 = 256 * 1024;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PluginEntry {
    /// `plugins/` 안의 파일 이름 (꺼져 있으면 `.disabled`까지)
    pub file: String,
    pub enabled: bool,
    pub name: Option<String>,
    pub version: Option<String>,
    pub description: Option<String>,
    pub authors: Vec<String>,
    /// `paper`, `bukkit`, `velocity`, 또는 알 수 없음
    pub kind: Option<String>,
    pub size: u64,
    /// 배포 연결로 들어온 파일
    pub managed: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginsView {
    pub plugins: Vec<PluginEntry>,
    pub running: bool,
}

/// jar의 플러그인 설명 (이름, 판, 설명, 만든 사람, 종류)
#[derive(Debug, Default, PartialEq)]
struct Descriptor {
    name: Option<String>,
    version: Option<String>,
    description: Option<String>,
    authors: Vec<String>,
    kind: Option<String>,
}

fn unquote(v: &str) -> String {
    v.trim().trim_matches(|c| c == '"' || c == '\'').trim().to_owned()
}

/// `plugin.yml` 꼴의 맨 위 칸만 읽는다 (들여 쓴 줄은 하위 항목)
fn read_yaml(text: &str) -> Descriptor {
    let mut d = Descriptor::default();
    let mut in_authors = false;
    for line in text.lines() {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let top = !line.starts_with(' ') && !line.starts_with('\t');
        if !top {
            if in_authors && let Some(item) = line.trim().strip_prefix("- ") {
                d.authors.push(unquote(item));
            }
            continue;
        }
        in_authors = false;
        let Some((key, value)) = line.split_once(':') else { continue };
        let value = value.trim();
        match key.trim() {
            "name" => d.name = Some(unquote(value)),
            "version" => d.version = Some(unquote(value)),
            "description" => d.description = Some(unquote(value)),
            "author" => d.authors.push(unquote(value)),
            "authors" => {
                if value.starts_with('[') {
                    d.authors.extend(
                        value.trim_matches(|c| c == '[' || c == ']').split(',').map(unquote).filter(|s| !s.is_empty()),
                    );
                } else if value.is_empty() {
                    in_authors = true;
                } else {
                    d.authors.push(unquote(value));
                }
            }
            _ => {}
        }
    }
    d.authors.dedup();
    d
}

/// jar 안의 설명 파일 (Paper → Bukkit → Velocity 차례)
fn describe_jar(path: &Path) -> Descriptor {
    let Ok(file) = std::fs::File::open(path) else { return Descriptor::default() };
    let Ok(mut zip) = zip::ZipArchive::new(file) else { return Descriptor::default() };
    let mut read = |name: &str| -> Option<String> {
        let entry = zip.by_name(name).ok()?;
        if entry.size() > MAX_DESCRIPTOR {
            return None;
        }
        let mut text = String::new();
        entry.take(MAX_DESCRIPTOR).read_to_string(&mut text).ok()?;
        Some(text)
    };
    if let Some(t) = read("paper-plugin.yml") {
        return Descriptor { kind: Some("paper".into()), ..read_yaml(&t) };
    }
    if let Some(t) = read("plugin.yml") {
        return Descriptor { kind: Some("bukkit".into()), ..read_yaml(&t) };
    }
    if let Some(t) = read("velocity-plugin.json")
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(&t)
    {
        let s = |k: &str| v[k].as_str().map(str::to_owned);
        return Descriptor {
            name: s("name").or_else(|| s("id")),
            version: s("version"),
            description: s("description"),
            authors: v["authors"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(str::to_owned)).collect(),
            kind: Some("velocity".into()),
        };
    }
    Descriptor::default()
}

/// `plugins/` 안의 플러그인 파일 이름만 받는다 (하위 폴더·경로 금지)
fn check_file(file: &str) -> CoreResult<()> {
    let ok = !file.is_empty()
        && !file.contains(['/', '\\', ':'])
        && file != "."
        && file != ".."
        && (file.ends_with(".jar") || file.ends_with(&format!(".jar{DISABLED}")));
    if ok { Ok(()) } else { Err(CoreError::InvalidInput(format!("not a plugin file: {file}"))) }
}

fn list(server_dir: &Path, managed: &[String]) -> Vec<PluginEntry> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(server_dir.join("plugins")).into_iter().flatten().flatten() {
        let path = entry.path();
        let file = entry.file_name().to_string_lossy().into_owned();
        if !path.is_file() || check_file(&file).is_err() {
            continue;
        }
        let enabled = file.ends_with(".jar");
        let d = describe_jar(&path);
        let jar_name = file.trim_end_matches(DISABLED);
        out.push(PluginEntry {
            managed: managed.iter().any(|m| m.eq_ignore_ascii_case(&format!("plugins/{jar_name}"))),
            file,
            enabled,
            name: d.name,
            version: d.version,
            description: d.description,
            authors: d.authors,
            kind: d.kind,
            size: entry.metadata().map(|m| m.len()).unwrap_or(0),
        });
    }
    out.sort_by(|a, b| {
        let key = |p: &PluginEntry| p.name.clone().unwrap_or_else(|| p.file.clone()).to_lowercase();
        key(a).cmp(&key(b))
    });
    out
}

impl Engine {
    fn plugin_paths(&self, id: &InstanceId) -> (PathBuf, Vec<String>) {
        let state = std::fs::read(self.instance_dir(id).join("manifest-state.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<crate::provision::manifest::State>(&b).ok())
            .unwrap_or_default();
        (self.instance_dir(id).join(SERVER_DIR), state.files.into_keys().collect())
    }

    pub fn java_plugins(&self, who: &Principal, id: &InstanceId) -> CoreResult<PluginsView> {
        authorize(who, Access::Read)?;
        self.java_software(id)?;
        let (server_dir, managed) = self.plugin_paths(id);
        Ok(PluginsView {
            plugins: list(&server_dir, &managed),
            running: self.runtime(id).status() != InstanceStatus::Stopped
                && self.runtime(id).status() != InstanceStatus::Crashed,
        })
    }

    fn ensure_stopped_for_plugins(&self, id: &InstanceId) -> CoreResult<()> {
        let status = self.runtime(id).status();
        if status == InstanceStatus::Stopped || status == InstanceStatus::Crashed {
            Ok(())
        } else {
            Err(CoreError::Conflict("stop the server before changing plugins".into()))
        }
    }

    /// 켜거나 끈다 (파일 이름 끝의 `.disabled`)
    pub fn set_plugin_enabled(&self, who: &Principal, id: &InstanceId, file: &str, enabled: bool) -> CoreResult<PluginsView> {
        authorize(who, Access::Manage)?;
        self.java_software(id)?;
        check_file(file)?;
        self.ensure_stopped_for_plugins(id)?;
        let dir = self.instance_dir(id).join(SERVER_DIR).join("plugins");
        let from = dir.join(file);
        if !from.is_file() {
            return Err(CoreError::InvalidInput(format!("no such plugin: {file}")));
        }
        let jar = file.trim_end_matches(DISABLED);
        let to = if enabled { dir.join(jar) } else { dir.join(format!("{jar}{DISABLED}")) };
        if from != to {
            if to.exists() {
                return Err(CoreError::Conflict(format!("{} already exists", to.display())));
            }
            std::fs::rename(&from, &to).map_err(|e| CoreError::io(&from, e))?;
        }
        self.admin_log(who, id, "plugin.enabled", serde_json::json!({ "file": jar, "enabled": enabled }));
        self.java_plugins(who, id)
    }

    /// 치운다: 지우지 않고 `plugins-removed/<시각>/`로 옮긴다
    pub fn remove_plugin(&self, who: &Principal, id: &InstanceId, file: &str) -> CoreResult<PluginsView> {
        authorize(who, Access::Manage)?;
        self.java_software(id)?;
        check_file(file)?;
        self.ensure_stopped_for_plugins(id)?;
        let from = self.instance_dir(id).join(SERVER_DIR).join("plugins").join(file);
        if !from.is_file() {
            return Err(CoreError::InvalidInput(format!("no such plugin: {file}")));
        }
        let dir = self.instance_dir(id).join(REMOVED_DIR).join(now_rfc3339().replace(':', "-"));
        std::fs::create_dir_all(&dir).map_err(|e| CoreError::io(&dir, e))?;
        let to = dir.join(file);
        std::fs::rename(&from, &to).map_err(|e| CoreError::io(&from, e))?;
        self.admin_log(who, id, "plugin.remove", serde_json::json!({ "file": file }));
        self.java_plugins(who, id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn jar(path: &Path, files: &[(&str, &str)]) {
        let mut w = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for (name, text) in files {
            w.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(text.as_bytes()).unwrap();
        }
        w.finish().unwrap();
    }

    #[test]
    fn reads_plugin_descriptors() {
        let d = read_yaml(
            "name: LuckPerms\nversion: '5.5.17'\nmain: me.lucko.Plugin\nauthors:\n  - Luck\n  - \"Other\"\ndescription: A permissions plugin\ncommands:\n  lp:\n    description: nested\n",
        );
        assert_eq!(d.name.as_deref(), Some("LuckPerms"));
        assert_eq!(d.version.as_deref(), Some("5.5.17"));
        assert_eq!(d.description.as_deref(), Some("A permissions plugin"));
        assert_eq!(d.authors, vec!["Luck", "Other"]);
        assert_eq!(read_yaml("name: X\nauthors: [a, \"b\"]\n").authors, vec!["a", "b"]);
    }

    #[test]
    fn lists_plugins_with_names_and_managed_marks() {
        let tmp = std::env::temp_dir().join(format!("dse-plugins-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let plugins = tmp.join("plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        jar(&plugins.join("LuckPerms-5.5.jar"), &[("plugin.yml", "name: LuckPerms\nversion: 5.5\n")]);
        jar(&plugins.join("chat.jar.disabled"), &[("paper-plugin.yml", "name: Chat\nversion: 1.0\n")]);
        jar(&plugins.join("velo.jar"), &[("velocity-plugin.json", r#"{"id":"velo","name":"Velo","version":"2","authors":["a"]}"#)]);
        std::fs::write(plugins.join("notes.txt"), b"x").unwrap();
        std::fs::create_dir_all(plugins.join("LuckPerms")).unwrap();
        let l = list(&tmp, &["plugins/LuckPerms-5.5.jar".to_string()]);
        assert_eq!(l.iter().map(|p| p.file.as_str()).collect::<Vec<_>>(), ["chat.jar.disabled", "LuckPerms-5.5.jar", "velo.jar"]);
        assert!(!l[0].enabled && l[0].kind.as_deref() == Some("paper"));
        assert!(l[1].managed && l[1].version.as_deref() == Some("5.5"));
        assert_eq!(l[2].name.as_deref(), Some("Velo"));
        assert_eq!(l[2].authors, vec!["a"]);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn refuses_paths_and_other_files() {
        for bad in ["../x.jar", "a/b.jar", "x.txt", "C:x.jar", ""] {
            assert!(check_file(bad).is_err(), "{bad}");
        }
        assert!(check_file("x.jar").is_ok() && check_file("x.jar.disabled").is_ok());
    }
}
