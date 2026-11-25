//! 수집 애드온이 콘솔로 보낸 줄을 읽는다 (M2.6-2, D-030)
//!
//! 형식: `[시각 INFO] [Scripting] DSE1|세션값|[이벤트...]`. 세션값이 맞는 줄만 인정한다.
//! 내용에는 플레이어가 정한 이름 등이 들어가므로 종류·형식·길이를 모두 검사한다.

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::console::log_message;
use crate::provision::allowlist::validate_player_name;

const PREFIX: &str = "[Scripting] DSE1|";
const MAX_LINE_BYTES: usize = 16 * 1024;
const MAX_EVENTS: usize = 64;
const MAX_TOKEN: usize = 64;
const MAX_COORDINATE: i32 = 30_000_000;
const MAX_HEIGHT: i32 = 4_096;

/// 애드온이 보낼 수 있는 이벤트 종류
const KINDS: &[&str] = &[
    "player.spawn",
    "player.death",
    "player.gamemode",
    "player.emote",
    "player.dimension",
    "block.break",
    "block.place",
    "interact.block",
    "interact.entity",
    "container.open",
    "container.close",
    "item.use",
    "item.pickup",
    "item.drop",
    "inventory.change",
    "mob.tame",
    "mob.kill",
    "mob.spawn",
    "combat.hurt",
    "combat.hit",
    "combat.projectile",
    "combat.explosion",
    "redstone.lever",
    "redstone.button",
    "redstone.plate",
    "redstone.tripwire",
    "redstone.piston",
    "world.weather",
    "world.rule",
];

const DIMENSIONS: &[&str] = &["overworld", "nether", "the_end"];

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEvent {
    k: String,
    #[serde(default)]
    p: Option<String>,
    #[serde(default)]
    w: Option<String>,
    #[serde(default)]
    at: Option<[i32; 3]>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    o: Option<String>,
    #[serde(default)]
    n: Option<f64>,
    /// 원인이 된 개체 종류 (공격한 몹 등)
    #[serde(default)]
    src: Option<String>,
}

/// 검증을 통과한 활동 하나
#[derive(Debug, Clone, PartialEq)]
pub struct ActivityEvent {
    pub kind: &'static str,
    pub player: Option<String>,
    pub detail: Option<Value>,
}

/// 인정된 한 줄의 내용
#[derive(Debug, Default, PartialEq)]
pub struct CollectorBatch {
    pub events: Vec<ActivityEvent>,
    /// 형식이 틀려 버린 이벤트 수
    pub rejected: u64,
    /// 애드온이 큐가 차서 버린 이벤트 수
    pub dropped: u64,
    pub ready: bool,
}

fn is_token(text: &str) -> bool {
    (1..=MAX_TOKEN).contains(&text.len())
        && text.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'.' | b'-'))
}

fn clean(raw: RawEvent) -> Option<ActivityEvent> {
    let kind = *KINDS.iter().find(|k| **k == raw.k)?;
    let player = match raw.p {
        Some(name) => Some(validate_player_name(&name).ok()?),
        None => None,
    };
    let mut detail = Map::new();
    if let Some(world) = raw.w {
        if !DIMENSIONS.contains(&world.as_str()) {
            return None;
        }
        detail.insert("w".into(), json!(world));
    }
    if let Some([x, y, z]) = raw.at {
        if x.abs() > MAX_COORDINATE || z.abs() > MAX_COORDINATE || y.abs() > MAX_HEIGHT {
            return None;
        }
        detail.insert("at".into(), json!([x, y, z]));
    }
    for (key, value) in [("id", raw.id), ("o", raw.o), ("src", raw.src)] {
        if let Some(text) = value {
            if !is_token(&text) {
                return None;
            }
            detail.insert(key.into(), json!(text));
        }
    }
    if let Some(number) = raw.n {
        if !number.is_finite() || number.abs() > 1e9 {
            return None;
        }
        detail.insert("n".into(), json!(number));
    }
    Some(ActivityEvent {
        kind,
        player,
        detail: (!detail.is_empty()).then_some(Value::Object(detail)),
    })
}

