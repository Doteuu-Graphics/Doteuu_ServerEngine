//! 공유 데이터베이스 (MariaDB)
//!
//! 엔진이 MariaDB 서버 하나를 공식 배포판으로 설치해 관리하고, **네트워크마다·단독 서버마다 데이터베이스와 계정을 따로** 만든다.
//! - 이 PC 안(`127.0.0.1`)에서만 접속을 받는다. HeidiSQL·DBeaver 같은 도구도 이 PC에서 접속할 수 있다.
//! - 관리자 계정(`root`)과 서버별 계정의 비밀번호는 엔진이 만들어 비밀 저장소(`secrets.bin`)에만 둔다.
//!   관리 화면에서 사람만 볼 수 있다. 서버별 계정은 자기 데이터베이스에만 권한이 있다.
//! - 엔진은 MariaDB에 딸린 `mariadb`·`mariadb-admin`·`mariadb-dump`를 실행해 다룬다(러스트 DB 라이브러리를 더하지 않는다).
//!   비밀번호는 명령줄이 아니라 잠깐 쓰고 지우는 옵션 파일로 넘긴다.
//! - 엔진이 켜질 때 함께 켜지고, 엔진이 서버들을 모두 멈춘 뒤 마지막에 멈춘다.

use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::io::AsyncWriteExt;

use super::Engine;
use crate::{
    CoreError, CoreResult, InstanceId, Principal,
    authz::{Access, authorize},
    provision::{http_client, mariadb, ports::os_ports_in_use},
    task::{Progress, TaskInfo, TaskKind, TaskStep},
    util::write_atomic,
};

const ROOT_SECRET: &str = "db/root";
const USER_SECRET_PREFIX: &str = "db/user/";
const CONFIG_FILE: &str = "database.json";
const KEEP_DUMPS: usize = 10;
const MAX_QUERY_ROWS: usize = 500;

/// 엔진이 기억하는 DB 서버 설정 (`<data>/database/database.json`)
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DbConfig {
    pub version: Option<String>,
    pub port: Option<u16>,
    /// 엔진이 켜질 때 함께 켠다
    #[serde(default = "yes")]
    pub auto_start: bool,
}

fn yes() -> bool {
    true
}

