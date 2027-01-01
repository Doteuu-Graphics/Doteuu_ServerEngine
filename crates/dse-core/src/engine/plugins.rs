//! 자바 서버의 플러그인·모드 목록 (Paper·Velocity `plugins/`, Fabric·NeoForge·Forge `mods/`):
//! 이름·판·만든 사람, 켜고 끄기, 치우기.
//!
//! - 이름과 판은 jar 안의 `paper-plugin.yml`·`plugin.yml`·`velocity-plugin.json`, 모드는 `fabric.mod.json`·
//!   `META-INF/neoforge.mods.toml`·`META-INF/mods.toml`에서 읽는다.
//! - 끄기는 파일 이름 끝에 `.disabled`를 붙인다(서버는 `.jar`만 읽는다). 켜기는 떼어 낸다.
//! - 치우기는 지우지 않고 인스턴스 폴더의 `plugins-removed/<시각>/`(모드는 `mods-removed/`)로 옮긴다.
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
    instance::{JavaSoftware, SERVER_DIR},
    util::now_rfc3339,
};

const DISABLED: &str = ".disabled";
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
    /// `paper`, `bukkit`, `velocity`, `fabric`, `neoforge`, `forge`, 또는 알 수 없음
    pub kind: Option<String>,
    pub size: u64,
    /// 배포 연결로 들어온 파일
    pub managed: bool,
    /// 클라이언트 전용 모드 (서버에 넣으면 시작하지 못하거나 아무 일도 하지 않는다)
    pub client_only: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginsView {
    pub plugins: Vec<PluginEntry>,
    pub running: bool,
    /// 보여 주는 폴더 (`plugins`, 모드 서버는 `mods`)
    pub folder: &'static str,
}

/// jar의 플러그인 설명 (이름, 판, 설명, 만든 사람, 종류)
#[derive(Debug, Default, PartialEq)]
pub(super) struct Descriptor {
    pub(super) name: Option<String>,
    version: Option<String>,
    description: Option<String>,
    authors: Vec<String>,
    kind: Option<String>,
    client_only: bool,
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

/// `fabric.mod.json` (만든 사람은 글자 또는 `{name}`)
fn read_fabric(text: &str) -> Option<Descriptor> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    let s = |k: &str| v[k].as_str().map(str::to_owned);
    Some(Descriptor {
        name: s("name").or_else(|| s("id")),
        version: s("version"),
        description: s("description"),
        authors: v["authors"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| a.as_str().or_else(|| a["name"].as_str()).map(str::to_owned))
            .collect(),
        kind: Some("fabric".into()),
        client_only: v["environment"].as_str() == Some("client"),
    })
}

/// `mods.toml`·`neoforge.mods.toml`의 첫 `[[mods]]`. 판이 `${file.jarVersion}`이면 jar의 판(`manifest_version`)을 쓴다.
fn read_mods_toml(text: &str, kind: &str, manifest_version: Option<String>) -> Option<Descriptor> {
    let v: toml::Table = toml::from_str(text).ok()?;
    let m = v.get("mods")?.as_array()?.first()?.as_table()?;
    let s = |k: &str| m.get(k).and_then(|x| x.as_str()).map(|x| x.trim().to_owned()).filter(|x| !x.is_empty());
    let version = s("version").and_then(|ver| if ver.starts_with("${") { manifest_version.clone() } else { Some(ver) });
    let authors = s("authors")
        .or_else(|| v.get("authors").and_then(|a| a.as_str()).map(str::to_owned))
        .map(|a| a.split(',').map(|x| x.trim().to_owned()).filter(|x| !x.is_empty()).collect())
        .unwrap_or_default();
    Some(Descriptor {
        name: s("displayName").or_else(|| s("modId")),
        version,
        description: s("description").map(|d| d.lines().map(str::trim).collect::<Vec<_>>().join(" ").trim().to_owned()),
        authors,
        kind: Some(kind.into()),
        client_only: false,
    })
}

/// `META-INF/MANIFEST.MF`의 `Implementation-Version`
fn manifest_version(text: &str) -> Option<String> {
    text.lines()
        .find_map(|l| l.strip_prefix("Implementation-Version:"))
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

/// jar 안의 설명 파일 (Paper → Bukkit → Velocity → Fabric → NeoForge → Forge 차례)
pub(super) fn describe_jar(path: &Path) -> Descriptor {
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
            client_only: false,
        };
    }
    if let Some(d) = read("fabric.mod.json").and_then(|t| read_fabric(&t)) {
        return d;
    }
    let jar_version = read("META-INF/MANIFEST.MF").and_then(|t| manifest_version(&t));
    if let Some(d) = read("META-INF/neoforge.mods.toml").and_then(|t| read_mods_toml(&t, "neoforge", jar_version.clone())) {
        return d;
    }
    if let Some(d) = read("META-INF/mods.toml").and_then(|t| read_mods_toml(&t, "forge", jar_version)) {
        return d;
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

fn list(server_dir: &Path, folder: &str, managed: &[String]) -> Vec<PluginEntry> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(server_dir.join(folder)).into_iter().flatten().flatten() {
        let path = entry.path();
        let file = entry.file_name().to_string_lossy().into_owned();
        if !path.is_file() || check_file(&file).is_err() {
            continue;
        }
        let enabled = file.ends_with(".jar");
        let d = describe_jar(&path);
        let jar_name = file.trim_end_matches(DISABLED);
        out.push(PluginEntry {
            managed: managed.iter().any(|m| m.eq_ignore_ascii_case(&format!("{folder}/{jar_name}"))),
            file,
            enabled,
            name: d.name,
            version: d.version,
            description: d.description,
            authors: d.authors,
            kind: d.kind,
            size: entry.metadata().map(|m| m.len()).unwrap_or(0),
            client_only: d.client_only,
        });
    }
    out.sort_by(|a, b| {
        let key = |p: &PluginEntry| p.name.clone().unwrap_or_else(|| p.file.clone()).to_lowercase();
        key(a).cmp(&key(b))
    });
    out
}

