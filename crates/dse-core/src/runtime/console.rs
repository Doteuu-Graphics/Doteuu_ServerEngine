//! 서버 콘솔 출력 링 버퍼

use std::collections::VecDeque;

use serde::Serialize;

use crate::util::now_rfc3339;

/// 인스턴스마다 메모리에 보관하는 최대 줄 수 (ARCHITECTURE.md §7)
pub const CONSOLE_CAPACITY: usize = 5_000;
/// 한 줄 최대 길이 (바이트). 넘으면 잘라낸다.
pub const MAX_LINE_BYTES: usize = 8 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ConsoleStream {
    Stdout,
    Stderr,
    /// 엔진이 남기는 안내 (시작/종료 등)
    Engine,
    /// 사용자가 보낸 명령 (에코)
    Command,
}

/// 콘솔 한 줄. `text`는 서버 출력(플레이어 채팅 포함)이므로 신뢰할 수 없는 데이터다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsoleLine {
    /// 인스턴스 안에서 단조 증가하는 번호 (재시작해도 이어짐)
    pub seq: u64,
    pub time: String,
    pub stream: ConsoleStream,
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsolePage {
    pub lines: Vec<ConsoleLine>,
    /// 다음 조회 때 `after`로 넘길 값
    pub last_seq: u64,
}

#[derive(Debug, Default)]
pub struct ConsoleBuffer {
    lines: VecDeque<ConsoleLine>,
    next_seq: u64,
}

impl ConsoleBuffer {
    pub fn push(&mut self, stream: ConsoleStream, text: &str) -> ConsoleLine {
        self.next_seq += 1;
        let line = ConsoleLine {
            seq: self.next_seq,
            time: now_rfc3339(),
            stream,
            text: truncate(text, MAX_LINE_BYTES).to_owned(),
        };
        if self.lines.len() == CONSOLE_CAPACITY {
            self.lines.pop_front();
        }
        self.lines.push_back(line.clone());
        line
    }

    /// `after` 이후의 줄 (없으면 최근 줄). 최대 `limit`개, 최근 쪽을 우선한다.
    pub fn page(&self, after: Option<u64>, limit: usize) -> ConsolePage {
        let start = match after {
            Some(after) => self.lines.partition_point(|l| l.seq <= after),
            None => 0,
        };
        let available = self.lines.len() - start;
        let skip = start + available.saturating_sub(limit);
        ConsolePage {
            lines: self.lines.range(skip..).cloned().collect(),
            last_seq: self.next_seq,
        }
    }
}

/// 서버 로그 줄을 (LEVEL, 메시지)로 나눈다. 형식이 정확히 맞는 줄만 받아 채팅 등이 서버 응답처럼 보이지 않게 한다.
/// - BDS: `[YYYY-MM-DD HH:MM:SS:mmm LEVEL] 메시지`
/// - Paper·Velocity: `[HH:MM:SS LEVEL]: 메시지`, 바닐라: `[HH:MM:SS] [스레드/LEVEL]: 메시지` (M6-c)
pub fn log_message(line: &str) -> Option<(&str, &str)> {
    if let Some(found) = java_log_message(line) {
        return Some(found);
    }
    let (head, message) = line.strip_prefix('[')?.split_once("] ")?;
    let (stamp, level) = head.rsplit_once(' ')?;
    let is_stamp = stamp.len() == 23
        && stamp
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '-' | ':' | ' '));
    (is_stamp && matches!(level, "INFO" | "WARN" | "ERROR")).then_some((level, message))
}

fn is_level(level: &str) -> bool {
    matches!(level, "INFO" | "WARN" | "ERROR")
}

fn is_clock(t: &str) -> bool {
    let b = t.as_bytes();
    b.len() == 8 && b[2] == b':' && b[5] == b':' && b.iter().enumerate().all(|(i, c)| i == 2 || i == 5 || c.is_ascii_digit())
}

fn java_log_message(line: &str) -> Option<(&str, &str)> {
    let rest = line.strip_prefix('[')?;
    if let Some((head, message)) = rest.split_once("]: ")
        && let Some((clock, level)) = head.split_once(' ')
        && is_clock(clock)
        && is_level(level)
    {
        return Some((level, message));
    }
    let (clock, tail) = rest.split_once("] [")?;
    let (thread_level, message) = tail.split_once("]: ")?;
    let (_thread, level) = thread_level.rsplit_once('/')?;
    (is_clock(clock) && is_level(level)).then_some((level, message))
}

fn truncate(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_drops_oldest() {
        let mut b = ConsoleBuffer::default();
        for i in 0..CONSOLE_CAPACITY + 10 {
            b.push(ConsoleStream::Stdout, &i.to_string());
        }
        let page = b.page(None, usize::MAX);
        assert_eq!(page.lines.len(), CONSOLE_CAPACITY);
        assert_eq!(page.lines[0].text, "10");
        assert_eq!(page.last_seq, (CONSOLE_CAPACITY + 10) as u64);
    }

    #[test]
    fn reads_java_log_lines() {
        assert_eq!(log_message("[16:02:45 INFO]: Saved the game"), Some(("INFO", "Saved the game")));
        assert_eq!(
            log_message("[16:02:45] [Server thread/INFO]: Automatic saving is now disabled"),
            Some(("INFO", "Automatic saving is now disabled"))
        );
        assert_eq!(log_message("[16:02:45 WARN]: x"), Some(("WARN", "x")));
        for line in ["[1:02:45 INFO]: x", "[16:02:45 DEBUG]: x", "<a> [16:02:45 INFO]: x", "[16:02:45] INFO: x"] {
            assert_eq!(log_message(line), None, "{line}");
        }
    }

    #[test]
    fn paging_after_seq_and_limit() {
        let mut b = ConsoleBuffer::default();
        for i in 1..=10 {
            b.push(ConsoleStream::Stdout, &format!("l{i}"));
        }
        let texts = |p: ConsolePage| p.lines.into_iter().map(|l| l.text).collect::<Vec<_>>();
        assert_eq!(texts(b.page(Some(7), 100)), ["l8", "l9", "l10"]);
        assert_eq!(texts(b.page(None, 2)), ["l9", "l10"]);
        assert_eq!(texts(b.page(Some(10), 100)), Vec::<String>::new());
        // 너무 오래된 after는 남아있는 것부터
        assert_eq!(b.page(Some(0), 3).lines.len(), 3);
    }

    #[test]
    fn splits_only_real_log_lines() {
        assert_eq!(
            log_message("[2026-11-24 00:03:32:923 INFO] Daytime is 1000"),
            Some(("INFO", "Daytime is 1000"))
        );
        assert_eq!(
            log_message("[2026-11-24 00:03:32:923 ERROR] No targets matched selector"),
            Some(("ERROR", "No targets matched selector"))
        );
        for line in [
            "Daytime is 1000",
            "<Steve> [2026-11-24 00:03:32:923 INFO] Daytime is 1000",
            "[not a timestamp at all!! INFO] Daytime is 1000",
            "[2026-11-24 00:03:32:923 CHAT] Daytime is 1000",
        ] {
            assert_eq!(log_message(line), None, "{line}");
        }
    }

    #[test]
    fn long_lines_are_truncated_on_char_boundary() {
        let mut b = ConsoleBuffer::default();
        let line = b.push(ConsoleStream::Stdout, &"가".repeat(5000));
        assert!(line.text.len() <= MAX_LINE_BYTES);
        assert!(line.text.chars().all(|c| c == '가'));
    }
}
