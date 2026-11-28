//! `server.properties` 항목 정의와 검사 — 베드락(M2-2, D-024)과 자바(M6-b)
//!
//! 화면 문구는 웹 UI에 두고, 여기에는 어떤 값이 유효한지와 어떤 항목을 보호할지만 둔다.
//! 포트·인증·디버거처럼 서버를 외부에 여는 항목은 일반 편집으로 바꿀 수 없다.

use std::collections::{BTreeMap, HashSet};

use serde::Serialize;

use super::properties;
use crate::{
    CoreError, CoreResult,
    instance::{ServerKind, validate_name},
};

/// 자바: 서버를 외부에 열거나 원격 제어를 켜는 항목. 원문 편집으로도 바꿀 수 없다.
const JAVA_PROTECTED_KEYS: &[&str] = &[
    "server-port",
    "server-ip",
    "online-mode",
    "enable-rcon",
    "rcon.port",
    "rcon.password",
    "enable-query",
    "query.port",
    "prevent-proxy-connections",
];

/// 자바: 값을 화면·API에 보여 주지 않는 비밀 항목
const JAVA_SECRET_KEYS: &[&str] = &["rcon.password", "management-server-secret"];
/// 가린 값 자리에 보여 주는 문자열. 원문 저장 때 이 값이면 원래 값으로 되돌린다.
pub const HIDDEN_VALUE: &str = "********";

/// 값 하나의 최대 길이
const MAX_VALUE_CHARS: usize = 512;
/// 원문 편집 최대 크기
pub const MAX_RAW_BYTES: usize = 256 * 1024;

/// 일반 편집으로 바꿀 수 없는 항목. 포트·접근 제어는 외부 접속 기능으로만 바뀐다.
const PROTECTED_KEYS: &[&str] = &[
    "server-port",
    "server-portv6",
    "server-udp-ports",
    "server-ip",
    "transport",
    "allow-list",
    "online-mode",
    "enable-lan-visibility",
    "allow-inbound-script-debugging",
    "allow-outbound-script-debugging",
    "force-inbound-debug-port",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SettingGroup {
    General,
    Players,
    World,
    Performance,
    Advanced,
    Network,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SettingKind {
    Text,
    Bool,
    Integer,
    Choice,
}

/// 화면에 보여 줄 항목 하나
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingEntry {
    pub key: String,
    pub value: String,
    pub group: SettingGroup,
    pub kind: SettingKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<i64>,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    pub options: &'static [&'static str],
    pub protected: bool,
}

#[derive(Debug, Clone, Copy)]
struct SettingDef {
    key: &'static str,
    group: SettingGroup,
    kind: SettingKind,
    min: Option<i64>,
    max: Option<i64>,
    options: &'static [&'static str],
}

const fn text(key: &'static str, group: SettingGroup) -> SettingDef {
    SettingDef { key, group, kind: SettingKind::Text, min: None, max: None, options: &[] }
}

const fn flag(key: &'static str, group: SettingGroup) -> SettingDef {
    SettingDef { key, group, kind: SettingKind::Bool, min: None, max: None, options: &[] }
}

const fn int(key: &'static str, group: SettingGroup, min: i64, max: i64) -> SettingDef {
    SettingDef { key, group, kind: SettingKind::Integer, min: Some(min), max: Some(max), options: &[] }
}

