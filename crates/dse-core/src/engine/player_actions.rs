//! 플레이어 상세의 조작: 이동, 효과, 경험치, 지급, 인벤 비우기, 처치 (M2.5-2, D-029)
//!
//! 조정 메뉴처럼 고정 명령과 검증된 값만 실행한다. BDS 1.26.66.1 치트 꺼짐 콘솔 실측:
//! - `tp`, `effect`, `kill`의 성공 응답은 개체로 확인했고 `hasBeenLoadedInCreative`는 그대로였다.
//! - `give`, `xp`, `clear`의 성공 응답은 접속자 없이 볼 수 없어, 응답이 없으면 실패가 아니라
//!   "보냈지만 확인 못 함"으로 돌려준다.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::Engine;
use crate::{
    CoreError, CoreResult, InstanceId, Principal,
    authz::{Access, authorize},
    provision::allowlist::validate_player_name,
    runtime::{ServerReply, players::OnlinePlayer},
};

const REPLY_WAIT: Duration = Duration::from_millis(1_500);
const MAX_COORDINATE: i32 = 30_000_000;
const MIN_Y: i32 = -64;
const MAX_Y: i32 = 320;
const MAX_EFFECT_SECONDS: u32 = 3_600;
const MAX_EFFECT_AMPLIFIER: u8 = 4;
const MAX_XP_POINTS: i32 = 100_000;
const MAX_XP_LEVELS: i32 = 1_000;
const MAX_GIVE_COUNT: u32 = 64;
const MAX_ITEM_ID_LEN: usize = 64;
/// 서버 관리 권한처럼 동작하는 아이템은 버튼으로 지급하지 않는다
const BLOCKED_ITEMS: &[&str] = &[
    "command_block",
    "chain_command_block",
    "repeating_command_block",
    "command_block_minecart",
    "structure_block",
    "structure_void",
    "jigsaw",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectKind {
    Speed,
    Haste,
    Strength,
    JumpBoost,
    Regeneration,
    Resistance,
    FireResistance,
    WaterBreathing,
    Invisibility,
    NightVision,
    Saturation,
    SlowFalling,
    Slowness,
    Weakness,
    Poison,
    Levitation,
    Blindness,
}

impl EffectKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Speed => "speed",
            Self::Haste => "haste",
            Self::Strength => "strength",
            Self::JumpBoost => "jump_boost",
            Self::Regeneration => "regeneration",
            Self::Resistance => "resistance",
            Self::FireResistance => "fire_resistance",
            Self::WaterBreathing => "water_breathing",
            Self::Invisibility => "invisibility",
            Self::NightVision => "night_vision",
            Self::Saturation => "saturation",
            Self::SlowFalling => "slow_falling",
            Self::Slowness => "slowness",
            Self::Weakness => "weakness",
            Self::Poison => "poison",
            Self::Levitation => "levitation",
            Self::Blindness => "blindness",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum PlayerAction {
    Teleport { x: i32, y: i32, z: i32 },
    TeleportTo { target: String },
    Effect { effect: EffectKind, seconds: u32, amplifier: u8 },
    ClearEffects,
    Experience { amount: i32, levels: bool },
    Give { item: String, count: u32 },
    ClearInventory,
    Kill,
}

impl PlayerAction {
    fn is_irreversible(&self) -> bool {
        matches!(self, Self::ClearInventory | Self::Kill)
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerActionRequest {
    pub player: String,
    /// 되돌릴 수 없는 작업은 대상 이름을 한 번 더 받는다
    #[serde(default)]
    pub confirm_name: Option<String>,
    #[serde(flatten)]
    pub action: PlayerAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerActionResult {
    /// 서버의 성공 응답을 받았는지. false면 명령은 보냈지만 결과를 확인하지 못했다.
    pub confirmed: bool,
}

impl Engine {
    pub async fn apply_player_action(
        &self,
        who: &Principal,
        id: &InstanceId,
        req: PlayerActionRequest,
    ) -> CoreResult<PlayerActionResult> {
        authorize(who, Access::Manage)?;
        self.ensure_bedrock(id)?;
        let name = validate_player_name(&req.player)?;
        let _guard = self.external_ops.lock().await;
        let runtime = self.running_runtime(id)?;
        let online = runtime.online_players();
        let target = find_online(&online, &name)?;
        if req.action.is_irreversible() && req.confirm_name.as_deref() != Some(target.name.as_str()) {
            return Err(CoreError::InvalidInput("player name does not match".into()));
        }
        let destination = match &req.action {
            PlayerAction::TeleportTo { target: other } => {
                let other = validate_player_name(other)?;
                let other = find_online(&online, &other)?;
                if other.name == target.name {
                    return Err(CoreError::InvalidInput("cannot teleport a player to themselves".into()));
                }
                Some(other.name.as_str())
            }
            _ => None,
        };
        let command = build_command(&req.action, &target.name, destination)?;
        let reply = runtime.ask(&command, is_action_reply, false, REPLY_WAIT).await?;
        let result = outcome(reply)?;
        self.admin_log(
            who,
            id,
            "player.action",
            serde_json::json!({ "player": target.name, "request": req.action, "confirmed": result.confirmed }),
        );
        Ok(result)
    }
}

fn find_online<'a>(online: &'a [OnlinePlayer], name: &str) -> CoreResult<&'a OnlinePlayer> {
    online
        .iter()
        .find(|p| p.name.to_lowercase() == name.to_lowercase())
        .ok_or_else(|| CoreError::Conflict("player is not online".into()))
}

/// 이름은 [`validate_player_name`]을 통과해 따옴표나 제어 문자가 없다
fn build_command(action: &PlayerAction, player: &str, destination: Option<&str>) -> CoreResult<String> {
    let target = format!("\"{player}\"");
    Ok(match action {
        PlayerAction::Teleport { x, y, z } => {
            if x.abs() > MAX_COORDINATE || z.abs() > MAX_COORDINATE || !(MIN_Y..=MAX_Y).contains(y) {
                return Err(CoreError::InvalidInput("coordinates are out of range".into()));
            }
            format!("tp {target} {x} {y} {z}")
        }
        PlayerAction::TeleportTo { .. } => {
            let destination =
                destination.ok_or_else(|| CoreError::InvalidInput("destination player is required".into()))?;
            format!("tp {target} \"{destination}\"")
        }
        PlayerAction::Effect { effect, seconds, amplifier } => {
            if !(1..=MAX_EFFECT_SECONDS).contains(seconds) || *amplifier > MAX_EFFECT_AMPLIFIER {
                return Err(CoreError::InvalidInput("effect duration or level is out of range".into()));
            }
            format!("effect {target} {} {seconds} {amplifier} true", effect.as_str())
        }
        PlayerAction::ClearEffects => format!("effect {target} clear"),
        PlayerAction::Experience { amount, levels: true } => {
            if *amount == 0 || amount.abs() > MAX_XP_LEVELS {
                return Err(CoreError::InvalidInput("experience levels are out of range".into()));
            }
            format!("xp {amount}L {target}")
        }
        PlayerAction::Experience { amount, levels: false } => {
            if !(1..=MAX_XP_POINTS).contains(amount) {
                return Err(CoreError::InvalidInput("experience points are out of range".into()));
            }
            format!("xp {amount} {target}")
        }
        PlayerAction::Give { item, count } => {
            if !(1..=MAX_GIVE_COUNT).contains(count) {
                return Err(CoreError::InvalidInput(format!("count must be 1-{MAX_GIVE_COUNT}")));
            }
            format!("give {target} {} {count}", validate_item(item)?)
        }
        PlayerAction::ClearInventory => format!("clear {target}"),
        PlayerAction::Kill => format!("kill {target}"),
    })
}

/// 아이템 ID 검사. 이름공간이 없으면 `minecraft:`를 붙인다.
fn validate_item(item: &str) -> CoreResult<String> {
    let item = item.trim().to_ascii_lowercase();
    let (namespace, path) = item.split_once(':').unwrap_or(("minecraft", &item));
    let valid = |part: &str, extra: &[char]| {
        !part.is_empty()
            && part.len() <= MAX_ITEM_ID_LEN
            && part.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || extra.contains(&c))
    };
    if !valid(namespace, &[]) || !valid(path, &['.']) {
        return Err(CoreError::InvalidInput("invalid item id".into()));
    }
    if namespace == "minecraft" && BLOCKED_ITEMS.contains(&path) {
        return Err(CoreError::InvalidInput("this item cannot be given from here".into()));
    }
    Ok(format!("{namespace}:{path}"))
}

fn is_action_reply(message: &str) -> bool {
    ["Gave ", "Took ", "Teleported ", "Killed ", "Cleared ", "Applied "]
        .iter()
        .any(|prefix| message.starts_with(prefix))
}

fn outcome(reply: ServerReply) -> CoreResult<PlayerActionResult> {
    match reply {
        ServerReply::Ok(_) => Ok(PlayerActionResult { confirmed: true }),
        // 지울 효과나 아이템이 없으면 이미 원하는 상태다
        ServerReply::Error(text) if text.contains("do not have any") || text.contains("no items to remove") => {
            Ok(PlayerActionResult { confirmed: true })
        }
        ServerReply::Error(text) if text.contains("No targets matched") => {
            Err(CoreError::Conflict("player is not online".into()))
        }
        ServerReply::Error(text) => Err(CoreError::Conflict(format!("server rejected the command: {text}"))),
        ServerReply::Timeout => Ok(PlayerActionResult { confirmed: false }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(action: PlayerAction) -> CoreResult<String> {
        build_command(&action, "도트 친구", Some("Steve"))
    }

    #[test]
    fn builds_fixed_commands() {
        let cases = [
            (PlayerAction::Teleport { x: 1, y: 70, z: -3 }, "tp \"도트 친구\" 1 70 -3"),
            (PlayerAction::TeleportTo { target: "Steve".into() }, "tp \"도트 친구\" \"Steve\""),
            (
                PlayerAction::Effect { effect: EffectKind::NightVision, seconds: 30, amplifier: 1 },
                "effect \"도트 친구\" night_vision 30 1 true",
            ),
            (PlayerAction::ClearEffects, "effect \"도트 친구\" clear"),
            (PlayerAction::Experience { amount: 5, levels: true }, "xp 5L \"도트 친구\""),
            (PlayerAction::Experience { amount: -5, levels: true }, "xp -5L \"도트 친구\""),
            (PlayerAction::Experience { amount: 10, levels: false }, "xp 10 \"도트 친구\""),
            (
                PlayerAction::Give { item: "Diamond".into(), count: 3 },
                "give \"도트 친구\" minecraft:diamond 3",
            ),
            (PlayerAction::ClearInventory, "clear \"도트 친구\""),
            (PlayerAction::Kill, "kill \"도트 친구\""),
        ];
        for (action, want) in cases {
            assert_eq!(command(action).unwrap(), want);
        }
    }

    #[test]
    fn rejects_out_of_range_values() {
        for action in [
            PlayerAction::Teleport { x: 30_000_001, y: 70, z: 0 },
            PlayerAction::Teleport { x: 0, y: 321, z: 0 },
            PlayerAction::Effect { effect: EffectKind::Speed, seconds: 0, amplifier: 0 },
            PlayerAction::Effect { effect: EffectKind::Speed, seconds: 3_601, amplifier: 0 },
            PlayerAction::Effect { effect: EffectKind::Speed, seconds: 10, amplifier: 5 },
            PlayerAction::Experience { amount: 0, levels: true },
            PlayerAction::Experience { amount: -1, levels: false },
            PlayerAction::Give { item: "diamond".into(), count: 0 },
            PlayerAction::Give { item: "diamond".into(), count: 65 },
        ] {
            assert!(command(action.clone()).is_err(), "{action:?}");
        }
    }

    #[test]
    fn item_ids_cannot_inject_or_grant_admin_tools() {
        assert_eq!(validate_item(" minecraft:Oak_Log ").unwrap(), "minecraft:oak_log");
        assert_eq!(validate_item("my_pack:ruby.block").unwrap(), "my_pack:ruby.block");
        for bad in [
            "",
            "diamond 64\nstop",
            "diamond\" @a",
            "a:b:c",
            "minecraft:",
            ":diamond",
            "command_block",
            "minecraft:repeating_command_block",
            "structure_block",
            &"a".repeat(65),
        ] {
            assert!(validate_item(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn reads_measured_replies() {
        for reply in [
            "Gave Speed * 1 to Armor Stand for 30 seconds",
            "Took all effects from Armor Stand",
            "Teleported Armor Stand to 7.50, 100.00, 7.50",
            "Killed Armor Stand",
        ] {
            assert!(is_action_reply(reply), "{reply}");
        }
        assert!(!is_action_reply("Player connected: Gave , xuid: 1"));
        let done = PlayerActionResult { confirmed: true };
        assert_eq!(
            outcome(ServerReply::Error("Couldn't take any effects from X as they do not have any".into())).unwrap(),
            done
        );
        assert_eq!(outcome(ServerReply::Timeout).unwrap(), PlayerActionResult { confirmed: false });
        assert!(outcome(ServerReply::Error("No targets matched selector".into())).is_err());
    }

    #[test]
    fn action_json_matches_the_api() {
        let req: PlayerActionRequest = serde_json::from_str(
            r#"{"player":"Steve","action":"effect","effect":"jump_boost","seconds":20,"amplifier":1}"#,
        )
        .unwrap();
        assert!(matches!(
            req.action,
            PlayerAction::Effect { effect: EffectKind::JumpBoost, seconds: 20, amplifier: 1 }
        ));
        let req: PlayerActionRequest =
            serde_json::from_str(r#"{"player":"Steve","confirmName":"Steve","action":"kill"}"#).unwrap();
        assert!(req.action.is_irreversible());
        assert_eq!(req.confirm_name.as_deref(), Some("Steve"));
    }
}
