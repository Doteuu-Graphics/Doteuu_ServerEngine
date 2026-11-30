//! 의존성 없이 쓰는 작은 도우미들 (시간 형식, ULID, 원자적 파일 쓰기)

use std::{
    io::{self, Write},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

/// 현재 시각 (UTC, RFC 3339, 초 단위) 예: `2026-11-19T06:30:00Z`
pub fn now_rfc3339() -> String {
    format_rfc3339_utc(SystemTime::now())
}

pub fn format_rfc3339_utc(t: SystemTime) -> String {
    let secs = t
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// (년, 월, 일) → 1970-01-01 기준 일수. [`civil_from_days`]의 역.
pub(crate) fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = i64::from(if m > 2 { m - 3 } else { m + 9 });
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// 1970-01-01 기준 일수 → (년, 월, 일). Howard Hinnant의 civil_from_days 알고리즘.
pub(crate) fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// ULID 생성 (48비트 밀리초 시각 + 80비트 난수, Crockford Base32 26자). 시간순 정렬된다.
pub fn new_ulid() -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
        & ((1u128 << 48) - 1);
    let mut random = [0u8; 10];
    getrandom::fill(&mut random).expect("OS random source unavailable");

    let mut value = ms << 80;
    for (i, b) in random.iter().enumerate() {
        value |= u128::from(*b) << (8 * (9 - i));
    }
    let mut out = [0u8; 26];
    for slot in out.iter_mut().rev() {
        *slot = CROCKFORD[(value & 31) as usize];
        value >>= 5;
    }
    String::from_utf8(out.to_vec()).expect("ascii")
}

/// ULID 형식 검사 (26자, Crockford Base32 대문자, 첫 글자 0–7)
pub fn is_ulid(s: &str) -> bool {
    s.len() == 26
        && s.as_bytes()[0] <= b'7'
        && s.bytes().all(|c| CROCKFORD.contains(&c))
}

/// 임시 파일에 쓴 뒤 교체해, 쓰는 도중 꺼져도 기존 파일이 깨지지 않게 한다.
pub fn write_atomic(path: &Path, contents: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(contents)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

/// 살아 있는 동안 이 스레드의 CPU·디스크 우선순위를 낮춘다. 마인크래프트 서버의 자원을 뺏지 않기 위함이다.
/// 스레드를 되돌려 주기 전에 원래대로 돌아가도록 같은 스레드에서 만들고 버려야 한다.
pub struct BackgroundPriority {
    #[cfg(windows)]
    active: bool,
    _same_thread: std::marker::PhantomData<*const ()>,
}

impl BackgroundPriority {
    #[cfg(windows)]
    pub fn enter() -> Self {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
        };
        // SAFETY: 현재 스레드의 의사 핸들에 우선순위만 바꾼다
        let active = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) } != 0;
        Self {
            active,
            _same_thread: std::marker::PhantomData,
        }
    }

    #[cfg(not(windows))]
    pub fn enter() -> Self {
        Self {
            _same_thread: std::marker::PhantomData,
        }
    }
}

#[cfg(windows)]
impl Drop for BackgroundPriority {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_END,
        };
        if self.active {
            // SAFETY: enter와 같은 스레드에서 우선순위를 되돌린다 (!Send로 보장)
            unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_END) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn rfc3339_known_values() {
        assert_eq!(format_rfc3339_utc(UNIX_EPOCH), "1970-01-01T00:00:00Z");
        let t = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        assert_eq!(format_rfc3339_utc(t), "2023-11-14T22:13:20Z");
        let leap = UNIX_EPOCH + Duration::from_secs(951_782_400); // 2000-02-29
        assert_eq!(format_rfc3339_utc(leap), "2000-02-29T00:00:00Z");
    }

    #[test]
    fn ulids_are_valid_unique_and_sortable() {
        let a = new_ulid();
        std::thread::sleep(Duration::from_millis(2));
        let b = new_ulid();
        assert!(is_ulid(&a) && is_ulid(&b));
        assert_ne!(a, b);
        assert!(a < b);
    }

    #[test]
    fn is_ulid_rejects_bad_input() {
        assert!(!is_ulid(""));
        assert!(!is_ulid("../../etc/passwd"));
        assert!(!is_ulid("01JD0000000000000000000000x"));
        assert!(!is_ulid(&format!("01jd{}", "0".repeat(22)))); // 소문자 불가
        assert!(!is_ulid("8ZZZZZZZZZZZZZZZZZZZZZZZZZ")); // 128비트 초과
    }

    #[test]
    fn write_atomic_replaces_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.toml");
        write_atomic(&p, b"one").unwrap();
        write_atomic(&p, b"two").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "two");
        assert!(!p.with_extension("tmp").exists());
    }
}
