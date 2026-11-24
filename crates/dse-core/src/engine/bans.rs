//! 엔진 관리형 밴 (M2.5-4, D-032)
//!
//! BDS 1.26.66.1에는 `ban` 명령이 없어 엔진이 `instance.toml`에 목록을 두고,
//! 접속 로그에서 일치하는 사람을 `kick`한다. XUID가 있으면 XUID로만 판정한다
//! (게이머태그는 바뀌거나 다른 사람이 가져갈 수 있다).
//!
//! 한계: DSE 없이 서버를 직접 실행하면 적용되지 않고, 접속 순간 아주 잠깐 입장 처리될 수 있다.

use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, RwLock},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use super::{
    Engine, InstanceRecord,
    players::{PlayerEntry, PlayersView, blank_player, is_live, remove_allowlisted, sort_players},
};
use crate::{
    CoreError, CoreResult, InstanceId, Principal,
    authz::{Access, authorize},
    instance::{BanEntry, INSTANCE_FILE, SERVER_DIR},
    provision::{
        allowlist,
        permissions::{self, PermissionLevel},
    },
    runtime::players::OnlinePlayer,
    util::format_rfc3339_utc,
};

const MAX_BANS: usize = 1_000;
const MAX_REASON_CHARS: usize = 100;
/// 기간 밴 최대 길이 (1년)
const MAX_BAN_MINUTES: u32 = 525_600;
const DEFAULT_KICK_MESSAGE: &str = "이 서버에서 밴되었습니다";

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BanPlayer {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub xuid: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    /// 없으면 영구
    #[serde(default)]
    pub duration_minutes: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnbanPlayer {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub xuid: Option<String>,
}

/// 화면에 보여 주는 밴 정보
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BanInfo {
    pub reason: Option<String>,
    pub banned_at: String,
    /// 없으면 영구
    pub expires_at: Option<String>,
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn stamp(secs: u64) -> String {
    format_rfc3339_utc(UNIX_EPOCH + Duration::from_secs(secs))
}

fn is_active(ban: &BanEntry, now: u64) -> bool {
    ban.expires_at.is_none_or(|end| end > now)
}

/// 둘 다 XUID가 있으면 XUID로만, 아니면 이름으로 비교한다
fn is_same(ban: &BanEntry, name: Option<&str>, xuid: Option<&str>) -> bool {
    match (ban.xuid.as_deref(), xuid) {
        (Some(a), Some(b)) => a == b,
        _ => match (ban.name.as_deref(), name) {
            (Some(a), Some(b)) => a.to_lowercase() == b.to_lowercase(),
            _ => false,
        },
    }
}

fn find_active<'a>(bans: &'a [BanEntry], name: Option<&str>, xuid: Option<&str>, now: u64) -> Option<&'a BanEntry> {
    bans.iter().find(|b| is_active(b, now) && is_same(b, name, xuid))
}

/// `kick`의 사유는 플레이어 화면에 그대로 나오고 콘솔 명령에 들어간다
fn validate_reason(reason: Option<&str>) -> CoreResult<Option<String>> {
    let Some(text) = reason.map(str::trim).filter(|t| !t.is_empty()) else {
        return Ok(None);
    };
    if text.chars().count() > MAX_REASON_CHARS {
        return Err(CoreError::InvalidInput(format!(
            "ban reason must be at most {MAX_REASON_CHARS} characters"
        )));
    }
    if text.chars().any(|c| c.is_control() || matches!(c, '@' | '"' | '\\' | '§')) {
        return Err(CoreError::InvalidInput("ban reason contains unsupported characters".into()));
    }
    Ok(Some(text.to_owned()))
}

fn kick_message(ban: &BanEntry) -> String {
    ban.reason.clone().unwrap_or_else(|| DEFAULT_KICK_MESSAGE.to_owned())
}

fn info_of(ban: &BanEntry) -> BanInfo {
    BanInfo {
        reason: ban.reason.clone(),
        banned_at: stamp(ban.banned_at),
        expires_at: ban.expires_at.map(stamp),
    }
}

/// 유효한 밴을 목록에 붙인다. 접속한 적 없는 사람도 한 줄로 보여 준다.
pub(super) fn attach_bans(players: &mut Vec<PlayerEntry>, bans: &[BanEntry], default_level: PermissionLevel) {
    let now = unix_now();
    let mut added = false;
    for ban in bans.iter().filter(|b| is_active(b, now)) {
        let found = players
            .iter()
            .position(|p| is_same(ban, p.name.as_deref(), p.xuid.as_deref()));
        let index = found.unwrap_or_else(|| {
            let mut entry = blank_player(default_level);
            entry.name.clone_from(&ban.name);
            entry.xuid.clone_from(&ban.xuid);
            players.push(entry);
            added = true;
            players.len() - 1
        });
        players[index].ban = Some(info_of(ban));
    }
    if added {
        sort_players(players);
    }
}

