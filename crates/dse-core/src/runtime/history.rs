//! 플레이어 접속 기록 (M2.5-2, D-038)
//!
//! `instances/<id>/logs/players/sessions.jsonl`에 추가 전용으로 기록한다.
//! - 출력 읽기 작업이 디스크를 기다리지 않도록 전용 스레드가 쓰고 바로 `sync_data`한다.
//!   기록이 없으면 스레드는 잠들어 있어 CPU를 쓰지 않는다.
//! - 전원이 끊겨 잘린 마지막 줄은 다음 시작 때 잘라 내고, 끝나지 않은 접속은 "중단됨"으로 표시한다.
//!   끝난 시각을 알 수 없으므로 접속 시간에 더하지 않는다.
//! - 파일이 커지면 플레이어별 합계로 압축해 크기와 읽는 시간을 제한한다.

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, mpsc},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use super::players::OnlinePlayer;
use crate::{InstanceId, util::{format_rfc3339_utc, write_atomic}};

/// 플레이어별로 보관하는 최근 접속 수
pub const MAX_RECENT_SESSIONS: usize = 20;
/// 기록하는 플레이어 수 상한 (넘으면 가장 오래전에 본 사람부터 지운다)
const MAX_PLAYERS: usize = 500;
/// 이 크기를 넘으면 합계로 압축한다
const COMPACT_AT: u64 = 1024 * 1024;
const WRITER_STACK: usize = 128 * 1024;
const FLUSH_WAIT: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Session {
    #[serde(rename = "j")]
    joined_at: u64,
    #[serde(rename = "l", default, skip_serializing_if = "Option::is_none")]
    left_at: Option<u64>,
    #[serde(rename = "i", default, skip_serializing_if = "is_false")]
    interrupted: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// 파일의 한 줄
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "e", rename_all = "lowercase")]
enum Line {
    Join {
        t: u64,
        n: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        x: Option<String>,
    },
    Leave {
        t: u64,
        n: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        x: Option<String>,
    },
    /// 서버 종료: 접속 중이던 사람을 모두 이 시각에 닫는다
    Stop { t: u64 },
    /// 압축된 플레이어 합계
    Total {
        n: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        x: Option<String>,
        first: u64,
        last: u64,
        count: u32,
        secs: u64,
        recent: Vec<Session>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        open: Option<u64>,
    },
}

#[derive(Debug, Clone)]
struct Stats {
    name: String,
    xuid: Option<String>,
    first_seen: u64,
    last_seen: u64,
    sessions: u32,
    play_seconds: u64,
    recent: VecDeque<Session>,
    open_since: Option<u64>,
}

impl Stats {
    fn close(&mut self, at: u64) {
        let Some(since) = self.open_since.take() else {
            return;
        };
        self.play_seconds += at.saturating_sub(since);
        self.last_seen = self.last_seen.max(at);
        if let Some(last) = self.recent.back_mut() {
            last.left_at = Some(at);
        }
    }

    /// 끝난 시각을 모르는 접속. 접속 시간에 더하지 않는다.
    fn interrupt(&mut self) {
        if self.open_since.take().is_some()
            && let Some(last) = self.recent.back_mut()
        {
            last.interrupted = true;
        }
    }
}

/// 플레이어 한 사람의 접속 요약
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerStats {
    pub first_seen: String,
    pub last_seen: String,
    /// 지금 접속 중이면 이번 접속 시작 시각
    pub online_since: Option<String>,
    /// 끝난 시각을 아는 접속과 지금 접속의 합
    pub play_seconds: u64,
    pub session_count: u32,
}

/// 접속 한 번
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerSession {
    pub joined_at: String,
    pub left_at: Option<String>,
    /// 서버나 PC가 갑자기 꺼져 끝난 시각을 모른다
    pub interrupted: bool,
    /// 끝난 접속의 길이. 진행 중이면 지금까지의 길이, 중단됐으면 없음
    pub seconds: Option<u64>,
}

#[derive(Debug, Default)]
struct State {
    players: BTreeMap<String, Stats>,
    bytes: u64,
}

