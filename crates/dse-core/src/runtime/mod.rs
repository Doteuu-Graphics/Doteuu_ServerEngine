//! 서버 프로세스 감독 (Supervisor). ARCHITECTURE.md §7
//!
//! 상태: `Stopped → Starting → Running → Stopping → Stopped`, 예기치 않은 종료는 `Crashed`.
//! - stdout/stderr를 줄 단위로 읽어 링 버퍼에 쌓고 이벤트로 발행한다.
//! - 준비 완료 문구(베드락 `Server started.`)가 보이면 `Running`.
//! - 정지: stdin에 `stop` → 유예 시간 안에 안 끝나면 강제 종료.

pub mod collector;
pub mod console;
#[cfg(windows)]
mod conpty;
pub mod history;
#[cfg(windows)]
mod job;
pub mod logline;
pub mod players;
mod process;
pub mod recovery;
pub mod text;

use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader},
    sync::{Notify, broadcast, mpsc, oneshot, watch},
};

use crate::{
    CoreError, CoreResult, InstanceId, InstanceStatus,
    events::EngineEvent,
    logstore::LogSink,
    provision::properties,
    util::{format_rfc3339_utc, now_rfc3339},
    world::datapacks,
};
use console::{ConsoleBuffer, ConsolePage, ConsoleStream};
use players::{OnlinePlayer, PlayerEvent, PlayerRoster};
use recovery::{LAST_LINE_CHARS, LAST_LINES, RecoveryState, RecoveryStatus, RestartPolicy};

/// 플레이어 접속 상태 변화 (아는 플레이어·접속 기록용)
#[derive(Debug, Clone, Copy)]
pub enum PlayerActivity<'a> {
    Joined(&'a OnlinePlayer),
    Left(&'a OnlinePlayer),
    ServerStopped,
}

/// `Joined`에서 사유를 돌려주면 그 플레이어를 내보낸다 (밴)
pub type PlayerSeen = Arc<dyn Fn(PlayerActivity<'_>) -> Option<String> + Send + Sync>;

/// 접속 직후에는 `kick`이 실패할 수 있어 나갈 때까지 간격을 늘려 다시 보낸다
const KICK_DELAYS: [Duration; 7] = [
    Duration::ZERO,
    Duration::from_millis(300),
    Duration::from_millis(700),
    Duration::from_millis(1_500),
    Duration::from_secs(3),
    Duration::from_secs(5),
    Duration::from_secs(10),
];
const KICK_REPLY_WAIT: Duration = Duration::from_millis(1_200);
const KICK_SETTLE: Duration = Duration::from_secs(2);

struct PlayerHook(Option<PlayerSeen>);

impl std::fmt::Debug for PlayerHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PlayerHook")
    }
}

/// 서버 시작 직전에 호출한다. 수집이 켜져 있으면 분류 목록을 돌려준다.
#[derive(Clone)]
pub struct CollectorHook(pub Arc<dyn Fn() -> CoreResult<Option<String>> + Send + Sync>);

impl std::fmt::Debug for CollectorHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CollectorHook")
    }
}

/// 수집 애드온의 이번 실행 상태
#[derive(Debug)]
struct CollectorRun {
    session: String,
    categories: String,
    ready: bool,
    ended: bool,
    received: u64,
    rejected: u64,
    dropped: u64,
    /// 스크립트 출력 뒤에 붙는 빈 줄을 건너뛴다
    skip_blank: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CollectorSnapshot {
    pub ready: bool,
    pub ended: bool,
    pub received: u64,
    pub rejected: u64,
    pub dropped: u64,
}

const COLLECTOR_HELLO_ATTEMPTS: u32 = 6;
const COLLECTOR_REPLY_WAIT: Duration = Duration::from_millis(1_200);
const COLLECTOR_HELLO_GAP: Duration = Duration::from_secs(1);
const COLLECTOR_RELOAD_DELAYS: [Duration; 2] = [Duration::from_millis(1_500), Duration::from_secs(3)];

/// 명령 한 줄 최대 길이
pub const MAX_COMMAND_LEN: usize = 1_024;

/// 서버 실행 방법
#[derive(Debug, Clone)]
pub struct LaunchSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub working_dir: PathBuf,
    pub env: Vec<(String, String)>,
    /// 이 문구가 출력되면 Running
    pub ready_marker: String,
    /// 정상 종료 명령
    pub stop_command: String,
    /// 입력이 파이프일 때 서버가 비ASCII를 제대로 받지 못함 (BDS, [`text`] 참고) → 그 경우 ASCII 명령만 허용.
    /// Windows에서 콘솔 입력(ConPTY)으로 띄우면 이 제한은 풀린다.
    pub ascii_only_input: bool,
    /// Windows에서 입력을 의사 콘솔(ConPTY)로 준다. BDS는 파이프 입력을 Latin-1로 읽어 이게 필요하다.
    /// 자바는 끈다: 콘솔 입력은 시스템 코드 페이지(한국어 Windows는 CP949)로 바뀌어 넘어가는데
    /// 서버는 UTF-8로 읽어 한글이 깨진다. 파이프로 UTF-8 바이트를 그대로 준다 (2026-11-28 Paper 26.3 실측).
    pub console_input: bool,
    /// 시작할 때 읽는 설정 파일. 실행 뒤 바뀌었는지 판단하는 데 쓴다.
    pub settings_file: Option<PathBuf>,
    /// 비정상 종료 시 자동 재시작 정책
    pub restart: RestartPolicy,
    /// 활동 수집 애드온 준비
    pub collector: Option<CollectorHook>,
}

/// 서버 명령에 대한 응답
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerReply {
    Ok(String),
    Error(String),
    Timeout,
}

/// 응답이 이만큼 늦으면 콘솔 입력을 밀어 준다
const REPLY_NUDGE_AFTER: Duration = Duration::from_millis(400);
/// 값을 바꾸지 않는 조회 명령과 그 응답의 시작
const INPUT_NUDGE: &str = "time query day";
const NUDGE_REPLY: &str = "Day is ";

