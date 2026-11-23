//! 베드락 `server.properties` 항목 정의와 검사 (M2-2, D-024)
//!
//! 화면 문구는 웹 UI에 두고, 여기에는 어떤 값이 유효한지와 어떤 항목을 보호할지만 둔다.
//! 포트·인증·디버거처럼 서버를 외부에 여는 항목은 일반 편집으로 바꿀 수 없다.

use std::collections::{BTreeMap, HashSet};

use serde::Serialize;

use super::properties;
use crate::{CoreError, CoreResult, instance::validate_name};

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

fn definition(key: &str) -> Option<&'static SettingDef> {
    DEFS.iter().find(|d| d.key == key)
}

/// 항목 이름 표기가 달라도(대소문자, 공백) 보호 대상이면 true
pub fn is_protected(key: &str) -> bool {
    let key = key.trim().trim_start_matches('!').trim().to_ascii_lowercase();
    PROTECTED_KEYS.contains(&key.as_str()) || key.starts_with("script-debugger")
}

/// 파일의 항목을 파일 순서대로 설명한다. 같은 키가 여러 번 있으면 첫 값만 보여 준다.
pub fn describe(text: &str) -> Vec<SettingEntry> {
    let mut seen = HashSet::new();
    properties::entries(text)
        .filter(|(key, _)| seen.insert(*key))
        .map(|(key, value)| {
            let def = definition(key);
            let protected = is_protected(key);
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

/// 값 하나를 검사한다. 보호 항목은 여기서 거부한다.
pub fn validate_change(key: &str, value: &str) -> CoreResult<()> {
    if is_protected(key) {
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
        "server-name" => {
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
    let Some(def) = definition(key) else {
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

/// 원문 저장 전 검사: 보호 항목은 그대로여야 하고, 바뀐 값은 유효해야 한다.
pub fn validate_raw(current: &str, next: &str) -> CoreResult<()> {
    if next.len() > MAX_RAW_BYTES {
        return Err(CoreError::InvalidInput("server.properties is too large".into()));
    }
    if next.chars().any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t')) {
        return Err(CoreError::InvalidInput("control characters are not allowed".into()));
    }
    let before = protected_lines(current);
    let after = protected_lines(next);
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
        if old.get(key) != Some(&value) && !is_protected(key) {
            validate_change(key, value)?;
        }
    }
    Ok(())
}

/// 보호 항목 줄을 모은다. 서버의 파서와 표기가 달라도 놓치지 않도록 넓게 해석한다.
fn protected_lines(text: &str) -> Vec<(String, String)> {
    let mut lines: Vec<(String, String)> = text
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let at = line.find(['=', ':'])?;
            let key = line[..at].trim().trim_start_matches('!').trim().to_ascii_lowercase();
            is_protected(&key).then(|| (key, line[at + 1..].trim().to_owned()))
        })
        .collect();
    lines.sort();
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "server-name=친구서버\r\n# comment\r\ngamemode=survival\r\nserver-port=19233\r\nallow-list=true\r\nonline-mode=true\r\nmax-players=10\r\nfuture-option=abc\r\n";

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
