//! 서버 로그에서 플레이어 접속·퇴장을 읽는다 (M2-3).
//!
//! 로그는 **신뢰할 수 없는 입력**이다. 채팅 등이 접속 줄처럼 보이지 않도록 BDS의 줄 형식
//! `[YYYY-MM-DD HH:MM:SS:mmm INFO] Player connected: 이름, xuid: 숫자`와 정확히 맞는 줄만 받고,
//! 이름과 XUID를 검사한다.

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
    let (head, message) = line.strip_prefix('[')?.split_once("] ")?;
    let stamp = head.strip_suffix(" INFO")?;
    let is_stamp = stamp.len() == 23
        && stamp
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '-' | ':' | ' '));
    if !is_stamp {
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
