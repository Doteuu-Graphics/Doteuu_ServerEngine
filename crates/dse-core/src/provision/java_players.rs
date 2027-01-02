//! 자바 서버의 플레이어 파일 (M6-b): `whitelist.json`, `ops.json`, `usercache.json`
//!
//! 서버가 실행 중이면 엔진은 이 파일을 직접 쓰지 않는다 — 서버가 메모리의 목록으로 덮어쓰기 때문이다.
//! 콘솔 명령(`whitelist add`, `op`)을 보내고 서버가 파일에 반영하기를 기다린다. 꺼져 있을 때만 파일을 쓴다.

use std::{collections::HashMap, fs, path::Path};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{CoreError, CoreResult, util::write_atomic};

/// Mojang 프로필 조회 (이름 → UUID). 서버가 꺼져 있을 때 목록에 넣으려면 UUID가 필요하다.
const MOJANG_PROFILE: &str = "https://api.mojang.com/users/profiles/minecraft";

/// 목록 파일 한 줄
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListedPlayer {
    pub uuid: String,
    pub name: String,
}

/// `ops.json` 한 줄
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpEntry {
    pub uuid: String,
    pub name: String,
    pub level: u8,
    #[serde(default)]
    pub bypasses_player_limit: bool,
}

/// 마인크래프트 자바 계정 이름: 영문·숫자·`_` 3~16자. 명령에 그대로 넣으므로 엄격히 검사한다.
pub fn validate_java_name(name: &str) -> CoreResult<String> {
    let name = name.trim();
    let ok = (3..=16).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    if ok {
        Ok(name.to_owned())
    } else {
        Err(CoreError::InvalidInput(
            "Java player name must be 3-16 letters, digits or _".into(),
        ))
    }
}

/// `0123456789ab4def8123456789abcdef` → `01234567-89ab-4def-8123-456789abcdef`
pub fn dashed_uuid(raw: &str) -> Option<String> {
    let hex: String = raw.chars().filter(|c| *c != '-').collect();
    if hex.len() != 32 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let h = hex.to_ascii_lowercase();
    Some(format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32]))
}

fn read_array(path: &Path) -> Vec<Value> {
    fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice::<Vec<Value>>(&b).ok())
        .unwrap_or_default()
}

/// `whitelist.json`. 파일이 없거나 깨졌으면 빈 목록.
pub fn read_whitelist(path: &Path) -> Vec<ListedPlayer> {
    read_array(path)
        .into_iter()
        .filter_map(|v| serde_json::from_value(v).ok())
        .collect()
}

pub fn read_ops(path: &Path) -> Vec<OpEntry> {
    read_array(path)
        .into_iter()
        .filter_map(|v| serde_json::from_value(v).ok())
        .collect()
}