/// 이 서버의 플러그인·모드 폴더 이름 (바닐라도 `plugins`로 보여 준다 — 비어 있다)
pub(super) fn addon_folder(software: JavaSoftware) -> &'static str {
    software.addon_dir().unwrap_or("plugins")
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
        let folder = addon_folder(self.java_software(id)?);
        let (server_dir, managed) = self.plugin_paths(id);
        Ok(PluginsView {
            plugins: list(&server_dir, folder, &managed),
            running: self.runtime(id).status() != InstanceStatus::Stopped
                && self.runtime(id).status() != InstanceStatus::Crashed,
            folder,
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
        let folder = addon_folder(self.java_software(id)?);
        check_file(file)?;
        self.ensure_stopped_for_plugins(id)?;
        let dir = self.instance_dir(id).join(SERVER_DIR).join(folder);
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
        let folder = addon_folder(self.java_software(id)?);
        check_file(file)?;
        self.ensure_stopped_for_plugins(id)?;
        let from = self.instance_dir(id).join(SERVER_DIR).join(folder).join(file);
        if !from.is_file() {
            return Err(CoreError::InvalidInput(format!("no such plugin: {file}")));
        }
        let dir = self.instance_dir(id).join(format!("{folder}-removed")).join(now_rfc3339().replace(':', "-"));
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
        let l = list(&tmp, "plugins", &["plugins/LuckPerms-5.5.jar".to_string()]);
        assert_eq!(l.iter().map(|p| p.file.as_str()).collect::<Vec<_>>(), ["chat.jar.disabled", "LuckPerms-5.5.jar", "velo.jar"]);
        assert!(!l[0].enabled && l[0].kind.as_deref() == Some("paper"));
        assert!(l[1].managed && l[1].version.as_deref() == Some("5.5"));
        assert_eq!(l[2].name.as_deref(), Some("Velo"));
        assert_eq!(l[2].authors, vec!["a"]);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn reads_mod_descriptors() {
        let tmp = tempfile::tempdir().unwrap();
        let mods = tmp.path().join("mods");
        std::fs::create_dir_all(&mods).unwrap();
        jar(&mods.join("fabric-api.jar"), &[("fabric.mod.json",
            r#"{"schemaVersion":1,"id":"fabric-api","name":"Fabric API","version":"0.140.0+26.3","authors":["FabricMC",{"name":"modmuss"}],"environment":"*"}"#)]);
        jar(&mods.join("minimap.jar"), &[("fabric.mod.json", r#"{"id":"minimap","version":"1","environment":"client"}"#)]);
        jar(&mods.join("jei.jar"), &[
            ("META-INF/MANIFEST.MF", "Manifest-Version: 1.0\r\nImplementation-Version: 21.3.0\r\n"),
            ("META-INF/neoforge.mods.toml", "modLoader=\"javafml\"\nauthors=\"mezz\"\n[[mods]]\nmodId=\"jei\"\ndisplayName=\"Just Enough Items\"\nversion=\"${file.jarVersion}\"\ndescription='''\nRecipe viewer\n'''\n"),
        ]);
        jar(&mods.join("create.jar"), &[("META-INF/mods.toml", "[[mods]]\nmodId=\"create\"\nversion=\"6.0\"\nauthors=\"a, b\"\n")]);
        let l = list(tmp.path(), "mods", &["mods/create.jar".to_string()]);
        let by = |f: &str| l.iter().find(|p| p.file == f).unwrap();
        let api = by("fabric-api.jar");
        assert_eq!((api.name.as_deref(), api.kind.as_deref()), (Some("Fabric API"), Some("fabric")));
        assert_eq!(api.authors, vec!["FabricMC", "modmuss"]);
        assert!(!api.client_only && by("minimap.jar").client_only);
        let jei = by("jei.jar");
        assert_eq!(jei.name.as_deref(), Some("Just Enough Items"));
        assert_eq!(jei.version.as_deref(), Some("21.3.0"));
        assert_eq!(jei.description.as_deref(), Some("Recipe viewer"));
        assert_eq!((jei.kind.as_deref(), jei.authors.clone()), (Some("neoforge"), vec!["mezz".to_string()]));
        let create = by("create.jar");
        assert_eq!((create.name.as_deref(), create.kind.as_deref()), (Some("create"), Some("forge")));
        assert_eq!(create.authors, vec!["a", "b"]);
        assert!(create.managed);
    }

    #[test]
    fn refuses_paths_and_other_files() {
        for bad in ["../x.jar", "a/b.jar", "x.txt", "C:x.jar", ""] {
            assert!(check_file(bad).is_err(), "{bad}");
        }
        assert!(check_file("x.jar").is_ok() && check_file("x.jar.disabled").is_ok());
    }
}
