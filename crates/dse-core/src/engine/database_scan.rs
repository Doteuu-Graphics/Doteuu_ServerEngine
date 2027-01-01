//! 설치된 모드·플러그인에서 데이터베이스에 연결할 수 있는 것 찾기
//!
//! - 설정 파일(`config/`, `plugins/`)을 읽어 주소·DB 이름·계정·비밀번호가 함께 있는 구역을 찾는다.
//!   저장 방식(`type: sqlite`)이나 켜고 끄는 값까지 알아보면 자동으로 켤 수 있고, 아니면 접속 값만 채운다.
//! - 아직 설정 파일이 없으면 jar 안의 이름(MySQL·MariaDB 드라이버와 클래스)으로 짐작해 알려만 준다.
//! - 짐작이므로 **사람이 바뀔 내용을 보고 켠 것만** 고친다.

use std::path::{Component, Path};

use crate::provision::config_keys::{self, Entry, Format};

const MAX_FILE: u64 = 256 * 1024;
const MAX_FILES: usize = 5000;
const MAX_DEPTH: usize = 4;
/// DB 설정이 있을 리 없는 폴더
const SKIP_DIRS: &[&str] = &["lang", "langs", "language", "languages", "locale", "locales", "messages", "translations", "cache", "backups", "backup", "logs", "userdata", "players", "playerdata", "libs", "libraries"];
/// 저장 방식으로 쓰는 말
const BACKENDS: &[&str] = &[
    "sqlite", "sqlite3", "h2", "mysql", "mariadb", "json", "yaml", "yml", "toml", "hocon", "nbt", "flatfile", "flat", "file", "files", "local", "memory", "internal", "none", "text", "postgresql",
    "postgres", "mongodb", "mongo",
];
/// 이 이름이 들어간 구역은 다른 것이다
const OTHER: &[&str] = &["redis", "mongo", "postgre", "influx", "rabbit", "smtp", "mail", "ftp", "proxy", "rcon", "discord", "webhook"];

/// 연결할 곳
pub(super) struct Target {
    pub port: u16,
    pub db: String,
    pub password: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Change {
    pub key: Vec<String>,
    pub from: String,
    pub to: String,
    pub secret: bool,
}

/// 설정 파일에서 찾은 연결 자리
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Found {
    pub file: String,
    pub section: Vec<String>,
    /// 저장 방식까지 바꿀 수 있다. 아니면 접속 값만 채운다
    pub complete: bool,
}

impl Found {
    pub fn id(&self) -> String {
        format!("file:{}#{}", self.file, self.section.join("/"))
    }
}

/// 연결 이름에서 파일과 구역. 서버 폴더 밖을 가리키면 `None`
pub(super) fn parse_id(id: &str) -> Option<(&str, &str)> {
    let (file, section) = id.strip_prefix("file:")?.split_once('#')?;
    let inside = !file.is_empty() && !file.contains(['\\', ':']) && Path::new(file).components().all(|c| matches!(c, Component::Normal(_)));
    inside.then_some((file, section))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Host,
    Port,
    Database,
    User,
    Password,
    Url,
    Kind,
    Switch,
}

fn norm(s: &str) -> String {
    s.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_lowercase()).collect()
}

fn names_sql(s: &str) -> bool {
    ["mysql", "mariadb", "database", "sql", "jdbc", "storage"].iter().any(|w| s.contains(w)) || s == "db"
}