/// 응답을 기다리는 명령 하나
#[derive(Debug)]
struct PendingReply {
    expect: fn(&str) -> bool,
    /// 응답을 콘솔에 남기지 않는다 (화면 조회용)
    quiet: bool,
    /// 응답 다음의 시각 없는 줄까지 함께 받는다 (`save query`의 파일 목록)
    follow: bool,
    /// `follow`일 때 다음 줄을 기다리는 응답
    held: Option<String>,
    tx: oneshot::Sender<ServerReply>,
}

/// 비정상 종료 뒤 할 일
enum AfterCrash {
    Nothing,
    Retry {
        delay: Duration,
        token: u64,
        attempt: u32,
        max: u32,
        spec: Box<LaunchSpec>,
    },
    GaveUp {
        attempts: u32,
    },
}

/// 실행 중 정보 (API 노출용)
#[derive(Debug, Clone, Default)]
pub struct RuntimeSnapshot {
    pub pid: Option<u32>,
    pub started_at: Option<String>,
    pub last_exit_code: Option<i32>,
    /// 이번 실행이 시작될 때의 설정 파일 지문
    pub settings_revision: Option<String>,
    /// 자동 재시작 대기 또는 중단 상태
    pub recovery: Option<RecoveryStatus>,
}

#[derive(Debug, Default)]
struct RunState {
    ascii_only_input: bool,
    /// 응답이 늦으면 조회 명령으로 콘솔 입력을 밀어 준다 (BDS 콘솔 입력 전용, 자바는 파이프라 필요 없다)
    nudge_input: bool,
    /// 실행 회차 (지연 강제 종료 타이머가 다른 회차를 죽이지 않도록)
    run: u64,
    pid: Option<u32>,
    started_at: Option<String>,
    last_exit_code: Option<i32>,
    settings_revision: Option<String>,
    stdin: Option<mpsc::UnboundedSender<String>>,
    kill: Option<Arc<Notify>>,
    /// 사용자가 정지/강제 종료를 요청했는지 (종료 후 Stopped vs Crashed 판정)
    stop_requested: bool,
    /// 서버를 삭제하는 중이라 시작할 수 없다
    delete_locked: bool,
    /// 정지 상태의 서버를 백업하는 중이라 시작할 수 없다
    backup_locked: bool,
    policy: RestartPolicy,
    /// 연속 크래시로 쓴 재시작 횟수
    crash_streak: u32,
    /// 대기 중인 재시작의 번호. 취소하거나 사용자가 시작하면 올라가 예약이 무효가 된다.
    restart_token: u64,
    recovery: Option<RecoveryStatus>,
    last_spec: Option<LaunchSpec>,
    /// Running이 된 시각 (안정 실행 판단)
    running_since: Option<Instant>,
    /// 이번 실행이 시작될 때의 콘솔 번호
    run_first_seq: u64,
    /// 엔진이 종료 중이라 새로 시작하지 않는다
    auto_restart_blocked: bool,
    /// 이번 실행에서 바꾼 월드 스폰 (`level.dat`은 저장될 때까지 옛 값이다)
    live_spawn: Option<[i32; 3]>,
    /// 이번 실행이 시작될 때 꺼져 있던 데이터팩 (자바). 그 뒤 켠 팩이 다시 시작을 기다리는지 안다.
    packs_off_at_start: Vec<String>,
}

/// 인스턴스 하나의 실행 상태
#[derive(Debug)]
pub struct InstanceRuntime {
    id: InstanceId,
    status: watch::Sender<InstanceStatus>,
    state: Mutex<RunState>,
    console: Mutex<ConsoleBuffer>,
    players: Mutex<PlayerRoster>,
    on_player: PlayerHook,
    /// 지금 내보내는 중인 플레이어 (소문자 이름)
    kicking: Mutex<HashSet<String>>,
    /// 콘솔에 남는 줄을 내구 로그에도 남긴다
    log: Option<LogSink>,
    collector: Mutex<Option<CollectorRun>>,
    /// BDS 응답에는 요청 ID가 없어 응답을 기다리는 명령은 한 번에 하나씩 보낸다
    command_lane: tokio::sync::Mutex<()>,
    pending_reply: Mutex<Option<PendingReply>>,
    /// 아직 돌아오지 않은, 입력을 밀어 주려고 보낸 조회 수
    nudge_replies: Mutex<u32>,
    events: broadcast::Sender<EngineEvent>,
}

impl InstanceRuntime {
    pub fn new(id: InstanceId, events: broadcast::Sender<EngineEvent>) -> Arc<Self> {
        Self::build(id, events, None, None)
    }

    pub fn with_hooks(
        id: InstanceId,
        events: broadcast::Sender<EngineEvent>,
        on_player: PlayerSeen,
        log: LogSink,
    ) -> Arc<Self> {
        Self::build(id, events, Some(on_player), Some(log))
    }

    fn build(
        id: InstanceId,
        events: broadcast::Sender<EngineEvent>,
        on_player: Option<PlayerSeen>,
        log: Option<LogSink>,
    ) -> Arc<Self> {
        Arc::new(Self {
            id,
            status: watch::channel(InstanceStatus::Stopped).0,
            state: Mutex::new(RunState::default()),
            console: Mutex::new(ConsoleBuffer::default()),
            players: Mutex::new(PlayerRoster::default()),
            on_player: PlayerHook(on_player),
            kicking: Mutex::new(HashSet::new()),
            log,
            collector: Mutex::new(None),
            command_lane: tokio::sync::Mutex::new(()),
            pending_reply: Mutex::new(None),
            nudge_replies: Mutex::new(0),
            events,
        })
    }

    /// 지금 접속 중인 플레이어
    pub fn online_players(&self) -> Vec<OnlinePlayer> {
        self.players.lock().expect("players").list()
    }

