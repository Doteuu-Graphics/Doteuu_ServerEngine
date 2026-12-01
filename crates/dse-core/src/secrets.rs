//! 비밀값 저장소 (D-035)
//!
//! 디스코드 웹훅 주소처럼 그것만으로 외부 서비스를 조작할 수 있는 값을 `secrets.bin` 한 파일에 둔다.
//! Windows에서는 OS 보호 저장소(DPAPI, 현재 사용자 범위)로 암호화한다. 다른 OS는 아직 암호화하지 않고
//! 파일 권한만 본인으로 제한한다 (macOS·Linux 셸을 만들 때 키체인·Secret Service로 바꾼다).
//! 비밀값은 로그·백업·API 응답·AI 에이전트에 내보내지 않는다.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Mutex,
};

use crate::{CoreError, CoreResult, util::write_atomic};

const MAGIC_PROTECTED: &[u8] = b"DSESEC1\n";
const MAGIC_PLAIN: &[u8] = b"DSESEC0\n";
/// 다른 프로그램이 같은 사용자 키로 만든 값과 섞이지 않게 붙이는 값
const ENTROPY: &[u8] = b"Doteuu Server Engine secrets v1";

#[derive(Debug)]
pub struct SecretStore {
    path: PathBuf,
    /// 읽고 쓰기를 한 번에 하나씩
    lock: Mutex<()>,
}

impl SecretStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path, lock: Mutex::new(()) }
    }

    pub fn get(&self, key: &str) -> CoreResult<Option<String>> {
        let _guard = self.lock.lock().expect("secrets lock");
        Ok(self.load()?.remove(key))
    }

    pub fn set(&self, key: &str, value: &str) -> CoreResult<()> {
        let _guard = self.lock.lock().expect("secrets lock");
        let mut all = self.load()?;
        all.insert(key.to_owned(), value.to_owned());
        self.save(&all)
    }

    pub fn remove(&self, key: &str) -> CoreResult<()> {
        let _guard = self.lock.lock().expect("secrets lock");
        let mut all = self.load()?;
        if all.remove(key).is_none() {
            return Ok(());
        }
        self.save(&all)
    }

    /// 이 접두어로 시작하는 값을 모두 지운다 (서버 삭제 등)
    pub fn remove_prefix(&self, prefix: &str) -> CoreResult<()> {
        let _guard = self.lock.lock().expect("secrets lock");
        let mut all = self.load()?;
        let before = all.len();
        all.retain(|k, _| !k.starts_with(prefix));
        if all.len() == before {
            return Ok(());
        }
        self.save(&all)
    }

    fn load(&self) -> CoreResult<BTreeMap<String, String>> {
        let raw = match std::fs::read(&self.path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(e) => return Err(CoreError::io(&self.path, e)),
        };
        let invalid = |message: &str| CoreError::InvalidFile { path: self.path.clone(), message: message.into() };
        let json = if let Some(body) = raw.strip_prefix(MAGIC_PROTECTED) {
            unprotect(body).ok_or_else(|| invalid("secrets cannot be decrypted by this user"))?
        } else if let Some(body) = raw.strip_prefix(MAGIC_PLAIN) {
            body.to_vec()
        } else {
            return Err(invalid("not a secrets file"));
        };
        serde_json::from_slice(&json).map_err(|_| invalid("secrets file is damaged"))
    }

    fn save(&self, all: &BTreeMap<String, String>) -> CoreResult<()> {
        let json = serde_json::to_vec(all).expect("secrets serialize");
        let mut out = Vec::new();
        match protect(&json) {
            Some(sealed) => {
                out.extend_from_slice(MAGIC_PROTECTED);
                out.extend_from_slice(&sealed);
            }
            None if cfg!(windows) => {
                return Err(CoreError::Internal("cannot encrypt secrets with the OS key store".into()));
            }
            None => {
                out.extend_from_slice(MAGIC_PLAIN);
                out.extend_from_slice(&json);
            }
        }
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| CoreError::io(parent, e))?;
        }
        write_atomic(&self.path, &out).map_err(|e| CoreError::io(&self.path, e))?;
        restrict(&self.path);
        Ok(())
    }
}

#[cfg(windows)]
fn protect(data: &[u8]) -> Option<Vec<u8>> {
    dpapi::run(data, true)
}

#[cfg(windows)]
fn unprotect(data: &[u8]) -> Option<Vec<u8>> {
    dpapi::run(data, false)
}

#[cfg(not(windows))]
fn protect(_data: &[u8]) -> Option<Vec<u8>> {
    None
}

#[cfg(not(windows))]
fn unprotect(_data: &[u8]) -> Option<Vec<u8>> {
    None
}

#[cfg(windows)]
fn restrict(_path: &Path) {
    // DPAPI 값은 다른 사용자가 읽어도 풀 수 없다
}

#[cfg(unix)]
fn restrict(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

#[cfg(not(any(windows, unix)))]
fn restrict(_path: &Path) {}

#[cfg(windows)]
mod dpapi {
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
    };

    fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr().cast_mut() }
    }

    /// `seal`이면 암호화, 아니면 복호화
    pub fn run(data: &[u8], seal: bool) -> Option<Vec<u8>> {
        let input = blob(data);
        let entropy = blob(super::ENTROPY);
        let mut output = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        // SAFETY: 입력 버퍼는 호출 동안 살아 있고, 출력은 OS가 할당해 아래에서 LocalFree로 돌려준다.
        let ok = unsafe {
            if seal {
                CryptProtectData(
                    &input,
                    std::ptr::null(),
                    &entropy,
                    std::ptr::null(),
                    std::ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut output,
                )
            } else {
                CryptUnprotectData(
                    &input,
                    std::ptr::null_mut(),
                    &entropy,
                    std::ptr::null(),
                    std::ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut output,
                )
            }
        };
        if ok == 0 || output.pbData.is_null() {
            return None;
        }
        // SAFETY: OS가 돌려준 버퍼와 길이
        let bytes = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) }.to_vec();
        unsafe { LocalFree(output.pbData.cast()) };
        Some(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_round_trip_and_are_not_plain_text_on_windows() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("secrets.bin");
        let store = SecretStore::new(path.clone());
        assert_eq!(store.get("a").unwrap(), None);
        store.set("discord/x/1", "https://discord.com/api/webhooks/1/secret-token").unwrap();
        store.set("discord/y/1", "other").unwrap();
        assert_eq!(store.get("discord/x/1").unwrap().as_deref(), Some("https://discord.com/api/webhooks/1/secret-token"));
        let raw = std::fs::read(&path).unwrap();
        if cfg!(windows) {
            assert!(raw.starts_with(MAGIC_PROTECTED));
            assert!(!raw.windows(12).any(|w| w == b"secret-token"));
        }
        store.remove_prefix("discord/x/").unwrap();
        assert_eq!(store.get("discord/x/1").unwrap(), None);
        assert_eq!(store.get("discord/y/1").unwrap().as_deref(), Some("other"));
    }

    #[test]
    fn a_damaged_file_is_an_error_not_empty() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("secrets.bin");
        std::fs::write(&path, b"DSESEC1\ngarbage").unwrap();
        assert!(SecretStore::new(path).get("a").is_err());
    }
}