fn role(e: &Entry) -> Option<Role> {
    let full = norm(e.key().rsplit('.').next().unwrap_or(""));
    let in_db = e.section().iter().any(|s| names_sql(&norm(s)));
    let is_bool = matches!(e.value.to_ascii_lowercase().as_str(), "true" | "false");
    let is_backend = BACKENDS.contains(&e.value.to_ascii_lowercase().as_str());
    if is_bool {
        let named = ["usemysql", "enablemysql", "mysqlenabled", "mysql", "usemariadb", "mariadb", "usedatabase", "databaseenabled", "enabledatabase", "usesql"].contains(&full.as_str());
        return (named || (in_db && matches!(full.as_str(), "enabled" | "enable" | "use"))).then_some(Role::Switch);
    }
    if is_backend && (matches!(full.as_str(), "type" | "driver" | "engine" | "backend" | "dialect" | "provider" | "method" | "mode" | "storage" | "database" | "db") || names_sql(&full)) {
        return Some(Role::Kind);
    }
    if matches!(full.as_str(), "database" | "databasename" | "db" | "dbname" | "schema") {
        return Some(Role::Database);
    }
    let prefix = ["mysql", "mariadb", "database", "jdbc", "sql", "db", "storage"].iter().find_map(|p| full.strip_prefix(p).filter(|r| !r.is_empty()));
    match prefix.unwrap_or(&full) {
        "host" | "hostname" | "address" | "ip" | "server" | "serverip" | "serveraddress" => Some(Role::Host),
        "port" => Some(Role::Port),
        "database" | "databasename" | "db" | "dbname" | "schema" => Some(Role::Database),
        "name" if prefix.is_some() || in_db => Some(Role::Database),
        "user" | "username" | "login" => Some(Role::User),
        "password" | "pass" | "pwd" => Some(Role::Password),
        "url" | "jdbcurl" | "connectionurl" | "uri" if e.value.starts_with("jdbc:") => Some(Role::Url),
        _ => None,
    }
}

struct Group<'a> {
    section: Vec<String>,
    of: Vec<(Role, &'a Entry)>,
    kind: Option<&'a Entry>,
    switch: Option<&'a Entry>,
}

impl Group<'_> {
    fn get(&self, role: Role) -> Option<&Entry> {
        self.of.iter().find(|(r, _)| *r == role).map(|(_, e)| *e)
    }
}

fn groups<'a>(all: &'a [Entry], text: &str) -> Vec<Group<'a>> {
    let lower = text.to_ascii_lowercase();
    let knows_sql = lower.contains("mysql") || lower.contains("mariadb");
    let roles: Vec<(Role, &Entry)> = all.iter().filter_map(|e| Some((role(e)?, e))).collect();
    let mut sections: Vec<&[String]> = Vec::new();
    for (_, e) in &roles {
        if !sections.contains(&e.section()) {
            sections.push(e.section());
        }
    }
    let only = |pick: &dyn Fn(&(Role, &'a Entry)) -> bool| {
        let mut found = roles.iter().filter(|r| pick(r));
        let first = found.next()?;
        found.next().is_none().then_some(first.1)
    };
    let mut out = Vec::new();
    for section in sections {
        if section.iter().any(|s| OTHER.iter().any(|o| norm(s).contains(o))) {
            continue;
        }
        let of: Vec<_> = roles.iter().filter(|(_, e)| e.section() == section).copied().collect();
        let has = |r: Role| of.iter().any(|(o, _)| *o == r);
        let url = of.iter().find(|(r, _)| *r == Role::Url).map(|(_, e)| e.value.as_str());
        let server = has(Role::Host) && has(Role::Database) || url.is_some();
        // 다른 DB만 아는 모드는 연결할 수 없다
        let other_only = !knows_sql && (lower.contains("postgre") || lower.contains("mongo") || lower.contains("redis"));
        if !server || !has(Role::User) || !has(Role::Password) || other_only {
            continue;
        }
        let find = |r: Role| of.iter().find(|(o, _)| *o == r).map(|(_, e)| *e);
        // 저장 방식은 같은 구역, 위 구역, 파일에 하나뿐인 것 차례로
        let kind = find(Role::Kind)
            .or_else(|| (0..section.len()).rev().find_map(|n| roles.iter().find(|(r, e)| *r == Role::Kind && e.section() == &section[..n]).map(|(_, e)| *e)))
            .or_else(|| only(&|(r, _)| *r == Role::Kind));
        let switch = find(Role::Switch).or_else(|| only(&|(r, e)| *r == Role::Switch && { let k = norm(e.key()); k.contains("mysql") || k.contains("mariadb") }));
        out.push(Group { section: section.to_vec(), of, kind: kind.filter(|_| knows_sql), switch: switch.filter(|_| knows_sql) });
    }
    out
}

