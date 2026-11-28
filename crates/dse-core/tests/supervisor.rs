//! Supervisor 통합 테스트: 가짜 서버(dse-fake-server)로 시작/명령/정지/강제 종료/비정상 종료를 검증한다.

use std::{sync::Arc, time::Duration};

use dse_core::{
    InstanceId, InstanceStatus,
    events::EngineEvent,
    runtime::{
        InstanceRuntime, LaunchSpec,
        console::ConsoleStream,
        recovery::{RecoveryState, RestartPolicy},
    },
};
use tokio::sync::broadcast;

const WAIT: Duration = Duration::from_secs(10);

fn spec(args: &[&str]) -> LaunchSpec {
    let program = std::path::PathBuf::from(env!("CARGO_BIN_EXE_dse-fake-server"));
    LaunchSpec {
        working_dir: program.parent().unwrap().to_owned(),
        program,
        args: args.iter().map(|s| s.to_string()).collect(),
        env: Vec::new(),
        ready_marker: "Server started.".into(),
        stop_command: "stop".into(),
        ascii_only_input: true,
        console_input: true,
        settings_file: None,
        restart: RestartPolicy::disabled(),
        collector: None,
    }
}

/// 짧은 간격의 자동 재시작 정책
fn auto(max_restarts: u32) -> RestartPolicy {
    RestartPolicy {
        base_delay: Duration::from_millis(30),
        ..RestartPolicy::new(true, max_restarts)
    }
}

fn spec_with(args: &[&str], restart: RestartPolicy) -> LaunchSpec {
    LaunchSpec {
        restart,
        ..spec(args)
    }
}

