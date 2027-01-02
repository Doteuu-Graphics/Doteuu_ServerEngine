//! 자바 서버의 플레이어 목록·화이트리스트·운영자 (M6-b). 명세: docs/specs/M6_JAVA.md §10
//!
//! 실행 중이면 콘솔 명령으로 바꾸고 서버가 파일에 쓰기를 기다린다(접속자를 끊지 않는다).
//! 꺼져 있으면 UUID를 접속 기록(`usercache.json`)이나 Mojang에서 찾아 파일을 직접 고친다.

use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use super::{Engine, players::is_live};
use crate::{
    CoreError, CoreResult, InstanceId, InstanceStatus, Principal,
    authz::{Access, authorize},
    instance::{JavaSoftware, SERVER_DIR, ServerKind},
    provision::{
        http_client,
        java_players::{self, ListedPlayer},
        properties,
    },
};

/// 서버가 명령을 파일에 반영하기를 기다리는 최대 시간. 처음 보는 이름이면 서버가 Mojang에 물어보느라 느리다.
const APPLY_WAIT: Duration = Duration::from_secs(8);
const APPLY_POLL: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JavaPlayerEntry {
    pub name: String,
    pub uuid: Option<String>,
    pub online: bool,
    pub whitelisted: bool,
    /// 운영자 권한 단계 (1~4). 운영자가 아니면 없음.
    pub op_level: Option<u8>,
    pub first_seen: Option<String>,
    pub last_seen: Option<String>,
    pub online_since: Option<String>,
    pub play_seconds: u64,
    pub session_count: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JavaPlayersView {
    pub players: Vec<JavaPlayerEntry>,
    pub online: usize,
    pub whitelist_enabled: bool,
    pub enforce_whitelist: bool,
    pub running: bool,
    /// 프록시(Velocity)는 접속자만 보여 주고 목록 관리는 없다
    pub proxy: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetJavaWhitelisted {
    pub name: String,
    pub allowed: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetJavaOp {
    pub name: String,
    pub op: bool,
}

impl Engine {
    /// 자바 인스턴스의 소프트웨어 (베드락이면 오류)
    pub(super) fn java_software(&self, id: &InstanceId) -> CoreResult<JavaSoftware> {
        let instances = self.instances.read().expect("instances lock");
        let record = instances.get(id).ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?;
        match record.manifest.kind {
            ServerKind::Java => Ok(record.manifest.source.software.unwrap_or(JavaSoftware::Vanilla)),
            ServerKind::Bedrock => Err(CoreError::Unsupported("this is a Bedrock server".into())),
        }
    }

    pub fn java_players(&self, who: &Principal, id: &InstanceId) -> CoreResult<JavaPlayersView> {
        authorize(who, Access::Read)?;
        let software = self.java_software(id)?;
        let server_dir = self.instance_dir(id).join(SERVER_DIR);
        let runtime = self.runtime(id);
        let online = runtime.online_players();
        let text = std::fs::read_to_string(server_dir.join("server.properties")).unwrap_or_default();
        let (whitelist, ops, cache) = if software.is_proxy() {
            Default::default()
        } else {
            (
                java_players::read_whitelist(&server_dir.join("whitelist.json")),
                java_players::read_ops(&server_dir.join("ops.json")),
                java_players::read_usercache(&server_dir.join("usercache.json")),
            )
        };
        let history = self.histories.of(id, &self.instance_dir(id)).summaries();

        // 이름(소문자) 기준으로 합친다. 접속 중인 사람이 먼저, 그다음 이름 순.
        let mut merged: BTreeMap<String, JavaPlayerEntry> = BTreeMap::new();
        let entry = |m: &mut BTreeMap<String, JavaPlayerEntry>, name: &str| {
            m.entry(name.to_lowercase()).or_insert_with(|| new_entry(name));
        };
        for p in &online {
            entry(&mut merged, &p.name);
            merged.get_mut(&p.name.to_lowercase()).expect("inserted").online = true;
        }
        for p in &whitelist {
            entry(&mut merged, &p.name);
            let e = merged.get_mut(&p.name.to_lowercase()).expect("inserted");
            e.whitelisted = true;
            e.uuid = Some(p.uuid.clone());
        }
        for p in &ops {
            entry(&mut merged, &p.name);
            let e = merged.get_mut(&p.name.to_lowercase()).expect("inserted");
            e.op_level = Some(p.level);
            e.uuid = Some(p.uuid.clone());
        }
        // 접속 기록 (기록에만 있는 사람도 보여 준다. 기록의 이름은 소문자라, 게임이 아는 이름이 있으면 그것을 쓴다)
        for (key, stats) in history {
            let Some(name) = key.strip_prefix("name:") else { continue };
            let e = merged.entry(name.to_owned()).or_insert_with(|| new_entry(cache.get(name).map_or(name, |p| &p.name)));
            e.first_seen = Some(stats.first_seen);
            e.last_seen = Some(stats.last_seen);
            e.online_since = stats.online_since;
            e.play_seconds = stats.play_seconds;
            e.session_count = stats.session_count;
        }
        let mut players: Vec<JavaPlayerEntry> = merged
            .into_iter()
            .map(|(key, mut e)| {
                if e.uuid.is_none() {
                    e.uuid = cache.get(&key).map(|p| p.uuid.clone());
                }
                e
            })
            .collect();
        players.sort_by(|a, b| b.online.cmp(&a.online).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        Ok(JavaPlayersView {
            online: online.len(),
            players,
            whitelist_enabled: properties::get(&text, "white-list") == Some("true"),
            enforce_whitelist: properties::get(&text, "enforce-whitelist") == Some("true"),
            running: runtime.status() == InstanceStatus::Running,
            proxy: software.is_proxy(),
        })
    }

    /// 화이트리스트에 넣거나 뺀다
    pub async fn set_java_whitelisted(
        &self,
        who: &Principal,
        id: &InstanceId,
        req: SetJavaWhitelisted,
    ) -> CoreResult<JavaPlayersView> {
        authorize(who, Access::Manage)?;
        self.ensure_java_server(id)?;
        let name = java_players::validate_java_name(&req.name)?;
        let _guard = self.external_ops.lock().await;
        let path = self.instance_dir(id).join(SERVER_DIR).join("whitelist.json");
        let listed = |name: &str| java_players::read_whitelist(&path).iter().any(|p| p.name.eq_ignore_ascii_case(name));
        if listed(&name) != req.allowed {
            let runtime = self.runtime(id);
            if is_live(&runtime)? {
                let verb = if req.allowed { "add" } else { "remove" };
                runtime.send_command(&format!("whitelist {verb} {name}"))?;
                ensure_applied(wait_until(|| listed(&name) == req.allowed).await, &name)?;
            } else {
                let player = self.resolve_player(id, &name).await?;
                java_players::set_whitelisted(&path, &player, req.allowed)?;
            }
        }
        self.admin_log(who, id, "player.whitelist", serde_json::json!({ "name": name, "allowed": req.allowed }));
        self.java_players(who, id)
    }

    /// 화이트리스트를 켜거나 끈다. 실행 중이면 `whitelist on/off`로 바로 적용하고(재시작 없음),
    /// 꺼져 있으면 `server.properties`의 `white-list`를 고친다.
    pub async fn set_java_whitelist_enabled(
        &self,
        who: &Principal,
        id: &InstanceId,
        enabled: bool,
    ) -> CoreResult<JavaPlayersView> {
        authorize(who, Access::Manage)?;
        self.ensure_java_server(id)?;
        let _guard = self.external_ops.lock().await;
        let path = self.instance_dir(id).join(SERVER_DIR).join("server.properties");
        let current = || {
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            properties::get(&text, "white-list") == Some("true")
        };
        if current() != enabled {
            let runtime = self.runtime(id);
            if is_live(&runtime)? {
                runtime.send_command(if enabled { "whitelist on" } else { "whitelist off" })?;
                ensure_applied(wait_until(|| current() == enabled).await, "white-list")?;
            } else {
                let text = std::fs::read_to_string(&path).map_err(|e| CoreError::io(&path, e))?;
                let next = properties::apply(&text, &[("white-list", enabled.to_string())]);
                let tmp = path.with_extension("properties.tmp");
                std::fs::write(&tmp, next).map_err(|e| CoreError::io(&tmp, e))?;
                std::fs::rename(&tmp, &path).map_err(|e| CoreError::io(&path, e))?;
            }
        }
        self.admin_log(who, id, "player.whitelistEnabled", serde_json::json!({ "enabled": enabled }));
        self.java_players(who, id)
    }

    /// 운영자로 만들거나 내린다. 운영자는 서버의 모든 명령을 쓸 수 있으므로 `Admin`이 필요하다.
    pub async fn set_java_op(&self, who: &Principal, id: &InstanceId, req: SetJavaOp) -> CoreResult<JavaPlayersView> {
        authorize(who, Access::Admin)?;
        self.ensure_java_server(id)?;
        let name = java_players::validate_java_name(&req.name)?;
        let _guard = self.external_ops.lock().await;
        let server_dir = self.instance_dir(id).join(SERVER_DIR);
        let path = server_dir.join("ops.json");
        let is_op = |name: &str| java_players::read_ops(&path).iter().any(|p| p.name.eq_ignore_ascii_case(name));
        if is_op(&name) != req.op {
            let runtime = self.runtime(id);
            if is_live(&runtime)? {
                let verb = if req.op { "op" } else { "deop" };
                runtime.send_command(&format!("{verb} {name}"))?;
                ensure_applied(wait_until(|| is_op(&name) == req.op).await, &name)?;
            } else {
                let text = std::fs::read_to_string(server_dir.join("server.properties")).unwrap_or_default();
                let level = properties::get(&text, "op-permission-level")
                    .and_then(|v| v.parse::<u8>().ok())
                    .filter(|l| (1..=4).contains(l))
                    .unwrap_or(4);
                let player = self.resolve_player(id, &name).await?;
                java_players::set_op(&path, &player, req.op, level)?;
            }
        }
        self.admin_log(who, id, "player.op", serde_json::json!({ "name": name, "op": req.op }));
        self.java_players(who, id)
    }

    /// 프록시가 아닌 자바 서버만
    fn ensure_java_server(&self, id: &InstanceId) -> CoreResult<()> {
        if self.java_software(id)?.is_proxy() {
            return Err(CoreError::Unsupported("a proxy has no whitelist or operators".into()));
        }
        Ok(())
    }

    /// 꺼진 서버용: 접속 기록에서, 없으면 Mojang에서 UUID를 찾는다
    async fn resolve_player(&self, id: &InstanceId, name: &str) -> CoreResult<ListedPlayer> {
        let cache = java_players::read_usercache(&self.instance_dir(id).join(SERVER_DIR).join("usercache.json"));
        if let Some(known) = cache.get(&name.to_lowercase()) {
            return Ok(known.clone());
        }
        java_players::lookup_uuid(http_client()?, name).await
    }
}

fn new_entry(name: &str) -> JavaPlayerEntry {
    JavaPlayerEntry {
        name: name.to_owned(),
        uuid: None,
        online: false,
        whitelisted: false,
        op_level: None,
        first_seen: None,
        last_seen: None,
        online_since: None,
        play_seconds: 0,
        session_count: 0,
    }
}

async fn wait_until(check: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + APPLY_WAIT;
    loop {
        if check() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(APPLY_POLL).await;
    }
}

fn ensure_applied(applied: bool, name: &str) -> CoreResult<()> {
    if applied {
        Ok(())
    } else {
        // 서버가 이름을 찾지 못한 경우가 대부분이다 ("That player does not exist")
        Err(CoreError::Conflict(format!(
            "server did not apply the change for {name}; check the name and the console"
        )))
    }
}