/// `sqlite` → `mysql`/`mariadb`, 원래 글자 모양(대문자 등)에 맞춰
fn backend(old: &str, text: &str) -> String {
    if ["mysql", "mariadb"].contains(&old.to_ascii_lowercase().as_str()) {
        return old.to_owned();
    }
    let maria = text.to_ascii_lowercase().contains("mariadb");
    if old.chars().all(|c| !c.is_ascii_lowercase()) {
        if maria { "MARIADB" } else { "MYSQL" }
    } else if old.chars().all(|c| !c.is_ascii_uppercase()) {
        if maria { "mariadb" } else { "mysql" }
    } else if maria {
        "MariaDB"
    } else {
        "MySQL"
    }
    .to_owned()
}

/// 이 구역을 연결할 때 바꿀 항목과 새 값, 따옴표 없이 쓸지
fn changes<'a>(g: &'a Group<'a>, text: &str, t: &Target) -> Vec<(&'a Entry, String, bool)> {
    let mut out: Vec<(&Entry, String, bool)> = Vec::new();
    if let Some(e) = g.kind {
        out.push((e, backend(&e.value, text), false));
    }
    if let Some(e) = g.switch {
        out.push((e, "true".into(), true));
    }
    let port = g.get(Role::Port);
    if let Some(e) = g.get(Role::Host) {
        // 포트 칸이 따로 없으면 주소에 붙인다
        let plain = port.is_some() || (t.port == 3306 && !e.value.contains(':'));
        out.push((e, if plain { "127.0.0.1".into() } else { format!("127.0.0.1:{}", t.port) }, false));
    }
    if let Some(e) = port {
        out.push((e, t.port.to_string(), true));
    }
    if let Some(e) = g.get(Role::Url) {
        let scheme = if e.value.starts_with("jdbc:mysql") || !text.to_ascii_lowercase().contains("mariadb") { "mysql" } else { "mariadb" };
        out.push((e, format!("jdbc:{scheme}://127.0.0.1:{}/{}", t.port, t.db), false));
    }
    for (r, v) in [(Role::Database, &t.db), (Role::User, &t.db), (Role::Password, &t.password)] {
        if let Some(e) = g.get(r) {
            out.push((e, v.clone(), false));
        }
    }
    out.retain(|(e, new, _)| e.value != *new);
    out
}

/// 한 파일에서 연결할 수 있는 구역
pub(super) fn detect(file: &str, text: &str) -> Vec<Found> {
    let Some(format) = config_keys::format_of(file) else { return Vec::new() };
    groups(&config_keys::entries(format, text), text)
        .into_iter()
        .map(|g| Found {
            file: file.to_owned(),
            complete: g.kind.is_some() || g.switch.is_some() || g.get(Role::Url).is_some_and(|e| e.value.starts_with("jdbc:mysql") || e.value.starts_with("jdbc:mariadb")),
            section: g.section,
        })
        .collect()
}

fn with_group<T>(file: &str, text: &str, section: &str, job: impl FnOnce(Format, &Group) -> T) -> Option<T> {
    let format = config_keys::format_of(file)?;
    let all = config_keys::entries(format, text);
    groups(&all, text).iter().find(|g| g.section.join("/") == section).map(|g| job(format, g))
}

/// 켜면 바뀌는 값 (이미 맞으면 빈 목록)
pub(super) fn preview(file: &str, text: &str, section: &str, t: &Target) -> Vec<Change> {
    with_group(file, text, section, |_, g| {
        let secret = g.get(Role::Password).map(|e| e.path.clone());
        changes(g, text, t).into_iter().map(|(e, to, _)| Change { secret: Some(&e.path) == secret.as_ref(), key: e.path.clone(), from: e.value.clone(), to }).collect()
    })
    .unwrap_or_default()
}

/// 접속 값을 채운 새 내용. 그 구역을 찾지 못하면 `None`
pub(super) fn connect(file: &str, text: &str, section: &str, t: &Target) -> Option<String> {
    with_group(file, text, section, |format, g| {
        let list = changes(g, text, t);
        config_keys::replace(format, text, &list.iter().map(|(e, v, bare)| (*e, v.as_str(), *bare)).collect::<Vec<_>>())
    })
}

