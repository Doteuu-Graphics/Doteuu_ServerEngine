//! 서버 로그에서 플레이어 접속·퇴장을 읽는다 (M2-3, 자바는 M6-b).
//!
//! 로그는 **신뢰할 수 없는 입력**이다. 채팅 등이 접속 줄처럼 보이지 않도록 정해진 줄 형식과
//! 정확히 맞는 줄만 받고 이름을 검사한다.
//! - BDS: `[YYYY-MM-DD HH:MM:SS:mmm INFO] Player connected: 이름, xuid: 숫자`
//! - Paper·Velocity 콘솔: `[HH:MM:SS INFO]: 메시지`, 바닐라 콘솔: `[HH:MM:SS] [Server thread/INFO]: 메시지`
//!   - 서버: `이름 joined the game`, `이름 left the game` (채팅은 `<이름> …`, `[Server] …`로 시작해 걸리지 않는다)
//!   - Velocity: `[connected player] 이름 (/주소) has connected`, `… has disconnected` (주소는 버린다)

use serde::Serialize;

use crate::provision::{allowlist::validate_player_name, permissions::is_xuid};

/// 접속자 목록 최대 크기. 잘못된 로그가 메모리를 늘리지 못하게 한다.
pub const MAX_ONLINE: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OnlinePlayer {
    pub name: String,
    /// Xbox 계정 ID. 온라인 인증이 꺼져 있으면 없다.
    pub xuid: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlayerEvent {
    Joined(OnlinePlayer),
    Left(OnlinePlayer),
}

/// 접속·퇴장 줄이면 내용을 돌려준다.
pub fn parse_line(line: &str) -> Option<PlayerEvent> {
    if let Some(message) = java_message(line) {
        return parse_java(message);
    }
    let (level, message) = super::console::log_message(line)?;
    if level != "INFO" {
        return None;
    }
    if let Some(rest) = message.strip_prefix("Player connected: ") {
        return player_of(rest).map(PlayerEvent::Joined);
    }
    if let Some(rest) = message.strip_prefix("Player disconnected: ") {
        return player_of(rest).map(PlayerEvent::Left);
    }
    None
}

/// `이름, xuid: 숫자[, pfid: 값]`
fn player_of(text: &str) -> Option<OnlinePlayer> {
    let (name, tail) = text.split_once(", xuid: ")?;
    let name = validate_player_name(name).ok()?;
    let xuid = tail.split(',').next().unwrap_or("").trim();
    let xuid = match xuid {
        "" => None,
        x if is_xuid(x) => Some(x.to_owned()),
        _ => return None,
    };
    Some(OnlinePlayer { name, xuid })
}

/// 자바 콘솔 줄의 INFO 메시지. `HH:MM:SS`가 정확해야 한다.
fn java_message(line: &str) -> Option<&str> {
    let rest = line.strip_prefix('[')?;
    let is_clock = |t: &str| {
        let b = t.as_bytes();
        b.len() == 8
            && b[2] == b':'
            && b[5] == b':'
            && b.iter().enumerate().all(|(i, c)| i == 2 || i == 5 || c.is_ascii_digit())
    };
    // Paper·Velocity: `[12:34:56 INFO]: 메시지`
    if let Some((head, message)) = rest.split_once("]: ")
        && let Some((clock, level)) = head.split_once(' ')
        && is_clock(clock)
        && level == "INFO"
    {
        return Some(message);
    }
    // 바닐라: `[12:34:56] [Server thread/INFO]: 메시지`
    let (clock, tail) = rest.split_once("] [")?;
    let message = tail.strip_prefix("Server thread/INFO]: ")?;
    is_clock(clock).then_some(message)
}

fn parse_java(message: &str) -> Option<PlayerEvent> {
    if let Some(rest) = message.strip_prefix("[connected player] ") {
        let (name, tail) = rest.split_once(" (")?;
        let (_address, verb) = tail.split_once(") ")?;
        let player = java_player(name)?;
        return match verb {
            "has connected" => Some(PlayerEvent::Joined(player)),
            "has disconnected" => Some(PlayerEvent::Left(player)),
            _ => None,
        };
    }
    if let Some(who) = message.strip_suffix(" joined the game") {
        // 이름을 바꾼 사람: `새이름 (formerly known as 옛이름) joined the game`
        let name = who.split_once(" (formerly known as ").map_or(who, |(n, _)| n);
        return java_player(name).map(PlayerEvent::Joined);
    }
    let who = message.strip_suffix(" left the game")?;
    java_player(who).map(PlayerEvent::Left)
}

/// 자바 이름(영문·숫자·`_`, 16자)과 Floodgate가 붙이는 접두사(`.` 등)까지 받는다. 공백·괄호·기호는 거부.
pub fn is_java_player_name(name: &str) -> bool {
    let n = name.chars().count();
    (1..=32).contains(&n)
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '-' | '*' | '+'))
}

fn java_player(name: &str) -> Option<OnlinePlayer> {
    is_java_player_name(name).then(|| OnlinePlayer { name: name.to_owned(), xuid: None })
}

/// 지금 접속 중인 플레이어
#[derive(Debug, Default)]
pub struct PlayerRoster {
    online: Vec<OnlinePlayer>,
}

impl PlayerRoster {
    pub fn list(&self) -> Vec<OnlinePlayer> {
        self.online.clone()
    }

    pub fn len(&self) -> usize {
        self.online.len()
    }

