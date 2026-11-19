//! Windows: ConPTY(의사 콘솔)로 서버를 실행한다 — 입력은 콘솔, 출력은 일반 파이프.
//!
//! 배경 (2026-11-19 BDS 1.26.66.1 실측):
//! - BDS는 stdin이 파이프면 `ReadFile`로 읽은 바이트를 Latin-1로 해석한다 → 한글 명령이 깨짐.
//! - stdin이 콘솔이면 `ReadConsoleW`로 유니코드를 받는다 → 한글 정상.
//! - ConPTY + `STARTF_USESTDHANDLES`(stdin = NULL, stdout/stderr = 파이프)로 띄우면 stdin만 의사 콘솔이
//!   되고 출력은 VT 시퀀스 없는 원래 바이트로 파이프에 나온다. 의사 콘솔 출력에는 입력 에코만 나오므로 버린다.

use std::{
    ffi::OsStr,
    io::{self, Read},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle},
    },
    ptr::{null, null_mut},
    sync::{Arc, Mutex},
};

use tokio::sync::Notify;
use windows_sys::Win32::{
    Foundation::{HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation},
    System::{
        Console::{COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON},
        Pipes::CreatePipe,
        Threading::{
            CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
            EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE,
            InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
            PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess,
            UpdateProcThreadAttribute, WaitForSingleObject,
        },
    },
};

use super::{
    LaunchSpec,
    process::{Process, Spawned},
};

/// 상속 가능 핸들이 열려 있는 짧은 구간을 직렬화한다 (동시에 띄우는 다른 서버로 새지 않게)
static SPAWN_LOCK: Mutex<()> = Mutex::new(());

struct PseudoConsole(HPCON);
// SAFETY: HPCON은 스레드 무관한 핸들이며 Drop에서 한 번만 닫는다.
unsafe impl Send for PseudoConsole {}
unsafe impl Sync for PseudoConsole {}
impl Drop for PseudoConsole {
    fn drop(&mut self) {
        // SAFETY: CreatePseudoConsole이 돌려준 유효한 핸들
        unsafe { ClosePseudoConsole(self.0) };
    }
}

pub struct WinProcess {
    handle: Arc<OwnedHandle>,
    pty: PseudoConsole,
}

impl WinProcess {
    pub async fn wait_or_kill(self, kill: Arc<Notify>) -> Option<i32> {
        let raw = self.handle.as_raw_handle() as usize;
        let keep = Arc::clone(&self.handle);
        let wait = tokio::task::spawn_blocking(move || {
            let _keep = keep; // 기다리는 동안 핸들이 닫히지 않게
            let h = raw as HANDLE;
            let mut code = 0u32;
            // SAFETY: 유효한 프로세스 핸들
            unsafe {
                WaitForSingleObject(h, INFINITE);
                (GetExitCodeProcess(h, &mut code) != 0).then_some(code as i32)
            }
        });
        tokio::pin!(wait);
        let code = tokio::select! {
            r = &mut wait => r.ok().flatten(),
            _ = kill.notified() => {
                // SAFETY: 유효한 프로세스 핸들
                unsafe { TerminateProcess(raw as HANDLE, 1) };
                wait.await.ok().flatten()
            }
        };
        // ClosePseudoConsole은 출력이 비워질 때까지 막힐 수 있어 별도 스레드에서
        let pty = self.pty;
        let _ = tokio::task::spawn_blocking(move || drop(pty)).await;
        code
    }
}

