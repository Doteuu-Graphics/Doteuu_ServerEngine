//! 서버 출력 한 줄을 읽기 좋게 나누고 무슨 일인지 분류한다 (로그 화면의 분류 필터).
//!
//! 웹 화면의 `apps/web/src/lib/logLine.ts`와 같은 규칙이다. 한쪽을 바꾸면 다른 쪽도 바꾼다.
//! 서버 출력은 **신뢰할 수 없는 입력**이라 분류는 보기 편의용이다. 권한이나 기록 판단에 쓰지 않는다.

use super::players::is_java_player_name;

/// 분류 이름. 로그 조회의 `topic` 조건 값이다.
pub const TOPICS: &[&str] = &["chat", "connection", "death", "command", "advancement", "server", "problem", "other"];

/// 나눈 줄
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line<'a> {
    /// `INFO`, `WARN`, `ERROR` 등. 형식을 모르는 줄은 없다.
    pub level: Option<&'a str>,
    /// 맨 앞 `[이름]` (플러그인 등)
    pub source: Option<&'a str>,
    /// 시각·단계·출처를 뺀 본문
    pub message: &'a str,
    pub topic: &'static str,
    /// 이 줄의 주인공 플레이어 (채팅한 사람, 들어온 사람 등)
    pub player: Option<&'a str>,
}

fn is_clock(t: &str) -> bool {
    let b = t.as_bytes();
    b.len() == 8 && b[2] == b':' && b[5] == b':' && b.iter().enumerate().all(|(i, c)| i == 2 || i == 5 || c.is_ascii_digit())
}

fn is_level(level: &str) -> bool {
    !level.is_empty() && level.len() <= 8 && level.bytes().all(|c| c.is_ascii_uppercase())
}

/// `[시각 단계]: 본문`(Paper·Velocity), `[시각] [스레드/단계]: 본문`(바닐라), `[날짜 시각:ms 단계] 본문`(베드락)
pub fn split(line: &str) -> (Option<&str>, &str) {
    let Some(rest) = line.strip_prefix('[') else { return (None, line) };
    if let Some((head, message)) = rest.split_once("]: ")
        && let Some((clock, level)) = head.split_once(' ')
        && is_clock(clock)
        && is_level(level)
    {
        return (Some(level), message);
    }
    if let Some((clock, tail)) = rest.split_once("] [")
        && is_clock(clock)
        && let Some((thread_level, message)) = tail.split_once("]: ")
        && let Some((_thread, level)) = thread_level.rsplit_once('/')
        && is_level(level)
    {
        return (Some(level), message);
    }
    if let Some((head, message)) = rest.split_once("] ")
        && let Some((stamp, level)) = head.rsplit_once(' ')
        && stamp.len() == 23
        && stamp.chars().all(|c| c.is_ascii_digit() || matches!(c, '-' | ':' | ' '))
        && is_level(level)
    {
        return (Some(level), message);
    }
    (None, line)
}

/// 맨 앞 `[이름] `. 공백이 든 것(`[Not Secure]`, `[connected player]`)과 `[Server]`(채팅)는 출처가 아니다.
fn source_of(message: &str) -> (Option<&str>, &str) {
    if let Some(rest) = message.strip_prefix('[')
        && let Some((name, body)) = rest.split_once("] ")
        && (1..=32).contains(&name.len())
        && name != "Server"
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return (Some(name), body);
    }
    (None, message)
}

/// 자바 사망 메시지의 앞부분 (`이름 ` 다음)
const DEATHS: &[&str] = &[
    "was slain by",
    "was shot by",
    "was killed",
    "was blown up",
    "blew up",
    "was fireballed",
    "was pummeled",
    "was impaled",
    "was stung",
    "was squashed",
    "was squished",
    "was skewered",
    "was poked to death",
    "was pricked to death",
    "was struck by lightning",
    "was frozen to death",
    "froze to death",
    "was obliterated",
    "was roasted",
    "was burned",
    "was burnt",
    "burned to death",
    "went up in flames",
    "went off with a bang",
    "walked into fire",
    "walked into danger zone",
    "walked into a cactus",
    "tried to swim in lava",
    "discovered the floor was lava",
    "drowned",
    "suffocated",
    "was suffocated",
    "starved to death",
    "fell ",
    "hit the ground too hard",
    "experienced kinetic energy",
    "didn't want to live",
    "withered away",
    "died",
    "was doomed to fall",
    "left the confines of this world",
    "was knocked into the void",
    "was sniped",
    "was speared",
    "was electrocuted",
];

