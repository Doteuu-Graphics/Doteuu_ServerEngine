//! 서버 프로세스 감독 (Supervisor). ARCHITECTURE.md §7
//!
//! 상태: `Stopped → Starting → Running → Stopping → Stopped`, 예기치 않은 종료는 `Crashed`.
//! - stdout/stderr를 줄 단위로 읽어 링 버퍼에 쌓고 이벤트로 발행한다.
//! - 준비 완료 문구(베드락 `Server started.`)가 보이면 `Running`.
//! - 정지: stdin에 `stop` → 유예 시간 안에 안 끝나면 강제 종료.

pub mod console;
#[cfg(windows)]
mod conpty;
#[cfg(windows)]
mod job;
mod process;
pub mod text;

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader},
    sync::{Notify, broadcast, mpsc, watch},
};

use crate::{
    CoreError, CoreResult, InstanceId, InstanceStatus,
    events::EngineEvent,
    provision::properties,
    util::now_rfc3339,
};
use console::{ConsoleBuffer, ConsolePage, ConsoleStream};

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
    /// 시작할 때 읽는 설정 파일. 실행 뒤 바뀌었는지 판단하는 데 쓴다.
    pub settings_file: Option<PathBuf>,
}

/// 실행 중 정보 (API 노출용)
#[derive(Debug, Clone, Default)]
pub struct RuntimeSnapshot {
    pub pid: Option<u32>,
    pub started_at: Option<String>,
    pub last_exit_code: Option<i32>,
    /// 이번 실행이 시작될 때의 설정 파일 지문
    pub settings_revision: Option<String>,
}

#[derive(Debug, Default)]
struct RunState {
    ascii_only_input: bool,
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
}

/// 인스턴스 하나의 실행 상태
#[derive(Debug)]
pub struct InstanceRuntime {
    id: InstanceId,
    status: watch::Sender<InstanceStatus>,
    state: Mutex<RunState>,
    console: Mutex<ConsoleBuffer>,
    events: broadcast::Sender<EngineEvent>,
}

impl InstanceRuntime {
    pub fn new(id: InstanceId, events: broadcast::Sender<EngineEvent>) -> Arc<Self> {
        Arc::new(Self {
            id,
            status: watch::channel(InstanceStatus::Stopped).0,
            state: Mutex::new(RunState::default()),
            console: Mutex::new(ConsoleBuffer::default()),
            events,
        })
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
        let mut state = self.state.lock().expect("run state");
        if self.is_active() {
            return Err(CoreError::Conflict("server is already running".into()));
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
        let spawned = process::spawn(spec).map_err(|e| CoreError::io(&spec.program, e))?;

        state.run += 1;
        let run = state.run;
        state.pid = spawned.pid;
        state.started_at = Some(now_rfc3339());
        state.settings_revision = settings_revision;
        state.stop_requested = false;
        // 콘솔 입력(ConPTY)이면 한글 등 유니코드 명령도 정상 전달된다
        state.ascii_only_input = spec.ascii_only_input && !spawned.unicode_input;
        let (tx, rx) = mpsc::unbounded_channel();
        state.stdin = Some(tx);
        let kill = Arc::new(Notify::new());
        state.kill = Some(kill.clone());
        // 잠금을 쥔 채로 상태를 바꿔 동시에 들어온 두 번째 start가 프로세스를 또 띄우지 않게 한다
        self.set_status(InstanceStatus::Starting);
        drop(state);

        self.engine_line(format!(
            "서버를 시작합니다 (PID {})",
            spawned.pid.map_or("?".into(), |p| p.to_string())
        ));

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

    /// 콘솔 명령 전송 (한 줄, 줄바꿈 금지)
    pub fn send_command(&self, command: &str) -> CoreResult<()> {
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
        self.push_line(ConsoleStream::Command, command);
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
                    if !ready_marker.is_empty()
                        && text.contains(ready_marker.as_str())
                        && self.status() == InstanceStatus::Starting
                    {
                        self.set_status(InstanceStatus::Running);
                    }
                    self.push_line(kind, text);
                }
            }
        }
    }

    fn on_exit(&self, run: u64, code: Option<i32>) {
        let mut state = self.state.lock().expect("run state");
        if state.run != run {
            return;
        }
        let requested = state.stop_requested;
        state.pid = None;
        state.started_at = None;
        state.settings_revision = None;
        state.stdin = None;
        state.kill = None;
        state.stop_requested = false;
        state.last_exit_code = code;
        drop(state);

        let code_text = code.map_or("알 수 없음".into(), |c| c.to_string());
        if requested {
            self.engine_line(format!("서버가 종료되었습니다 (종료 코드 {code_text})"));
            self.set_status(InstanceStatus::Stopped);
        } else {
            self.engine_line(format!("서버가 예기치 않게 종료되었습니다 (종료 코드 {code_text})"));
            self.set_status(InstanceStatus::Crashed);
        }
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
        let _ = self.events.send(EngineEvent::Console {
            instance_id: self.id.clone(),
            line,
        });
    }
}

async fn write_input(
    mut stdin: process::BoxWrite,
    newline: &'static [u8],
    mut rx: mpsc::UnboundedReceiver<String>,
) {
    while let Some(line) = rx.recv().await {
        let ok = stdin.write_all(line.as_bytes()).await.is_ok()
            && stdin.write_all(newline).await.is_ok()
            && stdin.flush().await.is_ok();
        if !ok {
            break;
        }
    }
}