pub fn spawn(spec: &LaunchSpec) -> io::Result<Spawned> {
    // 출력 파이프 (읽기: 엔진, 쓰기: 서버)
    let (out_r, out_w) = pipe()?;
    let (err_r, err_w) = pipe()?;
    // 의사 콘솔 입출력 파이프
    let (pty_in_r, pty_in_w) = pipe()?;
    let (pty_out_r, pty_out_w) = pipe()?;

    let mut hpc: HPCON = 0 as HPCON;
    let size = COORD { X: 512, Y: 30 };
    // SAFETY: 유효한 파이프 핸들을 넘기고 결과 핸들은 PseudoConsole이 소유한다.
    let hr = unsafe {
        CreatePseudoConsole(size, raw(&pty_in_r), raw(&pty_out_w), 0, &mut hpc)
    };
    if hr < 0 {
        return Err(io::Error::other(format!("CreatePseudoConsole failed: 0x{hr:08x}")));
    }
    let pty = PseudoConsole(hpc);
    // 의사 콘솔이 복제해 갔으므로 우리 쪽 사본은 닫는다
    drop(pty_in_r);
    drop(pty_out_w);

    let mut cmdline = wide(command_line(spec));
    let cwd = wide(spec.working_dir.as_os_str());
    let env = environment_block(spec);

    let child_handles: [HANDLE; 2] = [raw(&out_w), raw(&err_w)];
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    {
        let _guard = SPAWN_LOCK.lock().expect("spawn lock");
        for h in child_handles {
            // SAFETY: 유효한 핸들. 생성 직후 우리가 닫는다.
            unsafe { SetHandleInformation(h, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) };
        }
        let mut attrs = AttributeList::new(2)?;
        attrs.set(PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize, hpc as *const _, size_of::<HPCON>())?;
        attrs.set(
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            child_handles.as_ptr().cast(),
            size_of_val(&child_handles),
        )?;

        let mut si: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
        si.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        si.StartupInfo.hStdInput = null_mut(); // → 의사 콘솔 입력
        si.StartupInfo.hStdOutput = child_handles[0];
        si.StartupInfo.hStdError = child_handles[1];
        si.lpAttributeList = attrs.ptr();

        // SAFETY: 모든 포인터는 이 블록 동안 유효하다.
        let ok = unsafe {
            CreateProcessW(
                null(),
                cmdline.as_mut_ptr(),
                null(),
                null(),
                1,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                env.as_ref().map_or(null(), |e| e.as_ptr().cast()),
                cwd.as_ptr(),
                &si.StartupInfo,
                &mut pi,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    // SAFETY: CreateProcessW가 돌려준 핸들
    let process = unsafe { OwnedHandle::from_raw_handle(pi.hProcess as RawHandle) };
    drop(unsafe { OwnedHandle::from_raw_handle(pi.hThread as RawHandle) });
    // 자식 쪽 파이프 끝은 닫아야 서버 종료 시 EOF가 온다
    drop(out_w);
    drop(err_w);

    if let Err(e) = super::job::bind(process.as_raw_handle()) {
        tracing::warn!("could not bind server process to engine lifetime: {e}");
    }

    // 의사 콘솔 출력(입력 에코·제어 시퀀스)은 버린다. 읽지 않으면 콘솔이 막힌다.
    std::thread::Builder::new()
        .name("dse-conpty-drain".into())
        .spawn(move || {
            let mut f = std::fs::File::from(pty_out_r);
            let mut buf = [0u8; 4096];
            while matches!(f.read(&mut buf), Ok(n) if n > 0) {}
        })?;

    let file = |h: OwnedHandle| tokio::fs::File::from_std(std::fs::File::from(h));
    Ok(Spawned {
        pid: Some(pi.dwProcessId),
        stdout: Box::pin(file(out_r)),
        stderr: Box::pin(file(err_r)),
        stdin: Box::pin(file(pty_in_w)),
        newline: b"\r",
        unicode_input: true,
        process: Process::Win(WinProcess {
            handle: Arc::new(process),
            pty,
        }),
    })
}

fn raw(h: &OwnedHandle) -> HANDLE {
    h.as_raw_handle() as HANDLE
}

/// 상속 불가 파이프 (읽기, 쓰기)
fn pipe() -> io::Result<(OwnedHandle, OwnedHandle)> {
    let (mut r, mut w): (HANDLE, HANDLE) = (null_mut(), null_mut());
    // SAFETY: 출력 포인터는 유효하고, 성공 시 두 핸들을 OwnedHandle이 소유한다.
    if unsafe { CreatePipe(&mut r, &mut w, null(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe {
        (
            OwnedHandle::from_raw_handle(r as RawHandle),
            OwnedHandle::from_raw_handle(w as RawHandle),
        )
    })
}

struct AttributeList {
    buf: Vec<usize>,
}

impl AttributeList {
    fn new(count: u32) -> io::Result<Self> {
        let mut size = 0usize;
        // SAFETY: 크기 조회 호출 (실패가 정상)
        unsafe { InitializeProcThreadAttributeList(null_mut(), count, 0, &mut size) };
        let mut buf = vec![0usize; size.div_ceil(size_of::<usize>())];
        let list = buf.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
        // SAFETY: 위에서 구한 크기의 버퍼
        if unsafe { InitializeProcThreadAttributeList(list, count, 0, &mut size) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { buf })
    }

    fn ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.buf.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST
    }

    fn set(&mut self, attr: usize, value: *const core::ffi::c_void, size: usize) -> io::Result<()> {
        // SAFETY: value는 CreateProcessW 호출까지 살아 있는 값을 가리킨다.
        let ok = unsafe { UpdateProcThreadAttribute(self.ptr(), 0, attr, value, size, null_mut(), null()) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for AttributeList {
    fn drop(&mut self) {
        // SAFETY: 초기화된 목록
        unsafe { DeleteProcThreadAttributeList(self.ptr()) };
    }
}

fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(Some(0)).collect()
}

/// Windows 명령줄 인자 인용 규칙 (CommandLineToArgvW와 짝)
fn quote(arg: &OsStr) -> String {
    let s = arg.to_string_lossy();
    if !s.is_empty() && !s.contains([' ', '\t', '"']) {
        return s.into_owned();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0;
    for c in s.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.push_str(&"\\".repeat(backslashes));
                out.push(c);
                backslashes = 0;
            }
        }
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}

fn command_line(spec: &LaunchSpec) -> String {
    std::iter::once(quote(spec.program.as_os_str()))
        .chain(spec.args.iter().map(|a| quote(OsStr::new(a))))
        .collect::<Vec<_>>()
        .join(" ")
}

/// 추가 환경 변수가 있으면 현재 환경 + 추가분으로 블록을 만든다 (없으면 상속)
fn environment_block(spec: &LaunchSpec) -> Option<Vec<u16>> {
    if spec.env.is_empty() {
        return None;
    }
    let mut vars: Vec<(String, String)> = std::env::vars_os()
        .map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_string_lossy().into_owned()))
        .filter(|(k, _)| !spec.env.iter().any(|(sk, _)| sk.eq_ignore_ascii_case(k)))
        .collect();
    vars.extend(spec.env.iter().cloned());
    vars.sort_by_key(|(k, _)| k.to_uppercase());
    let mut block: Vec<u16> = Vec::new();
    for (k, v) in vars {
        block.extend(OsStr::new(&format!("{k}={v}")).encode_wide());
        block.push(0);
    }
    block.push(0);
    Some(block)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_follows_windows_rules() {
        assert_eq!(quote(OsStr::new("abc")), "abc");
        assert_eq!(quote(OsStr::new("a b")), "\"a b\"");
        assert_eq!(quote(OsStr::new("")), "\"\"");
        assert_eq!(quote(OsStr::new(r#"a"b"#)), r#""a\"b""#);
        assert_eq!(quote(OsStr::new(r"C:\Program Files\x\")), r#""C:\Program Files\x\\""#);
    }
}