const STARTS: &[&str] = &[
    "Done (",
    "Starting minecraft server",
    "Starting Minecraft server",
    "Stopping server",
    "Stopping the server",
    "Server started.",
    "Server stop requested.",
    "Quit correctly",
    "Starting Server",
    "Loading Paper",
    "Loading Velocity",
];

fn name(text: &str) -> Option<&str> {
    is_java_player_name(text).then_some(text)
}

/// 본문으로 분류와 주인공을 정한다
fn classify(message: &str) -> (&'static str, Option<&str>) {
    // 채팅: `<이름> 말`, `[Not Secure] <이름> 말`, 서버 방송 `[Server] 말`
    let chat = message.strip_prefix("[Not Secure] ").unwrap_or(message);
    if let Some(rest) = chat.strip_prefix('<')
        && let Some((who, _)) = rest.split_once("> ")
        && let Some(who) = name(who)
    {
        return ("chat", Some(who));
    }
    if chat.starts_with("[Server] ") {
        return ("chat", None);
    }
    // 베드락 접속
    for (prefix, topic) in [("Player connected: ", "connection"), ("Player disconnected: ", "connection"), ("Player Spawned: ", "connection")] {
        if let Some(rest) = message.strip_prefix(prefix) {
            let who = rest.split_once(", xuid").or_else(|| rest.split_once(" xuid")).map(|(n, _)| n.trim());
            return (topic, who.filter(|n| !n.is_empty() && n.chars().count() <= 32));
        }
    }
    // Velocity 접속: `[connected player] 이름 (/주소) has connected`
    if let Some(rest) = message.strip_prefix("[connected player] ")
        && let Some((who, _)) = rest.split_once(" (")
    {
        return ("connection", name(who));
    }
    // 운영자 명령 알림: `[Steve: Set own game mode to Creative Mode]`
    if let Some(rest) = message.strip_prefix('[')
        && rest.ends_with(']')
        && let Some((who, _)) = rest.split_once(": ")
        && let Some(who) = name(who)
    {
        return ("command", Some(who));
    }
    let Some((head, rest)) = message.split_once(' ') else {
        return ("other", None);
    };
    // `이름[/주소] logged in with entity id …`
    if rest.starts_with("logged in with entity id")
        && let Some((who, _)) = head.split_once("[/")
    {
        return ("connection", name(who));
    }
    let Some(who) = name(head) else {
        return (if STARTS.iter().any(|s| message.starts_with(s)) { "server" } else { "other" }, None);
    };
    if rest == "joined the game" || rest == "left the game" || rest.starts_with("lost connection:") {
        return ("connection", Some(who));
    }
    if rest.starts_with("(formerly known as ") && rest.ends_with(" joined the game") {
        return ("connection", Some(who));
    }
    if rest.starts_with("issued server command: ") {
        return ("command", Some(who));
    }
    if ["has made the advancement [", "has completed the challenge [", "has reached the goal ["]
        .iter()
        .any(|p| rest.starts_with(p))
    {
        return ("advancement", Some(who));
    }
    if DEATHS.iter().any(|d| rest.starts_with(d)) {
        return ("death", Some(who));
    }
    if STARTS.iter().any(|s| message.starts_with(s)) {
        return ("server", None);
    }
    ("other", None)
}