impl State {
    fn apply(&mut self, line: Line) {
        match line {
            Line::Join { t, n, x } => {
                let key = key_of(&n, x.as_deref());
                let entry = self.players.entry(key).or_insert_with(|| Stats {
                    name: n.clone(),
                    xuid: x.clone(),
                    first_seen: t,
                    last_seen: t,
                    sessions: 0,
                    play_seconds: 0,
                    recent: VecDeque::new(),
                    open_since: None,
                });
                // 앞선 접속이 닫히지 않았다면 그사이 엔진이나 PC가 꺼진 것이다
                entry.interrupt();
                entry.name = n;
                entry.first_seen = entry.first_seen.min(t);
                entry.last_seen = entry.last_seen.max(t);
                entry.sessions = entry.sessions.saturating_add(1);
                entry.open_since = Some(t);
                entry.recent.push_back(Session { joined_at: t, left_at: None, interrupted: false });
                while entry.recent.len() > MAX_RECENT_SESSIONS {
                    entry.recent.pop_front();
                }
                self.evict();
            }
            Line::Leave { t, n, x } => {
                if let Some(entry) = self.players.get_mut(&key_of(&n, x.as_deref())) {
                    entry.close(t);
                }
            }
            Line::Stop { t } => {
                for entry in self.players.values_mut() {
                    entry.close(t);
                }
            }
            Line::Total { n, x, first, last, count, secs, recent, open } => {
                let key = key_of(&n, x.as_deref());
                self.players.insert(
                    key,
                    Stats {
                        name: n,
                        xuid: x,
                        first_seen: first,
                        last_seen: last,
                        sessions: count,
                        play_seconds: secs,
                        recent: recent.into_iter().rev().take(MAX_RECENT_SESSIONS).rev().collect(),
                        open_since: open,
                    },
                );
            }
        }
    }

    fn evict(&mut self) {
        while self.players.len() > MAX_PLAYERS {
            let oldest = self
                .players
                .iter()
                .filter(|(_, s)| s.open_since.is_none())
                .min_by_key(|(_, s)| s.last_seen)
                .map(|(k, _)| k.clone());
            match oldest {
                Some(key) => self.players.remove(&key),
                None => break,
            };
        }
    }

    fn compacted(&self) -> String {
        let mut out = String::new();
        for s in self.players.values() {
            let line = Line::Total {
                n: s.name.clone(),
                x: s.xuid.clone(),
                first: s.first_seen,
                last: s.last_seen,
                count: s.sessions,
                secs: s.play_seconds,
                recent: s.recent.iter().copied().collect(),
                open: s.open_since,
            };
            out.push_str(&encode(&line));
        }
        out
    }
}

fn encode(line: &Line) -> String {
    let mut text = serde_json::to_string(line).expect("history line serializes");
    text.push('\n');
    text
}

fn key_of(name: &str, xuid: Option<&str>) -> String {
    match xuid {
        Some(x) => x.to_owned(),
        None => format!("name:{}", name.to_lowercase()),
    }
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn stamp(secs: u64) -> String {
    format_rfc3339_utc(UNIX_EPOCH + Duration::from_secs(secs))
}

enum Job {
    Append { path: PathBuf, text: String },
    Replace { path: PathBuf, text: String },
    Flush(mpsc::SyncSender<()>),
}

fn run_writer(jobs: mpsc::Receiver<Job>) {
    for job in jobs {
        let result = match job {
            Job::Append { path, text } => append(&path, &text),
            Job::Replace { path, text } => replace(&path, &text),
            Job::Flush(done) => {
                let _ = done.send(());
                Ok(())
            }
        };
        if let Err(e) = result {
            tracing::warn!("cannot write player history: {e}");
        }
    }
}

/// 서버가 삭제되는 중이면 폴더를 다시 만들지 않는다
fn prepare_dir(path: &Path) -> std::io::Result<bool> {
    let Some(dir) = path.parent() else {
        return Ok(false);
    };
    let instance_exists = path.ancestors().nth(3).is_some_and(Path::is_dir);
    if !instance_exists {
        return Ok(false);
    }
    std::fs::create_dir_all(dir)?;
    Ok(true)
}

fn append(path: &Path, text: &str) -> std::io::Result<()> {
    if !prepare_dir(path)? {
        return Ok(());
    }
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(text.as_bytes())?;
    file.sync_data()
}

fn replace(path: &Path, text: &str) -> std::io::Result<()> {
    if !prepare_dir(path)? {
        return Ok(());
    }
    write_atomic(path, text.as_bytes())
}

/// 파일을 읽어 상태를 복원한다. 잘린 마지막 줄은 파일에서 지운다.
fn load(path: &Path) -> State {
    let mut state = State::default();
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!("cannot read player history: {e}");
            }
            return state;
        }
    };
    let complete = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |at| at + 1);
    if complete < bytes.len() {
        let trimmed = std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .and_then(|f| f.set_len(complete as u64).and_then(|()| f.sync_data()));
        if let Err(e) = trimmed {
            tracing::warn!("cannot repair player history: {e}");
        }
    }
    for raw in bytes[..complete].split(|b| *b == b'\n') {
        if raw.is_empty() {
            continue;
        }
        match serde_json::from_slice::<Line>(raw) {
            Ok(line) => state.apply(line),
            Err(_) => tracing::warn!("skipping a damaged player history line"),
        }
    }
    // 이 시점에는 이 엔진이 띄운 서버가 없으므로, 열린 접속은 이전 실행이 끊긴 것이다
    for entry in state.players.values_mut() {
        entry.interrupt();
    }
    state.bytes = complete as u64;
    state
}

