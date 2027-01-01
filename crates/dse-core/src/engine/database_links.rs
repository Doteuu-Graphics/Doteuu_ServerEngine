//! 플러그인을 공유 데이터베이스에 연결하기
//!
//! 잘 알려진 플러그인은 설정 파일의 DB 항목을 엔진이 채운다. 연결을 켜 두면 **서버를 시작할 때마다** 다시 맞춘다
//! (배포 적용·사람이 덮어써도 접속 정보가 유지되고, 비밀번호를 바꾸면 다음 시작에 반영된다).
//! 비밀번호는 서버 폴더의 설정 파일에만 쓰이고, 퍼블리셔 명세나 GitHub로는 나가지 않는다.
//! 목록에 없는 것은 설정 파일을 훑어 찾고([`database_scan`](super::database_scan)), 사람이 바뀔 값을 보고 켠 것만 맞춘다.
//! 그래도 없으면 화면의 접속 정보(주소·포트·DB·계정·비밀번호, JDBC 주소)를 보고 직접 넣는다.

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    Engine,
    database::db_name,
    database_scan::{self, Target},
    file_guards::Guard,
    plugins::{addon_folder, describe_jar},
};
use crate::{
    CoreError, CoreResult, InstanceId, Principal,
    authz::{Access, authorize},
    instance::{INSTANCE_FILE, SERVER_DIR},
    provision::{
        config_keys,
        network::{yaml_quote, yaml_set},
    },
    util::write_atomic,
};

/// 연결할 수 있는 플러그인: (ID, 이름, 설정 파일 후보)
const KNOWN: &[(&str, &str, &[&str])] = &[
    // Paper는 `plugins/LuckPerms`, Velocity는 `plugins/luckperms`, 모드는 `config/luckperms`
    (
        "luckperms",
        "LuckPerms",
        &[
            "plugins/LuckPerms/config.yml",
            "plugins/luckperms/config.yml",
            "config/luckperms/luckperms.conf",
        ],
    ),
    (
        "coreprotect",
        "CoreProtect",
        &["plugins/CoreProtect/config.yml"],
    ),
];

struct Conn {
    port: u16,
    db: String,
    password: String,
    network: bool,
}

/// 맨 위 단계의 `key: 값` 줄을 바꾼다 (값이 비어 있어도). 없으면 오류.
fn set_top(text: &str, key: &str, value: &str, file: &str) -> CoreResult<String> {
    let mut done = false;
    let mut out = String::with_capacity(text.len() + 32);
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\r', '\n']);
        if !done && body.split_once(':').is_some_and(|(k, _)| k == key) {
            out.push_str(&format!("{key}: {value}"));
            out.push_str(&line[body.len()..]);
            done = true;
        } else {
            out.push_str(line);
        }
    }
    if done {
        Ok(out)
    } else {
        Err(CoreError::InvalidFile {
            path: file.into(),
            message: format!("{key} not found"),
        })
    }
}

/// LuckPerms 모드의 HOCON 설정
fn apply_luckperms_conf(text: &str, c: &Conn) -> CoreResult<String> {
    const FILE: &str = "luckperms.conf";
    let address = format!("127.0.0.1:{}", c.port);
    let mut t = text.to_owned();
    for (key, value) in [
        (&["storage-method"][..], "mariadb"),
        (&["data", "address"], &address),
        (&["data", "database"], &c.db),
        (&["data", "username"], &c.db),
        (&["data", "password"], &c.password),
        (&["messaging-service"], "pluginmsg"),
    ] {
        if key == ["messaging-service"] && !c.network {
            continue;
        }
        t = config_keys::set(FILE, &t, key, value).ok_or_else(|| CoreError::InvalidFile { path: FILE.into(), message: format!("{} not found", key.join(".")) })?;
    }
    Ok(t)
}