/// 세션값이 맞는 수집 줄이면 내용을 돌려준다. 아니면 일반 서버 출력이다.
pub fn parse_line(line: &str, session: &str) -> Option<CollectorBatch> {
    if line.len() > MAX_LINE_BYTES {
        return None;
    }
    let (level, message) = log_message(line)?;
    if level != "INFO" {
        return None;
    }
    let rest = message.strip_prefix(PREFIX)?;
    let (given, body) = rest.split_once('|')?;
    if given != session {
        return None;
    }
    let mut batch = CollectorBatch::default();
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(body) else {
        batch.rejected = 1;
        return Some(batch);
    };
    if items.len() > MAX_EVENTS {
        batch.rejected = items.len() as u64;
        return Some(batch);
    }
    for item in items {
        match item.get("k").and_then(Value::as_str) {
            Some("collector.ready") => batch.ready = true,
            Some("collector.dropped") => {
                batch.dropped += item.get("n").and_then(Value::as_u64).unwrap_or(0).min(1_000_000);
            }
            _ => match serde_json::from_value::<RawEvent>(item).ok().and_then(clean) {
                Some(event) => batch.events.push(event),
                None => batch.rejected += 1,
            },
        }
    }
    Some(batch)
}

/// 월드 화면용 묶음의 앞부분: `DSE1|세션값|W|{...}`
const SNAPSHOT_MARK: &str = "W|";
const MAX_SNAPSHOT_BYTES: usize = 96 * 1024;
const MAX_SNAPSHOT_PLAYERS: usize = 200;
const MAX_SNAPSHOT_TYPES: usize = 300;
const MAX_SNAPSHOT_POSITIONS: usize = 400;
const MAX_SNAPSHOT_LOADED: usize = 1_500;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSnapshot {
    #[serde(default)]
    p: Vec<(String, usize, i32, i32, i32)>,
    #[serde(default)]
    t: Vec<String>,
    #[serde(default)]
    c: Vec<(usize, usize, u32)>,
    #[serde(default)]
    e: Vec<(usize, usize, i32, i32)>,
    #[serde(default)]
    l: Vec<(usize, i32, i32)>,
    #[serde(default)]
    cut: u8,
    #[serde(default)]
    lc: u8,
    #[serde(default)]
    tick: Option<u64>,
    #[serde(default)]
    ms: f64,
}

/// 플레이어 위치
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct SnapshotPlayer {
    pub name: String,
    /// 차원 번호 (0 오버월드, 1 네더, 2 엔드)
    pub w: u8,
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

/// 수집 애드온이 월드 화면을 위해 1초마다 보내는 현재 상태. **불러온 청크만** 담긴다.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldSnapshot {
    pub players: Vec<SnapshotPlayer>,
    /// 개체 종류 이름. 아래 번호가 이 목록을 가리킨다.
    pub types: Vec<String>,
    /// `[차원, 종류, 개체 수]`
    pub counts: Vec<[u32; 3]>,
    /// `[차원, 종류, x, z]` (상한까지만)
    pub entities: Vec<[i32; 4]>,
    /// 플레이어 주변에서 불러온 청크 `[차원, 청크 x, 청크 z]`. 확인할 수 없으면 비어 있다.
    pub loaded: Vec<[i32; 3]>,
    /// 위치 상한에 걸려 일부만 담았다
    pub truncated: bool,
    /// 서버가 불러온 청크를 알려 주는지 (`isChunkLoaded`)
    pub loaded_supported: bool,
    /// 서버의 틱 번호. 이어 받은 값의 차이를 걸린 시간으로 나누면 틱 속도(TPS)다.
    pub tick: Option<u64>,
    /// 애드온이 조회에 쓴 시간 (밀리초)
    pub took_ms: f64,
}

fn coordinate_ok(x: i32, z: i32) -> bool {
    x.abs() <= MAX_COORDINATE && z.abs() <= MAX_COORDINATE
}

/// 월드 화면용 줄이면 검증한 내용을 돌려준다. 하나라도 틀리면 통째로 버린다(`Some(None)`).
pub fn parse_snapshot(line: &str, session: &str) -> Option<Option<WorldSnapshot>> {
    if line.len() > MAX_SNAPSHOT_BYTES {
        return None;
    }
    let (level, message) = log_message(line)?;
    if level != "INFO" {
        return None;
    }
    let rest = message.strip_prefix(PREFIX)?;
    let (given, body) = rest.split_once('|')?;
    if given != session {
        return None;
    }
    let body = body.strip_prefix(SNAPSHOT_MARK)?;
    Some(check_snapshot(serde_json::from_str(body).ok()))
}

