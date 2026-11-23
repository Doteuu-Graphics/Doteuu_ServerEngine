//! 베드락 `allowlist.json` 읽기·추가. 기존 항목의 다른 필드(xuid 등)는 그대로 둔다.

use std::path::Path;

use serde_json::{Value, json};

use super::permissions::is_xuid;
use crate::{CoreError, CoreResult, util::write_atomic};

/// 플레이어 이름 최대 길이 (문자 수)
const MAX_PLAYER_NAME: usize = 32;

/// 게이머태그 검사: 앞뒤 공백 제거, 1~32자, 글자·숫자·공백·`_`·`#`만 허용 (한글 게이머태그 포함).
/// 콘솔 명령에 그대로 들어가므로 따옴표·제어 문자를 막는다.
pub fn validate_player_name(name: &str) -> CoreResult<String> {
    let name = name.trim();
    let chars = name.chars().count();
    let valid = (1..=MAX_PLAYER_NAME).contains(&chars)
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '_' | '#'));
    if valid {
        Ok(name.to_owned())
    } else {
        Err(CoreError::InvalidInput(format!("invalid player name: {name:?}")))
    }
}

/// 목록의 플레이어 이름들 (파일이 없거나 깨졌으면 빈 목록)
pub fn read_names(path: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(Value::Array(entries)) = serde_json::from_str(&text) else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|e| e.get("name")?.as_str().map(str::to_owned))
        .collect()
}

/// 목록의 이름과 XUID (BDS가 첫 접속 때 XUID를 채운다)
pub fn read_entries(path: &Path) -> Vec<(String, Option<String>)> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(Value::Array(entries)) = serde_json::from_str(&text) else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|e| {
            let name = e.get("name")?.as_str()?.to_owned();
            let xuid = e
                .get("xuid")
                .and_then(Value::as_str)
                .filter(|x| is_xuid(x))
                .map(str::to_owned);
            Some((name, xuid))
        })
        .collect()
}

/// 파일에 적힌 표기 그대로의 이름. BDS의 `allowlist remove`는 대소문자를 구분한다 (1.26.66.1 실측).
pub fn stored_name(path: &Path, name: &str) -> Option<String> {
    let wanted = name.to_lowercase();
    read_names(path).into_iter().find(|n| n.to_lowercase() == wanted)
}

/// 이름을 뺀다 (대소문자 무시). 파일이 깨져 있으면 덮어쓰지 않고 오류를 돌려준다.
pub fn remove_name(path: &Path, name: &str) -> CoreResult<()> {
    let mut entries = load(path)?;
    let wanted = name.to_lowercase();
    let before = entries.len();
    entries.retain(|e| {
        e.get("name")
            .and_then(Value::as_str)
            .is_none_or(|n| n.to_lowercase() != wanted)
    });
    if entries.len() == before {
        return Ok(());
    }
    let text = serde_json::to_string(&entries).expect("allowlist serializes");
    write_atomic(path, text.as_bytes()).map_err(|e| CoreError::io(path, e))
}

fn load(path: &Path) -> CoreResult<Vec<Value>> {
    match std::fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Ok(Vec::new()),
        Ok(text) => match serde_json::from_str(&text) {
            Ok(Value::Array(entries)) => Ok(entries),
            _ => Err(CoreError::InvalidFile {
                path: path.to_owned(),
                message: "allowlist is not a JSON array".into(),
            }),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(CoreError::io(path, e)),
    }
}

/// 없는 이름만 추가한다 (대소문자 무시). 파일이 깨져 있으면 덮어쓰지 않고 오류를 돌려준다.
pub fn add_names(path: &Path, names: &[String]) -> CoreResult<()> {
    if names.is_empty() {
        return Ok(());
    }
    let mut entries = load(path)?;
    for name in names {
        let exists = entries.iter().any(|e| {
            e.get("name")
                .and_then(Value::as_str)
                .is_some_and(|n| n.to_lowercase() == name.to_lowercase())
        });
        if !exists {
            entries.push(json!({ "ignoresPlayerLimit": false, "name": name }));
        }
    }
    let text = serde_json::to_string(&entries).expect("allowlist serializes");
    write_atomic(path, text.as_bytes()).map_err(|e| CoreError::io(path, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_rules() {
        assert_eq!(validate_player_name("  Steve 123 ").unwrap(), "Steve 123");
        assert!(validate_player_name("도트테스트").is_ok());
        assert!(validate_player_name("Player#1234").is_ok());
        assert!(validate_player_name("").is_err());
        assert!(validate_player_name("a\"b").is_err());
        assert!(validate_player_name("a\nb").is_err());
        assert!(validate_player_name(&"a".repeat(33)).is_err());
    }

    #[test]
    fn adds_without_duplicates_and_keeps_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("allowlist.json");
        std::fs::write(&path, r#"[{"ignoresPlayerLimit":true,"name":"Alex","xuid":"123"}]"#).unwrap();
        add_names(&path, &["alex".into(), "도트".into()]).unwrap();
        assert_eq!(read_names(&path), ["Alex", "도트"]);
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(v[0]["xuid"], "123");
        assert_eq!(v[0]["ignoresPlayerLimit"], true);
    }

    #[test]
    fn removes_ignoring_case_and_reads_xuids() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("allowlist.json");
        std::fs::write(
            &path,
            r#"[{"name":"Alex","xuid":"123"},{"name":"Steve","xuid":""},{"name":"도트"}]"#,
        )
        .unwrap();
        assert_eq!(stored_name(&path, "ALEX").as_deref(), Some("Alex"));
        assert_eq!(
            read_entries(&path),
            [
                ("Alex".to_owned(), Some("123".to_owned())),
                ("Steve".to_owned(), None),
                ("도트".to_owned(), None),
            ]
        );
        remove_name(&path, "alex").unwrap();
        remove_name(&path, "없는 사람").unwrap();
        assert_eq!(read_names(&path), ["Steve", "도트"]);

        std::fs::write(&path, "not json").unwrap();
        assert!(remove_name(&path, "Steve").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "not json");
    }

    #[test]
    fn creates_missing_file_but_refuses_broken_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("allowlist.json");
        add_names(&path, &["Steve".into()]).unwrap();
        assert_eq!(read_names(&path), ["Steve"]);

        std::fs::write(&path, "not json").unwrap();
        assert!(add_names(&path, &["Alex".into()]).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "not json");
    }
}