/// 저장된 서버 로그 한 줄(`stream`은 `stdout`·`stderr`·`engine`·`command`·`dropped`)
pub fn read<'a>(stream: &str, text: &'a str) -> Line<'a> {
    let (level, body) = split(text);
    let (source, message) = source_of(body);
    let (topic, player) = match stream {
        "engine" => ("server", None),
        "command" => ("command", None),
        "dropped" => ("problem", None),
        _ => {
            let (topic, player) = classify(message);
            let problem = stream == "stderr" || level.is_some_and(|l| l != "INFO" && l != "DEBUG" && l != "TRACE");
            // 경고·오류 줄은 내용과 상관없이 문제로 본다
            (if problem { "problem" } else { topic }, player)
        }
    };
    Line { level, source, message, topic, player }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn topic(line: &str) -> (&'static str, Option<&str>) {
        let l = read("stdout", line);
        (l.topic, l.player)
    }

    #[test]
    fn splits_every_console_format() {
        assert_eq!(split("[12:34:56 INFO]: hello"), (Some("INFO"), "hello"));
        assert_eq!(split("[12:34:56] [Server thread/WARN]: careful"), (Some("WARN"), "careful"));
        assert_eq!(split("[2026-11-30 12:34:56:789 INFO] Server started."), (Some("INFO"), "Server started."));
        assert_eq!(split("plain text"), (None, "plain text"));
        assert_eq!(split("[not a clock INFO]: x"), (None, "[not a clock INFO]: x"));
    }

    #[test]
    fn reads_chat_connections_commands_and_deaths() {
        assert_eq!(topic("[12:00:00 INFO]: <Steve> hi all"), ("chat", Some("Steve")));
        assert_eq!(topic("[12:00:00 INFO]: [Not Secure] <Alex_2> hey"), ("chat", Some("Alex_2")));
        assert_eq!(topic("[12:00:00 INFO]: [Server] restart soon"), ("chat", None));
        assert_eq!(topic("[12:00:00 INFO]: [Not Secure] [Server] hello"), ("chat", None));
        assert_eq!(topic("[12:00:00 INFO]: Steve joined the game"), ("connection", Some("Steve")));
        assert_eq!(topic("[12:00:00 INFO]: Steve (formerly known as Old) joined the game"), ("connection", Some("Steve")));
        assert_eq!(topic("[12:00:00 INFO]: Steve lost connection: Disconnected"), ("connection", Some("Steve")));
        assert_eq!(
            topic("[12:00:00 INFO]: Steve[/192.0.2.10:50000] logged in with entity id 12 at ([world]0.5, 64.0, 0.5)"),
            ("connection", Some("Steve"))
        );
        assert_eq!(topic("[2026-11-30 12:00:00:000 INFO] Player connected: Alex Kim, xuid: 123"), ("connection", Some("Alex Kim")));
        assert_eq!(topic("[12:00:00 INFO]: [connected player] Steve (/192.0.2.10:5) has connected"), ("connection", Some("Steve")));
        assert_eq!(topic("[12:00:00 INFO]: Steve issued server command: /gamemode creative"), ("command", Some("Steve")));
        assert_eq!(topic("[12:00:00 INFO]: [Steve: Set own game mode to Creative Mode]"), ("command", Some("Steve")));
        assert_eq!(topic("[12:00:00 INFO]: Steve was slain by Zombie"), ("death", Some("Steve")));
        assert_eq!(topic("[12:00:00 INFO]: Steve fell from a high place"), ("death", Some("Steve")));
        assert_eq!(topic("[12:00:00 INFO]: Steve has made the advancement [Stone Age]"), ("advancement", Some("Steve")));
        assert_eq!(topic("[12:00:00 INFO]: Done (3.21s)! For help, type \"help\""), ("server", None));
        assert_eq!(topic("[12:00:00 INFO]: Loaded 7 recipes"), ("other", None));
    }

    #[test]
    fn warnings_errors_and_streams_win() {
        assert_eq!(read("stdout", "[12:00:00 WARN]: Steve moved too quickly!").topic, "problem");
        assert_eq!(read("stderr", "boom").topic, "problem");
        assert_eq!(read("engine", "서버를 시작했어요").topic, "server");
        assert_eq!(read("command", "list").topic, "command");
    }

    #[test]
    fn plugin_prefix_is_a_source_not_a_player() {
        let l = read("stdout", "[12:00:00 INFO]: [ChatPlus] Loaded config");
        assert_eq!(l.source, Some("ChatPlus"));
        assert_eq!(l.message, "Loaded config");
        // 채팅처럼 꾸민 이름은 플레이어로 받지 않는다
        assert_eq!(topic("[12:00:00 INFO]: <Ste ve> hi"), ("other", None));
    }
}