/// 엔진이 맞추는 항목: (키, 비밀번호인지)
pub(super) fn managed_keys(file: &str, text: &str, section: &str) -> Vec<(Vec<String>, bool)> {
    with_group(file, text, section, |_, g| {
        let own = [Role::Host, Role::Port, Role::Database, Role::User, Role::Password, Role::Url].into_iter().filter_map(|r| g.get(r).map(|e| (e.path.clone(), r == Role::Password)));
        own.chain([g.kind, g.switch].into_iter().flatten().map(|e| (e.path.clone(), false))).collect()
    })
    .unwrap_or_default()
}

/// 서버의 설정 파일을 모두 훑는다 (블로킹)
pub(super) fn scan_configs(server: &Path, root: &str) -> Vec<Found> {
    let mut out = Vec::new();
    let mut left = MAX_FILES;
    walk(&server.join(root), root, 0, &mut left, &mut out);
    out.sort_by_key(Found::id);
    out
}

fn walk(dir: &Path, rel: &str, depth: usize, left: &mut usize, out: &mut Vec<Found>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if *left == 0 {
            return;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = format!("{rel}/{name}");
        // 링크는 따라가지 않는다 (서버 폴더 밖일 수 있다)
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            if depth < MAX_DEPTH && !SKIP_DIRS.contains(&name.to_ascii_lowercase().as_str()) {
                walk(&entry.path(), &path, depth + 1, left, out);
            }
        } else if kind.is_file() && config_keys::format_of(&name).is_some() {
            *left -= 1;
            if entry.metadata().is_ok_and(|m| m.len() <= MAX_FILE)
                && let Ok(text) = std::fs::read_to_string(entry.path())
                && { let l = text.to_ascii_lowercase(); l.contains("user") && l.contains("pass") }
            {
                out.extend(detect(&path, &text));
            }
        }
    }
}

/// jar 안에 MySQL·MariaDB를 쓰는 코드가 있다 (목록만 읽어 빠르다)
pub(super) fn jar_supports_sql(path: &Path) -> bool {
    let Ok(file) = std::fs::File::open(path) else { return false };
    let Ok(zip) = zip::ZipArchive::new(std::io::BufReader::new(file)) else { return false };
    zip.file_names().any(|n| { let n = n.map(|n| n.to_ascii_lowercase()).unwrap_or_default(); n.contains("mysql") || n.contains("mariadb") })
}