    pub fn online_count(&self) -> usize {
        self.players.lock().expect("players").len()
    }

    pub fn status(&self) -> InstanceStatus {
        *self.status.borrow()
    }

    pub fn is_active(&self) -> bool {
        matches!(
            self.status(),
            InstanceStatus::Starting | InstanceStatus::Running | InstanceStatus::Stopping
        )
    }

    pub fn snapshot(&self) -> RuntimeSnapshot {
        let s = self.state.lock().expect("run state");
        RuntimeSnapshot {
            pid: s.pid,
            started_at: s.started_at.clone(),
            last_exit_code: s.last_exit_code,
            settings_revision: s.settings_revision.clone(),
            recovery: s.recovery.clone(),
        }
    }

    pub fn console(&self, after: Option<u64>, limit: usize) -> ConsolePage {
        self.console.lock().expect("console").page(after, limit)
    }

    /// 상태가 조건을 만족할 때까지 대기 (최대 `timeout`). 만족하면 true
    pub async fn wait_for(&self, timeout: Duration, f: impl Fn(InstanceStatus) -> bool) -> bool {
        let mut rx = self.status.subscribe();
        tokio::time::timeout(timeout, rx.wait_for(|s| f(*s)))
            .await
            .is_ok_and(|r| r.is_ok())
    }

    /// 서버 시작. 프로세스를 띄우고 바로 반환한다 (상태 `Starting`).
    pub fn start(self: &Arc<Self>, spec: &LaunchSpec) -> CoreResult<()> {
        self.start_run(spec, None)
    }

    /// `auto_token`이 있으면 자동 재시작이다. 그사이 취소됐으면 아무것도 하지 않는다.
    fn start_run(self: &Arc<Self>, spec: &LaunchSpec, auto_token: Option<u64>) -> CoreResult<()> {
        // 파일을 고치기 전에 시작할 수 있는 상태인지 본다. 실행 상태 잠금을 쥔 채 인스턴스 잠금을 잡지 않는다.
        {
            let state = self.state.lock().expect("run state");
            if auto_token.is_some_and(|token| token != state.restart_token) {
                return Ok(());
            }
            if self.is_active() {
                return Err(CoreError::Conflict("server is already running".into()));
            }
            if state.delete_locked {
                return Err(CoreError::Conflict("server is being deleted".into()));
            }
            if state.backup_locked {
                return Err(CoreError::Conflict("server is being backed up; try again when it finishes".into()));
            }
        }
        // 수집 준비가 실패해도 서버는 시작한다
        let (collector_categories, collector_error) = match spec.collector.as_ref().map(|hook| (hook.0)()) {
            Some(Ok(categories)) => (categories, None),
            Some(Err(e)) => (None, Some(e)),
            None => (None, None),
        };

        let mut state = self.state.lock().expect("run state");
        if auto_token.is_some_and(|token| token != state.restart_token) {
            return Ok(());
        }
        if self.is_active() {
            return Err(CoreError::Conflict("server is already running".into()));
        }
        if state.delete_locked {
            return Err(CoreError::Conflict("server is being deleted".into()));
        }
        if state.backup_locked {
            return Err(CoreError::Conflict("server is being backed up; try again when it finishes".into()));
        }
        if !spec.program.is_file() {
            return Err(CoreError::InvalidFile {
                path: spec.program.clone(),
                message: "server executable not found".into(),
            });
        }

        // 서버가 읽기 전의 내용을 기록하도록 프로세스를 띄우기 전에 읽는다
        let settings_revision = spec
            .settings_file
            .as_ref()
            .and_then(|path| std::fs::read(path).ok())
            .map(|bytes| properties::revision(&bytes));
        let packs_off_at_start = (!spec.ascii_only_input)
            .then(|| datapacks::level_dat(&spec.working_dir))
            .flatten()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| datapacks::read_selection(&bytes))
            .map(|s| s.disabled)
            .unwrap_or_default();
        let spawned = process::spawn(spec).map_err(|e| CoreError::io(&spec.program, e))?;

        let recovery_cleared = state.recovery.take().is_some();
        if auto_token.is_none() {
            // 사용자가 직접 시작하면 대기 중인 재시작을 무효로 하고 횟수를 처음부터 센다
            state.crash_streak = 0;
            state.restart_token += 1;
            state.policy = spec.restart;
        }
        *self.collector.lock().expect("collector") = collector_categories.map(|categories| CollectorRun {
            session: new_session(),
            categories,
            ready: false,
            ended: false,
            received: 0,
            rejected: 0,
            dropped: 0,
            skip_blank: false,
        });
        state.last_spec = Some(spec.clone());
        state.live_spawn = None;
        state.packs_off_at_start = packs_off_at_start;
        *self.nudge_replies.lock().expect("nudge replies") = 0;
        state.running_since = None;
        state.run_first_seq = self.console.lock().expect("console").page(None, 0).last_seq;
        state.run += 1;
        let run = state.run;
        state.pid = spawned.pid;
        state.started_at = Some(now_rfc3339());
        state.settings_revision = settings_revision;
        state.stop_requested = false;
        // 콘솔 입력(ConPTY)이면 한글 등 유니코드 명령도 정상 전달된다
        state.ascii_only_input = spec.ascii_only_input && !spawned.unicode_input;
        state.nudge_input = spec.console_input;
        let (tx, rx) = mpsc::unbounded_channel();
        state.stdin = Some(tx);
        let kill = Arc::new(Notify::new());
        state.kill = Some(kill.clone());
        // 잠금을 쥔 채로 상태를 바꿔 동시에 들어온 두 번째 start가 프로세스를 또 띄우지 않게 한다
        self.set_status(InstanceStatus::Starting);
        drop(state);
        self.clear_players();
        if recovery_cleared {
            self.send_recovery(None);
        }

