//! 조정 메뉴: 실행 중인 서버를 버튼으로 제어한다 (M2.5-1, D-029)
//!
//! 화면이나 API가 명령 문자열을 만들지 않고, 여기의 고정 명령과 검증된 값만 실행한다.
//! BDS 1.26.66.1 실측에 따른 규칙:
//! - `time set`은 월드의 날짜 수를 되돌리므로 `time add`로 앞으로만 돌린다.
//! - `weather`의 지속 시간 단위는 틱이다.
//! - `difficulty`, `setmaxplayers`는 재시작하면 `server.properties` 값으로 돌아가 함께 저장한다.
//! - `changesetting allow-cheats`는 월드에 영구 플래그를 남겨 제공하지 않는다.
//! - `sendcommandfeedback`을 끄면 규칙 변경 응답이 사라지므로 메뉴에서 빼고, 규칙은 다시 조회해 확인한다.

use std::{collections::HashMap, path::Path, time::Duration};

use serde::{Deserialize, Serialize};

use super::{Difficulty, Engine, GameMode};
use crate::{
    CoreError, CoreResult, InstanceId, InstanceStatus, Principal,
    authz::{Access, authorize},
    instance::SERVER_DIR,
    provision::{allowlist::validate_player_name, properties, settings},
    runtime::{InstanceRuntime, ServerReply},
    util::write_atomic,
};

/// 서버 응답을 기다리는 시간
const REPLY_WAIT: Duration = Duration::from_millis(1_500);
const DAY_TICKS: u32 = 24_000;
const TICKS_PER_MINUTE: u32 = 1_200;
const MAX_WEATHER_MINUTES: u32 = 24 * 60;
const MAX_ANNOUNCE_CHARS: usize = 200;
const MAX_PLAYERS_LIMIT: u32 = 40;
const MAX_COORDINATE: i32 = 30_000_000;
const MIN_SPAWN_Y: i32 = -64;
const MAX_SPAWN_Y: i32 = 320;
/// `level.dat`의 스폰 Y가 이 값이면 지면을 자동으로 찾는다
const SPAWN_Y_AUTO: i32 = 32_767;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RuleGroup {
    Cycle,
    Survival,
    World,
    Display,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RuleKind {
    Bool,
    Int { min: i64, max: i64 },
}

struct RuleDef {
    key: &'static str,
    group: RuleGroup,
    kind: RuleKind,
}

const fn flag(key: &'static str, group: RuleGroup) -> RuleDef {
    RuleDef { key, group, kind: RuleKind::Bool }
}

const fn int(key: &'static str, group: RuleGroup, min: i64, max: i64) -> RuleDef {
    RuleDef { key, group, kind: RuleKind::Int { min, max } }
}

/// 조정 메뉴에서 바꿀 수 있는 게임 규칙. 명령 블록·명령 응답처럼 관리에 영향을 주는 규칙은 넣지 않는다.
const RULES: &[RuleDef] = &[
    flag("doDayLightCycle", RuleGroup::Cycle),
    flag("doWeatherCycle", RuleGroup::Cycle),
    flag("keepInventory", RuleGroup::Survival),
    flag("naturalRegeneration", RuleGroup::Survival),
    flag("doImmediateRespawn", RuleGroup::Survival),
    flag("fallDamage", RuleGroup::Survival),
    flag("fireDamage", RuleGroup::Survival),
    flag("drowningDamage", RuleGroup::Survival),
    flag("freezeDamage", RuleGroup::Survival),
    flag("pvp", RuleGroup::Survival),
    flag("doInsomnia", RuleGroup::Survival),
    int("playersSleepingPercentage", RuleGroup::Survival, 0, 100),
    int("spawnRadius", RuleGroup::Survival, 0, 128),
    flag("doMobSpawning", RuleGroup::World),
    flag("mobGriefing", RuleGroup::World),
    flag("doFireTick", RuleGroup::World),
    flag("tntExplodes", RuleGroup::World),
    flag("tntExplosionDropDecay", RuleGroup::World),
    flag("doEntityDrops", RuleGroup::World),
    flag("doTileDrops", RuleGroup::World),
    flag("doMobLoot", RuleGroup::World),
    flag("respawnBlocksExplode", RuleGroup::World),
    flag("projectilesCanBreakBlocks", RuleGroup::World),
    flag("recipesUnlock", RuleGroup::World),
    flag("doLimitedCrafting", RuleGroup::World),
    int("randomTickSpeed", RuleGroup::World, 0, 20),
    flag("showCoordinates", RuleGroup::Display),
    flag("showDaysPlayed", RuleGroup::Display),
    flag("showDeathMessages", RuleGroup::Display),
    flag("showRecipeMessages", RuleGroup::Display),
    flag("showTags", RuleGroup::Display),
    flag("showBorderEffect", RuleGroup::Display),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WeatherKind {
    Clear,
    Rain,
    Thunder,
}

impl WeatherKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Clear => "clear",
            Self::Rain => "rain",
            Self::Thunder => "thunder",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "clear" => Some(Self::Clear),
            "rain" => Some(Self::Rain),
            "thunder" => Some(Self::Thunder),
            _ => None,
        }
    }
}