/// 실행 중인 MariaDB
#[derive(Debug, Default)]
pub(super) struct DbProcess {
    child: Option<tokio::process::Child>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseInfo {
    pub name: String,
    /// `network` 또는 `server`
    pub owner_kind: String,
    pub owner_id: String,
    /// 네트워크·서버 이름 (없어졌으면 비어 있음)
    pub owner_name: String,
    pub user: String,
    pub size_bytes: u64,
    pub tables: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseStatus {
    /// 이 컴퓨터용 공식 배포판이 있는지
    pub supported: bool,
    pub installed: bool,
    pub version: Option<String>,
    pub running: bool,
    pub host: String,
    pub port: Option<u16>,
    pub admin_user: String,
    pub auto_start: bool,
    pub databases: Vec<DatabaseInfo>,
}

/// 접속 정보 (사람이 볼 때만 비밀번호 포함)
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DbCredentials {
    pub host: String,
    pub port: u16,
    pub database: Option<String>,
    pub user: String,
    pub password: String,
    pub jdbc_url: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunQuery {
    pub sql: String,
}

/// 데이터베이스 이름으로 써도 되는지 (엔진이 만든 이름만)
pub(super) fn valid_db_name(name: &str) -> bool {
    (name.starts_with("net_") || name.starts_with("srv_"))
        && name.len() <= 32
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// 소유자(네트워크·단독 서버) ID → 데이터베이스 이름. 계정 이름도 같다.
pub(super) fn db_name(kind: &str, owner_id: &str) -> String {
    let tail: String = owner_id
        .chars()
        .rev()
        .take(10)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let prefix = if kind == "network" { "net" } else { "srv" };
    format!("{prefix}_{}", tail.to_ascii_lowercase())
}

/// 비밀번호: 영문·숫자 24자 (SQL·설정 파일 어디에 넣어도 따옴표 문제가 없다)
fn new_password() -> CoreResult<String> {
    const CHARS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
    let mut raw = [0u8; 24];
    getrandom::fill(&mut raw).map_err(|e| CoreError::Internal(format!("no randomness: {e}")))?;
    Ok(raw
        .iter()
        .map(|b| CHARS[*b as usize % CHARS.len()] as char)
        .collect())
}

fn jdbc(port: u16, db: Option<&str>) -> String {
    format!("jdbc:mariadb://127.0.0.1:{port}/{}", db.unwrap_or(""))
}

/// `mariadb --batch` 출력 → (열, 줄). 탭·줄바꿈은 `\t`·`\n`으로 이스케이프돼 온다.
fn parse_batch(out: &str) -> (Vec<String>, Vec<Vec<String>>) {
    let unescape = |s: &str| {
        s.replace("\\t", "\t")
            .replace("\\n", "\n")
            .replace("\\\\", "\\")
    };
    let mut lines = out.lines();
    let columns = lines
        .next()
        .map(|l| l.split('\t').map(unescape).collect())
        .unwrap_or_default();
    let rows = lines
        .map(|l| l.split('\t').map(unescape).collect())
        .collect();
    (columns, rows)
}

#[cfg(windows)]
fn no_window(cmd: &mut tokio::process::Command) {
    cmd.creation_flags(0x0800_0000);
}

#[cfg(not(windows))]
fn no_window(_: &mut tokio::process::Command) {}

impl Engine {
    fn db_dir(&self) -> PathBuf {
        self.data_root.database_dir()
    }

    fn db_runtimes(&self) -> PathBuf {
        self.data_root.mariadb_runtimes_dir()
    }

    pub(super) fn db_config(&self) -> DbConfig {
        std::fs::read(self.db_dir().join(CONFIG_FILE))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_else(|| DbConfig {
                auto_start: true,
                ..DbConfig::default()
            })
    }

    fn save_db_config(&self, c: &DbConfig) -> CoreResult<()> {
        let dir = self.db_dir();
        std::fs::create_dir_all(&dir).map_err(|e| CoreError::io(&dir, e))?;
        let path = dir.join(CONFIG_FILE);
        write_atomic(&path, &serde_json::to_vec_pretty(c).unwrap_or_default())
            .map_err(|e| CoreError::io(&path, e))
    }

    fn db_home(&self) -> CoreResult<PathBuf> {
        let version = self
            .db_config()
            .version
            .ok_or_else(|| CoreError::Conflict("the database is not installed".into()))?;
        let home = mariadb::home(&self.db_runtimes(), &version);
        if !mariadb::installed(&home) {
            return Err(CoreError::Conflict("the database is not installed".into()));
        }
        Ok(home)
    }

    fn db_port(&self) -> CoreResult<u16> {
        self.db_config()
            .port
            .ok_or_else(|| CoreError::Conflict("the database is not installed".into()))
    }

    fn root_password(&self) -> CoreResult<String> {
        self.secrets
            .get(ROOT_SECRET)?
            .ok_or_else(|| CoreError::Conflict("the database admin password is missing".into()))
    }

    pub(super) fn db_user_password(&self, db: &str) -> CoreResult<Option<String>> {
        self.secrets.get(&format!("{USER_SECRET_PREFIX}{db}"))
    }

    /// 접속용 옵션 파일 (비밀번호를 명령줄에 두지 않는다). 다 쓰면 지운다.
    fn client_options(&self, user: &str, password: &str, port: u16) -> CoreResult<PathBuf> {
        let dir = self.db_dir();
        std::fs::create_dir_all(&dir).map_err(|e| CoreError::io(&dir, e))?;
        let path = dir.join(format!(".client-{}.cnf", crate::util::new_ulid()));
        let text = format!(
            "[client]\nuser={user}\npassword={password}\nhost=127.0.0.1\nport={port}\nprotocol=TCP\n"
        );
        write_atomic(&path, text.as_bytes()).map_err(|e| CoreError::io(&path, e))?;
        Ok(path)
    }

    /// MariaDB 도구 실행. `stdin`이 있으면 넣어 준다. (표준 출력)
    async fn db_tool(
        &self,
        tool: &str,
        args: &[String],
        stdin: Option<&[u8]>,
        as_user: Option<(&str, &str)>,
    ) -> CoreResult<String> {
        let home = self.db_home()?;
        let port = self.db_port()?;
        let root;
        let (user, password) = match as_user {
            Some(u) => u,
            None => {
                root = self.root_password()?;
                ("root", root.as_str())
            }
        };
        let options = self.client_options(user, password, port)?;
        let mut cmd = tokio::process::Command::new(mariadb::exe(&home, tool));
        cmd.arg(format!("--defaults-extra-file={}", options.display()))
            .args(args)
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        no_window(&mut cmd);
        let result = async {
            let mut child = cmd
                .spawn()
                .map_err(|e| CoreError::Internal(format!("cannot run {tool}: {e}")))?;
            if let (Some(data), Some(mut input)) = (stdin, child.stdin.take()) {
                input
                    .write_all(data)
                    .await
                    .map_err(|e| CoreError::Internal(format!("{tool}: {e}")))?;
                drop(input);
            }
            let out = tokio::time::timeout(Duration::from_secs(600), child.wait_with_output())
                .await
                .map_err(|_| CoreError::Conflict(format!("{tool} took too long")))?
                .map_err(|e| CoreError::Internal(format!("{tool}: {e}")))?;
            if !out.status.success() {
                let err = String::from_utf8_lossy(&out.stderr);
                return Err(CoreError::Conflict(format!(
                    "{tool}: {}",
                    err.trim().chars().take(400).collect::<String>()
                )));
            }
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        }
        .await;
        let _ = std::fs::remove_file(&options);
        result
    }

    async fn sql(
        &self,
        database: Option<&str>,
        query: &str,
    ) -> CoreResult<(Vec<String>, Vec<Vec<String>>)> {
        let mut args = vec!["--batch".to_owned(), format!("--execute={query}")];
        if let Some(db) = database {
            args.push(db.to_owned());
        }
        Ok(parse_batch(
            &self.db_tool("mariadb", &args, None, None).await?,
        ))
    }

    async fn db_ping(&self) -> bool {
        self.db_tool("mariadb-admin", &["ping".to_owned()], None, None)
            .await
            .is_ok_and(|o| o.contains("alive"))
    }

    fn write_server_options(&self, home: &Path, port: u16) -> CoreResult<PathBuf> {
        let dir = self.db_dir();
        let data = dir.join("data");
        let slash = |p: &Path| p.display().to_string().replace('\\', "/");
        let text = format!(
            "[mysqld]\nbasedir={}\ndatadir={}\nport={port}\nbind-address=127.0.0.1\nskip-name-resolve\n\
             character-set-server=utf8mb4\ncollation-server=utf8mb4_unicode_ci\n\
             innodb_buffer_pool_size=128M\nmax_connections=200\nlog-error={}\n",
            slash(home),
            slash(&data),
            slash(&dir.join("mariadb.log")),
        );
        let path = dir.join("my.ini");
        write_atomic(&path, text.as_bytes()).map_err(|e| CoreError::io(&path, e))?;
        Ok(path)
    }

    /// MariaDB를 켠다 (이미 켜져 있으면 그대로). `init_file`은 처음 한 번만.
    async fn spawn_db(&self, init_file: Option<&Path>) -> CoreResult<()> {
        if self.db_ping().await {
            return Ok(());
        }
        let home = self.db_home()?;
        let port = self.db_port()?;
        let options = self.write_server_options(&home, port)?;
        let mut cmd = tokio::process::Command::new(mariadb::exe(&home, "mariadbd"));
        cmd.arg(format!("--defaults-file={}", options.display()));
        if let Some(f) = init_file {
            cmd.arg(format!(
                "--init-file={}",
                f.display().to_string().replace('\\', "/")
            ));
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        no_window(&mut cmd);
        let child = cmd
            .spawn()
            .map_err(|e| CoreError::Internal(format!("cannot start MariaDB: {e}")))?;
        self.database.lock().await.child = Some(child);
        for _ in 0..60 {
            tokio::time::sleep(Duration::from_millis(500)).await;
            if self.db_ping().await {
                return Ok(());
            }
            let exited = self
                .database
                .lock()
                .await
                .child
                .as_mut()
                .and_then(|c| c.try_wait().ok().flatten());
            if let Some(status) = exited {
                return Err(CoreError::Conflict(format!(
                    "MariaDB stopped right away ({status}); see database/mariadb.log"
                )));
            }
        }
        Err(CoreError::Conflict(
            "MariaDB did not answer in time; see database/mariadb.log".into(),
        ))
    }

    /// 엔진이 켜질 때: 설치돼 있고 자동 시작이면 켠다
    pub(super) async fn start_database_if_installed(self: Arc<Self>) {
        let c = self.db_config();
        if c.version.is_some()
            && c.auto_start
            && self.db_home().is_ok()
            && let Err(e) = self.spawn_db(None).await
        {
            tracing::warn!("database did not start: {e}");
        }
    }

    /// 엔진 종료 때 (서버들을 멈춘 뒤)
    pub(super) async fn stop_database_quietly(&self) {
        if self.db_home().is_err() {
            return;
        }
        let _ = self
            .db_tool("mariadb-admin", &["shutdown".to_owned()], None, None)
            .await;
        let mut p = self.database.lock().await;
        if let Some(child) = p.child.as_mut()
            && tokio::time::timeout(Duration::from_secs(30), child.wait())
                .await
                .is_err()
        {
            let _ = child.kill().await;
        }
        p.child = None;
    }

    // ---------- 설치 ----------

    /// 공식 MariaDB를 받아 설치하고 처음 설정까지 한다 (작업)
    pub fn install_database(self: &Arc<Self>, who: &Principal) -> CoreResult<TaskInfo> {
        authorize(who, Access::Admin)?;
        if !who.is_human() {
            return Err(CoreError::PermissionDenied);
        }
        if mariadb::platform_suffix().is_none() {
            return Err(CoreError::Unsupported(
                "MariaDB has no official build for this computer".into(),
            ));
        }
        let task = self.tasks.start(TaskKind::InstallRuntime, None);
        let engine = Arc::clone(self);
        let (task_id, by) = (task.id.clone(), super::logs::actor(who));
        tokio::spawn(async move {
            match engine.run_install_database(&task_id).await {
                Ok(version) => {
                    engine
                        .tasks
                        .update(&task_id, |t| t.detail = Some(format!("MariaDB {version}")));
                    engine.tasks.succeed(&task_id);
                    engine.engine_admin_log_by(
                        &by,
                        "database.install",
                        json!({ "version": version }),
                    );
                }
                Err(e) => {
                    tracing::warn!("installing MariaDB failed: {e}");
                    engine.tasks.fail(&task_id, &e);
                }
            }
        });
        Ok(task)
    }

    async fn run_install_database(&self, task_id: &str) -> CoreResult<String> {
        self.tasks.set_step(task_id, TaskStep::Resolve);
        let client = http_client()?;
        let release = mariadb::resolve(client).await?;
        let runtimes = self.db_runtimes();
        let home = mariadb::home(&runtimes, &release.version);
        if !mariadb::installed(&home) {
            self.tasks.set_step(task_id, TaskStep::Download);
            let cache = self.data_root.downloads_dir();
            std::fs::create_dir_all(&cache).map_err(|e| CoreError::io(&cache, e))?;
            let archive = cache.join(&release.file_name);
            let ok = {
                let (a, s) = (archive.clone(), release.sha512.clone());
                tokio::task::spawn_blocking(move || {
                    mariadb::sha512_matches(&a, &s).unwrap_or(false)
                })
                .await
                .unwrap_or(false)
            };
            if !ok {
                let tid = task_id.to_owned();
                crate::provision::download_to(
                    client,
                    &release.url,
                    &archive,
                    "mariadb",
                    |done, total| {
                        self.tasks
                            .update(&tid, |t| t.progress = Some(Progress { done, total }));
                    },
                )
                .await?;
            }
            self.tasks.set_step(task_id, TaskStep::Verify);
            let (a, s) = (archive.clone(), release.sha512.clone());
            let verified = tokio::task::spawn_blocking(move || mariadb::sha512_matches(&a, &s))
                .await
                .map_err(|e| CoreError::Internal(e.to_string()))??;
            if !verified {
                let _ = std::fs::remove_file(&archive);
                return Err(CoreError::Conflict(
                    "the MariaDB download does not match its SHA-512".into(),
                ));
            }
            self.tasks.set_step(task_id, TaskStep::Install);
            let (a, r, rt) = (archive.clone(), release.clone(), runtimes.clone());
            tokio::task::spawn_blocking(move || mariadb::install(&a, &r, &rt))
                .await
                .map_err(|e| CoreError::Internal(e.to_string()))??;
        }

        self.tasks.set_step(task_id, TaskStep::Configure);
        let mut config = self.db_config();
        let first = config.version.is_none() || !self.db_dir().join("data").join("mysql").is_dir();
        config.version = Some(release.version.clone());
        if config.port.is_none() {
            let used = os_ports_in_use();
            config.port = std::iter::once(3306)
                .chain(3307..=3399)
                .find(|p| !used.contains(p));
        }
        config.port.ok_or_else(|| {
            CoreError::Conflict("no free port for the database (3306-3399)".into())
        })?;
        self.save_db_config(&config)?;
        if first {
            self.init_database_dir(&home).await?;
        } else {
            self.spawn_db(None).await?;
        }
        Ok(release.version)
    }

    /// 새 데이터 폴더를 만들고, 관리자 비밀번호를 정한 뒤 켠다
    async fn init_database_dir(&self, home: &Path) -> CoreResult<()> {
        let data = self.db_dir().join("data");
        if data.exists() {
            std::fs::remove_dir_all(&data).map_err(|e| CoreError::io(&data, e))?;
        }
        let windows_tool = mariadb::exe(home, "mariadb-install-db");
        let mut cmd = if windows_tool.is_file() {
            let mut c = tokio::process::Command::new(windows_tool);
            c.arg(format!("--datadir={}", data.display()));
            c
        } else {
            let mut c =
                tokio::process::Command::new(home.join("scripts").join("mariadb-install-db"));
            c.arg("--no-defaults")
                .arg(format!("--basedir={}", home.display()))
                .arg(format!("--datadir={}", data.display()))
                .arg("--auth-root-authentication-method=normal");
            c
        };
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        no_window(&mut cmd);
        let out = cmd
            .output()
            .await
            .map_err(|e| CoreError::Internal(format!("mariadb-install-db: {e}")))?;
        if !out.status.success() {
            return Err(CoreError::Conflict(format!(
                "mariadb-install-db failed: {}",
                String::from_utf8_lossy(&out.stderr)
                    .trim()
                    .chars()
                    .take(400)
                    .collect::<String>()
            )));
        }
        // 처음 켤 때만 실행되는 설정 (관리자 비밀번호, 익명 계정 지우기)
        let root = new_password()?;
        self.secrets.set(ROOT_SECRET, &root)?;
        let init = self.db_dir().join(".init.sql");
        let sql = format!(
            // 설치 도구가 이미 만든 root 계정(비밀번호 없음)도 있을 수 있어 모두 비밀번호를 정한다.
            // PC 이름으로 만든 root 계정과 익명 계정은 지운다.
            "DELETE FROM mysql.global_priv WHERE User='' OR (User='root' AND Host NOT IN ('localhost','127.0.0.1','::1'));\n\
             FLUSH PRIVILEGES;\n\
             CREATE USER IF NOT EXISTS 'root'@'127.0.0.1' IDENTIFIED BY '{root}';\n\
             ALTER USER 'root'@'localhost' IDENTIFIED BY '{root}';\n\
             ALTER USER 'root'@'127.0.0.1' IDENTIFIED BY '{root}';\n\
             ALTER USER IF EXISTS 'root'@'::1' IDENTIFIED BY '{root}';\n\
             GRANT ALL PRIVILEGES ON *.* TO 'root'@'127.0.0.1' WITH GRANT OPTION;\n\
             DROP DATABASE IF EXISTS test;\n\
             FLUSH PRIVILEGES;\n"
        );
        write_atomic(&init, sql.as_bytes()).map_err(|e| CoreError::io(&init, e))?;
        let started = self.spawn_db(Some(&init)).await;
        let _ = std::fs::remove_file(&init);
        started?;
        // 다음부터는 설정 파일 없이 켠다 (관리자 비밀번호가 다시 실행되지 않게 껐다 켠다)
        self.stop_database_quietly().await;
        self.spawn_db(None).await
    }

    // ---------- 상태·켜기·끄기 ----------

    pub async fn database_status(&self, who: &Principal) -> CoreResult<DatabaseStatus> {
        authorize(who, Access::Read)?;
        let c = self.db_config();
        let installed = self.db_home().is_ok();
        let running = installed && self.db_ping().await;
        let databases = if running {
            self.list_databases().await.unwrap_or_default()
        } else {
            Vec::new()
        };
        Ok(DatabaseStatus {
            supported: mariadb::platform_suffix().is_some(),
            installed,
            version: c.version,
            running,
            host: "127.0.0.1".into(),
            port: c.port,
            admin_user: "root".into(),
            auto_start: c.auto_start,
            databases,
        })
    }

    pub async fn start_database(&self, who: &Principal) -> CoreResult<DatabaseStatus> {
        authorize(who, Access::Operate)?;
        self.spawn_db(None).await?;
        self.engine_admin_log(who, "database.start", json!({}));
        self.database_status(who).await
    }

    pub async fn stop_database(&self, who: &Principal) -> CoreResult<DatabaseStatus> {
        authorize(who, Access::Admin)?;
        self.stop_database_quietly().await;
        self.engine_admin_log(who, "database.stop", json!({}));
        self.database_status(who).await
    }

    pub fn set_database_auto_start(&self, who: &Principal, on: bool) -> CoreResult<()> {
        authorize(who, Access::Admin)?;
        let mut c = self.db_config();
        c.auto_start = on;
        self.save_db_config(&c)
    }

    // ---------- 데이터베이스 ----------

    /// 서버가 쓸 데이터베이스의 (종류, 소유자 ID, 이름): 네트워크에 속하면 네트워크, 아니면 서버 자신
    pub(super) fn db_owner(&self, id: &InstanceId) -> CoreResult<(String, String, String)> {
        let instances = self.instances.read().expect("instances lock");
        let m = &instances
            .get(id)
            .ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?
            .manifest;
        Ok(match &m.network {
            Some(n) => ("network".into(), n.id.clone(), n.name.clone()),
            None => ("server".into(), id.to_string(), m.name.clone()),
        })
    }

    /// 같은 데이터베이스를 쓰는 서버들 (네트워크면 모든 구성원)
    pub(super) fn db_members(&self, id: &InstanceId) -> CoreResult<Vec<InstanceId>> {
        let (kind, owner, _) = self.db_owner(id)?;
        if kind == "server" {
            return Ok(vec![id.clone()]);
        }
        let instances = self.instances.read().expect("instances lock");
        Ok(instances
            .iter()
            .filter(|(_, r)| r.manifest.network.as_ref().is_some_and(|n| n.id == owner))
            .map(|(i, _)| i.clone())
            .collect())
    }

    async fn list_databases(&self) -> CoreResult<Vec<DatabaseInfo>> {
        let (_, rows) = self
            .sql(
                None,
                "SELECT s.schema_name, COALESCE(SUM(t.data_length + t.index_length), 0), COUNT(t.table_name) \
                 FROM information_schema.schemata s LEFT JOIN information_schema.tables t ON t.table_schema = s.schema_name \
                 WHERE s.schema_name LIKE 'net\\_%' OR s.schema_name LIKE 'srv\\_%' GROUP BY s.schema_name ORDER BY s.schema_name",
            )
            .await?;
        // 이름으로 소유자를 찾는다
        let owners: Vec<(String, String, String, String)> = {
            let instances = self.instances.read().expect("instances lock");
            let mut v = Vec::new();
            for (id, r) in instances.iter() {
                let m = &r.manifest;
                match &m.network {
                    Some(n) => v.push((
                        db_name("network", &n.id),
                        "network".to_owned(),
                        n.id.clone(),
                        n.name.clone(),
                    )),
                    None => v.push((
                        db_name("server", id.as_str()),
                        "server".to_owned(),
                        id.to_string(),
                        m.name.clone(),
                    )),
                }
            }
            v
        };
        Ok(rows
            .into_iter()
            .filter(|r| r.len() >= 3 && valid_db_name(&r[0]))
            .map(|r| {
                let owner = owners.iter().find(|o| o.0 == r[0]);
                DatabaseInfo {
                    user: r[0].clone(),
                    owner_kind: owner.map_or_else(
                        || {
                            if r[0].starts_with("net_") {
                                "network".into()
                            } else {
                                "server".into()
                            }
                        },
                        |o| o.1.clone(),
                    ),
                    owner_id: owner.map(|o| o.2.clone()).unwrap_or_default(),
                    owner_name: owner.map(|o| o.3.clone()).unwrap_or_default(),
                    size_bytes: r[1].parse().unwrap_or(0),
                    tables: r[2].parse().unwrap_or(0),
                    name: r[0].clone(),
                }
            })
            .collect())
    }

    /// 이 서버(네트워크)의 데이터베이스와 계정을 만든다 (이미 있으면 그대로)
    pub async fn create_server_database(
        &self,
        who: &Principal,
        id: &InstanceId,
    ) -> CoreResult<DatabaseInfo> {
        authorize(who, Access::Admin)?;
        let (kind, owner, label) = self.db_owner(id)?;
        let name = db_name(&kind, &owner);
        let password = match self.db_user_password(&name)? {
            Some(p) => p,
            None => {
                let p = new_password()?;
                self.secrets
                    .set(&format!("{USER_SECRET_PREFIX}{name}"), &p)?;
                p
            }
        };
        self.sql(
            None,
            &format!(
                "CREATE DATABASE IF NOT EXISTS `{name}` CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci; \
                 CREATE USER IF NOT EXISTS '{name}'@'127.0.0.1' IDENTIFIED BY '{password}'; \
                 CREATE USER IF NOT EXISTS '{name}'@'localhost' IDENTIFIED BY '{password}'; \
                 GRANT ALL PRIVILEGES ON `{name}`.* TO '{name}'@'127.0.0.1'; \
                 GRANT ALL PRIVILEGES ON `{name}`.* TO '{name}'@'localhost'; FLUSH PRIVILEGES;"
            ),
        )
        .await?;
        self.engine_admin_log(
            who,
            "database.create",
            json!({ "database": name, "owner": label }),
        );
        self.list_databases()
            .await?
            .into_iter()
            .find(|d| d.name == name)
            .ok_or_else(|| CoreError::Internal("the database was not created".into()))
    }

    /// 계정 비밀번호를 새로 만든다. 연결한 플러그인 설정은 다음 시작 때 새 값으로 바뀐다.
    pub async fn reset_database_password(&self, who: &Principal, db: &str) -> CoreResult<()> {
        authorize(who, Access::Admin)?;
        if !who.is_human() {
            return Err(CoreError::PermissionDenied);
        }
        if !valid_db_name(db) {
            return Err(CoreError::InvalidInput(
                "not a database made by the engine".into(),
            ));
        }
        let p = new_password()?;
        self.sql(None, &format!("ALTER USER '{db}'@'127.0.0.1' IDENTIFIED BY '{p}'; ALTER USER '{db}'@'localhost' IDENTIFIED BY '{p}';"))
            .await?;
        self.secrets.set(&format!("{USER_SECRET_PREFIX}{db}"), &p)?;
        self.engine_admin_log(who, "database.password", json!({ "database": db }));
        Ok(())
    }

    /// 데이터베이스와 계정을 지운다 (먼저 덤프를 남긴다)
    pub async fn drop_database(&self, who: &Principal, db: &str) -> CoreResult<()> {
        authorize(who, Access::Admin)?;
        if !who.is_human() {
            return Err(CoreError::PermissionDenied);
        }
        if !valid_db_name(db) {
            return Err(CoreError::InvalidInput(
                "not a database made by the engine".into(),
            ));
        }
        self.dump_database_quietly(db).await?;
        self.sql(None, &format!("DROP DATABASE IF EXISTS `{db}`; DROP USER IF EXISTS '{db}'@'127.0.0.1'; DROP USER IF EXISTS '{db}'@'localhost';"))
            .await?;
        self.secrets
            .remove_prefix(&format!("{USER_SECRET_PREFIX}{db}"))?;
        self.engine_admin_log(who, "database.drop", json!({ "database": db }));
        Ok(())
    }

    /// 접속 정보 (비밀번호 포함, 사람만). `db`가 없으면 관리자 계정.
    pub fn database_credentials(
        &self,
        who: &Principal,
        db: Option<&str>,
    ) -> CoreResult<DbCredentials> {
        authorize(who, Access::Admin)?;
        if !who.is_human() {
            return Err(CoreError::PermissionDenied);
        }
        let port = self.db_port()?;
        Ok(match db {
            None => DbCredentials {
                host: "127.0.0.1".into(),
                port,
                database: None,
                user: "root".into(),
                password: self.root_password()?,
                jdbc_url: jdbc(port, None),
            },
            Some(db) => {
                if !valid_db_name(db) {
                    return Err(CoreError::InvalidInput(
                        "not a database made by the engine".into(),
                    ));
                }
                let password = self.db_user_password(db)?.ok_or_else(|| {
                    CoreError::Conflict("no saved password for this database".into())
                })?;
                DbCredentials {
                    host: "127.0.0.1".into(),
                    port,
                    database: Some(db.into()),
                    user: db.into(),
                    password,
                    jdbc_url: jdbc(port, Some(db)),
                }
            }
        })
    }

    pub async fn database_tables(&self, who: &Principal, db: &str) -> CoreResult<QueryResult> {
        authorize(who, Access::Manage)?;
        if !valid_db_name(db) {
            return Err(CoreError::InvalidInput(
                "not a database made by the engine".into(),
            ));
        }
        let (columns, rows) = self
            .sql(
                None,
                &format!(
                    "SELECT table_name, table_rows, data_length + index_length FROM information_schema.tables \
                     WHERE table_schema = '{db}' ORDER BY table_name"
                ),
            )
            .await?;
        Ok(QueryResult {
            columns,
            rows,
            truncated: false,
        })
    }

    /// SQL 실행 (관리자, 사람만). 그 데이터베이스의 계정으로 실행해 다른 데이터베이스는 건드리지 못한다.
    pub async fn run_database_query(
        &self,
        who: &Principal,
        db: &str,
        req: RunQuery,
    ) -> CoreResult<QueryResult> {
        authorize(who, Access::Admin)?;
        if !who.is_human() {
            return Err(CoreError::PermissionDenied);
        }
        if !valid_db_name(db) {
            return Err(CoreError::InvalidInput(
                "not a database made by the engine".into(),
            ));
        }
        if req.sql.trim().is_empty() || req.sql.len() > 20_000 {
            return Err(CoreError::InvalidInput(
                "give 1 to 20000 characters of SQL".into(),
            ));
        }
        let password = self
            .db_user_password(db)?
            .ok_or_else(|| CoreError::Conflict("no saved password for this database".into()))?;
        let out = self
            .db_tool(
                "mariadb",
                &[
                    "--batch".to_owned(),
                    format!("--execute={}", req.sql),
                    db.to_owned(),
                ],
                None,
                Some((db, &password)),
            )
            .await?;
        let (columns, mut rows) = parse_batch(&out);
        let truncated = rows.len() > MAX_QUERY_ROWS;
        rows.truncate(MAX_QUERY_ROWS);
        self.engine_admin_log(
            who,
            "database.query",
            json!({ "database": db, "sql": req.sql.chars().take(200).collect::<String>() }),
        );
        Ok(QueryResult {
            columns,
            rows,
            truncated,
        })
    }

    fn dumps_dir(&self) -> PathBuf {
        self.db_dir().join("dumps")
    }

    /// 덤프 파일을 남기고 오래된 것을 지운다 (데이터베이스마다 최근 10개)
    pub(super) async fn dump_database_quietly(&self, db: &str) -> CoreResult<String> {
        let dir = self.dumps_dir();
        std::fs::create_dir_all(&dir).map_err(|e| CoreError::io(&dir, e))?;
        let out = self
            .db_tool(
                "mariadb-dump",
                &[
                    "--single-transaction".to_owned(),
                    "--routines".to_owned(),
                    "--triggers".to_owned(),
                    "--default-character-set=utf8mb4".to_owned(),
                    db.to_owned(),
                ],
                None,
                None,
            )
            .await?;
        let name = format!("{db}-{}.sql", crate::util::now_rfc3339().replace(':', "-"));
        let path = dir.join(&name);
        write_atomic(&path, out.as_bytes()).map_err(|e| CoreError::io(&path, e))?;
        let mut mine: Vec<PathBuf> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with(&format!("{db}-")))
            })
            .collect();
        mine.sort();
        while mine.len() > KEEP_DUMPS {
            let _ = std::fs::remove_file(mine.remove(0));
        }
        Ok(name)
    }

    /// 백업에 함께 넣을 이 서버의 데이터베이스: 설치돼 있고, 이 서버(네트워크)의 것이 만들어져 있고,
    /// 지금 돌고 있을 때만. 백업 때문에 데이터베이스를 켜지는 않는다.
    pub(super) async fn backup_database(&self, id: &InstanceId) -> Option<String> {
        self.db_config().version.as_ref()?;
        let db = self.current_database(id)?;
        if !matches!(self.db_user_password(&db), Ok(Some(_))) || !self.db_ping().await {
            return None;
        }
        Some(db)
    }

    /// 이 서버가 지금 쓰는 데이터베이스 이름 (만들었는지는 따지지 않는다)
    pub(super) fn current_database(&self, id: &InstanceId) -> Option<String> {
        let (kind, owner, _) = self.db_owner(id).ok()?;
        Some(db_name(&kind, &owner))
    }

    /// 덤프를 파일로 바로 쓴다 (큰 데이터베이스도 메모리에 올리지 않는다). 반환: 파일 크기
    pub(super) async fn dump_database_to(&self, db: &str, path: &Path) -> CoreResult<u64> {
        if !valid_db_name(db) {
            return Err(CoreError::InvalidInput("not a database made by the engine".into()));
        }
        self.db_tool(
            "mariadb-dump",
            &[
                "--single-transaction".to_owned(),
                "--routines".to_owned(),
                "--triggers".to_owned(),
                "--default-character-set=utf8mb4".to_owned(),
                format!("--result-file={}", path.display()),
                db.to_owned(),
            ],
            None,
            None,
        )
        .await?;
        std::fs::metadata(path).map(|m| m.len()).map_err(|e| CoreError::io(path, e))
    }

    /// 백업에 든 덤프를 들여온다. 먼저 지금 상태를 덤프로 남긴다. 반환: 남긴 덤프 이름
    pub(super) async fn import_database_file(&self, db: &str, path: &Path) -> CoreResult<String> {
        if !valid_db_name(db) {
            return Err(CoreError::InvalidInput("not a database made by the engine".into()));
        }
        let bytes = std::fs::read(path).map_err(|e| CoreError::io(path, e))?;
        let safety = self.dump_database_quietly(db).await?;
        self.db_tool("mariadb", &[db.to_owned()], Some(&bytes), None).await?;
        Ok(safety)
    }

    /// [`import_database_file`]이 남긴 덤프로 되돌린다 (복원이 중간에 실패했을 때)
    pub(super) async fn put_database_back(&self, db: &str, dump: &str) -> CoreResult<()> {
        let path = self.dumps_dir().join(dump);
        let bytes = std::fs::read(&path).map_err(|e| CoreError::io(&path, e))?;
        self.db_tool("mariadb", &[db.to_owned()], Some(&bytes), None).await?;
        Ok(())
    }

    pub async fn dump_database(&self, who: &Principal, db: &str) -> CoreResult<String> {
        authorize(who, Access::Manage)?;
        if !valid_db_name(db) {
            return Err(CoreError::InvalidInput(
                "not a database made by the engine".into(),
            ));
        }
        let name = self.dump_database_quietly(db).await?;
        self.engine_admin_log(
            who,
            "database.dump",
            json!({ "database": db, "file": name }),
        );
        Ok(name)
    }

    pub fn database_dumps(&self, who: &Principal, db: &str) -> CoreResult<Vec<(String, u64)>> {
        authorize(who, Access::Read)?;
        let mut out: Vec<(String, u64)> = std::fs::read_dir(self.dumps_dir())
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let n = e.file_name().into_string().ok()?;
                n.starts_with(&format!("{db}-"))
                    .then(|| (n, e.metadata().map(|m| m.len()).unwrap_or(0)))
            })
            .collect();
        out.sort();
        out.reverse();
        Ok(out)
    }