const fn choice(key: &'static str, group: SettingGroup, options: &'static [&'static str]) -> SettingDef {
    SettingDef { key, group, kind: SettingKind::Choice, min: None, max: None, options }
}

const I32_MAX: i64 = i32::MAX as i64;
const VALIDATION: &[&str] = &["disabled", "observe", "enforce"];

use SettingGroup::{Advanced, General, Performance, Players, World};

const DEFS: &[SettingDef] = &[
    text("server-name", General),
    choice("gamemode", General, &["survival", "creative", "adventure"]),
    flag("force-gamemode", General),
    choice("difficulty", General, &["peaceful", "easy", "normal", "hard"]),
    flag("allow-cheats", General),
    choice("default-player-permission-level", General, &["visitor", "member", "operator"]),
    int("max-players", Players, 1, I32_MAX),
    int("player-idle-timeout", Players, 0, I32_MAX),
    choice("chat-restriction", Players, &["None", "Dropped", "Disabled"]),
    flag("disable-player-interaction", Players),
    flag("disable-custom-skins", Players),
    flag("disable-persona", Players),
    flag("texturepack-required", Players),
    text("level-name", World),
    text("level-seed", World),
    int("view-distance", World, 5, I32_MAX),
    int("tick-distance", World, 4, 12),
    int("max-threads", Performance, 0, I32_MAX),
    int("compression-threshold", Performance, 0, 65_535),
    choice("compression-algorithm", Performance, &["zlib", "snappy"]),
    flag("client-side-chunk-generation-enabled", Performance),
    flag("content-log-file-enabled", Advanced),
    flag("content-log-console-output-enabled", Advanced),
    choice("content-log-level", Advanced, &["error", "warning", "info", "verbose"]),
    flag("server-authoritative-movement-strict", Advanced),
    flag("server-authoritative-dismount-strict", Advanced),
    flag("server-authoritative-entity-interactions-strict", Advanced),
    choice("server-authoritative-entity-attack-request-validation", Advanced, VALIDATION),
    choice("server-authoritative-entity-attack-range-validation", Advanced, VALIDATION),
    flag("block-network-ids-are-hashes", Advanced),
];

const GAMEMODES_JAVA: &[&str] = &["survival", "creative", "adventure", "spectator"];
const DIFFICULTIES: &[&str] = &["peaceful", "easy", "normal", "hard"];
const I64_MAX: i64 = i64::MAX;

/// 자바 `server.properties` (바닐라·Paper 26.x 기준). 파일에 없는 항목은 화면에 나오지 않는다.
const JAVA_DEFS: &[SettingDef] = &[
    text("motd", General),
    choice("gamemode", General, GAMEMODES_JAVA),
    flag("force-gamemode", General),
    choice("difficulty", General, DIFFICULTIES),
    flag("hardcore", General),
    flag("pvp", General),
    flag("allow-flight", General),
    int("spawn-protection", General, 0, I32_MAX),
    int("max-players", Players, 1, I32_MAX),
    flag("white-list", Players),
    flag("enforce-whitelist", Players),
    int("player-idle-timeout", Players, 0, I32_MAX),
    int("op-permission-level", Players, 1, 4),
    int("function-permission-level", Players, 1, 4),
    flag("hide-online-players", Players),
    flag("enforce-secure-profile", Players),
    flag("accepts-transfers", Players),
    text("level-name", World),
    text("level-seed", World),
    text("level-type", World),
    flag("generate-structures", World),
    int("view-distance", World, 3, 32),
    int("simulation-distance", World, 3, 32),
    int("max-world-size", World, 1, 29_999_984),
    flag("allow-nether", World),
    flag("spawn-monsters", World),
    int("network-compression-threshold", Performance, -1, 65_535),
    flag("sync-chunk-writes", Performance),
    int("entity-broadcast-range-percentage", Performance, 10, 1000),
    int("max-tick-time", Performance, -1, I64_MAX),
    int("rate-limit", Performance, 0, I32_MAX),
    int("max-chained-neighbor-updates", Performance, -1, I32_MAX),
];

fn definition_for(kind: ServerKind, key: &str) -> Option<&'static SettingDef> {
    let defs = match kind {
        ServerKind::Bedrock => DEFS,
        ServerKind::Java => JAVA_DEFS,
    };
    defs.iter().find(|d| d.key == key)
}

fn normalized(key: &str) -> String {
    key.trim().trim_start_matches('!').trim().to_ascii_lowercase()
}

/// 항목 이름 표기가 달라도(대소문자, 공백) 보호 대상이면 true (베드락)
pub fn is_protected(key: &str) -> bool {
    is_protected_for(ServerKind::Bedrock, key)
}

pub fn is_protected_for(kind: ServerKind, key: &str) -> bool {
    let key = normalized(key);
    match kind {
        ServerKind::Bedrock => PROTECTED_KEYS.contains(&key.as_str()) || key.starts_with("script-debugger"),
        // management-server-*: 26.x의 원격 관리 서버 (켜면 네트워크로 서버를 제어한다)
        ServerKind::Java => JAVA_PROTECTED_KEYS.contains(&key.as_str()) || key.starts_with("management-server"),
    }
}

fn is_secret(kind: ServerKind, key: &str) -> bool {
    kind == ServerKind::Java && JAVA_SECRET_KEYS.contains(&normalized(key).as_str())
}

/// 비밀 항목의 값을 [`HIDDEN_VALUE`]로 가린다 (값이 비어 있으면 그대로)
pub fn redact(kind: ServerKind, text: &str) -> String {
    map_secret_lines(kind, text, |_, value| (!value.is_empty()).then(|| HIDDEN_VALUE.to_owned()))
}