/// 서버 하나의 접속 기록
pub struct PlayerHistory {
    path: PathBuf,
    state: Mutex<State>,
    writer: mpsc::Sender<Job>,
}

impl std::fmt::Debug for PlayerHistory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlayerHistory").field("path", &self.path).finish_non_exhaustive()
    }
}

impl PlayerHistory {
    pub fn joined(&self, player: &OnlinePlayer) {
        self.joined_at(player, unix_now());
    }

    /// 열린 접속이 있어 퇴장을 기록했으면 true
    pub fn left(&self, player: &OnlinePlayer) -> bool {
        self.left_at(player, unix_now())
    }

    /// 서버 프로세스가 끝났을 때. 접속 중인 사람이 없으면 아무것도 쓰지 않는다.
    pub fn server_stopped(&self) {
        self.stopped_at(unix_now());
    }

    fn joined_at(&self, player: &OnlinePlayer, t: u64) {
        let mut state = self.state.lock().expect("history");
        let key = key_of(&player.name, player.xuid.as_deref());
        // 같은 접속의 로그가 반복된 경우
        if state.players.get(&key).is_some_and(|s| s.open_since.is_some()) {
            return;
        }
        self.record(&mut state, Line::Join { t, n: player.name.clone(), x: player.xuid.clone() });
    }

    fn left_at(&self, player: &OnlinePlayer, t: u64) -> bool {
        let mut state = self.state.lock().expect("history");
        let key = key_of(&player.name, player.xuid.as_deref());
        if state.players.get(&key).is_none_or(|s| s.open_since.is_none()) {
            return false;
        }
        self.record(&mut state, Line::Leave { t, n: player.name.clone(), x: player.xuid.clone() });
        true
    }

    fn stopped_at(&self, t: u64) {
        let mut state = self.state.lock().expect("history");
        if state.players.values().any(|s| s.open_since.is_some()) {
            self.record(&mut state, Line::Stop { t });
        }
    }

    fn record(&self, state: &mut State, line: Line) {
        let text = encode(&line);
        state.bytes += text.len() as u64;
        state.apply(line);
        let _ = self.writer.send(Job::Append { path: self.path.clone(), text });
        if state.bytes > COMPACT_AT {
            let text = state.compacted();
            state.bytes = text.len() as u64;
            let _ = self.writer.send(Job::Replace { path: self.path.clone(), text });
        }
    }

    /// 플레이어별 요약 (키: XUID 또는 `name:소문자 이름`)
    pub fn summaries(&self) -> HashMap<String, PlayerStats> {
        let now = unix_now();
        let state = self.state.lock().expect("history");
        state
            .players
            .iter()
            .map(|(key, s)| {
                let current = s.open_since.map_or(0, |since| now.saturating_sub(since));
                (
                    key.clone(),
                    PlayerStats {
                        first_seen: stamp(s.first_seen),
                        last_seen: stamp(s.last_seen),
                        online_since: s.open_since.map(stamp),
                        play_seconds: s.play_seconds + current,
                        session_count: s.sessions,
                    },
                )
            })
            .collect()
    }