/// 접속한 사람이 밴 대상이면 내보낼 사유를 돌려준다. 이름만 알던 밴에는 XUID를 묶어 둔다.
pub(super) fn gate(
    instances: &Arc<RwLock<BTreeMap<InstanceId, InstanceRecord>>>,
    id: &InstanceId,
    path: &Path,
    player: &OnlinePlayer,
) -> Option<String> {
    let now = unix_now();
    let (message, stale) = {
        let guard = instances.read().expect("instances lock");
        let ban = find_active(
            &guard.get(id)?.manifest.bans,
            Some(&player.name),
            player.xuid.as_deref(),
            now,
        )?;
        let stale = (player.xuid.is_some() && ban.xuid != player.xuid)
            || ban.name.as_deref() != Some(player.name.as_str());
        (kick_message(ban), stale)
    };
    if stale {
        let mut guard = instances.write().expect("instances lock");
        if let Some(record) = guard.get_mut(id) {
            let mut manifest = record.manifest.clone();
            if let Some(ban) = manifest
                .bans
                .iter_mut()
                .find(|b| is_active(b, now) && is_same(b, Some(&player.name), player.xuid.as_deref()))
            {
                ban.name = Some(player.name.clone());
                if player.xuid.is_some() {
                    ban.xuid.clone_from(&player.xuid);
                }
            }
            match manifest.save(path) {
                Ok(()) => record.manifest = manifest,
                Err(e) => tracing::warn!("cannot update ban entry: {e}"),
            }
        }
    }
    Some(message)
}

impl Engine {
    /// 허용 목록에 넣기 전에 확인한다
    pub(super) fn ensure_not_banned(&self, id: &InstanceId, name: &str) -> CoreResult<()> {
        let instances = self.instances.read().expect("instances lock");
        let banned = instances
            .get(id)
            .is_some_and(|r| find_active(&r.manifest.bans, Some(name), None, unix_now()).is_some());
        if banned {
            Err(CoreError::Conflict("player is banned".into()))
        } else {
            Ok(())
        }
    }

    fn update_bans(&self, id: &InstanceId, change: impl FnOnce(&mut Vec<BanEntry>)) -> CoreResult<()> {
        let mut instances = self.instances.write().expect("instances lock");
        let record = instances
            .get_mut(id)
            .ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?;
        let mut manifest = record.manifest.clone();
        change(&mut manifest.bans);
        if manifest.bans.len() > MAX_BANS {
            return Err(CoreError::Conflict("ban list is full".into()));
        }
        manifest.save(&self.instance_dir(id).join(INSTANCE_FILE))?;
        record.manifest = manifest;
        Ok(())
    }

    /// 밴: 목록에 저장하고 허용 목록에서 뺀 뒤, 접속 중이면 내보낸다.
    /// 운영자를 밴하는 것은 운영자 권한을 다루는 작업이라 `Admin`이 필요하다.
    pub async fn ban_player(&self, who: &Principal, id: &InstanceId, req: BanPlayer) -> CoreResult<PlayersView> {
        authorize(who, Access::Manage)?;
        self.ensure_bedrock(id)?;
        let name = req.name.as_deref().map(allowlist::validate_player_name).transpose()?;
        let xuid = req.xuid.as_deref().map(permissions::validate_xuid).transpose()?;
        if name.is_none() && xuid.is_none() {
            return Err(CoreError::InvalidInput("player is required".into()));
        }
        let reason = validate_reason(req.reason.as_deref())?;
        if req.duration_minutes.is_some_and(|m| !(1..=MAX_BAN_MINUTES).contains(&m)) {
            return Err(CoreError::InvalidInput("ban duration is out of range".into()));
        }

        let _guard = self.external_ops.lock().await;
        let runtime = self.runtime(id);
        let live = is_live(&runtime)?;
        let view = self.players(who, id)?;
        let known = view.players.iter().find(|p| match (xuid.as_deref(), p.xuid.as_deref()) {
            (Some(a), Some(b)) => a == b,
            _ => name.as_ref().zip(p.name.as_ref()).is_some_and(|(a, b)| a.to_lowercase() == b.to_lowercase()),
        });
        if known.is_some_and(|p| p.permission == PermissionLevel::Operator) {
            authorize(who, Access::Admin)?;
        }
        let name = known.and_then(|p| p.name.clone()).or(name);
        let xuid = xuid.or_else(|| known.and_then(|p| p.xuid.clone()));

        let now = unix_now();
        let entry = BanEntry {
            name: name.clone(),
            xuid: xuid.clone(),
            reason,
            banned_at: now,
            expires_at: req.duration_minutes.map(|m| now + u64::from(m) * 60),
        };
        let message = kick_message(&entry);
        let logged = serde_json::json!({
            "name": entry.name,
            "xuid": entry.xuid,
            "reason": entry.reason,
            "minutes": req.duration_minutes,
        });
        self.update_bans(id, |bans| {
            bans.retain(|b| is_active(b, now) && !is_same(b, name.as_deref(), xuid.as_deref()));
            bans.push(entry);
        })?;
        self.admin_log(who, id, "player.ban", logged);

        // 밴은 이미 저장됐다. 허용 목록 정리에 실패해도 접속은 막히고, 화면은 실제 상태를 보여 준다.
        if let Some(name) = &name {
            let path = self.instance_dir(id).join(SERVER_DIR).join("allowlist.json");
            if let Some(stored) = allowlist::stored_name(&path, name)
                && let Err(e) = remove_allowlisted(&runtime, &path, &stored, live).await
            {
                tracing::warn!("cannot remove banned player from allowlist: {e}");
            }
        }
        if live {
            let online = runtime.online_players().into_iter().find(|p| {
                match (xuid.as_deref(), p.xuid.as_deref()) {
                    (Some(a), Some(b)) => a == b,
                    _ => name.as_ref().is_some_and(|n| n.to_lowercase() == p.name.to_lowercase()),
                }
            });
            if let Some(player) = online {
                runtime.kick_until_gone(player, message);
            }
        }
        self.players(who, id)
    }