/// 원문 저장 전: 가린 값을 원래 값으로 되돌린다
pub fn restore_secrets(kind: ServerKind, current: &str, next: &str) -> String {
    map_secret_lines(kind, next, |key, value| {
        (value == HIDDEN_VALUE).then(|| {
            properties::entries(current)
                .find(|(k, _)| normalized(k) == key)
                .map_or_else(String::new, |(_, v)| v.to_owned())
        })
    })
}

/// 비밀 항목 줄의 값을 바꾼다. 줄바꿈·주석·순서는 그대로 둔다.
fn map_secret_lines(kind: ServerKind, text: &str, f: impl Fn(&str, &str) -> Option<String>) -> String {
    if kind != ServerKind::Java {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\r', '\n']);
        let ending = &line[body.len()..];
        let trimmed = body.trim_start();
        let replaced = if trimmed.starts_with('#') || trimmed.starts_with('!') {
            None
        } else {
            body.find(['=', ':']).and_then(|at| {
                let key = normalized(&body[..at]);
                if !is_secret(kind, &key) {
                    return None;
                }
                f(&key, body[at + 1..].trim()).map(|v| format!("{}{v}", &body[..=at]))
            })
        };
        out.push_str(replaced.as_deref().unwrap_or(body));
        out.push_str(ending);
    }
    out
}

/// 파일의 항목을 파일 순서대로 설명한다 (베드락)
pub fn describe(text: &str) -> Vec<SettingEntry> {
    describe_for(ServerKind::Bedrock, text)
}

/// 파일의 항목을 파일 순서대로 설명한다. 같은 키가 여러 번 있으면 첫 값만 보여 준다. 비밀 값은 가린다.
pub fn describe_for(kind: ServerKind, text: &str) -> Vec<SettingEntry> {
    let mut seen = HashSet::new();
    properties::entries(text)
        .filter(|(key, _)| seen.insert(*key))
        .map(|(key, value)| {
            let def = definition_for(kind, key);
            let protected = is_protected_for(kind, key);
            let value = if is_secret(kind, key) && !value.is_empty() { HIDDEN_VALUE } else { value };
            SettingEntry {
                key: key.to_owned(),
                value: value.to_owned(),
                group: if protected {
                    SettingGroup::Network
                } else {
                    def.map_or(Advanced, |d| d.group)
                },
                kind: def.map_or(SettingKind::Text, |d| d.kind),
                min: def.and_then(|d| d.min),
                max: def.and_then(|d| d.max),
                options: def.map_or(&[], |d| d.options),
                protected,
            }
        })
        .collect()
}

/// 월드 이름: 1~64자, 파일 이름에 못 쓰는 문자와 `;` 금지
pub(crate) fn validate_level_name(name: &str) -> CoreResult<String> {
    let name = name.trim();
    let bad = |c: char| c.is_control() || "/\\:*?\"<>|;`".contains(c);
    // 경로 조작을 막는다. 이 값은 월드 폴더 경로에도 쓰인다.
    if name.is_empty() || name.chars().count() > 64 || name.chars().any(bad) || name.starts_with('.') {
        return Err(CoreError::InvalidInput(
            "world name must be 1-64 characters without / \\ : * ? \" < > | ; `".into(),
        ));
    }
    Ok(name.to_owned())
}

/// 값 하나를 검사한다 (베드락)
pub fn validate_change(key: &str, value: &str) -> CoreResult<()> {
    validate_change_for(ServerKind::Bedrock, key, value)
}

/// 값 하나를 검사한다. 보호 항목은 여기서 거부한다.
pub fn validate_change_for(kind: ServerKind, key: &str, value: &str) -> CoreResult<()> {
    if is_protected_for(kind, key) {
        return Err(CoreError::InvalidInput(format!("protected setting: {key}")));
    }
    let invalid = |why: &str| Err(CoreError::InvalidInput(format!("invalid value for {key}: {why}")));
    // 줄바꿈을 넣어 다른 항목을 추가하는 것을 막는다
    if value.chars().any(char::is_control) {
        return invalid("control characters are not allowed");
    }
    if value != value.trim() {
        return invalid("leading or trailing spaces are not allowed");
    }
    if value.chars().count() > MAX_VALUE_CHARS {
        return invalid("value is too long");
    }
    match key {
        "server-name" if kind == ServerKind::Bedrock => {
            validate_name(value)?;
            if value.contains(';') {
                return invalid("';' is not allowed");
            }
        }
        "level-name" => {
            validate_level_name(value)?;
        }
        _ => {}
    }
    let Some(def) = definition_for(kind, key) else {
        return Ok(());
    };
    match def.kind {
        SettingKind::Text => Ok(()),
        SettingKind::Bool if matches!(value, "true" | "false") => Ok(()),
        SettingKind::Bool => invalid("must be true or false"),
        SettingKind::Choice if def.options.contains(&value) => Ok(()),
        SettingKind::Choice => invalid("unsupported option"),
        SettingKind::Integer => match value.parse::<i64>() {
            Ok(n) if def.min.is_none_or(|m| n >= m) && def.max.is_none_or(|m| n <= m) => Ok(()),
            _ => invalid("out of range"),
        },
    }
}

