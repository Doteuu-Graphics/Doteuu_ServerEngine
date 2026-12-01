//! 플러그인을 공유 데이터베이스에 연결하기
//!
//! 잘 알려진 플러그인은 설정 파일의 DB 항목을 엔진이 채운다. 연결을 켜 두면 **서버를 시작할 때마다** 다시 맞춘다
//! (배포 적용·사람이 덮어써도 접속 정보가 유지되고, 비밀번호를 바꾸면 다음 시작에 반영된다).
//! 비밀번호는 서버 폴더의 설정 파일에만 쓰이고, 퍼블리셔 명세나 GitHub로는 나가지 않는다.
//! 목록에 없는 플러그인은 화면의 접속 정보(주소·포트·DB·계정·비밀번호, JDBC 주소)를 보고 직접 넣는다.

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Engine, database::db_name, file_guards::Guard};
use crate::{
    CoreError, CoreResult, InstanceId, Principal,
    authz::{Access, authorize},
    instance::{INSTANCE_FILE, SERVER_DIR},
    provision::network::{yaml_quote, yaml_set},
    util::write_atomic,
};

/// 연결할 수 있는 플러그인: (ID, 이름, 설정 파일 후보)
const KNOWN: &[(&str, &str, &[&str])] = &[
    // Paper는 `plugins/LuckPerms`, Velocity는 `plugins/luckperms`
    (
        "luckperms",
        "LuckPerms",
        &[
            "plugins/LuckPerms/config.yml",
            "plugins/luckperms/config.yml",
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

    /// 연결을 켠 플러그인의 설정 파일에서 엔진이 맞추는 DB 항목 (설정 파일 편집기가 지킨다)
    pub(super) fn db_link_guards(&self, id: &InstanceId, path: &str, network: bool) -> Vec<Guard> {
        const WHY: &str = "공유 데이터베이스 연결 (시작할 때마다 엔진이 맞춰요)";
        let mut out = Vec::new();
        for plugin in self.linked_plugins(id) {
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
            let Some(path) = self.plugin_config(id, &plugin) else {
                continue;
            };
            let text = std::fs::read_to_string(&path).map_err(|e| CoreError::io(&path, e))?;
            let next = apply(&plugin, &text, &conn)?;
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
        Ok(DatabaseLinks {
            database: db_name(&kind, &owner),
            owner_kind: kind,
            owner_name,
            plugins: KNOWN
                .iter()
                .map(|(pid, pname, _)| LinkPlugin {
                    id: (*pid).into(),
                    name: (*pname).into(),
                    servers: names
                        .iter()
                        .map(|(i, n, links)| LinkServer {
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
        if !KNOWN.iter().any(|k| k.0 == req.plugin) {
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
            if req.enabled && self.plugin_config(&m, &req.plugin).is_none() {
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