    /// 덤프로 되돌린다 (먼저 지금 상태를 덤프로 남긴다, 사람만)
    pub async fn restore_database_dump(
        &self,
        who: &Principal,
        db: &str,
        file: &str,
    ) -> CoreResult<()> {
        authorize(who, Access::Admin)?;
        if !who.is_human() {
            return Err(CoreError::PermissionDenied);
        }
        if !valid_db_name(db)
            || !file.starts_with(&format!("{db}-"))
            || !file.ends_with(".sql")
            || file.contains(['/', '\\'])
        {
            return Err(CoreError::InvalidInput(
                "not a dump of this database".into(),
            ));
        }
        let path = self.dumps_dir().join(file);
        let bytes = std::fs::read(&path).map_err(|e| CoreError::io(&path, e))?;
        self.dump_database_quietly(db).await?;
        self.db_tool("mariadb", &[db.to_owned()], Some(&bytes), None)
            .await?;
        self.engine_admin_log(
            who,
            "database.restore",
            json!({ "database": db, "file": file }),
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_passwords_are_safe() {
        let n = db_name("network", "01ARZ3NDEKTSV4RRFFQ69G5FAV");
        assert_eq!(n, "net_ffq69g5fav");
        assert!(valid_db_name(&n));
        assert!(valid_db_name(&db_name("server", "01ABC")));
        assert!(!valid_db_name("mysql") && !valid_db_name("net_a;drop") && !valid_db_name("srv_A"));
        let p = new_password().unwrap();
        assert_eq!(p.len(), 24);
        assert!(p.chars().all(|c| c.is_ascii_alphanumeric()));
    }

    #[test]
    fn batch_output_is_split_into_columns() {
        let (cols, rows) = parse_batch("name\tsize\nluckperms_users\t16384\nhas\\ttab\t0\n");
        assert_eq!(cols, ["name", "size"]);
        assert_eq!(rows[1], ["has\ttab", "0"]);
        assert_eq!(
            jdbc(3306, Some("net_x")),
            "jdbc:mariadb://127.0.0.1:3306/net_x"
        );
    }
}