    /// 최근 접속 (새것부터)
    pub fn sessions(&self, name: Option<&str>, xuid: Option<&str>) -> Vec<PlayerSession> {
        let now = unix_now();
        let state = self.state.lock().expect("history");
        let entry = xuid
            .and_then(|x| state.players.get(x))
            .or_else(|| name.and_then(|n| state.players.get(&key_of(n, None))));
        entry.map_or_else(Vec::new, |s| {
            s.recent
                .iter()
                .rev()
                .map(|r| PlayerSession {
                    joined_at: stamp(r.joined_at),
                    left_at: r.left_at.map(stamp),
                    interrupted: r.interrupted,
                    seconds: match (r.left_at, r.interrupted) {
                        (Some(left), _) => Some(left.saturating_sub(r.joined_at)),
                        (None, true) => None,
                        (None, false) => Some(now.saturating_sub(r.joined_at)),
                    },
                })
                .collect()
        })
    }
}

/// 엔진 전체의 접속 기록과 쓰기 스레드. 스레드는 처음 기록을 열 때 만든다.
#[derive(Debug, Default)]
pub struct PlayerHistories {
    writer: OnceLock<mpsc::Sender<Job>>,
    open: Mutex<HashMap<InstanceId, Arc<PlayerHistory>>>,
}

impl std::fmt::Debug for Job {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HistoryJob")
    }
}

impl PlayerHistories {
    fn writer(&self) -> mpsc::Sender<Job> {
        self.writer
            .get_or_init(|| {
                let (tx, rx) = mpsc::channel();
                let spawned = std::thread::Builder::new()
                    .name("dse-player-history".into())
                    .stack_size(WRITER_STACK)
                    .spawn(move || run_writer(rx));
                if let Err(e) = spawned {
                    tracing::warn!("cannot start player history writer: {e}");
                }
                tx
            })
            .clone()
    }

    /// 서버의 접속 기록 (없으면 파일에서 불러온다)
    pub fn of(&self, id: &InstanceId, instance_dir: &Path) -> Arc<PlayerHistory> {
        let mut open = self.open.lock().expect("histories");
        Arc::clone(open.entry(id.clone()).or_insert_with(|| {
            let path = instance_dir.join("logs").join("players").join("sessions.jsonl");
            Arc::new(PlayerHistory {
                state: Mutex::new(load(&path)),
                path,
                writer: self.writer(),
            })
        }))
    }

    /// 대기 중인 기록이 디스크에 쓰일 때까지 기다린다
    pub fn flush(&self) {
        let Some(writer) = self.writer.get() else {
            return;
        };
        let (done, wait) = mpsc::sync_channel(1);
        if writer.send(Job::Flush(done)).is_ok() {
            let _ = wait.recv_timeout(FLUSH_WAIT);
        }
    }

    pub fn forget(&self, id: &InstanceId) {
        self.open.lock().expect("histories").remove(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn player(name: &str, xuid: Option<&str>) -> OnlinePlayer {
        OnlinePlayer { name: name.into(), xuid: xuid.map(str::to_owned) }
    }

    fn fixture() -> (tempfile::TempDir, PlayerHistories, InstanceId, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let id = InstanceId::generate();
        let dir = tmp.path().join("instances").join(id.as_str());
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("logs").join("players").join("sessions.jsonl");
        (tmp, PlayerHistories::default(), id, dir, file)
    }

    fn reopen(id: &InstanceId, dir: &Path) -> (PlayerHistories, Arc<PlayerHistory>) {
        let hub = PlayerHistories::default();
        let history = hub.of(id, dir);
        (hub, history)
    }

    #[test]
    fn records_sessions_and_survives_restart() {
        let (_tmp, hub, id, dir, _) = fixture();
        let history = hub.of(&id, &dir);
        let steve = player("Steve", Some("100"));
        history.joined_at(&steve, 1_000);
        history.joined_at(&steve, 1_001);
        history.left_at(&steve, 1_060);
        history.joined_at(&steve, 2_000);
        history.stopped_at(2_030);
        history.stopped_at(2_040);
        hub.flush();

        let (_hub, again) = reopen(&id, &dir);
        let stats = &again.summaries()["100"];
        assert_eq!(stats.session_count, 2);
        assert_eq!(stats.play_seconds, 90);
        assert_eq!(stats.online_since, None);
        assert_eq!(stats.first_seen, stamp(1_000));
        assert_eq!(stats.last_seen, stamp(2_030));
        let sessions = again.sessions(Some("Steve"), Some("100"));
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].seconds, Some(30));
        assert_eq!(sessions[1].left_at, Some(stamp(1_060)));
    }