    /// 밴 해제. 허용 목록은 되돌리지 않는다 (사람이 다시 판단한다).
    pub async fn unban_player(&self, who: &Principal, id: &InstanceId, req: UnbanPlayer) -> CoreResult<PlayersView> {
        authorize(who, Access::Manage)?;
        self.ensure_bedrock(id)?;
        let name = req.name.as_deref().map(allowlist::validate_player_name).transpose()?;
        let xuid = req.xuid.as_deref().map(permissions::validate_xuid).transpose()?;
        if name.is_none() && xuid.is_none() {
            return Err(CoreError::InvalidInput("player is required".into()));
        }
        let _guard = self.external_ops.lock().await;
        let now = unix_now();
        self.update_bans(id, |bans| {
            bans.retain(|b| is_active(b, now) && !is_same(b, name.as_deref(), xuid.as_deref()));
        })?;
        self.admin_log(who, id, "player.unban", serde_json::json!({ "name": name, "xuid": xuid }));
        self.players(who, id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ban(name: Option<&str>, xuid: Option<&str>, expires_at: Option<u64>) -> BanEntry {
        BanEntry {
            name: name.map(str::to_owned),
            xuid: xuid.map(str::to_owned),
            reason: None,
            banned_at: 100,
            expires_at,
        }
    }

    #[test]
    fn xuid_decides_when_both_sides_have_one() {
        let entry = ban(Some("Steve"), Some("100"), None);
        assert!(is_same(&entry, Some("Renamed"), Some("100")));
        // 이름을 넘겨받은 다른 계정은 밴되지 않는다
        assert!(!is_same(&entry, Some("Steve"), Some("200")));
        // 온라인 인증이 꺼진 서버는 XUID가 없어 이름으로 본다
        assert!(is_same(&entry, Some("steve"), None));
        assert!(is_same(&ban(Some("도트 친구"), None, None), Some("도트 친구"), Some("300")));
        assert!(!is_same(&ban(None, Some("100"), None), Some("Steve"), None));
    }

    #[test]
    fn expired_bans_do_not_match() {
        let bans = [ban(Some("Steve"), None, Some(200))];
        assert!(find_active(&bans, Some("Steve"), None, 199).is_some());
        assert!(find_active(&bans, Some("Steve"), None, 200).is_none());
        let forever = [ban(Some("Steve"), None, None)];
        assert!(find_active(&forever, Some("Steve"), None, u64::MAX).is_some());
    }

    #[test]
    fn reasons_cannot_inject() {
        assert_eq!(validate_reason(None).unwrap(), None);
        assert_eq!(validate_reason(Some("   ")).unwrap(), None);
        assert_eq!(validate_reason(Some(" 사유 (7일) - 욕설. ")).unwrap().as_deref(), Some("사유 (7일) - 욕설."));
        for bad in ["a\nstop", "hi @a", "a \"b", "a\\b", "§c빨강", &"가".repeat(101)] {
            assert!(validate_reason(Some(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn banned_people_without_records_get_a_row() {
        let mut rows = Vec::new();
        attach_bans(
            &mut rows,
            &[ban(Some("Griefer"), None, None), ban(Some("Gone"), None, Some(1))],
            PermissionLevel::Member,
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name.as_deref(), Some("Griefer"));
        assert!(rows[0].ban.is_some());
    }
}