/// 조건이 될 때까지 기다린다
async fn wait_until(what: &str, check: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !check() {
        assert!(tokio::time::Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn runtime() -> (Arc<InstanceRuntime>, broadcast::Receiver<EngineEvent>) {
    let (tx, rx) = broadcast::channel(256);
    (InstanceRuntime::new(InstanceId::generate(), tx), rx)
}

async fn wait_status(rt: &InstanceRuntime, want: InstanceStatus) {
    assert!(
        rt.wait_for(WAIT, |s| s == want).await,
        "timed out waiting for {want:?}, now {:?}",
        rt.status()
    );
}

async fn wait_console(rt: &InstanceRuntime, needle: &str) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while tokio::time::Instant::now() < deadline {
        if rt.console(None, 1000).lines.iter().any(|l| l.text.contains(needle)) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("console never contained {needle:?}");
}

#[tokio::test]
async fn start_command_stop() {
    let (rt, mut events) = runtime();
    rt.start(&spec(&[])).unwrap();
    assert!(rt.snapshot().pid.is_some());
    wait_status(&rt, InstanceStatus::Running).await;

    // 실행 중 두 번째 시작은 거부
    assert!(rt.start(&spec(&[])).is_err());

    rt.send_command("hello world").unwrap();
    wait_console(&rt, "echo: hello world").await;
    assert!(rt.send_command("a\nb").is_err());
    // 파이프 입력 플랫폼에서는 ascii_only_input 때문에 거부 (Windows는 콘솔 입력이라 허용 — 아래 테스트)
    #[cfg(not(windows))]
    assert!(rt.send_command("say 안녕").is_err());
    assert!(rt.send_command("   ").is_err());

    rt.stop("stop", Duration::from_secs(5)).unwrap();
    wait_status(&rt, InstanceStatus::Stopped).await;
    assert_eq!(rt.snapshot().last_exit_code, Some(0));
    assert!(rt.snapshot().pid.is_none());

    let page = rt.console(None, 1000);
    assert!(page.lines.iter().any(|l| l.stream == ConsoleStream::Command && l.text == "hello world"));
    assert!(page.lines.iter().any(|l| l.text.contains("Quit correctly")));

    // 상태 이벤트가 발행됐는지
    let mut saw_running = false;
    while let Ok(ev) = events.try_recv() {
        if let EngineEvent::Status { status: InstanceStatus::Running, .. } = ev {
            saw_running = true;
        }
    }
    assert!(saw_running);

    // 정지 상태에서 명령·정지는 거부
    assert!(rt.send_command("x").is_err());
    assert!(rt.stop("stop", Duration::from_secs(1)).is_err());
}

#[tokio::test]
async fn unexpected_exit_is_crashed() {
    let (rt, _ev) = runtime();
    rt.start(&spec(&[])).unwrap();
    wait_status(&rt, InstanceStatus::Running).await;
    rt.send_command("crash").unwrap();
    wait_status(&rt, InstanceStatus::Crashed).await;
    assert_eq!(rt.snapshot().last_exit_code, Some(3));

    // 비정상 종료 후 다시 시작 가능
    rt.start(&spec(&[])).unwrap();
    wait_status(&rt, InstanceStatus::Running).await;
    rt.kill().unwrap();
    wait_status(&rt, InstanceStatus::Stopped).await;
}

#[tokio::test]
async fn stop_falls_back_to_kill_after_grace() {
    let (rt, _ev) = runtime();
    rt.start(&spec(&["--ignore-stop"])).unwrap();
    wait_status(&rt, InstanceStatus::Running).await;
    rt.stop("stop", Duration::from_millis(500)).unwrap();
    assert_eq!(rt.status(), InstanceStatus::Stopping);
    wait_status(&rt, InstanceStatus::Stopped).await;
    assert!(
        rt.console(None, 1000)
            .lines
            .iter()
            .any(|l| l.stream == ConsoleStream::Engine && l.text.contains("강제 종료"))
    );
}

/// Windows: ConPTY 콘솔 입력으로 한글 명령이 서버에 그대로 전달되는지
#[cfg(windows)]
#[tokio::test]
async fn unicode_commands_work_through_console_input() {
    let (rt, _ev) = runtime();
    rt.start(&spec(&[])).unwrap();
    wait_status(&rt, InstanceStatus::Running).await;
    rt.send_command("say 안녕하세요 도트").unwrap();
    wait_console(&rt, "echo: say 안녕하세요 도트").await;
    rt.stop("stop", Duration::from_secs(5)).unwrap();
    wait_status(&rt, InstanceStatus::Stopped).await;
    assert_eq!(rt.snapshot().last_exit_code, Some(0));
}

#[tokio::test]
async fn crash_restarts_automatically_with_a_new_process() {
    let (rt, mut events) = runtime();
    rt.start(&spec_with(&[], auto(3))).unwrap();
    wait_status(&rt, InstanceStatus::Running).await;
    let first_pid = rt.snapshot().pid;

    rt.send_command("crash").unwrap();
    wait_status(&rt, InstanceStatus::Crashed).await;
    wait_until("new process", || {
        rt.status() == InstanceStatus::Running && rt.snapshot().pid != first_pid
    })
    .await;
    assert!(rt.snapshot().recovery.is_none());

    let mut saw_waiting = false;
    while let Ok(ev) = events.try_recv() {
        if let EngineEvent::Recovery { recovery: Some(r), .. } = ev {
            saw_waiting |= r.state == RecoveryState::Waiting && r.attempt == 1 && r.max_attempts == 3;
        }
    }
    assert!(saw_waiting);

    rt.stop("stop", Duration::from_secs(5)).unwrap();
    wait_status(&rt, InstanceStatus::Stopped).await;
}

#[tokio::test]
async fn gives_up_after_max_restarts_and_keeps_last_output() {
    let (rt, _ev) = runtime();
    let s = spec_with(&["--crash-on-start"], auto(2));
    rt.start(&s).unwrap();
    wait_until("gave up", || {
        rt.snapshot().recovery.is_some_and(|r| r.state == RecoveryState::GaveUp)
    })
    .await;
    assert_eq!(rt.status(), InstanceStatus::Crashed);
    let recovery = rt.snapshot().recovery.unwrap();
    assert_eq!((recovery.attempt, recovery.max_attempts), (2, 2));
    assert!(recovery.retry_at.is_none());
    assert!(recovery.last_lines.iter().any(|l| l.contains("fake crash reason")));

    // 더 이상 자동으로 시작하지 않는다
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(rt.status(), InstanceStatus::Crashed);

    // 사용자가 다시 시작하면 안내가 사라지고 횟수를 처음부터 센다
    rt.start(&spec_with(&[], auto(2))).unwrap();
    assert!(rt.snapshot().recovery.is_none());
    wait_status(&rt, InstanceStatus::Running).await;
    rt.kill().unwrap();
    wait_status(&rt, InstanceStatus::Stopped).await;
}

#[tokio::test]
async fn user_stop_kill_and_clean_exit_do_not_restart() {
    let (rt, _ev) = runtime();
    let s = spec_with(&[], auto(3));

    rt.start(&s).unwrap();
    wait_status(&rt, InstanceStatus::Running).await;
    rt.stop("stop", Duration::from_secs(5)).unwrap();
    wait_status(&rt, InstanceStatus::Stopped).await;

    rt.start(&s).unwrap();
    wait_status(&rt, InstanceStatus::Running).await;
    rt.kill().unwrap();
    wait_status(&rt, InstanceStatus::Stopped).await;

    rt.start(&s).unwrap();
    wait_status(&rt, InstanceStatus::Running).await;
    rt.send_command("exit-clean").unwrap();
    wait_status(&rt, InstanceStatus::Stopped).await;

    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(rt.status(), InstanceStatus::Stopped);
    assert!(rt.snapshot().recovery.is_none());
}

#[tokio::test]
async fn waiting_restart_can_be_cancelled_or_replaced() {
    let (rt, _ev) = runtime();
    let slow = RestartPolicy {
        base_delay: Duration::from_millis(300),
        ..RestartPolicy::new(true, 3)
    };
    let s = spec_with(&[], slow);
    let waiting = || rt.snapshot().recovery.is_some_and(|r| r.state == RecoveryState::Waiting);

    // 취소하면 시작하지 않는다
    rt.start(&s).unwrap();
    wait_status(&rt, InstanceStatus::Running).await;
    rt.send_command("crash").unwrap();
    wait_until("waiting", waiting).await;
    assert!(rt.cancel_recovery());
    tokio::time::sleep(Duration::from_millis(450)).await;
    assert_eq!(rt.status(), InstanceStatus::Crashed);
    assert!(rt.snapshot().recovery.is_none());

    // 대기 중에 사용자가 시작하면 예약된 시도가 두 번째 프로세스를 띄우지 않는다
    rt.start(&s).unwrap();
    wait_status(&rt, InstanceStatus::Running).await;
    rt.send_command("crash").unwrap();
    wait_until("waiting", waiting).await;
    rt.start(&s).unwrap();
    wait_status(&rt, InstanceStatus::Running).await;
    let pid = rt.snapshot().pid;
    tokio::time::sleep(Duration::from_millis(450)).await;
    assert_eq!(rt.snapshot().pid, pid);

    // 대기 중에 자동 재시작을 끄면 취소된다
    rt.send_command("crash").unwrap();
    wait_until("waiting", waiting).await;
    rt.set_restart_policy(RestartPolicy::disabled());
    assert!(rt.snapshot().recovery.is_none());
    tokio::time::sleep(Duration::from_millis(450)).await;
    assert_eq!(rt.status(), InstanceStatus::Crashed);
}

#[tokio::test]
async fn delete_lock_and_engine_shutdown_cancel_waiting_restart() {
    let slow = RestartPolicy {
        base_delay: Duration::from_millis(250),
        ..RestartPolicy::new(true, 3)
    };
    for blocker in ["delete", "shutdown"] {
        let (rt, _ev) = runtime();
        rt.start(&spec_with(&[], slow)).unwrap();
        wait_status(&rt, InstanceStatus::Running).await;
        rt.send_command("crash").unwrap();
        wait_until("waiting", || rt.snapshot().recovery.is_some()).await;
        match blocker {
            "delete" => rt.lock_for_delete().unwrap(),
            _ => rt.block_auto_restart(),
        }
        assert!(rt.snapshot().recovery.is_none(), "{blocker}");
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(rt.status(), InstanceStatus::Crashed, "{blocker}");
    }
}

#[tokio::test]
async fn a_stable_run_resets_the_crash_count() {
    let (rt, _ev) = runtime();
    let policy = RestartPolicy {
        stable_after: Duration::ZERO,
        ..auto(1)
    };
    rt.start(&spec_with(&[], policy)).unwrap();
    for _ in 0..3 {
        wait_status(&rt, InstanceStatus::Running).await;
        let pid = rt.snapshot().pid;
        rt.send_command("crash").unwrap();
        wait_until("restarted", || {
            rt.status() == InstanceStatus::Running && rt.snapshot().pid != pid
        })
        .await;
    }
    assert!(rt.snapshot().recovery.is_none());
    rt.kill().unwrap();
    wait_status(&rt, InstanceStatus::Stopped).await;
}

#[tokio::test]
async fn missing_executable_is_an_error() {
    let (rt, _ev) = runtime();
    let mut s = spec(&[]);
    s.program = s.working_dir.join("does-not-exist.exe");
    assert!(rt.start(&s).is_err());
    assert_eq!(rt.status(), InstanceStatus::Stopped);
}
