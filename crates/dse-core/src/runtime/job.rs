//! 엔진이 비정상 종료돼도 서버 프로세스가 고아로 남지 않게 한다. (Windows 전용)
//!
//! 모든 서버 프로세스를 "핸들이 닫히면 전부 종료" Job Object에 넣는다. 엔진 프로세스가
//! 어떤 이유로든 끝나면 OS가 Job 핸들을 닫고 서버도 함께 종료된다. (정상 종료 때는 엔진이 먼저
//! `stop` 명령으로 서버를 저장·종료시키므로 이 장치는 비상용이다.)
//! Linux/macOS: TODO(M7) — `PR_SET_PDEATHSIG` 등으로 같은 보장 추가.

use std::{mem::size_of, os::windows::io::RawHandle, sync::OnceLock};

use windows_sys::Win32::{
    Foundation::HANDLE,
    System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    },
};

pub fn bind(process: RawHandle) -> std::io::Result<()> {
    // Job 핸들은 프로세스 수명 동안 일부러 닫지 않는다 (닫히는 순간 = 엔진 종료).
    static JOB: OnceLock<usize> = OnceLock::new();

    let job = match JOB.get() {
        Some(j) => *j as HANDLE,
        None => {
            // SAFETY: 표준 Win32 호출. 반환 핸들을 검사하고, 구조체는 0으로 초기화한 뒤 필요한 필드만 설정한다.
            let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if handle.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = unsafe {
                SetInformationJobObject(
                    handle,
                    JobObjectExtendedLimitInformation,
                    (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if ok == 0 {
                return Err(std::io::Error::last_os_error());
            }
            *JOB.get_or_init(|| handle as usize) as HANDLE
        }
    };

    // SAFETY: job과 process 모두 유효한 핸들이다.
    let ok = unsafe { AssignProcessToJobObject(job, process as HANDLE) };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}