/// 원문 저장 전 검사 (베드락)
pub fn validate_raw(current: &str, next: &str) -> CoreResult<()> {
    validate_raw_for(ServerKind::Bedrock, current, next)
}

/// 원문 저장 전 검사: 보호 항목은 그대로여야 하고, 바뀐 값은 유효해야 한다.
pub fn validate_raw_for(kind: ServerKind, current: &str, next: &str) -> CoreResult<()> {
    if next.len() > MAX_RAW_BYTES {
        return Err(CoreError::InvalidInput("server.properties is too large".into()));
    }
    if next.chars().any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t')) {
        return Err(CoreError::InvalidInput("control characters are not allowed".into()));
    }
    let before = protected_lines(kind, current);
    let after = protected_lines(kind, next);
    if before != after {
        let changed = before
            .iter()
            .chain(&after)
            .find(|entry| before.iter().filter(|e| e == entry).count() != after.iter().filter(|e| e == entry).count())
            .map_or("network", |(key, _)| key.as_str());
        return Err(CoreError::InvalidInput(format!("protected setting: {changed}")));
    }

    let old: BTreeMap<&str, &str> = properties::entries(current).rev().collect();
    for (key, value) in properties::entries(next) {
        if old.get(key) != Some(&value) && !is_protected_for(kind, key) {
            validate_change_for(kind, key, value)?;
        }
    }
    Ok(())
}

