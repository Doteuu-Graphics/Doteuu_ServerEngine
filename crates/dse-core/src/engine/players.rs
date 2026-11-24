//! 플레이어 목록·허용 목록·권한 (M2-3)
//!
//! 서버가 실행 중이면 콘솔 명령으로 적용해 접속자를 끊지 않는다. BDS 1.26.66.1 실측:
//! - `allowlist remove`는 대소문자를 구분한다 → 파일에 적힌 표기로 보낸다.
//! - `op`·`deop`은 접속 중인 사람에게만 동작한다 → 파일에 저장한 뒤 `permission reload`로 불러온다.

use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use super::{Engine, InstanceRecord, bans::{BanInfo, attach_bans}, skins::PlayerSkin};
use crate::{
    CoreError, CoreResult, InstanceId, InstanceStatus, Principal,
    authz::{Access, authorize},
    instance::{KnownPlayer, SERVER_DIR},
    provision::{
        allowlist,
        permissions::{self, PermissionLevel},
        properties,
    },
    runtime::{
        InstanceRuntime,
        history::{PlayerSession, PlayerStats},
        players::OnlinePlayer,
    },
};

/// 서버가 명령을 파일에 반영하기를 기다리는 최대 시간
const APPLY_WAIT: Duration = Duration::from_millis(1_500);
const APPLY_POLL: Duration = Duration::from_millis(50);
/// 기억하는 플레이어 수 상한 (넘으면 오래된 사람부터 지운다)
const MAX_KNOWN_PLAYERS: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerEntry {
    /// `permissions.json`에만 있고 접속 기록이 없으면 이름을 모른다
    pub name: Option<String>,
    /// 첫 접속 전에는 없다. 없으면 권한을 정할 수 없다.
    pub xuid: Option<String>,
    pub online: bool,
    pub allowlisted: bool,
    /// 실제로 적용되는 권한 (따로 정하지 않았으면 서버 기본값)
    pub permission: PermissionLevel,
    /// `permissions.json`에 따로 정해져 있는지
    pub custom_permission: bool,
    pub first_seen: Option<String>,
    pub last_seen: Option<String>,
    /// 지금 접속 중이면 이번 접속 시작 시각
    pub online_since: Option<String>,
    /// 끝난 시각을 아는 접속과 지금 접속의 합
    pub play_seconds: u64,
    pub session_count: u32,
    /// 올렸거나 외부에서 받은 스킨. 없으면 화면이 이름으로 얼굴을 만든다.
    pub skin: Option<PlayerSkin>,
    /// 유효한 밴이 있으면 그 내용
    pub ban: Option<BanInfo>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayersView {
    pub players: Vec<PlayerEntry>,
    pub online: usize,
    pub allowlist_enabled: bool,
    pub default_permission: PermissionLevel,
    pub running: bool,
    /// 외부 스킨 조회가 켜져 있는지
    pub skin_lookup: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetAllowlisted {
    pub name: String,
    pub allowed: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetPlayerPermission {
    pub xuid: String,
    pub level: PermissionLevel,
}

/// 플레이어 지정: XUID 또는 이름
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerRef {
    #[serde(default)]
    pub xuid: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
}

impl Engine {
    pub fn players(&self, who: &Principal, id: &InstanceId) -> CoreResult<PlayersView> {
        authorize(who, Access::Read)?;
        self.ensure_bedrock(id)?;
        let server_dir = self.instance_dir(id).join(SERVER_DIR);
        let props_path = server_dir.join("server.properties");
        let text = std::fs::read_to_string(&props_path).map_err(|e| CoreError::io(&props_path, e))?;
        let default_permission = default_level(&text);
        let (known, bans) = self
            .instances
            .read()
            .expect("instances lock")
            .get(id)
            .map(|r| (r.manifest.known_players.clone(), r.manifest.bans.clone()))
            .unwrap_or_default();
        let runtime = self.runtime(id);
        let online = runtime.online_players();
        let mut players = merge_players(
            &online,
            &allowlist::read_entries(&server_dir.join("allowlist.json")),
            &known,
            &permissions::read(&server_dir.join("permissions.json")),
            default_permission,
        );
        attach_bans(&mut players, &bans, default_permission);
        attach_history(&mut players, &self.histories.of(id, &self.instance_dir(id)).summaries());
        let mut skins = self.player_skins(id);
        for player in &mut players {
            player.skin = player.xuid.as_ref().and_then(|x| skins.remove(x));
        }
        Ok(PlayersView {
            players,
            online: online.len(),
            allowlist_enabled: properties::get(&text, "allow-list") == Some("true"),
            default_permission,
            running: runtime.status() == InstanceStatus::Running,
            skin_lookup: self.third_party_skins_enabled(),
        })
    }

    /// 플레이어의 최근 접속 기록 (새것부터)
    pub fn player_sessions(
        &self,
        who: &Principal,
        id: &InstanceId,
        player: PlayerRef,
    ) -> CoreResult<Vec<PlayerSession>> {
        authorize(who, Access::Read)?;
        self.ensure_bedrock(id)?;
        let xuid = player.xuid.as_deref().map(permissions::validate_xuid).transpose()?;
        let name = player.name.as_deref().map(allowlist::validate_player_name).transpose()?;
        if xuid.is_none() && name.is_none() {
            return Err(CoreError::InvalidInput("player is required".into()));
        }
        Ok(self
            .histories
            .of(id, &self.instance_dir(id))
            .sessions(name.as_deref(), xuid.as_deref()))
    }

    /// 허용 목록 추가·제거. 접속 범위 자체를 켜고 끄는 것은 외부 접속 기능(`Security`)이다.
    pub async fn set_allowlisted(
        &self,
        who: &Principal,
        id: &InstanceId,
        req: SetAllowlisted,
    ) -> CoreResult<PlayersView> {
        authorize(who, Access::Manage)?;
        self.ensure_bedrock(id)?;
        let name = allowlist::validate_player_name(&req.name)?;
        if req.allowed {
            self.ensure_not_banned(id, &name)?;
        }
        let _guard = self.external_ops.lock().await;
        let path = self.instance_dir(id).join(SERVER_DIR).join("allowlist.json");
        let runtime = self.runtime(id);
        let live = is_live(&runtime)?;
        let stored = allowlist::stored_name(&path, &name);

        match (req.allowed, stored, live) {
            (true, Some(_), _) | (false, None, _) => {}
            (true, None, false) => allowlist::add_names(&path, &[name])?,
            (true, None, true) => {
                runtime.send_command(&format!("allowlist add \"{name}\""))?;
                ensure_applied(wait_until(|| allowlist::stored_name(&path, &name).is_some()).await)?;
            }
            (false, Some(stored), live) => remove_allowlisted(&runtime, &path, &stored, live).await?,
        }
        self.admin_log(
            who,
            id,
            "player.allowlist",
            serde_json::json!({ "name": req.name.trim(), "allowed": req.allowed }),
        );
        self.players(who, id)
    }

    /// 권한 변경. 운영자를 만들거나 운영자에서 내리는 작업은 `Admin`이 필요하다.
    pub async fn set_player_permission(
        &self,
        who: &Principal,
        id: &InstanceId,
        req: SetPlayerPermission,
    ) -> CoreResult<PlayersView> {
        authorize(who, Access::Manage)?;
        self.ensure_bedrock(id)?;
        let xuid = permissions::validate_xuid(&req.xuid)?;
        let level = req.level;
        if level == PermissionLevel::Operator {
            authorize(who, Access::Admin)?;
        }
        let _guard = self.external_ops.lock().await;
        let view = self.players(who, id)?;
        let Some(entry) = view.players.iter().find(|p| p.xuid.as_deref() == Some(&xuid)) else {
            return Err(CoreError::InvalidInput("unknown player".into()));
        };
        let current = entry.permission;
        if current == PermissionLevel::Operator {
            authorize(who, Access::Admin)?;
        }
        if current == level && entry.custom_permission {
            return Ok(view);
        }

        let path = self.instance_dir(id).join(SERVER_DIR).join("permissions.json");
        let runtime = self.runtime(id);
        if is_live(&runtime)? {
            let online = runtime
                .online_players()
                .into_iter()
                .find(|p| p.xuid.as_deref() == Some(&xuid));
            if let Some(player) = online {
                apply_to_online(&runtime, &path, &player, &xuid, current, level).await?;
            }
            permissions::set(&path, &xuid, level)?;
            runtime.send_command("permission reload")?;
            tokio::time::sleep(APPLY_POLL * 3).await;
            // 서버가 늦게 쓴 값이 저장한 값을 덮었는지 확인한다
            ensure_applied(permissions::read(&path).get(&xuid) == Some(&level))?;
        } else {
            permissions::set(&path, &xuid, level)?;
        }
        self.admin_log(who, id, "player.permission", serde_json::json!({ "xuid": xuid, "level": level }));
        self.players(who, id)
    }
}

/// 접속 중인 사람에게 바로 적용한다. `op`·`deop`은 BDS가 파일에도 기록하므로 끝나기를 기다린다.
async fn apply_to_online(
    runtime: &InstanceRuntime,
    path: &Path,
    player: &OnlinePlayer,
    xuid: &str,
    current: PermissionLevel,
    level: PermissionLevel,
) -> CoreResult<()> {
    let step = match level {
        PermissionLevel::Operator => Some(("op", PermissionLevel::Operator)),
        PermissionLevel::Member => Some(("deop", PermissionLevel::Member)),
        // 방문자 명령은 없다. 운영자 능력만 먼저 거둔다.
        PermissionLevel::Visitor if current == PermissionLevel::Operator => {
            Some(("deop", PermissionLevel::Member))
        }
        PermissionLevel::Visitor => None,
    };
    if let Some((verb, expected)) = step {
        runtime.send_command(&format!("{verb} \"{}\"", player.name))?;
        wait_until(|| permissions::read(path).get(xuid) == Some(&expected)).await;
    }
    Ok(())
}

/// 허용 목록에서 뺀다. 실행 중이면 콘솔 명령으로 적용해 서버의 메모리와 파일을 함께 바꾼다.
pub(super) async fn remove_allowlisted(
    runtime: &InstanceRuntime,
    path: &Path,
    stored: &str,
    live: bool,
) -> CoreResult<()> {
    if !live {
        return allowlist::remove_name(path, stored);
    }
    // 손으로 고친 파일의 이름이 명령을 깨지 않도록 검사한다
    if allowlist::validate_player_name(stored).ok().as_deref() != Some(stored) {
        return Err(CoreError::Conflict(
            "this name can only be removed while the server is stopped".into(),
        ));
    }
    runtime.send_command(&format!("allowlist remove \"{stored}\""))?;
    ensure_applied(wait_until(|| allowlist::stored_name(path, stored).is_none()).await)
}

/// 실행 중이면 콘솔로, 꺼져 있으면 파일로 적용한다. 시작·종료 중에는 어느 쪽도 안전하지 않다.
pub(super) fn is_live(runtime: &InstanceRuntime) -> CoreResult<bool> {
    match runtime.status() {
        InstanceStatus::Running => Ok(true),
        InstanceStatus::Stopped | InstanceStatus::Crashed => Ok(false),
        InstanceStatus::Starting | InstanceStatus::Stopping => Err(CoreError::Conflict(
            "server is starting or stopping; try again shortly".into(),
        )),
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

fn ensure_applied(applied: bool) -> CoreResult<()> {
    if applied {
        Ok(())
    } else {
        Err(CoreError::Conflict("server did not apply the change".into()))
    }
}

fn default_level(properties_text: &str) -> PermissionLevel {
    properties::get(properties_text, "default-player-permission-level")
        .and_then(PermissionLevel::parse)
        .unwrap_or(PermissionLevel::Member)
}

/// 접속자·허용 목록·접속 기록·권한 파일을 한 사람당 한 줄로 합친다. 접속 중인 사람이 먼저 온다.
fn merge_players(
    online: &[OnlinePlayer],
    allowed: &[(String, Option<String>)],
    known: &[KnownPlayer],
    levels: &BTreeMap<String, PermissionLevel>,
    default_level: PermissionLevel,
) -> Vec<PlayerEntry> {
    let mut out: Vec<PlayerEntry> = Vec::new();

    fn slot<'a>(
        out: &'a mut Vec<PlayerEntry>,
        name: Option<&str>,
        xuid: Option<&str>,
        default_level: PermissionLevel,
    ) -> &'a mut PlayerEntry {
        let lower = name.map(str::to_lowercase);
        let index = out
            .iter()
            .position(|p| xuid.is_some() && p.xuid.as_deref() == xuid)
            .or_else(|| {
                out.iter().position(|p| {
                    (p.xuid.is_none() || xuid.is_none())
                        && lower.is_some()
                        && p.name.as_ref().map(|n| n.to_lowercase()) == lower
                })
            });
        let index = index.unwrap_or_else(|| {
            out.push(blank_player(default_level));
            out.len() - 1
        });
        let entry = &mut out[index];
        if entry.name.is_none() {
            entry.name = name.map(str::to_owned);
        }
        if entry.xuid.is_none() {
            entry.xuid = xuid.map(str::to_owned);
        }
        entry
    }

    for p in online {
        slot(&mut out, Some(&p.name), p.xuid.as_deref(), default_level).online = true;
    }
    for (name, xuid) in allowed {
        slot(&mut out, Some(name), xuid.as_deref(), default_level).allowlisted = true;
    }
    for k in known {
        slot(&mut out, Some(&k.name), Some(&k.xuid), default_level);
    }
    for (xuid, level) in levels {
        let entry = slot(&mut out, None, Some(xuid), default_level);
        entry.permission = *level;
        entry.custom_permission = true;
    }
    sort_players(&mut out);
    out
}

pub(super) fn blank_player(default_level: PermissionLevel) -> PlayerEntry {
    PlayerEntry {
        name: None,
        xuid: None,
        online: false,
        allowlisted: false,
        permission: default_level,
        custom_permission: false,
        first_seen: None,
        last_seen: None,
        online_since: None,
        play_seconds: 0,
        session_count: 0,
        skin: None,
        ban: None,
    }
}

/// 접속 중인 사람이 먼저, 그다음 이름순
pub(super) fn sort_players(players: &mut [PlayerEntry]) {
    players.sort_by_cached_key(|p| {
        (
            !p.online,
            p.name.is_none(),
            p.name.as_ref().map(|n| n.to_lowercase()),
            p.xuid.clone(),
        )
    });
}

/// 접속 기록을 목록에 붙인다
fn attach_history(players: &mut [PlayerEntry], history: &HashMap<String, PlayerStats>) {
    for player in players {
        let by_xuid = player.xuid.as_ref().and_then(|x| history.get(x));
        let by_name = || {
            player
                .name
                .as_ref()
                .and_then(|n| history.get(&format!("name:{}", n.to_lowercase())))
        };
        if let Some(stats) = by_xuid.or_else(by_name).cloned() {
            player.first_seen = Some(stats.first_seen);
            player.last_seen = Some(stats.last_seen);
            player.online_since = stats.online_since;
            player.play_seconds = stats.play_seconds;
            player.session_count = stats.session_count;
        }
    }
}

/// 접속한 플레이어를 `instance.toml`에 기억한다. 처음 보거나 이름이 바뀐 경우에만 파일을 쓴다.
pub(super) fn remember_player(
    instances: &Arc<RwLock<BTreeMap<InstanceId, InstanceRecord>>>,
    id: &InstanceId,
    path: &Path,
    player: &OnlinePlayer,
) {
    let Some(xuid) = &player.xuid else {
        return;
    };
    let is_known = |known: &[KnownPlayer]| known.iter().any(|k| k.xuid == *xuid && k.name == player.name);
    if instances
        .read()
        .expect("instances lock")
        .get(id)
        .is_none_or(|r| is_known(&r.manifest.known_players))
    {
        return;
    }
    let mut guard = instances.write().expect("instances lock");
    let Some(record) = guard.get_mut(id) else {
        return;
    };
    if is_known(&record.manifest.known_players) {
        return;
    }
    let mut manifest = record.manifest.clone();
    manifest.known_players.retain(|k| k.xuid != *xuid);
    manifest.known_players.push(KnownPlayer {
        name: player.name.clone(),
        xuid: xuid.clone(),
    });
    if manifest.known_players.len() > MAX_KNOWN_PLAYERS {
        manifest.known_players.remove(0);
    }
    match manifest.save(path) {
        Ok(()) => record.manifest = manifest,
        Err(e) => tracing::warn!("cannot remember player: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn player(name: &str, xuid: Option<&str>) -> OnlinePlayer {
        OnlinePlayer {
            name: name.into(),
            xuid: xuid.map(str::to_owned),
        }
    }

    #[test]
    fn merges_sources_into_one_row_per_player() {
        let online = [player("Zed", Some("300"))];
        let allowed = [
            ("alex".to_owned(), None),
            ("Zed".to_owned(), Some("300".to_owned())),
            ("대기자".to_owned(), None),
        ];
        let known = [
            KnownPlayer { name: "Alex".into(), xuid: "100".into() },
            KnownPlayer { name: "Zed".into(), xuid: "300".into() },
        ];
        let levels = BTreeMap::from([
            ("100".to_owned(), PermissionLevel::Operator),
            ("999".to_owned(), PermissionLevel::Visitor),
        ]);
        let rows = merge_players(&online, &allowed, &known, &levels, PermissionLevel::Member);

        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].name.as_deref(), Some("Zed"));
        assert!(rows[0].online && rows[0].allowlisted);
        assert_eq!(rows[0].permission, PermissionLevel::Member);
        assert!(!rows[0].custom_permission);

        let alex = rows.iter().find(|r| r.xuid.as_deref() == Some("100")).unwrap();
        assert!(alex.allowlisted && !alex.online && alex.custom_permission);
        assert_eq!(alex.permission, PermissionLevel::Operator);

        let waiting = rows.iter().find(|r| r.name.as_deref() == Some("대기자")).unwrap();
        assert_eq!(waiting.xuid, None);

        let unnamed = rows.last().unwrap();
        assert_eq!(unnamed.name, None);
        assert_eq!(unnamed.xuid.as_deref(), Some("999"));
        assert_eq!(unnamed.permission, PermissionLevel::Visitor);
    }

    #[test]
    fn default_level_falls_back_to_member() {
        assert_eq!(default_level("default-player-permission-level=visitor\n"), PermissionLevel::Visitor);
        assert_eq!(default_level("default-player-permission-level=nope\n"), PermissionLevel::Member);
        assert_eq!(default_level(""), PermissionLevel::Member);
    }
}
