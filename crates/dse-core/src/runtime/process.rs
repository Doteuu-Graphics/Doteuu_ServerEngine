//! 서버 프로세스 생성. 플랫폼별 방식을 감추고 공통 형태([`Spawned`])로 돌려준다.
//!
//! - Windows: ConPTY(의사 콘솔)로 **입력은 콘솔**, 출력은 일반 파이프 ([`super::conpty`]).
//!   BDS는 stdin이 콘솔이면 `ReadConsoleW`(유니코드)로 읽어 한글 명령이 정상 처리된다.
//!   ConPTY를 쓸 수 없으면(Windows 10 1809 미만 등) 파이프 방식으로 대체한다.
//!   단, [`super::LaunchSpec::console_input`]이 꺼진 서버(자바)는 파이프로 UTF-8을 그대로 준다.
//! - 그 외: stdin/stdout/stderr 모두 파이프.

use std::{io, pin::Pin, sync::Arc};

use tokio::{
    io::{AsyncRead, AsyncWrite},
    process::Command,
    sync::Notify,
};

use super::LaunchSpec;

pub type BoxRead = Pin<Box<dyn AsyncRead + Send>>;
pub type BoxWrite = Pin<Box<dyn AsyncWrite + Send>>;

pub struct Spawned {
    pub pid: Option<u32>,
    pub stdout: BoxRead,
    pub stderr: BoxRead,
    pub stdin: BoxWrite,
    /// 명령 끝에 붙일 줄바꿈 (콘솔 입력은 Enter = `\r`)
    pub newline: &'static [u8],
    /// 비ASCII(한글 등) 입력이 서버에 올바르게 전달되는 방식인지
    pub unicode_input: bool,
    pub process: Process,
}

pub enum Process {
    Tokio(Box<tokio::process::Child>),
    #[cfg(windows)]
    Win(super::conpty::WinProcess),
}

impl Process {
    /// 종료를 기다린다. `kill`이 울리면 강제 종료 후 기다린다. 반환: 종료 코드
    pub async fn wait_or_kill(self, kill: Arc<Notify>) -> Option<i32> {
        match self {
            Process::Tokio(mut child) => {
                let status = tokio::select! {
                    status = child.wait() => status,
                    _ = kill.notified() => {
                        let _ = child.start_kill();
                        child.wait().await
                    }
                };
                status.ok().and_then(|s| s.code())
            }
            #[cfg(windows)]
            Process::Win(p) => p.wait_or_kill(kill).await,
        }
    }
}

pub fn spawn(spec: &LaunchSpec) -> io::Result<Spawned> {
    #[cfg(windows)]
    if spec.console_input {
        match super::conpty::spawn(spec) {
            Ok(s) => return Ok(s),
            Err(e) => tracing::warn!("console input unavailable ({e}); using pipes"),
        }
    }
    spawn_piped(spec)
}

fn spawn_piped(spec: &LaunchSpec) -> io::Result<Spawned> {
    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args)
        .current_dir(&spec.working_dir)
        .envs(spec.env.iter().map(|(k, v)| (k, v)))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(false);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn()?;
    #[cfg(windows)]
    if let Some(h) = child.raw_handle()
        && let Err(e) = super::job::bind(h)
    {
        tracing::warn!("could not bind server process to engine lifetime: {e}");
    }
    Ok(Spawned {
        pid: child.id(),
        stdout: Box::pin(child.stdout.take().expect("piped stdout")),
        stderr: Box::pin(child.stderr.take().expect("piped stderr")),
        stdin: Box::pin(child.stdin.take().expect("piped stdin")),
        newline: b"\n",
        unicode_input: false,
        process: Process::Tokio(Box::new(child)),
    })
}