        self.engine_line(format!(
            "서버를 시작합니다 (PID {})",
            spawned.pid.map_or("?".into(), |p| p.to_string())
        ));
        if let Some(e) = collector_error {
            tracing::warn!("cannot prepare collector: {e}");
            self.engine_line("활동 수집을 준비하지 못해 이번 실행에서는 수집하지 않습니다".into());
        }

        tokio::spawn(Arc::clone(self).read_output(
            spawned.stdout,
            ConsoleStream::Stdout,
            spec.ready_marker.clone(),
        ));
        tokio::spawn(Arc::clone(self).read_output(spawned.stderr, ConsoleStream::Stderr, String::new()));
        tokio::spawn(write_input(spawned.stdin, spawned.newline, rx));

        let this = Arc::clone(self);
        let process = spawned.process;
        tokio::spawn(async move {
            let code = process.wait_or_kill(kill).await;
            this.on_exit(run, code);
        });
        Ok(())
    }

    /// 삭제를 시작한다. 정지 상태에서만 되고, 풀기 전까지 시작할 수 없다.
    /// `start`와 같은 잠금 안에서 검사해 재시작 작업이 끼어들지 못한다.
    pub fn lock_for_delete(&self) -> CoreResult<()> {
        let mut state = self.state.lock().expect("run state");
        if self.is_active() {
            return Err(CoreError::Conflict("stop the server before deleting it".into()));
        }
        if state.delete_locked {
            return Err(CoreError::Conflict("server is already being deleted".into()));
        }
        state.delete_locked = true;
        state.restart_token += 1;
        state.crash_streak = 0;
        let recovery_cleared = state.recovery.take().is_some();
        drop(state);
        if recovery_cleared {
            self.send_recovery(None);
        }
        Ok(())
    }

    pub fn unlock_after_failed_delete(&self) {
        self.state.lock().expect("run state").delete_locked = false;
    }

    /// 백업을 시작한다. 실행 중이면 `Ok(true)`(무중단 백업)이고 아무것도 잠그지 않는다.
    /// 정지 상태면 끝날 때까지 시작을 막고 `Ok(false)`다. 시작·정지 중이거나 재시작을 기다리면 거부한다.
    pub fn lock_for_backup(&self) -> CoreResult<bool> {
        let mut state = self.state.lock().expect("run state");
        if state.delete_locked {
            return Err(CoreError::Conflict("server is being deleted".into()));
        }
        match self.status() {
            InstanceStatus::Running => Ok(true),
            InstanceStatus::Starting | InstanceStatus::Stopping => Err(CoreError::Conflict(
                "wait until the server has finished starting or stopping".into(),
            )),
            InstanceStatus::Stopped | InstanceStatus::Crashed => {
                if state
                    .recovery
                    .as_ref()
                    .is_some_and(|r| r.state == RecoveryState::Waiting)
                {
                    return Err(CoreError::Conflict(
                        "an automatic restart is pending; cancel it or wait".into(),
                    ));
                }
                state.backup_locked = true;
                Ok(false)
            }
        }
    }

    pub fn unlock_after_backup(&self) {
        self.state.lock().expect("run state").backup_locked = false;
    }

    /// 콘솔에 엔진 안내 한 줄을 남긴다
    pub fn note(&self, text: impl Into<String>) {
        self.engine_line(text.into());
    }

    /// 대기 중인 자동 재시작을 취소하거나 중단 안내를 닫는다. 바뀐 것이 있으면 true
    pub fn cancel_recovery(&self) -> bool {
        let mut state = self.state.lock().expect("run state");
        let Some(current) = state.recovery.take() else {
            return false;
        };
        state.restart_token += 1;
        state.crash_streak = 0;
        drop(state);
        if current.state == RecoveryState::Waiting {
            self.engine_line("자동 재시작을 취소했습니다".into());
        }
        self.send_recovery(None);
        true
    }

    /// 정책을 바로 적용한다. 끄면 대기 중인 재시작도 취소한다.
    pub fn set_restart_policy(&self, policy: RestartPolicy) {
        let waiting = {
            let mut state = self.state.lock().expect("run state");
            state.policy = policy;
            state
                .recovery
                .as_ref()
                .is_some_and(|r| r.state == RecoveryState::Waiting)
        };
        if waiting && !policy.enabled {
            self.cancel_recovery();
        }
    }

    /// 엔진 종료 전에 호출: 대기 중인 재시작을 취소하고 새로 예약하지 않는다.
    pub fn block_auto_restart(&self) {
        let waiting = {
            let mut state = self.state.lock().expect("run state");
            state.auto_restart_blocked = true;
            state
                .recovery
                .as_ref()
                .is_some_and(|r| r.state == RecoveryState::Waiting)
        };
        if waiting {
            self.cancel_recovery();
        }
    }

    /// 정상 종료 요청: 정지 명령 전송 → `grace` 안에 안 끝나면 강제 종료
    pub fn stop(self: &Arc<Self>, stop_command: &str, grace: Duration) -> CoreResult<()> {
        let mut state = self.state.lock().expect("run state");
        match self.status() {
            InstanceStatus::Stopped | InstanceStatus::Crashed => {
                return Err(CoreError::Conflict("server is not running".into()));
            }
            InstanceStatus::Stopping => return Ok(()),
            InstanceStatus::Starting | InstanceStatus::Running => {}
        }
        state.stop_requested = true;
        let run = state.run;
        let sent = state
            .stdin
            .as_ref()
            .is_some_and(|tx| tx.send(stop_command.to_owned()).is_ok());
        let kill = state.kill.clone();
        self.set_status(InstanceStatus::Stopping);
        drop(state);

        self.engine_line("서버를 정지합니다".into());
        if !sent {
            if let Some(k) = &kill {
                k.notify_one();
            }
            return Ok(());
        }

        let this = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(grace).await;
            let still_same_run = this.state.lock().expect("run state").run == run;
            if still_same_run && this.status() == InstanceStatus::Stopping {
                this.engine_line(format!(
                    "{}초 안에 종료되지 않아 강제 종료합니다",
                    grace.as_secs()
                ));
                if let Some(k) = kill {
                    k.notify_one();
                }
            }
        });
        Ok(())
    }

    /// 강제 종료 (저장되지 않은 데이터가 사라질 수 있음)
    pub fn kill(&self) -> CoreResult<()> {
        let mut state = self.state.lock().expect("run state");
        if !self.is_active() {
            return Err(CoreError::Conflict("server is not running".into()));
        }
        state.stop_requested = true;
        let kill = state.kill.clone();
        drop(state);
        self.engine_line("서버를 강제 종료합니다".into());
        if let Some(k) = kill {
            k.notify_one();
        }
        Ok(())
    }

    /// 명령을 보내고 맞는 응답을 기다린다. `quiet`이면 명령과 응답을 콘솔에 남기지 않는다.
    /// 응답을 놓쳐도 서버는 계속 동작하므로 시간이 지나면 [`ServerReply::Timeout`]을 돌려준다.
    pub async fn ask(
        &self,
        command: &str,
        expect: fn(&str) -> bool,
        quiet: bool,
        timeout: Duration,
    ) -> CoreResult<ServerReply> {
        self.ask_reply(command, expect, quiet, false, timeout).await
    }

    /// [`ask`](Self::ask)와 같고, 응답 바로 다음의 시각 없는 줄을 `응답\n다음 줄`로 붙여 돌려준다.
    /// 다음 줄이 평범한 로그 줄이면 응답만 돌려준다.
    pub async fn ask_with_next_line(
        &self,
        command: &str,
        expect: fn(&str) -> bool,
        timeout: Duration,
    ) -> CoreResult<ServerReply> {
        self.ask_reply(command, expect, true, true, timeout).await
    }

    async fn ask_reply(
        &self,
        command: &str,
        expect: fn(&str) -> bool,
        quiet: bool,
        follow: bool,
        timeout: Duration,
    ) -> CoreResult<ServerReply> {
        let _lane = self.command_lane.lock().await;
        let (tx, rx) = oneshot::channel();
        *self.pending_reply.lock().expect("pending reply") = Some(PendingReply {
            expect,
            quiet,
            follow,
            held: None,
            tx,
        });
        if let Err(e) = self.write_command(command, !quiet) {
            *self.pending_reply.lock().expect("pending reply") = None;
            return Err(e);
        }
        let mut rx = rx;
        let reply = match tokio::time::timeout(REPLY_NUDGE_AFTER, &mut rx).await {
            Ok(reply) => Ok(reply),
            Err(_) => {
                // 콘솔 입력은 드물게 다음 Enter가 올 때까지 처리되지 않는다 (부하 시 실측).
                // 빈 줄은 BDS가 오류로 처리하므로 값을 바꾸지 않는 조회 명령으로 밀어 준다.
                let nudge = self.state.lock().expect("run state").nudge_input;
                if nudge && self.write_command(INPUT_NUDGE, false).is_ok() {
                    *self.nudge_replies.lock().expect("nudge replies") += 1;
                }
                tokio::time::timeout(timeout.saturating_sub(REPLY_NUDGE_AFTER), &mut rx).await
            }
        };
        *self.pending_reply.lock().expect("pending reply") = None;
        Ok(match reply {
            Ok(Ok(reply)) => reply,
            _ => ServerReply::Timeout,
        })
    }

    /// 입력을 밀어 주려고 보낸 조회의 응답이면 콘솔에 남기지 않는다
    fn swallow_nudge_reply(&self, line: &str) -> bool {
        let mut waiting = self.nudge_replies.lock().expect("nudge replies");
        if *waiting == 0
            || !console::log_message(line).is_some_and(|(_, message)| message.starts_with(NUDGE_REPLY))
        {
            return false;
        }
        *waiting -= 1;
        true
    }

    /// 기다리는 응답이면 전달한다. 콘솔에 남기지 않을 줄이면 true
    fn deliver_reply(&self, line: &str) -> bool {
        let mut pending = self.pending_reply.lock().expect("pending reply");
        let Some(current) = pending.as_mut() else {
            return false;
        };
        if let Some(head) = current.held.take() {
            let current = pending.take().expect("checked above");
            if console::log_message(line).is_some() {
                // 붙는 줄 없이 다음 로그가 왔다. 이 줄은 평소처럼 처리한다.
                let _ = current.tx.send(ServerReply::Ok(head));
                return false;
            }
            let _ = current.tx.send(ServerReply::Ok(format!("{head}\n{line}")));
            return current.quiet;
        }
        let Some((level, message)) = console::log_message(line) else {
            return false;
        };
        if level != "ERROR" && current.follow && (current.expect)(message) {
            current.held = Some(message.to_owned());
            return current.quiet;
        }
        let reply = if level == "ERROR" {
            ServerReply::Error(message.to_owned())
        } else if (current.expect)(message) {
            ServerReply::Ok(message.to_owned())
        } else {
            return false;
        };
        let current = pending.take().expect("checked above");
        let _ = current.tx.send(reply);
        current.quiet
    }

    /// 이번 실행이 시작될 때 꺼져 있던 데이터팩
    pub fn packs_off_at_start(&self) -> Vec<String> {
        self.state.lock().expect("run state").packs_off_at_start.clone()
    }

    pub fn live_spawn(&self) -> Option<[i32; 3]> {
        self.state.lock().expect("run state").live_spawn
    }

    pub fn set_live_spawn(&self, spawn: [i32; 3]) {
        self.state.lock().expect("run state").live_spawn = Some(spawn);
    }

    /// 실행 중에 이미 적용한 값을 파일에 저장했을 때, 재시작 안내가 뜨지 않게 시작 지문을 옮긴다.
    /// 그 전에 저장해 둔 다른 변경이 있으면(지문이 다르면) 그대로 둔다.
    pub fn rebase_settings_revision(&self, previous: &str, next: &str) {
        let mut state = self.state.lock().expect("run state");
        if state.settings_revision.as_deref() == Some(previous) {
            state.settings_revision = Some(next.to_owned());
        }
    }

    /// 콘솔 명령 전송 (한 줄, 줄바꿈 금지)
    pub fn send_command(&self, command: &str) -> CoreResult<()> {
        self.write_command(command, true)
    }

    fn write_command(&self, command: &str, echo: bool) -> CoreResult<()> {
        let command = command.trim();
        if command.is_empty() || command.len() > MAX_COMMAND_LEN {
            return Err(CoreError::InvalidInput(format!(
                "command must be 1-{MAX_COMMAND_LEN} bytes"
            )));
        }
        if command.chars().any(char::is_control) {
            return Err(CoreError::InvalidInput(
                "command must be a single line".into(),
            ));
        }
        if !matches!(self.status(), InstanceStatus::Starting | InstanceStatus::Running) {
            return Err(CoreError::Conflict("server is not running".into()));
        }
        let state = self.state.lock().expect("run state");
        if state.ascii_only_input && !command.is_ascii() {
            return Err(CoreError::InvalidInput(
                "this server console accepts only ASCII (English letters, numbers, symbols)".into(),
            ));
        }
        let sent = state
            .stdin
            .as_ref()
            .is_some_and(|tx| tx.send(command.to_owned()).is_ok());
        drop(state);
        if !sent {
            return Err(CoreError::Conflict("server input is closed".into()));
        }
        if echo {
            self.push_line(ConsoleStream::Command, command);
        }
        Ok(())
    }

    async fn read_output(
        self: Arc<Self>,
        stream: impl AsyncRead + Unpin,
        kind: ConsoleStream,
        ready_marker: String,
    ) {
        let mut reader = BufReader::new(stream);
        let mut buf = Vec::with_capacity(256);
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let text = text::decode_output(&buf);
                    let text = text.trim_end_matches(['\r', '\n']);
                    // 애드온이 보낸 줄은 콘솔에 넣지 않는다
                    if kind == ConsoleStream::Stdout && self.take_collector_line(text) {
                        continue;
                    }
                    if !ready_marker.is_empty()
                        && text.contains(ready_marker.as_str())
                        && self.status() == InstanceStatus::Starting
                    {
                        self.state.lock().expect("run state").running_since = Some(Instant::now());
                        self.set_status(InstanceStatus::Running);
                        if let Some(log) = &self.log {
                            log.activity("server.started", None, None);
                        }
                        self.greet_collector();
                    }
                    if kind == ConsoleStream::Stdout {
                        self.observe_players(text);
                        if self.deliver_reply(text) || self.swallow_nudge_reply(text) {
                            continue;
                        }
                    }
                    self.push_line(kind, text);
                }
            }
        }
    }

    fn on_exit(self: &Arc<Self>, run: u64, code: Option<i32>) {
        let mut state = self.state.lock().expect("run state");
        if state.run != run {
            return;
        }
        let requested = state.stop_requested;
        let stable_after = state.policy.stable_after;
        let stable = state
            .running_since
            .take()
            .is_some_and(|since| since.elapsed() >= stable_after);
        state.pid = None;
        state.started_at = None;
        state.settings_revision = None;
        state.stdin = None;
        state.kill = None;
        state.stop_requested = false;
        state.last_exit_code = code;
        // 종료 코드 0은 서버가 스스로 정상 종료한 것이다
        let clean = code == Some(0);
        let after = if requested || clean {
            state.crash_streak = 0;
            AfterCrash::Nothing
        } else {
            if stable {
                state.crash_streak = 0;
            }
            self.plan_recovery(&mut state)
        };
        let recovery = state.recovery.clone();
        drop(state);
        self.clear_players();
        // 세션은 남겨 둔다. 프로세스가 끝난 뒤 남은 출력도 콘솔에 새지 않게 구분한다.
        if let Some(collector) = self.collector.lock().expect("collector").as_mut() {
            collector.ended = true;
            collector.ready = false;
        }

        let code_text = code.map_or("알 수 없음".into(), |c| c.to_string());
        if let Some(log) = &self.log {
            let kind = if requested || clean { "server.stopped" } else { "server.crashed" };
            log.activity(kind, None, code.map(|c| serde_json::json!({ "n": c })));
        }
        if requested {
            self.engine_line(format!("서버가 종료되었습니다 (종료 코드 {code_text})"));
            self.set_status(InstanceStatus::Stopped);
        } else if clean {
            self.engine_line("서버가 스스로 정상 종료되었습니다 (종료 코드 0)".into());
            self.set_status(InstanceStatus::Stopped);
        } else {
            self.engine_line(format!("서버가 예기치 않게 종료되었습니다 (종료 코드 {code_text})"));
            self.set_status(InstanceStatus::Crashed);
        }

        match after {
            AfterCrash::Nothing => {}
            AfterCrash::GaveUp { attempts } => {
                self.engine_line(format!("자동 재시작 {attempts}회를 모두 사용해 멈췄습니다"));
                self.send_recovery(recovery);
            }
            AfterCrash::Retry {
                delay,
                token,
                attempt,
                max,
                spec,
            } => {
                self.engine_line(format!(
                    "{}초 뒤 자동으로 다시 시작합니다 ({attempt}/{max}회)",
                    delay.as_secs()
                ));
                self.send_recovery(recovery);
                let this = Arc::clone(self);
                tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    if let Err(e) = this.start_run(&spec, Some(token)) {
                        this.auto_start_failed(token, &e);
                    }
                });
            }
        }
    }

    /// 크래시 뒤 재시작할지 정하고 상태를 기록한다.
    fn plan_recovery(&self, state: &mut RunState) -> AfterCrash {
        let policy = state.policy;
        if !policy.enabled || state.auto_restart_blocked || state.delete_locked {
            return AfterCrash::Nothing;
        }
        let Some(spec) = state.last_spec.clone() else {
            return AfterCrash::Nothing;
        };
        if state.crash_streak >= policy.max_restarts {
            let attempts = state.crash_streak;
            state.recovery = Some(RecoveryStatus {
                state: RecoveryState::GaveUp,
                attempt: attempts,
                max_attempts: policy.max_restarts,
                retry_at: None,
                last_lines: self.last_output(state.run_first_seq),
            });
            return AfterCrash::GaveUp { attempts };
        }
        state.crash_streak += 1;
        state.restart_token += 1;
        let attempt = state.crash_streak;
        let delay = policy.delay(attempt);
        state.recovery = Some(RecoveryStatus {
            state: RecoveryState::Waiting,
            attempt,
            max_attempts: policy.max_restarts,
            retry_at: Some(format_rfc3339_utc(SystemTime::now() + delay)),
            last_lines: Vec::new(),
        });
        AfterCrash::Retry {
            delay,
            token: state.restart_token,
            attempt,
            max: policy.max_restarts,
            spec: Box::new(spec),
        }
    }

    /// 자동 재시작이 프로세스를 띄우지 못했을 때 (실행 파일이 사라진 경우 등)
    fn auto_start_failed(&self, token: u64, error: &CoreError) {
        let recovery = {
            let mut state = self.state.lock().expect("run state");
            if state.restart_token != token {
                return;
            }
            let recovery = RecoveryStatus {
                state: RecoveryState::GaveUp,
                attempt: state.crash_streak,
                max_attempts: state.policy.max_restarts,
                retry_at: None,
                last_lines: self.last_output(state.run_first_seq),
            };
            state.recovery = Some(recovery.clone());
            recovery
        };
        self.engine_line(format!("자동 재시작에 실패해 멈췄습니다: {error}"));
        self.send_recovery(Some(recovery));
    }

    /// 이번 실행의 마지막 서버 출력 (빈 줄 제외)
    fn last_output(&self, after_seq: u64) -> Vec<String> {
        let page = self.console.lock().expect("console").page(Some(after_seq), 300);
        let lines: Vec<String> = page
            .lines
            .iter()
            .filter(|l| matches!(l.stream, ConsoleStream::Stdout | ConsoleStream::Stderr))
            .map(|l| l.text.trim())
            .filter(|t| !t.is_empty())
            .map(|t| t.chars().take(LAST_LINE_CHARS).collect())
            .collect();
        let skip = lines.len().saturating_sub(LAST_LINES);
        lines.into_iter().skip(skip).collect()
    }

    fn send_recovery(&self, recovery: Option<RecoveryStatus>) {
        let _ = self.events.send(EngineEvent::Recovery {
            instance_id: self.id.clone(),
            recovery,
        });
    }

    /// 수집 애드온의 이번 실행 상태
    pub fn collector_snapshot(&self) -> Option<CollectorSnapshot> {
        self.collector.lock().expect("collector").as_ref().map(|c| CollectorSnapshot {
            ready: c.ready,
            ended: c.ended,
            received: c.received,
            rejected: c.rejected,
            dropped: c.dropped,
        })
    }

    /// 실행 중인 애드온의 수집 분류를 바꾼다. 세션값이 콘솔에 남지 않게 숨겨서 보낸다.
    pub async fn update_collector_categories(&self, categories: &str) {
        let command = {
            let mut guard = self.collector.lock().expect("collector");
            let Some(run) = guard.as_mut().filter(|c| !c.ended) else {
                return;
            };
            run.categories = categories.to_owned();
            format!("scriptevent dse:config {}|{categories}", run.session)
        };
        let _ = self.ask(&command, is_script_event_reply, true, COLLECTOR_REPLY_WAIT).await;
    }

    /// 월드 화면을 위해 애드온의 위치 조회를 켜거나 끈다. 켠 상태는 애드온이 15초 동안만 유지하므로
    /// 화면을 보는 동안 계속 다시 보낸다. 애드온이 준비되지 않았으면 false.
    pub async fn set_world_watch(&self, on: bool) -> bool {
        let command = {
            let guard = self.collector.lock().expect("collector");
            let Some(run) = guard.as_ref().filter(|c| c.ready && !c.ended) else {
                return false;
            };
            format!("scriptevent dse:watch {}|{}", run.session, if on { "on" } else { "off" })
        };
        self.ask(&command, is_script_event_reply, true, COLLECTOR_REPLY_WAIT).await.is_ok()
    }

    /// 서버가 준비되면 애드온에 세션값과 분류를 알려 준다
    fn greet_collector(self: &Arc<Self>) {
        let command = match self.collector.lock().expect("collector").as_ref() {
            Some(run) => format!("scriptevent dse:hello {}|{}", run.session, run.categories),
            None => return,
        };
        let this = Arc::clone(self);
        tokio::spawn(async move {
            for attempt in 0..COLLECTOR_HELLO_ATTEMPTS {
                if attempt > 0 {
                    tokio::time::sleep(COLLECTOR_HELLO_GAP).await;
                }
                match this.collector_snapshot() {
                    Some(s) if s.ready => return,
                    Some(s) if !s.ended => {}
                    _ => return,
                }
                if this.status() != InstanceStatus::Running {
                    return;
                }
                let _ = this.ask(&command, is_script_event_reply, true, COLLECTOR_REPLY_WAIT).await;
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            if this.collector_snapshot().is_some_and(|s| !s.ready && !s.ended) {
                this.engine_line("활동 수집 애드온이 응답하지 않았습니다".into());
            }
        });
    }

    /// `reload`는 스크립트를 새로 시작해 세션값을 잊게 하므로 다시 알려 준다.
    /// 다시 불러오는 시간을 알 수 없어 시간을 두고 두 번 보낸다.
    pub fn regreet_collector(self: &Arc<Self>) {
        let command = match self.collector.lock().expect("collector").as_ref().filter(|c| !c.ended) {
            Some(run) => format!("scriptevent dse:hello {}|{}", run.session, run.categories),
            None => return,
        };
        let this = Arc::clone(self);
        tokio::spawn(async move {
            for delay in COLLECTOR_RELOAD_DELAYS {
                tokio::time::sleep(delay).await;
                if this.status() != InstanceStatus::Running {
                    return;
                }
                let _ = this.ask(&command, is_script_event_reply, true, COLLECTOR_REPLY_WAIT).await;
            }
        });
    }

    /// 애드온이 보낸 줄이면 활동 로그에 넣고 true
    fn take_collector_line(&self, text: &str) -> bool {
        let mut guard = self.collector.lock().expect("collector");
        let Some(run) = guard.as_mut() else {
            return false;
        };
        if run.skip_blank {
            run.skip_blank = false;
            if text.is_empty() {
                return true;
            }
        }
        if let Some(snapshot) = collector::parse_snapshot(text, &run.session) {
            run.skip_blank = true;
            match snapshot {
                Some(snapshot) => {
                    drop(guard);
                    let _ = self.events.send(EngineEvent::World { instance_id: self.id.clone(), snapshot });
                }
                None => run.rejected += 1,
            }
            return true;
        }
        let Some(batch) = collector::parse_line(text, &run.session) else {
            return false;
        };
        run.skip_blank = true;
        run.ready |= batch.ready;
        run.received += batch.events.len() as u64;
        run.rejected += batch.rejected;
        run.dropped += batch.dropped;
        drop(guard);
        if let Some(log) = &self.log {
            for event in batch.events {
                log.activity(event.kind, event.player, event.detail);
            }
        }
        true
    }

    /// 플레이어가 나갈 때까지 내보낸다. 이미 내보내는 중이면 아무것도 하지 않는다.
    /// `message`는 호출하는 쪽에서 검증한 값이다.
    pub fn kick_until_gone(self: &Arc<Self>, player: OnlinePlayer, message: String) {
        let key = player.name.to_lowercase();
        if !self.kicking.lock().expect("kicking").insert(key.clone()) {
            return;
        }
        let this = Arc::clone(self);
        tokio::spawn(async move {
            let command = format!("kick \"{}\" {message}", player.name);
            let is_here = |runtime: &Self| {
                runtime.status() == InstanceStatus::Running
                    && runtime
                        .online_players()
                        .iter()
                        .any(|p| p.name.to_lowercase() == key)
            };
            let mut gone = false;
            for delay in KICK_DELAYS {
                tokio::time::sleep(delay).await;
                if !is_here(&this) {
                    gone = true;
                    break;
                }
                // 접속 직후에는 아직 대상이 없어 실패하는 시도가 많다. 시도마다 콘솔에 남기지 않고 결과만 남긴다.
                let _ = this.ask(&command, is_kick_reply, true, KICK_REPLY_WAIT).await;
            }
            if !gone {
                tokio::time::sleep(KICK_SETTLE).await;
                gone = !is_here(&this);
            }
            this.kicking.lock().expect("kicking").remove(&key);
            if !gone {
                this.engine_line(format!("밴된 플레이어를 내보내지 못했습니다: {}", player.name));
            } else {
                this.engine_line(format!("밴된 플레이어를 내보냈습니다: {}", player.name));
            }
            if gone && is_here(&this) {
                // 표시를 지우는 사이에 다시 들어온 경우
                this.kick_until_gone(player, message);
            }
        });
    }

    fn observe_players(self: &Arc<Self>, line: &str) {
        let Some(event) = players::parse_line(line) else {
            return;
        };
        let (changed, online) = {
            let mut roster = self.players.lock().expect("players");
            (roster.apply(&event), roster.len())
        };
        if let Some(hook) = &self.on_player.0 {
            match &event {
                PlayerEvent::Joined(player) => {
                    if let Some(message) = hook(PlayerActivity::Joined(player)) {
                        self.kick_until_gone(player.clone(), message);
                    }
                }
                PlayerEvent::Left(player) if changed => {
                    hook(PlayerActivity::Left(player));
                }
                PlayerEvent::Left(_) => {}
            }
        }
        if changed {
            self.send_players(online);
        }
    }

    fn clear_players(&self) {
        if let Some(hook) = &self.on_player.0 {
            hook(PlayerActivity::ServerStopped);
        }
        if self.players.lock().expect("players").clear() {
            self.send_players(0);
        }
    }

    fn send_players(&self, online: usize) {
        let _ = self.events.send(EngineEvent::Players {
            instance_id: self.id.clone(),
            online,
        });
    }

    fn set_status(&self, status: InstanceStatus) {
        self.status.send_replace(status);
        let _ = self.events.send(EngineEvent::Status {
            instance_id: self.id.clone(),
            status,
        });
    }

    fn engine_line(&self, text: String) {
        self.push_line(ConsoleStream::Engine, &text);
    }

    fn push_line(&self, stream: ConsoleStream, text: &str) {
        let line = self.console.lock().expect("console").push(stream, text);
        if let Some(log) = &self.log {
            log.server_line(stream, &line.text);
        }
        let _ = self.events.send(EngineEvent::Console {
            instance_id: self.id.clone(),
            line,
        });
    }
}

fn is_script_event_reply(message: &str) -> bool {
    message.starts_with("Script event dse:")
}

/// 애드온과 엔진만 아는 이번 실행의 값
fn new_session() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("OS random source unavailable");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn is_kick_reply(message: &str) -> bool {
    message.starts_with("Kicked ")
}

async fn write_input(
    mut stdin: process::BoxWrite,
    newline: &'static [u8],
    mut rx: mpsc::UnboundedReceiver<String>,
) {
    while let Some(line) = rx.recv().await {
        // 본문과 Enter를 한 번에 써서 콘솔 입력이 중간에 나뉘지 않게 한다
        let mut bytes = line.into_bytes();
        bytes.extend_from_slice(newline);
        let ok = stdin.write_all(&bytes).await.is_ok() && stdin.flush().await.is_ok();
        if !ok {
            break;
        }
    }
}