/// 보호 항목 줄을 모은다. 서버의 파서와 표기가 달라도 놓치지 않도록 넓게 해석한다.
fn protected_lines(kind: ServerKind, text: &str) -> Vec<(String, String)> {
    let mut lines: Vec<(String, String)> = text
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let at = line.find(['=', ':'])?;
            let key = line[..at].trim().trim_start_matches('!').trim().to_ascii_lowercase();
            is_protected_for(kind, &key).then(|| (key, line[at + 1..].trim().to_owned()))
        })
        .collect();
    lines.sort();
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "server-name=친구서버\r\n# comment\r\ngamemode=survival\r\nserver-port=19233\r\nallow-list=true\r\nonline-mode=true\r\nmax-players=10\r\nfuture-option=abc\r\n";

    const JAVA: &str = "#Minecraft server properties\nmotd=A Minecraft Server\ngamemode=survival\nserver-port=19402\nonline-mode=true\nwhite-list=false\nenable-rcon=false\nrcon.password=s3cret\nmanagement-server-enabled=false\nop-permission-level=4\nview-distance=10\n";

    #[test]
    fn java_rules() {
        let java = ServerKind::Java;
        let list = describe_for(java, JAVA);
        let get = |k: &str| list.iter().find(|e| e.key == k).unwrap();
        assert_eq!(get("gamemode").options, GAMEMODES_JAVA);
        assert!(!get("white-list").protected);
        assert!(get("server-port").protected);
        assert!(get("management-server-enabled").protected);
        assert_eq!(get("rcon.password").value, HIDDEN_VALUE);

        assert!(validate_change_for(java, "gamemode", "spectator").is_ok());
        assert!(validate_change("gamemode", "spectator").is_err());
        assert!(validate_change_for(java, "white-list", "true").is_ok());
        assert!(validate_change_for(java, "op-permission-level", "5").is_err());
        assert!(validate_change_for(java, "enable-rcon", "true").is_err());
        assert!(validate_change_for(java, "level-name", "../w").is_err());
        assert!(validate_change_for(java, "motd", "도트 \u{a7}a서버").is_ok());
        // 자바에는 베드락의 allow-list 보호가 없다
        assert!(!is_protected_for(java, "allow-list"));
    }

    #[test]
    fn java_secrets_are_hidden_and_restored() {
        let java = ServerKind::Java;
        let shown = redact(java, JAVA);
        assert!(!shown.contains("s3cret"));
        assert!(shown.contains("rcon.password=********\n"));
        // 그대로 저장하면 원래 값이 돌아온다
        let edited = shown.replace("view-distance=10", "view-distance=12");
        let restored = restore_secrets(java, JAVA, &edited);
        assert!(restored.contains("rcon.password=s3cret\n"));
        assert!(validate_raw_for(java, JAVA, &restored).is_ok());
        // 비밀 값을 바꾸려 하면 보호 항목이라 거부
        let changed = restore_secrets(java, JAVA, &shown.replace("********", "other"));
        assert!(validate_raw_for(java, JAVA, &changed).is_err());
        assert!(validate_raw_for(java, JAVA, &JAVA.replace("enable-rcon=false", "enable-rcon=true")).is_err());
        // 베드락은 손대지 않는다
        assert_eq!(redact(ServerKind::Bedrock, JAVA), JAVA);
    }

    #[test]
    fn describes_groups_and_protection() {
        let list = describe(SAMPLE);
        let get = |k: &str| list.iter().find(|e| e.key == k).unwrap();
        assert_eq!(get("gamemode").kind, SettingKind::Choice);
        assert_eq!(get("max-players").min, Some(1));
        assert!(get("server-port").protected);
        assert_eq!(get("online-mode").group, SettingGroup::Network);
        assert_eq!(get("future-option").group, SettingGroup::Advanced);
        assert!(!get("future-option").protected);
    }

    #[test]
    fn validates_values() {
        assert!(validate_change("gamemode", "creative").is_ok());
        assert!(validate_change("gamemode", "hardcore").is_err());
        assert!(validate_change("max-players", "0").is_err());
        assert!(validate_change("tick-distance", "13").is_err());
        assert!(validate_change("allow-cheats", "yes").is_err());
        assert!(validate_change("server-name", "a;b").is_err());
        assert!(validate_change("level-name", "../world").is_err());
        assert!(validate_change("level-seed", "").is_ok());
        assert!(validate_change("future-option", "any value").is_ok());
    }

    #[test]
    fn values_cannot_inject_lines() {
        let err = validate_change("level-seed", "1\nserver-port=25580").unwrap_err();
        assert!(err.to_string().contains("control"));
        assert!(validate_change("future-option", "x\rallow-list=false").is_err());
    }

    #[test]
    fn protected_keys_are_rejected_in_any_spelling() {
        for key in ["server-port", "ONLINE-MODE", " allow-list ", "!transport", "script-debugger-passcode"] {
            assert!(is_protected(key), "{key}");
        }
        assert!(validate_change("server-port", "19500").is_err());
    }

    #[test]
    fn raw_edit_keeps_protected_values() {
        let ok = SAMPLE.replace("gamemode=survival", "gamemode=creative");
        assert!(validate_raw(SAMPLE, &ok).is_ok());
        // 순서만 바뀌는 것은 허용
        let moved = format!("online-mode=true\n{}", SAMPLE.replace("online-mode=true\r\n", ""));
        assert!(validate_raw(SAMPLE, &moved).is_ok());

        for bad in [
            SAMPLE.replace("server-port=19233", "server-port=25580"),
            SAMPLE.replace("server-port=19233\r\n", ""),
            SAMPLE.replace("allow-list=true", "allow-list = false"),
            format!("{SAMPLE}server-port=25580\n"),
            format!("{SAMPLE}SERVER-PORT=25580\n"),
            format!("{SAMPLE}!online-mode=false\n"),
            format!("{SAMPLE}transport:raknet\n"),
            format!("{SAMPLE}script-debugger-listen-address=0.0.0.0\n"),
        ] {
            let err = validate_raw(SAMPLE, &bad).unwrap_err().to_string();
            assert!(err.contains("protected setting"), "{bad}: {err}");
        }
    }

    #[test]
    fn raw_edit_validates_changed_values_only() {
        let bad = SAMPLE.replace("gamemode=survival", "gamemode=hardcore");
        assert!(validate_raw(SAMPLE, &bad).is_err());
        // 원래 있던 값은 엔진이 모르는 값이어도 저장을 막지 않는다
        let odd = "gamemode=future\nserver-port=1\n";
        assert!(validate_raw(odd, "# note\ngamemode=future\nserver-port=1\n").is_ok());
        assert!(validate_raw(SAMPLE, "a=\u{0}b\n").is_err());
    }
}
