//! Supervisor 통합 테스트: 가짜 서버(dse-fake-server)로 시작/명령/정지/강제 종료/비정상 종료를 검증한다.

use std::{sync::Arc, time::Duration};

use dse_core::{
    InstanceId, InstanceStatus,
    events::EngineEvent,
    runtime::{InstanceRuntime, LaunchSpec, console::ConsoleStream},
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
        settings_file: None,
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
async fn missing_executable_is_an_error() {
    let (rt, _ev) = runtime();
    let mut s = spec(&[]);
    s.program = s.working_dir.join("does-not-exist.exe");
    assert!(rt.start(&s).is_err());
    assert_eq!(rt.status(), InstanceStatus::Stopped);
}