/// 설정 파일의 주인일 것 같은 이름인지 (`config/ledger-common.toml` ↔ `ledger-1.3.5.jar`)
pub(super) fn belongs(file: &str, jar: &str, name: Option<&str>) -> bool {
    let Some(first) = file.split('/').nth(1) else { return false };
    let stem = norm(first.split(['.', '-', '_']).next().unwrap_or(first));
    let whole = norm(first.rsplit_once('.').map_or(first, |(s, _)| s));
    let jar: String = jar.split(['-', '_', '+', ' ']).next().unwrap_or(jar).trim_end_matches(".jar").to_owned();
    [Some(jar.as_str()), name].into_iter().flatten().map(norm).any(|n| n.len() >= 3 && (n == stem || n == whole))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> Target {
        Target { port: 3307, db: "srv_x".into(), password: "Pw1".into() }
    }

    fn one(file: &str, text: &str) -> (Found, String) {
        let found = detect(file, text);
        assert_eq!(found.len(), 1, "{file}: {found:?}");
        let section = found[0].section.join("/");
        let next = connect(file, text, &section, &target()).unwrap();
        // 다시 맞춰도 그대로, 다시 찾아도 같은 자리
        assert!(preview(file, &next, &section, &target()).is_empty(), "{next}");
        assert_eq!(detect(file, &next)[0].id(), found[0].id());
        (found[0].clone(), next)
    }

    #[test]
    fn nested_yaml_with_a_storage_type() {
        let text = "storage:\n  # SQLITE or MYSQL\n  type: SQLITE\n  mysql:\n    host: localhost\n    port: 3306\n    database: minecraft\n    username: root\n    password: ''\n  redis:\n    host: localhost\n    database: 0\n    user: a\n    password: b\n";
        let (f, next) = one("plugins/Homes/config.yml", text);
        assert!(f.complete && f.id() == "file:plugins/Homes/config.yml#storage/mysql");
        assert!(next.contains("type: 'MYSQL'") && next.contains("port: 3307\n") && next.contains("password: 'Pw1'"));
        assert!(next.contains("  redis:\n    host: localhost\n    database: 0\n    user: a\n    password: b\n"));
        let preview = preview("plugins/Homes/config.yml", text, "storage/mysql", &target());
        assert_eq!(preview.iter().filter(|c| c.secret).count(), 1);
        assert_eq!(managed_keys("plugins/Homes/config.yml", text, "storage/mysql").len(), 6);
    }

    #[test]
    fn flat_json_toml_and_hocon() {
        let (f, next) = one("config/eco.json", "{\n  \"useMySQL\": false,\n  \"mysqlHost\": \"localhost\",\n  \"mysqlDatabase\": \"eco\",\n  \"mysqlUser\": \"root\",\n  \"mysqlPassword\": \"\"\n}\n");
        assert!(f.complete && next.contains("\"useMySQL\": true") && next.contains("\"mysqlHost\": \"127.0.0.1:3307\""));
        let (f, next) = one("config/log.toml", "[database]\n# mariadb works too\ntype = \"sqlite\"\nurl = \"jdbc:sqlite:log.db\"\nusername = \"\"\npassword = \"\"\n");
        assert!(f.complete && next.contains("type = \"mariadb\"") && next.contains("url = \"jdbc:mariadb://127.0.0.1:3307/srv_x\""));
        // 켜는 값을 모르면 접속 값만 채운다
        let (f, next) = one("config/x.conf", "sql {\n  address = localhost\n  port = \"3306\"\n  name = x\n  user = root\n  pass = root\n}\n");
        assert!(!f.complete && next.contains("port = \"3307\"") && next.contains("name = \"srv_x\""));
    }

    /// 실제 서버 폴더에서 무엇을 찾는지 본다: `DSE_SCAN_DIR=<서버 폴더> cargo test -p dse-core --lib scan_a_real -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn scan_a_real_server_folder() {
        let dir = std::path::PathBuf::from(std::env::var("DSE_SCAN_DIR").unwrap());
        for (root, folder) in [("config", "mods"), ("plugins", "plugins")] {
            let t = std::time::Instant::now();
            println!("{root}: {:#?} in {:?}", scan_configs(&dir, root), t.elapsed());
            let t = std::time::Instant::now();
            let jars = std::fs::read_dir(dir.join(folder)).into_iter().flatten().flatten().map(|e| e.path()).collect::<Vec<_>>();
            println!("{} jars, with SQL: {:?} in {:?}", jars.len(), jars.iter().filter(|p| jar_supports_sql(p)).filter_map(|p| p.file_name()).collect::<Vec<_>>(), t.elapsed());
        }
    }

    #[test]
    fn other_logins_are_left_alone() {
        for text in [
            "mail:\n  host: smtp.example.com\n  database: x\n  user: a\n  password: b\n",
            "web:\n  host: 0.0.0.0\n  port: 80\n  username: admin\n  password: admin\n",
            "db:\n  # postgresql\n  host: a\n  database: b\n  user: c\n  password: d\n",
        ] {
            assert!(detect("config/a.yml", text).is_empty(), "{text}");
        }
        assert!(parse_id("file:config/a.yml#x").is_some());
        for bad in ["file:../a.yml#x", "file:/a.yml#x", "file:C:/a.yml#x", "file:config/../../a#x", "luckperms"] {
            assert!(parse_id(bad).is_none(), "{bad}");
        }
        assert!(belongs("config/ledger-common.toml", "ledger-1.3.5.jar", None) && belongs("plugins/HomesPlus/config.yml", "x.jar", Some("Homes-Plus")));
        assert!(!belongs("config/a.yml", "ab-1.jar", Some("A")));
    }
}