fn check_snapshot(raw: Option<RawSnapshot>) -> Option<WorldSnapshot> {
    let raw = raw?;
    let dims = DIMENSIONS.len();
    if raw.p.len() > MAX_SNAPSHOT_PLAYERS
        || raw.t.len() > MAX_SNAPSHOT_TYPES
        || raw.c.len() > MAX_SNAPSHOT_TYPES * dims
        || raw.e.len() > MAX_SNAPSHOT_POSITIONS
        || raw.l.len() > MAX_SNAPSHOT_LOADED
        || !raw.t.iter().all(|t| is_token(t))
        || !raw.ms.is_finite()
    {
        return None;
    }
    let types = raw.t.len();
    let mut players = Vec::with_capacity(raw.p.len());
    for (name, w, x, y, z) in raw.p {
        if w >= dims || !coordinate_ok(x, z) || y.abs() > MAX_HEIGHT {
            return None;
        }
        players.push(SnapshotPlayer { name: validate_player_name(&name).ok()?, w: w as u8, x, y, z });
    }
    let counts = raw
        .c
        .into_iter()
        .map(|(w, t, n)| (w < dims && t < types).then_some([w as u32, t as u32, n]))
        .collect::<Option<Vec<_>>>()?;
    let entities = raw
        .e
        .into_iter()
        .map(|(w, t, x, z)| (w < dims && t < types && coordinate_ok(x, z)).then_some([w as i32, t as i32, x, z]))
        .collect::<Option<Vec<_>>>()?;
    let loaded = raw
        .l
        .into_iter()
        .map(|(w, x, z)| (w < dims && coordinate_ok(x, z)).then_some([w as i32, x, z]))
        .collect::<Option<Vec<_>>>()?;
    Some(WorldSnapshot {
        players,
        types: raw.t,
        counts,
        entities,
        loaded,
        truncated: raw.cut != 0,
        loaded_supported: raw.lc != 0,
        tick: raw.tick,
        took_ms: raw.ms.clamp(0.0, 1e6),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_checks_world_snapshots() {
        let good = r#"W|{"p":[["Alex Kim",0,10,64,-20]],"t":["minecraft:cow","minecraft:zombie"],"c":[[0,0,3],[0,1,1]],"e":[[0,0,12,-18],[0,1,40,40]],"l":[[0,0,-2],[0,1,-2]],"cut":0,"tick":4000,"ms":1.5}"#;
        let snap = parse_snapshot(&line(SESSION, good), SESSION).unwrap().unwrap();
        assert_eq!(snap.players[0].name, "Alex Kim");
        assert_eq!(snap.counts, vec![[0, 0, 3], [0, 1, 1]]);
        assert_eq!(snap.entities[1], [0, 1, 40, 40]);
        assert_eq!(snap.loaded.len(), 2);
        assert!(!snap.truncated);
        assert_eq!(snap.tick, Some(4000));
        // 일반 수집 줄은 월드 묶음이 아니고, 월드 묶음은 활동으로 읽히지 않는다
        assert!(parse_snapshot(&line(SESSION, "[]"), SESSION).is_none());
        assert!(parse_line(&line(SESSION, good), SESSION).unwrap().events.is_empty());
        assert!(parse_snapshot(&line("ffffffffffffffffffffffffffffffff", good), SESSION).is_none());
        for bad in [
            r#"W|{"p":[["bad\"name",0,1,1,1]]}"#,
            r#"W|{"p":[["Steve",3,1,1,1]]}"#,
            r#"W|{"t":["a b"]}"#,
            r#"W|{"t":["minecraft:cow"],"e":[[0,1,0,0]]}"#,
            r#"W|{"l":[[0,40000000,0]]}"#,
            r#"W|{"x":1}"#,
            "W|not json",
        ] {
            assert_eq!(parse_snapshot(&line(SESSION, bad), SESSION), Some(None), "{bad}");
        }
    }

    const SESSION: &str = "0123456789abcdef0123456789abcdef";

    fn line(session: &str, body: &str) -> String {
        format!("[2026-11-24 12:08:41:122 INFO] [Scripting] DSE1|{session}|{body}")
    }

    #[test]
    fn reads_a_batch() {
        let text = line(
            SESSION,
            r#"[{"k":"collector.ready","n":1},{"k":"block.break","p":"도트 친구","w":"overworld","at":[1,64,-2],"id":"minecraft:stone","o":"minecraft:iron_pickaxe"},{"k":"world.rule","id":"keepinventory","o":"true"},{"k":"collector.dropped","n":7}]"#,
        );
        let batch = parse_line(&text, SESSION).unwrap();
        assert!(batch.ready);
        assert_eq!(batch.dropped, 7);
        assert_eq!(batch.rejected, 0);
        assert_eq!(batch.events.len(), 2);
        assert_eq!(batch.events[0].kind, "block.break");
        assert_eq!(batch.events[0].player.as_deref(), Some("도트 친구"));
        assert_eq!(batch.events[0].detail.as_ref().unwrap()["at"], json!([1, 64, -2]));
    }

    #[test]
    fn hurt_keeps_cause_damage_and_attacker() {
        let text = line(
            SESSION,
            r#"[{"k":"combat.hurt","p":"Steve","id":"minecraft:player","o":"projectile","n":4,"src":"minecraft:pillager"},{"k":"combat.hurt","src":"bad attacker"}]"#,
        );
        let batch = parse_line(&text, SESSION).unwrap();
        assert_eq!(batch.events.len(), 1);
        assert_eq!(batch.rejected, 1);
        let detail = batch.events[0].detail.as_ref().unwrap();
        assert_eq!(detail["o"], json!("projectile"));
        assert_eq!(detail["n"], json!(4.0));
        assert_eq!(detail["src"], json!("minecraft:pillager"));
    }

    #[test]
    fn other_lines_are_not_collector_lines() {
        for text in [
            line("ffffffffffffffffffffffffffffffff", "[]"),
            format!("DSE1|{SESSION}|[]"),
            format!("[Scripting] DSE1|{SESSION}|[]"),
            format!("<Steve> [2026-11-24 12:08:41:122 INFO] [Scripting] DSE1|{SESSION}|[]"),
            format!("[2026-11-24 12:08:41:122 WARN] [Scripting] DSE1|{SESSION}|[]"),
            format!("[2026-11-24 12:08:41:122 INFO] Player said [Scripting] DSE1|{SESSION}|[]"),
            line(SESSION, &format!("[{}]", " ".repeat(MAX_LINE_BYTES))),
        ] {
            assert_eq!(parse_line(&text, SESSION), None, "{}", &text[..text.len().min(80)]);
        }
    }

    #[test]
    fn bad_events_are_rejected_one_by_one() {
        let long = "a".repeat(65);
        let cases = [
            r#"{"k":"server.stop"}"#.to_owned(),
            r#"{"k":"block.break","p":"bad\"name"}"#.to_owned(),
            r#"{"k":"block.break","w":"mars"}"#.to_owned(),
            r#"{"k":"block.break","at":[40000000,1,1]}"#.to_owned(),
            r#"{"k":"block.break","id":"a b"}"#.to_owned(),
            format!(r#"{{"k":"block.break","o":"{long}"}}"#),
            r#"{"k":"block.break","extra":1}"#.to_owned(),
            r#"{"k":"block.break","n":1e12}"#.to_owned(),
            r#"{"nokind":1}"#.to_owned(),
        ];
        let body = format!("[{},{{\"k\":\"block.place\"}}]", cases.join(","));
        let batch = parse_line(&line(SESSION, &body), SESSION).unwrap();
        assert_eq!(batch.rejected, cases.len() as u64);
        assert_eq!(batch.events.len(), 1);
    }

    #[test]
    fn broken_or_oversized_batches_do_not_crash() {
        assert_eq!(parse_line(&line(SESSION, "not json"), SESSION).unwrap().rejected, 1);
        assert_eq!(parse_line(&line(SESSION, r#"{"k":1}"#), SESSION).unwrap().rejected, 1);
        let many = vec![r#"{"k":"block.place"}"#; MAX_EVENTS + 1].join(",");
        let batch = parse_line(&line(SESSION, &format!("[{many}]")), SESSION).unwrap();
        assert!(batch.events.is_empty());
        assert_eq!(batch.rejected, (MAX_EVENTS + 1) as u64);
    }
}
