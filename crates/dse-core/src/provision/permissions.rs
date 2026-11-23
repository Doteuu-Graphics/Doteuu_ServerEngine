//! 베드락 `permissions.json` 읽기·쓰기. 항목은 XUID 기준이고, 다른 필드와 항목은 그대로 둔다.

use std::{collections::BTreeMap, path::Path};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{CoreError, CoreResult, util::write_atomic};

/// XUID 최대 길이 (64비트 정수)
const MAX_XUID: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PermissionLevel {
    Visitor,
    Member,
    Operator,
}

impl PermissionLevel {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "visitor" => Some(Self::Visitor),
            "member" => Some(Self::Member),
            "operator" => Some(Self::Operator),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Visitor => "visitor",
            Self::Member => "member",
            Self::Operator => "operator",
        }
    }
}

pub fn is_xuid(text: &str) -> bool {
    (1..=MAX_XUID).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())
}

pub fn validate_xuid(text: &str) -> CoreResult<String> {
    let text = text.trim();
    if is_xuid(text) {
        Ok(text.to_owned())
    } else {
        Err(CoreError::InvalidInput("invalid player id".into()))
    }
}

/// XUID별 권한 (파일이 없거나 깨졌으면 빈 목록)
pub fn read(path: &Path) -> BTreeMap<String, PermissionLevel> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    let Ok(Value::Array(entries)) = serde_json::from_str(&text) else {
        return BTreeMap::new();
    };
    entries
        .iter()
        .filter_map(|e| {
            let xuid = e.get("xuid")?.as_str()?;
            let level = PermissionLevel::parse(e.get("permission")?.as_str()?)?;
            is_xuid(xuid).then(|| (xuid.to_owned(), level))
        })
        .collect()
}

/// 한 사람의 권한을 저장한다. 파일이 깨져 있으면 덮어쓰지 않고 오류를 돌려준다.
pub fn set(path: &Path, xuid: &str, level: PermissionLevel) -> CoreResult<()> {
    let mut entries = match std::fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Vec::new(),
        Ok(text) => match serde_json::from_str(&text) {
            Ok(Value::Array(entries)) => entries,
            _ => {
                return Err(CoreError::InvalidFile {
                    path: path.to_owned(),
                    message: "permissions is not a JSON array".into(),
                });
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(CoreError::io(path, e)),
    };
    let existing = entries
        .iter_mut()
        .find(|e| e.get("xuid").and_then(Value::as_str) == Some(xuid));
    match existing {
        Some(entry) => entry["permission"] = json!(level.as_str()),
        None => entries.push(json!({ "permission": level.as_str(), "xuid": xuid })),
    }
    let text = serde_json::to_string(&entries).expect("permissions serialize");
    write_atomic(path, text.as_bytes()).map_err(|e| CoreError::io(path, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sets_and_keeps_other_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("permissions.json");
        std::fs::write(
            &path,
            r#"[{"permission":"visitor","xuid":"111","note":"keep"},{"permission":"member","xuid":"222"}]"#,
        )
        .unwrap();
        set(&path, "111", PermissionLevel::Operator).unwrap();
        set(&path, "333", PermissionLevel::Visitor).unwrap();

        let levels = read(&path);
        assert_eq!(levels["111"], PermissionLevel::Operator);
        assert_eq!(levels["222"], PermissionLevel::Member);
        assert_eq!(levels["333"], PermissionLevel::Visitor);
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(v[0]["note"], "keep");
    }

    #[test]
    fn refuses_broken_file_and_bad_ids() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("permissions.json");
        std::fs::write(&path, "not json").unwrap();
        assert!(set(&path, "111", PermissionLevel::Member).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "not json");
        assert!(read(&path).is_empty());

        assert!(validate_xuid("123").is_ok());
        assert!(validate_xuid("12a").is_err());
        assert!(validate_xuid("").is_err());
        assert!(validate_xuid(&"1".repeat(21)).is_err());
    }
}