/// 설정 파일 내용에 DB 접속을 채운다
fn apply(plugin: &str, text: &str, c: &Conn) -> CoreResult<String> {
    let file = format!("{plugin} config.yml");
    match plugin {
        "luckperms" => {
            let mut t = yaml_set(text, &["storage-method"], "mariadb", &file)?;
            t = yaml_set(
                &t,
                &["data", "address"],
                &yaml_quote(&format!("127.0.0.1:{}", c.port)),
                &file,
            )?;
            t = yaml_set(&t, &["data", "database"], &yaml_quote(&c.db), &file)?;
            t = yaml_set(&t, &["data", "username"], &yaml_quote(&c.db), &file)?;
            t = yaml_set(&t, &["data", "password"], &yaml_quote(&c.password), &file)?;
            if c.network {
                // 프록시를 거쳐 서버끼리 바로 알린다 (Redis 없이)
                t = yaml_set(&t, &["messaging-service"], "pluginmsg", &file)?;
            }
            Ok(t)
        }
        "coreprotect" => {
            let mut t = set_top(text, "use-mysql", "true", &file)?;
            t = set_top(&t, "mysql-host", "127.0.0.1", &file)?;
            t = set_top(&t, "mysql-port", &c.port.to_string(), &file)?;
            t = set_top(&t, "mysql-database", &c.db, &file)?;
            t = set_top(&t, "mysql-username", &c.db, &file)?;
            set_top(&t, "mysql-password", &c.password, &file)
        }
        _ => Err(CoreError::InvalidInput(format!("unknown plugin {plugin}"))),
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkServer {
    pub instance_id: String,
    pub name: String,
    /// 플러그인 설정 파일이 있다 (한 번 켜서 플러그인이 만들었음)
    pub present: bool,
    /// 모드·플러그인 파일이 들어 있다
    pub installed: bool,
    pub linked: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkPlugin {
    pub id: String,
    pub name: String,
    pub servers: Vec<LinkServer>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseLinks {
    /// 이 서버(네트워크)가 쓸 데이터베이스 이름
    pub database: String,
    /// `network` 또는 `server`
    pub owner_kind: String,
    pub owner_name: String,
    pub plugins: Vec<LinkPlugin>,
    /// 설정 파일을 훑어 찾은 것
    pub found: Vec<FoundLink>,
    /// MySQL·MariaDB를 쓰는 것 같지만 연결할 자리를 아직 찾지 못한 모드·플러그인
    pub hints: Vec<LinkHint>,
}

/// 켜면 바뀌는 값 하나
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkChange {
    pub key: String,
    /// 비밀번호면 보내지 않는다
    pub from: Option<String>,
    pub to: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundLink {
    pub id: String,
    pub name: String,
    pub file: String,
    /// 저장 방식까지 바꿀 수 있다. 아니면 접속 값만 채운다
    pub complete: bool,
    pub changes: Vec<LinkChange>,
    pub servers: Vec<LinkServer>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkHint {
    pub name: String,
    pub server: String,
}

/// 주인을 모르는 설정 파일의 이름 (`config/eco.json` → `eco`)
fn folder_name(file: &str) -> String {
    let first = file.split('/').nth(1).unwrap_or(file);
    first.rsplit_once('.').map_or(first, |(stem, _)| stem).to_owned()
}

/// 서버 하나에서 읽은 것
struct Scan {
    found: Vec<database_scan::Found>,
    /// (파일 이름, 이름, SQL을 쓰는 것 같은지)
    jars: Vec<(String, Option<String>, bool)>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetDatabaseLink {
    pub plugin: String,
    pub enabled: bool,
}

impl Engine {
    fn plugin_config(&self, id: &InstanceId, plugin: &str) -> Option<std::path::PathBuf> {
        let server = self.instance_dir(id).join(SERVER_DIR);
        KNOWN
            .iter()
            .find(|k| k.0 == plugin)?
            .2
            .iter()
            .map(|f| server.join(f))
            .find(|p| p.is_file())
    }

    /// 설치된 모드·플러그인과 설정 파일을 훑는다 (블로킹)
    fn scan_for_links(&self, id: &InstanceId) -> Scan {
        let Ok(software) = self.java_software(id) else { return Scan { found: Vec::new(), jars: Vec::new() } };
        let server = self.instance_dir(id).join(SERVER_DIR);
        let folder = addon_folder(software);
        let known = |file: &str| KNOWN.iter().any(|k| k.2.contains(&file));
        let mut found = database_scan::scan_configs(&server, if folder == "mods" { "config" } else { "plugins" });
        found.retain(|f| !known(&f.file));
        let jars = std::fs::read_dir(server.join(folder))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let file = e.file_name().to_string_lossy().into_owned();
                file.to_ascii_lowercase().ends_with(".jar").then(|| {
                    let sql = database_scan::jar_supports_sql(&e.path());
                    (file, describe_jar(&e.path()).name, sql)
                })
            })
            .collect();
        Scan { found, jars }
    }

    /// 연결을 켠 플러그인의 설정 파일에서 엔진이 맞추는 DB 항목 (설정 파일 편집기가 지킨다)
    pub(super) fn db_link_guards(&self, id: &InstanceId, path: &str, network: bool) -> Vec<Guard> {
        const WHY: &str = "공유 데이터베이스 연결 (시작할 때마다 엔진이 맞춰요)";
        let mut out = Vec::new();
        for plugin in self.linked_plugins(id) {
            if let Some((file, section)) = database_scan::parse_id(&plugin) {
                if file == path
                    && let Ok(text) = std::fs::read_to_string(self.instance_dir(id).join(SERVER_DIR).join(file))
                {
                    for (key, secret) in database_scan::managed_keys(file, &text, section) {
                        out.push(if secret { Guard::secret(&key, WHY) } else { Guard::locked(&key, WHY) });
                    }
                }
                continue;
            }
            let Some(known) = KNOWN.iter().find(|k| k.0 == plugin) else { continue };
            if !known.2.contains(&path) {
                continue;
            }
            match known.0 {
                "luckperms" => {
                    for key in [&["storage-method"][..], &["data", "address"], &["data", "database"], &["data", "username"]] {
                        out.push(Guard::locked(key, WHY));
                    }
                    if network {
                        out.push(Guard::locked(&["messaging-service"], WHY));
                    }
                    out.push(Guard::secret(&["data", "password"], WHY));
                }
                "coreprotect" => {
                    for key in ["use-mysql", "mysql-host", "mysql-port", "mysql-database", "mysql-username"] {
                        out.push(Guard::locked(&[key], WHY));
                    }
                    out.push(Guard::secret(&["mysql-password"], WHY));
                }
                _ => {}
            }
        }
        out
    }

    fn linked_plugins(&self, id: &InstanceId) -> Vec<String> {
        self.instances
            .read()
            .expect("instances lock")
            .get(id)
            .map(|r| r.manifest.database_links.clone())
            .unwrap_or_default()
    }

    /// 연결을 켠 플러그인 설정을 지금 값으로 맞춘다 (서버 시작 직전, 블로킹·짧음)
    pub(super) fn apply_database_links(&self, id: &InstanceId) -> CoreResult<()> {
        let links = self.linked_plugins(id);
        if links.is_empty() {
            return Ok(());
        }
        let (kind, owner, _) = self.db_owner(id)?;
        let db = db_name(&kind, &owner);
        let port = self
            .db_config()
            .port
            .ok_or_else(|| CoreError::Conflict("the database is not installed".into()))?;
        let password = self
            .db_user_password(&db)?
            .ok_or_else(|| CoreError::Conflict("create the database first".into()))?;
        let conn = Conn {
            port,
            db,
            password,
            network: kind == "network",
        };
        for plugin in links {
            if let Some((file, section)) = database_scan::parse_id(&plugin) {
                let path = self.instance_dir(id).join(SERVER_DIR).join(file);
                // 모드를 뺐거나 새 판에서 설정 모양이 바뀌었으면 건드리지 않는다
                let Ok(text) = std::fs::read_to_string(&path) else { continue };
                let target = Target { port: conn.port, db: conn.db.clone(), password: conn.password.clone() };
                match database_scan::connect(file, &text, section, &target) {
                    Some(next) if next != text => write_atomic(&path, next.as_bytes()).map_err(|e| CoreError::io(&path, e))?,
                    Some(_) => {}
                    None => tracing::warn!("{file}: the database settings are not where they were; left as is"),
                }
                continue;
            }
            let Some(path) = self.plugin_config(id, &plugin) else {
                continue;
            };
            let text = std::fs::read_to_string(&path).map_err(|e| CoreError::io(&path, e))?;
            let next = if path.extension().is_some_and(|e| e == "conf") { apply_luckperms_conf(&text, &conn)? } else { apply(&plugin, &text, &conn)? };
            if next != text {
                write_atomic(&path, next.as_bytes()).map_err(|e| CoreError::io(&path, e))?;
            }
        }
        Ok(())
    }

    pub fn database_links(&self, who: &Principal, id: &InstanceId) -> CoreResult<DatabaseLinks> {
        authorize(who, Access::Read)?;
        let (kind, owner, owner_name) = self.db_owner(id)?;
        let members = self.db_members(id)?;
        let names: Vec<(InstanceId, String, Vec<String>)> = {
            let instances = self.instances.read().expect("instances lock");
            members
                .iter()
                .filter_map(|m| {
                    instances.get(m).map(|r| {
                        (
                            m.clone(),
                            r.manifest.name.clone(),
                            r.manifest.database_links.clone(),
                        )
                    })
                })
                .collect()
        };
        let scans: Vec<(InstanceId, String, Vec<String>, Scan)> = names.iter().map(|(i, n, links)| (i.clone(), n.clone(), links.clone(), self.scan_for_links(i))).collect();
        let database = db_name(&kind, &owner);
        let target = Target { port: self.db_config().port.unwrap_or(3306), db: database.clone(), password: "(made by the engine)".into() };
        let mut found: Vec<FoundLink> = Vec::new();
        for (i, _, _, scan) in &scans {
            for f in &scan.found {
                let id = f.id();
                if found.iter().any(|o| o.id == id) {
                    continue;
                }
                let text = std::fs::read_to_string(self.instance_dir(i).join(SERVER_DIR).join(&f.file)).unwrap_or_default();
                let owner = scan.jars.iter().find(|(jar, name, _)| database_scan::belongs(&f.file, jar, name.as_deref())).map(|(jar, name, _)| name.clone().unwrap_or_else(|| jar.clone()));
                found.push(FoundLink {
                    name: owner.unwrap_or_else(|| folder_name(&f.file)),
                    file: f.file.clone(),
                    complete: f.complete,
                    changes: database_scan::preview(&f.file, &text, &f.section.join("/"), &target)
                        .into_iter()
                        .map(|c| LinkChange { key: c.key.join("."), from: (!c.secret).then_some(c.from), to: (!c.secret).then_some(c.to) })
                        .collect(),
                    servers: Vec::new(),
                    id,
                });
            }
        }
        // 켜 둔 뒤 모드를 뺀 것도 끌 수 있게 보인다
        for link in scans.iter().flat_map(|s| &s.2) {
            if let Some((file, _)) = database_scan::parse_id(link)
                && !found.iter().any(|f| f.id == *link)
            {
                found.push(FoundLink { id: link.clone(), name: folder_name(file), file: file.to_owned(), complete: true, changes: Vec::new(), servers: Vec::new() });
            }
        }
        for f in &mut found {
            f.servers = scans
                .iter()
                .map(|(i, n, links, scan)| LinkServer {
                    instance_id: i.to_string(),
                    name: n.clone(),
                    present: scan.found.iter().any(|s| s.id() == f.id),
                    installed: true,
                    linked: links.contains(&f.id),
                })
                .filter(|s| s.present || s.linked)
                .collect();
        }
        let is_known = |jar: &str, name: Option<&str>| KNOWN.iter().find(|k| database_scan::belongs(k.2[0], jar, name)).map(|k| k.0);
        let mut hints: Vec<LinkHint> = Vec::new();
        for (_, server, _, scan) in &scans {
            for (jar, name, sql) in &scan.jars {
                if *sql && is_known(jar, name.as_deref()).is_none() && !scan.found.iter().any(|f| database_scan::belongs(&f.file, jar, name.as_deref())) {
                    hints.push(LinkHint { name: name.clone().unwrap_or_else(|| jar.clone()), server: server.clone() });
                }
            }
        }
        hints.sort_by_key(|h| h.name.to_lowercase());
        Ok(DatabaseLinks {
            found,
            hints,
            database,
            owner_kind: kind,
            owner_name,
            plugins: KNOWN
                .iter()
                .map(|(pid, pname, _)| LinkPlugin {
                    id: (*pid).into(),
                    name: (*pname).into(),
                    servers: scans
                        .iter()
                        .map(|(i, n, links, scan)| LinkServer {
                            installed: scan.jars.iter().any(|(jar, name, _)| is_known(jar, name.as_deref()) == Some(*pid)),
                            instance_id: i.to_string(),
                            name: n.clone(),
                            present: self.plugin_config(i, pid).is_some(),
                            linked: links.iter().any(|l| l == pid),
                        })
                        .collect(),
                })
                .collect(),
        })
    }

    /// 같은 데이터베이스를 쓰는 서버들 가운데 그 플러그인이 있는 곳 모두에 연결을 켜거나 끈다.
    /// 켜면 바로 설정 파일을 맞추고(실행 중이면 다시 시작해야 적용), 끄면 더는 맞추지 않는다(파일은 그대로).
    pub fn set_database_link(
        &self,
        who: &Principal,
        id: &InstanceId,
        req: SetDatabaseLink,
    ) -> CoreResult<DatabaseLinks> {
        authorize(who, Access::Admin)?;
        let found = database_scan::parse_id(&req.plugin);
        if found.is_none() && !KNOWN.iter().any(|k| k.0 == req.plugin) {
            return Err(CoreError::InvalidInput(format!(
                "unknown plugin {}",
                req.plugin
            )));
        }
        let (kind, owner, _) = self.db_owner(id)?;
        if req.enabled && self.db_user_password(&db_name(&kind, &owner))?.is_none() {
            return Err(CoreError::Conflict("create the database first".into()));
        }
        let mut changed = Vec::new();
        for m in self.db_members(id)? {
            let here = match found {
                // 훑어서 지금 있는 것만 켠다 (없는 이름을 만들어 넣지 못하게)
                Some((file, _)) => std::fs::read_to_string(self.instance_dir(&m).join(SERVER_DIR).join(file)).is_ok_and(|t| database_scan::detect(file, &t).iter().any(|f| f.id() == req.plugin)),
                None => self.plugin_config(&m, &req.plugin).is_some(),
            };
            if req.enabled && !here {
                continue;
            }
            {
                let mut instances = self.instances.write().expect("instances lock");
                let Some(record) = instances.get_mut(&m) else {
                    continue;
                };
                let mut manifest = record.manifest.clone();
                manifest.database_links.retain(|l| l != &req.plugin);
                if req.enabled {
                    manifest.database_links.push(req.plugin.clone());
                }
                if manifest != record.manifest {
                    manifest.save(&self.instance_dir(&m).join(INSTANCE_FILE))?;
                    record.manifest = manifest;
                }
            }
            if req.enabled {
                self.apply_database_links(&m)?;
            }
            changed.push(m.to_string());
        }
        if req.enabled && changed.is_empty() {
            return Err(CoreError::Conflict(format!(
                "no server here has {} settings yet; start the server once after installing the plugin",
                req.plugin
            )));
        }
        self.admin_log(
            who,
            id,
            "database.link",
            json!({ "plugin": req.plugin, "enabled": req.enabled, "servers": changed }),
        );
        self.database_links(who, id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LUCKPERMS: &str = "# LuckPerms\nserver: global\nstorage-method: h2\ndata:\n  address: localhost\n  database: minecraft\n  username: root\n  password: ''\n  table-prefix: 'luckperms_'\nmessaging-service: auto\n";

    #[test]
    fn luckperms_points_at_the_shared_database() {
        let c = Conn {
            port: 3307,
            db: "net_abc".into(),
            password: "Pw123".into(),
            network: true,
        };
        let out = apply("luckperms", LUCKPERMS, &c).unwrap();
        assert!(out.contains("storage-method: mariadb\n"));
        assert!(out.contains("  address: '127.0.0.1:3307'\n"));
        assert!(
            out.contains("  database: 'net_abc'\n")
                && out.contains("  username: 'net_abc'\n")
                && out.contains("  password: 'Pw123'\n")
        );
        assert!(out.contains("messaging-service: pluginmsg\n"));
        assert!(out.contains("table-prefix: 'luckperms_'"));
        // applying again changes nothing
        assert_eq!(apply("luckperms", &out, &c).unwrap(), out);
    }

    #[test]
    fn a_found_mod_is_linked_and_kept_right() {
        use crate::{DataRoot, DataRootMode, engine::file_guards, instance::{InstanceManifest, ServerKind}};
        let dir = tempfile::tempdir().unwrap();
        let source = toml::from_str("type = \"vanilla\"\nversion = \"1.21.1\"\nsoftware = \"fabric\"").unwrap();
        let m = InstanceManifest::new("DB 서버", ServerKind::Java, source).unwrap();
        let home = dir.path().join("instances").join(m.id.as_str());
        let server = home.join("server");
        std::fs::create_dir_all(server.join("config")).unwrap();
        std::fs::create_dir_all(server.join("mods")).unwrap();
        m.save(&home.join(INSTANCE_FILE)).unwrap();
        let config = server.join("config/eco.json");
        const TEXT: &str = "{\n  \"storage\": \"sqlite\",\n  \"mysql\": {\n    \"host\": \"localhost\",\n    \"port\": 3306,\n    \"database\": \"eco\",\n    \"user\": \"root\",\n    \"password\": \"\"\n  }\n}\n";
        std::fs::write(&config, TEXT).unwrap();
        for (jar, inside) in [("eco-1.0.jar", "com/eco/MySQLStorage.class"), ("luckperms-fabric-5.jar", "a"), ("logger-2.jar", "org/mariadb/jdbc/Driver.class"), ("plain-1.jar", "a")] {
            let mut zip = zip::ZipWriter::new(std::fs::File::create(server.join("mods").join(jar)).unwrap());
            zip.start_file(inside, zip::write::SimpleFileOptions::default()).unwrap();
            zip.finish().unwrap();
        }
        let engine = Engine::open(DataRoot::at(dir.path(), DataRootMode::Custom)).unwrap();
        let (who, id) = (Principal::LocalUi, m.id);

        let links = engine.database_links(&who, &id).unwrap();
        assert_eq!(links.found.len(), 1);
        let eco = &links.found[0];
        assert_eq!((eco.name.as_str(), eco.complete, eco.servers[0].linked), ("eco-1.0.jar", true, false));
        assert!(eco.changes.iter().any(|c| c.key == "mysql.password" && c.to.is_none()) && eco.changes.iter().any(|c| c.key == "storage" && c.to.as_deref() == Some("mysql")));
        assert_eq!(links.hints.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(), ["logger-2.jar"]);
        assert!(links.plugins.iter().any(|p| p.id == "luckperms" && p.servers[0].installed && !p.servers[0].present));

        let set = |plugin: &str, enabled| engine.set_database_link(&who, &id, SetDatabaseLink { plugin: plugin.into(), enabled });
        // 데이터베이스를 만들기 전에는 켤 수 없다
        assert!(set(&eco.id, true).is_err());
        let db = links.database.clone();
        std::fs::create_dir_all(engine.data_root.database_dir()).unwrap();
        std::fs::write(engine.data_root.database_dir().join("database.json"), r#"{"port":3307,"autoStart":false}"#).unwrap();
        engine.secrets.set(&format!("db/user/{db}"), "Secret1").unwrap();
        assert!(set("file:config/other.json#mysql", true).is_err() && set("file:../../x.json#mysql", true).is_err());
        let links = set(&eco.id, true).unwrap();
        assert!(links.found[0].servers[0].linked && links.found[0].changes.iter().all(|c| c.to.is_none()));
        let text = std::fs::read_to_string(&config).unwrap();
        assert!(text.contains("\"storage\": \"mysql\"") && text.contains("\"port\": 3307") && text.contains(&format!("\"user\": \"{db}\"")) && text.contains("Secret1"));

        // 설정 편집기에는 비밀번호가 가려지고, 엔진이 맞추는 값은 바꿀 수 없다
        let guards = engine.file_guards(&id, "config/eco.json");
        let shown = file_guards::mask("config/eco.json", &text, &guards);
        assert!(!shown.contains("Secret1") && shown.contains(file_guards::MASK));
        assert_eq!(file_guards::restore("config/eco.json", &text, &shown, &guards).unwrap(), text);
        assert!(file_guards::restore("config/eco.json", &text, &shown.replace("3307", "3308"), &guards).is_err());

        // 배포가 덮어써도 시작할 때 다시 맞추고, 모드를 빼면 건드리지 않고, 끌 수 있다
        std::fs::write(&config, TEXT).unwrap();
        engine.apply_database_links(&id).unwrap();
        assert_eq!(std::fs::read_to_string(&config).unwrap(), text);
        std::fs::remove_file(&config).unwrap();
        engine.apply_database_links(&id).unwrap();
        assert!(!config.exists());
        let links = engine.database_links(&who, &id).unwrap();
        assert!(links.found[0].servers[0].linked && !links.found[0].servers[0].present);
        assert!(set(&eco.id, false).unwrap().found.is_empty());
    }

    #[test]
    fn the_luckperms_mod_uses_another_format() {
        let text = "# LuckPerms\nserver = \"global\"\nstorage-method = \"h2\"\ndata {\n  address = \"localhost\"\n  database = \"minecraft\"\n  username = \"root\"\n  password = \"\"\n  pool-settings {\n    maximum-pool-size = 10\n  }\n}\nmessaging-service = \"auto\"\n";
        let c = Conn { port: 3307, db: "srv_x".into(), password: "Pw".into(), network: false };
        let out = apply_luckperms_conf(text, &c).unwrap();
        assert!(out.contains("storage-method = \"mariadb\"") && out.contains("  address = \"127.0.0.1:3307\"\n") && out.contains("  password = \"Pw\"\n"));
        assert!(out.contains("messaging-service = \"auto\"") && out.contains("maximum-pool-size = 10"));
        assert!(apply_luckperms_conf("a = 1\n", &c).is_err());
    }

    #[test]
    fn coreprotect_turns_mysql_on() {
        let text = "use-mysql: false\ntable-prefix: co_\nmysql-host: 127.0.0.1\nmysql-port: 3306\nmysql-database: database\nmysql-username: root\nmysql-password: \n";
        let c = Conn {
            port: 3306,
            db: "srv_x".into(),
            password: "Pw".into(),
            network: false,
        };
        let out = apply("coreprotect", text, &c).unwrap();
        assert!(
            out.contains("use-mysql: true")
                && out.contains("mysql-database: srv_x")
                && out.contains("mysql-password: Pw")
        );
        // a config without the keys (a different version) is refused instead of half-edited
        assert!(apply("coreprotect", "other: 1\n", &c).is_err());
    }
}