/// 플레이어에게 적용하는 게임 모드 (관전은 기본 모드로 쓸 수 없다)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlayerGameMode {
    Survival,
    Creative,
    Adventure,
    Spectator,
}

impl PlayerGameMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Survival => "survival",
            Self::Creative => "creative",
            Self::Adventure => "adventure",
            Self::Spectator => "spectator",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RuleValue {
    Bool(bool),
    Int(i64),
}

impl RuleValue {
    fn as_command(self) -> String {
        match self {
            Self::Bool(v) => v.to_string(),
            Self::Int(v) => v.to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleState {
    pub key: &'static str,
    pub group: RuleGroup,
    pub value: RuleValue,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpawnPoint {
    pub x: i32,
    /// 없으면 서버가 지면 높이를 자동으로 찾는다
    pub y: Option<i32>,
    pub z: i32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TuningState {
    /// 하루 안의 시각 (0~23999틱)
    pub daytime: u32,
    pub day: u32,
    pub weather: WeatherKind,
    pub difficulty: String,
    pub default_game_mode: String,
    pub max_players: Option<u32>,
    pub spawn: Option<SpawnPoint>,
    pub rules: Vec<RuleState>,
    pub online_players: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TuningResult {
    pub state: TuningState,
    /// 재시작해야 적용되는 변경이 남아 있다
    pub restart_required: bool,
}

/// 조정 요청. 항목마다 값의 형식과 범위를 검사한다.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum TuningAction {
    Time { ticks: u32 },
    Weather { kind: WeatherKind, minutes: Option<u32> },
    Rule { key: String, value: RuleValue },
    Difficulty { value: Difficulty },
    GameMode { mode: PlayerGameMode, player: Option<String> },
    DefaultGameMode { mode: GameMode },
    Spawn { x: i32, y: i32, z: i32 },
    MaxPlayers { value: u32 },
    Announce { text: String },
    Title { text: String },
}

impl TuningAction {
    /// 시간·날씨·공지는 운영 권한, 월드 규칙과 게임 모드는 관리 권한
    fn access(&self) -> Access {
        match self {
            Self::Time { .. } | Self::Weather { .. } | Self::Announce { .. } | Self::Title { .. } => {
                Access::Operate
            }
            _ => Access::Manage,
        }
    }
}

impl Engine {
    /// 현재 값을 서버에 물어본다. 조회 응답은 콘솔에 남기지 않는다.
    pub async fn tuning_state(&self, who: &Principal, id: &InstanceId) -> CoreResult<TuningState> {
        authorize(who, Access::Read)?;
        self.ensure_bedrock(id)?;
        let runtime = self.running_runtime(id)?;
        self.read_tuning(id, &runtime).await
    }

    pub async fn apply_tuning(
        &self,
        who: &Principal,
        id: &InstanceId,
        action: TuningAction,
    ) -> CoreResult<TuningResult> {
        authorize(who, action.access())?;
        self.ensure_bedrock(id)?;
        let _guard = self.external_ops.lock().await;
        let runtime = self.running_runtime(id)?;
        let requested_weather = match &action {
            TuningAction::Weather { kind, .. } => Some(*kind),
            _ => None,
        };
        let logged = serde_json::to_value(&action).unwrap_or_default();
        self.run_action(id, &runtime, action).await?;
        self.admin_log(who, id, "tuning.apply", logged);
        let mut state = self.read_tuning(id, &runtime).await?;
        // 비가 서서히 그치는 동안 서버는 이전 날씨를 보고하므로 방금 적용한 값을 보여 준다
        if let Some(kind) = requested_weather {
            state.weather = kind;
        }
        let (_, text, revision) = self.read_server_properties(id)?;
        let restart_required = self.properties_view(id, text, revision).restart_required;
        Ok(TuningResult { state, restart_required })
    }

    pub(super) fn running_runtime(&self, id: &InstanceId) -> CoreResult<std::sync::Arc<InstanceRuntime>> {
        let runtime = self.runtime(id);
        if runtime.status() == InstanceStatus::Running {
            Ok(runtime)
        } else {
            Err(CoreError::Conflict("server is not running".into()))
        }
    }

    async fn run_action(
        &self,
        id: &InstanceId,
        runtime: &InstanceRuntime,
        action: TuningAction,
    ) -> CoreResult<()> {
        match action {
            TuningAction::Time { ticks } => {
                if ticks >= DAY_TICKS {
                    return Err(CoreError::InvalidInput("time must be 0-23999".into()));
                }
                let now = parse_number(&query(runtime, "time query daytime", is_daytime).await?, "Daytime is ")?;
                let delta = forward_ticks(now, ticks);
                if delta > 0 {
                    change(runtime, &format!("time add {delta}"), |m| m.starts_with("Added ")).await?;
                }
            }
            TuningAction::Weather { kind, minutes } => {
                let command = match minutes {
                    Some(m) if (1..=MAX_WEATHER_MINUTES).contains(&m) => {
                        format!("weather {} {}", kind.as_str(), m * TICKS_PER_MINUTE)
                    }
                    Some(_) => {
                        return Err(CoreError::InvalidInput(format!(
                            "weather duration must be 1-{MAX_WEATHER_MINUTES} minutes"
                        )));
                    }
                    None => format!("weather {}", kind.as_str()),
                };
                change(runtime, &command, |m| m.starts_with("Changing to")).await?;
            }
            TuningAction::Rule { key, value } => {
                let def = rule_def(&key)?;
                validate_rule(def, value)?;
                let name = def.key.to_ascii_lowercase();
                runtime.send_command(&format!("gamerule {name} {}", value.as_command()))?;
                // 명령 응답이 꺼진 서버에서도 확인되도록 다시 조회한다
                let reply = query(runtime, &format!("gamerule {name}"), is_single_rule).await?;
                let (_, saved) = reply
                    .split_once(" = ")
                    .ok_or_else(|| CoreError::Conflict("unexpected server reply".into()))?;
                if saved.trim() != value.as_command() {
                    return Err(CoreError::Conflict("server did not apply the rule".into()));
                }
            }
            TuningAction::Difficulty { value } => {
                let name = value.as_str();
                change(runtime, &format!("difficulty {name}"), |m| {
                    m.starts_with("Set game difficulty to")
                })
                .await?;
                self.persist_live_setting(id, runtime, "difficulty", name)?;
            }
            TuningAction::GameMode { mode, player } => {
                let target = match player {
                    Some(name) => {
                        let name = validate_player_name(&name)?;
                        let online = runtime
                            .online_players()
                            .into_iter()
                            .find(|p| p.name.eq_ignore_ascii_case(&name))
                            .ok_or_else(|| CoreError::Conflict("player is not online".into()))?;
                        format!("\"{}\"", online.name)
                    }
                    None if runtime.online_count() == 0 => {
                        return Err(CoreError::Conflict("no players online".into()));
                    }
                    None => "@a".to_owned(),
                };
                change(runtime, &format!("gamemode {} {target}", mode.as_str()), |m| {
                    m.contains("game mode")
                })
                .await?;
            }
            TuningAction::DefaultGameMode { mode } => {
                // 콘솔 명령이 없어 파일에만 저장하고 재시작 안내를 띄운다
                let value = mode.as_str();
                settings::validate_change("gamemode", value)?;
                let (path, text, _) = self.read_server_properties(id)?;
                let next = properties::apply(&text, &[("gamemode", value.to_owned())]);
                write_atomic(&path, next.as_bytes()).map_err(|e| CoreError::io(&path, e))?;
            }
            TuningAction::Spawn { x, y, z } => {
                if x.abs() > MAX_COORDINATE
                    || z.abs() > MAX_COORDINATE
                    || !(MIN_SPAWN_Y..=MAX_SPAWN_Y).contains(&y)
                {
                    return Err(CoreError::InvalidInput("spawn coordinates are out of range".into()));
                }
                change(runtime, &format!("setworldspawn {x} {y} {z}"), |m| {
                    m.starts_with("Set the world spawn point")
                })
                .await?;
                runtime.set_live_spawn([x, y, z]);
            }
            TuningAction::MaxPlayers { value } => {
                if !(1..=MAX_PLAYERS_LIMIT).contains(&value) {
                    return Err(CoreError::InvalidInput(format!(
                        "max players must be 1-{MAX_PLAYERS_LIMIT}"
                    )));
                }
                let reply = change(runtime, &format!("setmaxplayers {value}"), |m| {
                    m.starts_with("Set max players to")
                })
                .await?;
                // 서버가 현재 인원 등에 맞춰 값을 조정할 수 있어 실제 값을 저장한다
                let applied = reply
                    .strip_prefix("Set max players to ")
                    .and_then(|r| r.trim_end_matches('.').parse::<u32>().ok())
                    .unwrap_or(value)
                    .max(1);
                self.persist_live_setting(id, runtime, "max-players", &applied.to_string())?;
            }
            TuningAction::Announce { text } => {
                // `say`는 콘솔에 응답을 남기지 않는다
                runtime.send_command(&format!("say {}", announcement(&text)?))?;
            }
            TuningAction::Title { text } => {
                let text = announcement(&text)?;
                change(runtime, &format!("title @a title {text}"), |m| {
                    m.starts_with("Title command")
                })
                .await?;
            }
        }
        Ok(())
    }

    /// 이미 적용한 값을 파일에도 저장한다. 재시작 안내가 뜨지 않도록 시작 지문을 함께 옮긴다.
    fn persist_live_setting(
        &self,
        id: &InstanceId,
        runtime: &InstanceRuntime,
        key: &str,
        value: &str,
    ) -> CoreResult<()> {
        settings::validate_change(key, value)?;
        let (path, text, revision) = self.read_server_properties(id)?;
        if properties::get(&text, key) == Some(value) {
            return Ok(());
        }
        let next = properties::apply(&text, &[(key, value.to_owned())]);
        write_atomic(&path, next.as_bytes()).map_err(|e| CoreError::io(&path, e))?;
        runtime.rebase_settings_revision(&revision, &properties::revision(next.as_bytes()));
        Ok(())
    }

    async fn read_tuning(&self, id: &InstanceId, runtime: &InstanceRuntime) -> CoreResult<TuningState> {
        let daytime = parse_number(&query(runtime, "time query daytime", is_daytime).await?, "Daytime is ")?;
        let day = parse_number(&query(runtime, "time query day", is_day).await?, "Day is ")?;
        let weather_reply = query(runtime, "weather query", is_weather).await?;
        let weather = weather_reply
            .strip_prefix("Weather state is: ")
            .and_then(|w| WeatherKind::parse(w.trim()))
            .ok_or_else(|| CoreError::Conflict("unexpected server reply".into()))?;
        let rules = rule_states(&query(runtime, "gamerule", is_rule_list).await?);

        let (_, text, _) = self.read_server_properties(id)?;
        let spawn = runtime.live_spawn().map_or_else(
            || read_level_spawn(&self.instance_dir(id).join(SERVER_DIR), &text),
            |[x, y, z]| Some(SpawnPoint { x, y: Some(y), z }),
        );
        Ok(TuningState {
            daytime: daytime % DAY_TICKS,
            day,
            weather,
            difficulty: properties::get(&text, "difficulty").unwrap_or("normal").to_owned(),
            default_game_mode: properties::get(&text, "gamemode").unwrap_or("survival").to_owned(),
            max_players: properties::get(&text, "max-players").and_then(|v| v.parse().ok()),
            spawn,
            rules,
            online_players: runtime.online_players().into_iter().map(|p| p.name).collect(),
        })
    }
}

/// 조회: 응답을 콘솔에 남기지 않는다
async fn query(runtime: &InstanceRuntime, command: &str, expect: fn(&str) -> bool) -> CoreResult<String> {
    reply_text(runtime.ask(command, expect, true, REPLY_WAIT).await?)
}

/// 변경: 명령과 응답을 콘솔에 남긴다
async fn change(runtime: &InstanceRuntime, command: &str, expect: fn(&str) -> bool) -> CoreResult<String> {
    reply_text(runtime.ask(command, expect, false, REPLY_WAIT).await?)
}

fn reply_text(reply: ServerReply) -> CoreResult<String> {
    match reply {
        ServerReply::Ok(text) => Ok(text),
        ServerReply::Error(text) if text.contains("No targets matched") => {
            Err(CoreError::Conflict("no players online".into()))
        }
        ServerReply::Error(text) => Err(CoreError::Conflict(format!("server rejected the command: {text}"))),
        ServerReply::Timeout => Err(CoreError::Conflict("server did not answer in time".into())),
    }
}

fn is_daytime(message: &str) -> bool {
    message.starts_with("Daytime is ")
}

fn is_day(message: &str) -> bool {
    message.starts_with("Day is ")
}

fn is_weather(message: &str) -> bool {
    message.starts_with("Weather state is: ")
}

fn is_single_rule(message: &str) -> bool {
    let mut parts = message.split(" = ");
    parts.next().is_some_and(|k| !k.is_empty() && !k.contains(' '))
        && parts.next().is_some()
        && parts.next().is_none()
}

fn is_rule_list(message: &str) -> bool {
    let parts: Vec<&str> = message.split(", ").collect();
    parts.len() >= 5 && parts.iter().all(|p| p.contains(" = "))
}

fn parse_number(text: &str, prefix: &str) -> CoreResult<u32> {
    text.strip_prefix(prefix)
        .and_then(|v| v.trim().parse().ok())
        .ok_or_else(|| CoreError::Conflict("unexpected server reply".into()))
}

/// 지금 시각에서 목표 시각까지 앞으로 가는 틱 수
fn forward_ticks(now: u32, target: u32) -> u32 {
    (target + DAY_TICKS - now % DAY_TICKS) % DAY_TICKS
}

fn rule_def(key: &str) -> CoreResult<&'static RuleDef> {
    RULES
        .iter()
        .find(|r| r.key.eq_ignore_ascii_case(key))
        .ok_or_else(|| CoreError::InvalidInput(format!("unsupported game rule: {key}")))
}

fn validate_rule(def: &RuleDef, value: RuleValue) -> CoreResult<()> {
    match (def.kind, value) {
        (RuleKind::Bool, RuleValue::Bool(_)) => Ok(()),
        (RuleKind::Int { min, max }, RuleValue::Int(v)) if (min..=max).contains(&v) => Ok(()),
        _ => Err(CoreError::InvalidInput(format!("invalid value for {}", def.key))),
    }
}

/// `gamerule` 응답을 메뉴의 규칙 목록으로 바꾼다. 이 서버 버전에 없는 규칙은 건너뛴다.
fn rule_states(list: &str) -> Vec<RuleState> {
    let values: HashMap<String, &str> = list
        .split(", ")
        .filter_map(|part| part.split_once(" = "))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim()))
        .collect();
    RULES
        .iter()
        .filter_map(|def| {
            let raw = values.get(&def.key.to_ascii_lowercase())?;
            let (value, min, max) = match def.kind {
                RuleKind::Bool => (RuleValue::Bool(raw.parse().ok()?), None, None),
                RuleKind::Int { min, max } => (RuleValue::Int(raw.parse().ok()?), Some(min), Some(max)),
            };
            Some(RuleState { key: def.key, group: def.group, value, min, max })
        })
        .collect()
}

/// 공지 문구 검사. `@`는 선택자로 해석돼 다른 사람의 이름 등이 펼쳐질 수 있어 막는다.
fn announcement(text: &str) -> CoreResult<String> {
    let text = text.trim();
    let chars = text.chars().count();
    if chars == 0 || chars > MAX_ANNOUNCE_CHARS {
        return Err(CoreError::InvalidInput(format!(
            "message must be 1-{MAX_ANNOUNCE_CHARS} characters"
        )));
    }
    if text.chars().any(|c| c.is_control() || c == '@') {
        return Err(CoreError::InvalidInput(
            "message must not contain line breaks or @".into(),
        ));
    }
    Ok(text.to_owned())
}

fn read_level_spawn(server_dir: &Path, properties_text: &str) -> Option<SpawnPoint> {
    let level = settings::validate_level_name(properties::get(properties_text, "level-name")?).ok()?;
    let bytes = std::fs::read(server_dir.join("worlds").join(level).join("level.dat")).ok()?;
    let x = nbt_int(&bytes, "SpawnX")?;
    let y = nbt_int(&bytes, "SpawnY")?;
    let z = nbt_int(&bytes, "SpawnZ")?;
    Some(SpawnPoint { x, y: (y != SPAWN_Y_AUTO).then_some(y), z })
}

/// 리틀 엔디언 NBT에서 정수 태그 값을 찾는다
fn nbt_int(bytes: &[u8], key: &str) -> Option<i32> {
    let name = key.as_bytes();
    let mut marker = vec![3u8];
    marker.extend_from_slice(&u16::try_from(name.len()).ok()?.to_le_bytes());
    marker.extend_from_slice(name);
    let at = bytes.windows(marker.len()).position(|w| w == marker)? + marker.len();
    Some(i32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_only_moves_forward() {
        assert_eq!(forward_ticks(14_000, 18_000), 4_000);
        assert_eq!(forward_ticks(18_000, 1_000), 7_000);
        assert_eq!(forward_ticks(1_000, 1_000), 0);
        assert_eq!(forward_ticks(25_000, 1_000), 0);
    }

    #[test]
    fn reads_the_measured_rule_list() {
        let list = "commandBlockOutput = true, doDayLightCycle = false, keepInventory = true, \
                    playerWaypoints = everyone, randomTickSpeed = 3, pvp = true";
        assert!(is_rule_list(list));
        let rules = rule_states(list);
        let value = |key| rules.iter().find(|r| r.key == key).map(|r| r.value);
        assert_eq!(value("keepInventory"), Some(RuleValue::Bool(true)));
        assert_eq!(value("doDayLightCycle"), Some(RuleValue::Bool(false)));
        assert_eq!(value("randomTickSpeed"), Some(RuleValue::Int(3)));
        assert_eq!(value("commandBlockOutput"), None);
        assert!(!is_rule_list("Daytime is 1000"));
        assert!(is_single_rule("keepinventory = false"));
        assert!(!is_single_rule("a = b, c = d = e"));
    }

    #[test]
    fn rule_catalog_rejects_unsafe_rules_and_values() {
        for key in ["sendCommandFeedback", "commandBlocksEnabled", "maxCommandChainLength", "x; stop"] {
            assert!(rule_def(key).is_err(), "{key}");
        }
        let speed = rule_def("randomtickspeed").unwrap();
        assert!(validate_rule(speed, RuleValue::Int(20)).is_ok());
        assert!(validate_rule(speed, RuleValue::Int(21)).is_err());
        assert!(validate_rule(speed, RuleValue::Bool(true)).is_err());
        let keep = rule_def("keepInventory").unwrap();
        assert!(validate_rule(keep, RuleValue::Int(1)).is_err());
    }

    #[test]
    fn announcements_cannot_inject() {
        assert_eq!(announcement("  공지입니다 ").unwrap(), "공지입니다");
        for bad in ["", "   ", "a\nstop", "hi @a", &"가".repeat(201)] {
            assert!(announcement(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn finds_level_ints() {
        let mut bytes = vec![0u8; 8];
        for (key, value) in [("SpawnX", 200i32), ("SpawnY", 32_767), ("SpawnZ", -5)] {
            bytes.push(3);
            bytes.extend_from_slice(&(key.len() as u16).to_le_bytes());
            bytes.extend_from_slice(key.as_bytes());
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        assert_eq!(nbt_int(&bytes, "SpawnX"), Some(200));
        assert_eq!(nbt_int(&bytes, "SpawnZ"), Some(-5));
        assert_eq!(nbt_int(&bytes, "Missing"), None);
    }
}