    pub fn is_empty(&self) -> bool {
        self.online.is_empty()
    }

    pub fn clear(&mut self) -> bool {
        let changed = !self.online.is_empty();
        self.online.clear();
        changed
    }

    /// 목록이 바뀌었으면 true
    pub fn apply(&mut self, event: &PlayerEvent) -> bool {
        match event {
            PlayerEvent::Joined(player) => {
                self.online.retain(|p| !same_player(p, player));
                if self.online.len() >= MAX_ONLINE {
                    return false;
                }
                self.online.push(player.clone());
                true
            }
            PlayerEvent::Left(player) => {
                let before = self.online.len();
                self.online.retain(|p| !same_player(p, player));
                self.online.len() != before
            }
        }
    }
}

fn same_player(a: &OnlinePlayer, b: &OnlinePlayer) -> bool {
    match (&a.xuid, &b.xuid) {
        (Some(x), Some(y)) => x == y,
        _ => a.name.to_lowercase() == b.name.to_lowercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const JOIN: &str = "[2026-11-23 22:25:47:027 INFO] Player connected: 도트 친구, xuid: 2535400000000001";
    const LEAVE: &str =
        "[2026-11-23 22:30:01:100 INFO] Player disconnected: 도트 친구, xuid: 2535400000000001, pfid: abc123";

    #[test]
    fn parses_join_and_leave() {
        let joined = OnlinePlayer {
            name: "도트 친구".into(),
            xuid: Some("2535400000000001".into()),
        };
        assert_eq!(parse_line(JOIN), Some(PlayerEvent::Joined(joined.clone())));
        assert_eq!(parse_line(LEAVE), Some(PlayerEvent::Left(joined)));
    }

    #[test]
    fn ignores_lines_that_only_look_similar() {
        for line in [
            "Player connected: Fake, xuid: 1",
            "<Steve> [2026-11-23 22:25:47:027 INFO] Player connected: Fake, xuid: 1",
            "[2026-11-23 22:25:47:027 WARN] Player connected: Fake, xuid: 1",
            "[not a timestamp at all!! INFO] Player connected: Fake, xuid: 1",
            "[2026-11-23 22:25:47:027 INFO] Player said Player connected: Fake, xuid: 1",
            "[2026-11-23 22:25:47:027 INFO] Player connected: Bad\"Name, xuid: 1",
            "[2026-11-23 22:25:47:027 INFO] Player connected: Fake, xuid: 12x",
            "[2026-11-23 22:25:47:027 INFO] Player Spawned: Fake xuid: 1, pfid: a",
        ] {
            assert_eq!(parse_line(line), None, "{line}");
        }
    }

    #[test]
    fn parses_java_join_and_leave() {
        let steve = || OnlinePlayer { name: "Steve_01".into(), xuid: None };
        for (line, event) in [
            ("[16:02:45 INFO]: Steve_01 joined the game", PlayerEvent::Joined(steve())),
            ("[16:02:45 INFO]: Steve_01 left the game", PlayerEvent::Left(steve())),
            ("[16:02:45] [Server thread/INFO]: Steve_01 joined the game", PlayerEvent::Joined(steve())),
            ("[16:02:45 INFO]: Steve_01 (formerly known as Old) joined the game", PlayerEvent::Joined(steve())),
            ("[16:02:45 INFO]: [connected player] Steve_01 (/192.0.2.10:51234) has connected", PlayerEvent::Joined(steve())),
            ("[16:02:45 INFO]: [connected player] Steve_01 (/192.0.2.10:51234) has disconnected", PlayerEvent::Left(steve())),
        ] {
            assert_eq!(parse_line(line), Some(event), "{line}");
        }
        assert_eq!(
            parse_line("[16:02:45 INFO]: .도트친구 joined the game"),
            Some(PlayerEvent::Joined(OnlinePlayer { name: ".도트친구".into(), xuid: None }))
        );
    }

    #[test]
    fn ignores_java_lines_that_only_look_similar() {
        for line in [
            "[16:02:45 INFO]: <Steve> Bob joined the game",
            "[16:02:45 INFO]: [Server] Bob joined the game",
            "[16:02:45 INFO]: [Not Secure] <Steve> Bob left the game",
            "[16:02:45 WARN]: Bob joined the game",
            "[16:02:45] [User Authenticator #1/INFO]: Bob joined the game",
            "[1:02:45 INFO]: Bob joined the game",
            "<Steve> [16:02:45 INFO]: Bob joined the game",
            "[16:02:45 INFO]: Bob Smith joined the game",
            "[16:02:45 INFO]: [connected player] Bob (/x) has teleported",
        ] {
            assert_eq!(parse_line(line), None, "{line}");
        }
    }

    #[test]
    fn roster_tracks_reconnects_and_limit() {
        let mut roster = PlayerRoster::default();
        let join = parse_line(JOIN).unwrap();
        assert!(roster.apply(&join));
        assert!(roster.apply(&join));
        assert_eq!(roster.len(), 1);
        assert!(roster.apply(&parse_line(LEAVE).unwrap()));
        assert!(roster.is_empty());
        assert!(!roster.apply(&parse_line(LEAVE).unwrap()));

        for i in 0..MAX_ONLINE + 5 {
            roster.apply(&PlayerEvent::Joined(OnlinePlayer {
                name: format!("p{i}"),
                xuid: Some(i.to_string()),
            }));
        }
        assert_eq!(roster.len(), MAX_ONLINE);
    }
}