/// `usercache.json`: 접속했던 사람의 이름(소문자) → 게임이 아는 이름과 UUID
pub fn read_usercache(path: &Path) -> HashMap<String, ListedPlayer> {
    read_array(path)
        .into_iter()
        .filter_map(|v| {
            let name = v["name"].as_str()?;
            let uuid = dashed_uuid(v["uuid"].as_str()?)?;
            Some((name.to_lowercase(), ListedPlayer { uuid, name: name.to_owned() }))
        })
        .collect()
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> CoreResult<()> {
    let text = serde_json::to_string_pretty(value).expect("list serializes");
    write_atomic(path, text.as_bytes()).map_err(|e| CoreError::io(path, e))
}

/// 꺼진 서버의 화이트리스트에 넣거나 뺀다. 바뀌었으면 true.
pub fn set_whitelisted(path: &Path, player: &ListedPlayer, allowed: bool) -> CoreResult<bool> {
    let mut list = read_whitelist(path);
    let before = list.len();
    list.retain(|p| p.uuid != player.uuid && !p.name.eq_ignore_ascii_case(&player.name));
    let removed = list.len() != before;
    if allowed {
        list.push(player.clone());
    }
    if !allowed && !removed {
        return Ok(false);
    }
    write_json(path, &list)?;
    Ok(true)
}

/// 꺼진 서버의 운영자 목록에 넣거나 뺀다. `level`은 서버의 `op-permission-level`.
pub fn set_op(path: &Path, player: &ListedPlayer, op: bool, level: u8) -> CoreResult<bool> {
    let mut list = read_ops(path);
    let before = list.len();
    list.retain(|p| p.uuid != player.uuid && !p.name.eq_ignore_ascii_case(&player.name));
    let removed = list.len() != before;
    if op {
        list.push(OpEntry { uuid: player.uuid.clone(), name: player.name.clone(), level, bypasses_player_limit: false });
    }
    if !op && !removed {
        return Ok(false);
    }
    write_json(path, &list)?;
    Ok(true)
}

/// Mojang에서 계정 UUID를 찾는다 (네트워크). 없는 이름이면 InvalidInput.
pub async fn lookup_uuid(client: &reqwest::Client, name: &str) -> CoreResult<ListedPlayer> {
    let name = validate_java_name(name)?;
    let resp = client
        .get(format!("{MOJANG_PROFILE}/{name}"))
        .send()
        .await
        .map_err(|e| CoreError::Network(format!("cannot reach Mojang: {e}")))?;
    let status = resp.status();
    if status == reqwest::StatusCode::NOT_FOUND || status == reqwest::StatusCode::NO_CONTENT {
        return Err(CoreError::InvalidInput(format!("no Minecraft Java account named {name}")));
    }
    let body: Value = resp
        .error_for_status()
        .map_err(|e| CoreError::Network(format!("Mojang: {e}")))?
        .json()
        .await
        .map_err(|_| CoreError::Network("unexpected response from Mojang".into()))?;
    let uuid = body["id"].as_str().and_then(dashed_uuid);
    let exact = body["name"].as_str().filter(|n| n.eq_ignore_ascii_case(&name));
    match (uuid, exact) {
        (Some(uuid), Some(exact)) => Ok(ListedPlayer { uuid, name: exact.to_owned() }),
        _ => Err(CoreError::Network("unexpected response from Mojang".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_uuids() {
        assert!(validate_java_name("Steve_01").is_ok());
        assert!(validate_java_name("ab").is_err());
        assert!(validate_java_name("a b c").is_err());
        assert!(validate_java_name("x\"; op y").is_err());
        assert!(validate_java_name("도트친구").is_err());
        assert_eq!(
            dashed_uuid("0123456789AB4DEF8123456789ABCDEF").as_deref(),
            Some("01234567-89ab-4def-8123-456789abcdef")
        );
        assert!(dashed_uuid("xyz").is_none());
    }

    #[test]
    fn edits_lists_when_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let wl = dir.path().join("whitelist.json");
        let steve = ListedPlayer { uuid: "01234567-89ab-4def-8123-456789abcdef".into(), name: "Steve".into() };
        assert!(read_whitelist(&wl).is_empty());
        assert!(set_whitelisted(&wl, &steve, true).unwrap());
        assert!(set_whitelisted(&wl, &steve, true).unwrap());
        assert_eq!(read_whitelist(&wl), vec![steve.clone()]);
        assert!(set_whitelisted(&wl, &steve, false).unwrap());
        assert!(!set_whitelisted(&wl, &steve, false).unwrap());
        assert!(read_whitelist(&wl).is_empty());

        let ops = dir.path().join("ops.json");
        assert!(set_op(&ops, &steve, true, 4).unwrap());
        let text = fs::read_to_string(&ops).unwrap();
        assert!(text.contains("\"bypassesPlayerLimit\": false"));
        assert_eq!(read_ops(&ops)[0].level, 4);
        assert!(set_op(&ops, &steve, false, 4).unwrap());
        assert!(read_ops(&ops).is_empty());
    }

    #[test]
    fn reads_usercache() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("usercache.json");
        fs::write(&p, r#"[{"name":"Steve","uuid":"01234567-89ab-4def-8123-456789abcdef","expiresOn":"x"},{"bad":1}]"#).unwrap();
        let cache = read_usercache(&p);
        let steve = &cache["steve"];
        assert_eq!((steve.name.as_str(), steve.uuid.as_str()), ("Steve", "01234567-89ab-4def-8123-456789abcdef"));
        assert_eq!(cache.len(), 1);
    }
}