    #[test]
    fn power_loss_marks_session_interrupted_and_repairs_torn_line() {
        let (_tmp, hub, id, dir, file) = fixture();
        let history = hub.of(&id, &dir);
        let alex = player("도트 친구", Some("200"));
        history.joined_at(&alex, 500);
        history.left_at(&alex, 560);
        history.joined_at(&alex, 900);
        hub.flush();
        // 쓰는 도중 전원이 꺼진 줄
        let mut f = std::fs::OpenOptions::new().append(true).open(&file).unwrap();
        f.write_all(br#"{"e":"leave","t":9"#).unwrap();
        drop(f);

        let (hub2, again) = reopen(&id, &dir);
        assert!(std::fs::read(&file).unwrap().ends_with(b"\n"));
        let stats = &again.summaries()["200"];
        assert_eq!(stats.play_seconds, 60);
        assert_eq!(stats.online_since, None);
        let sessions = again.sessions(None, Some("200"));
        assert!(sessions[0].interrupted);
        assert_eq!(sessions[0].seconds, None);

        // 복구 뒤의 기록이 이어진다
        again.joined_at(&alex, 1_000);
        again.left_at(&alex, 1_010);
        hub2.flush();
        let (_hub, third) = reopen(&id, &dir);
        let stats = &third.summaries()["200"];
        assert_eq!(stats.session_count, 3);
        assert_eq!(stats.play_seconds, 70);
        assert!(third.sessions(None, Some("200"))[1].interrupted);
    }

    #[test]
    fn players_without_xuid_use_their_name() {
        let (_tmp, hub, id, dir, _) = fixture();
        let history = hub.of(&id, &dir);
        history.joined_at(&player("Offline", None), 10);
        history.left_at(&player("offline", None), 25);
        assert_eq!(history.summaries()["name:offline"].play_seconds, 15);
        assert_eq!(history.sessions(Some("OFFLINE"), None).len(), 1);
    }

    #[test]
    fn compaction_keeps_totals_and_open_sessions() {
        let (_tmp, hub, id, dir, file) = fixture();
        let history = hub.of(&id, &dir);
        let steve = player("Steve", Some("100"));
        {
            let mut state = history.state.lock().unwrap();
            state.bytes = COMPACT_AT;
        }
        history.joined_at(&steve, 100);
        history.left_at(&steve, 200);
        history.joined_at(&steve, 300);
        hub.flush();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains(r#""e":"total""#));
        assert!(text.len() < 1_000);

        history.left_at(&steve, 350);
        hub.flush();
        let (_hub, again) = reopen(&id, &dir);
        let stats = &again.summaries()["100"];
        assert_eq!(stats.session_count, 2);
        assert_eq!(stats.play_seconds, 150);
    }

    #[test]
    fn deleted_instance_is_not_recreated() {
        let (_tmp, hub, id, dir, _) = fixture();
        let history = hub.of(&id, &dir);
        std::fs::remove_dir_all(&dir).unwrap();
        history.joined_at(&player("Steve", Some("100")), 1);
        hub.flush();
        assert!(!dir.exists());
    }

    #[test]
    fn player_count_is_bounded() {
        let mut state = State::default();
        for i in 0..MAX_PLAYERS as u64 + 5 {
            state.apply(Line::Join { t: i, n: format!("p{i}"), x: Some(i.to_string()) });
            state.apply(Line::Leave { t: i + 1, n: format!("p{i}"), x: Some(i.to_string()) });
        }
        assert_eq!(state.players.len(), MAX_PLAYERS);
        assert!(!state.players.contains_key("0"));
    }
}
