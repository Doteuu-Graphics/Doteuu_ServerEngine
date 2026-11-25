//! 백업 암호 설정 (M3-4, D-054)
//!
//! 암호 자체는 저장하지 않는다. 암호에서 만든 키와 소금만 비밀 저장소(`secrets.bin`, OS 보호)에 두어
//! 예약 업로드가 사람 없이 암호화할 수 있게 한다. 다른 기기에서 복원할 때는 암호가 있어야 한다.
//! 설정·확인·해제는 보안 권한(`Security`)이며 사람만 할 수 있다.

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::Engine;
use crate::{
    CoreError, CoreResult, Principal,
    authz::{Access, authorize},
    crypto::{self, BackupKey},
    util::now_rfc3339,
};

/// 비밀 저장소의 키 이름
const SECRET: &str = "backup/encryption";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupEncryptionStatus {
    pub configured: bool,
    pub set_at: Option<String>,
    pub min_password_chars: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetBackupPassword {
    pub password: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredKey {
    key: BackupKey,
    set_at: String,
}

impl Engine {
    pub fn backup_encryption(&self, who: &Principal) -> CoreResult<BackupEncryptionStatus> {
        authorize(who, Access::Read)?;
        let stored = self.stored_backup_key()?;
        Ok(BackupEncryptionStatus {
            configured: stored.is_some(),
            set_at: stored.map(|s| s.set_at),
            min_password_chars: crypto::MIN_PASSWORD_CHARS,
        })
    }

    /// 백업 암호를 정하거나 바꾼다. 바꾸면 이전에 암호화한 백업은 이전 암호로만 풀 수 있다.
    pub async fn set_backup_password(
        &self,
        who: &Principal,
        req: SetBackupPassword,
    ) -> CoreResult<BackupEncryptionStatus> {
        authorize(who, Access::Security)?;
        if !who.is_human() {
            return Err(CoreError::PermissionDenied);
        }
        crypto::validate_password(&req.password)?;
        let replaced = self.stored_backup_key()?.is_some();
        // Argon2id는 메모리 64MiB를 잠깐 쓰므로 작업자 스레드를 막지 않는다
        let key = tokio::task::spawn_blocking(move || BackupKey::create(&req.password))
            .await
            .map_err(|e| CoreError::Internal(format!("background job failed: {e}")))??;
        let stored = StoredKey { key, set_at: now_rfc3339() };
        let text = serde_json::to_string(&stored).map_err(|e| CoreError::Internal(e.to_string()))?;
        self.secrets.set(SECRET, &text)?;
        self.engine_admin_log(who, "backup.encryption", json!({ "action": if replaced { "change" } else { "set" } }));
        self.backup_encryption(who)
    }

    /// 입력한 암호가 지금 설정과 같은지 (잊지 않았는지 확인)
    pub async fn verify_backup_password(&self, who: &Principal, req: SetBackupPassword) -> CoreResult<bool> {
        authorize(who, Access::Security)?;
        if !who.is_human() {
            return Err(CoreError::PermissionDenied);
        }
        let Some(stored) = self.stored_backup_key()? else {
            return Err(CoreError::Conflict("no backup password is set".into()));
        };
        let (salt, params) = (stored.key.salt.clone(), stored.key.params);
        let candidate = tokio::task::spawn_blocking(move || BackupKey::derive(&req.password, &salt, params))
            .await
            .map_err(|e| CoreError::Internal(format!("background job failed: {e}")))??;
        Ok(candidate.matches(&stored.key))
    }

    pub fn clear_backup_password(&self, who: &Principal) -> CoreResult<BackupEncryptionStatus> {
        authorize(who, Access::Security)?;
        if !who.is_human() {
            return Err(CoreError::PermissionDenied);
        }
        self.secrets.remove_prefix(SECRET)?;
        self.engine_admin_log(who, "backup.encryption", json!({ "action": "clear" }));
        self.backup_encryption(who)
    }

    /// 업로드 암호화에 쓸 키 (M3-5·M3-6). 암호를 정하지 않았으면 없다.
    #[allow(dead_code)]
    pub(super) fn backup_key(&self) -> CoreResult<Option<BackupKey>> {
        Ok(self.stored_backup_key()?.map(|s| s.key))
    }

    fn stored_backup_key(&self) -> CoreResult<Option<StoredKey>> {
        let Some(text) = self.secrets.get(SECRET)? else {
            return Ok(None);
        };
        serde_json::from_str(&text).map(Some).map_err(|_| CoreError::InvalidFile {
            path: self.data_root.path().join("secrets.bin"),
            message: "the stored backup key is damaged".into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DataRoot, DataRootMode};

    #[tokio::test]
    async fn password_is_never_stored_in_plain_text() {
        let tmp = tempfile::tempdir().unwrap();
        let root = DataRoot::at(tmp.path().join("dse"), DataRootMode::Custom);
        let engine = Engine::open(root.clone()).unwrap();
        let who = Principal::LocalUi;
        assert!(!engine.backup_encryption(&who).unwrap().configured);
        assert!(engine
            .set_backup_password(&who, SetBackupPassword { password: "short".into() })
            .await
            .is_err());
        let password = "my backup secret 1234";
        let status = engine
            .set_backup_password(&who, SetBackupPassword { password: password.into() })
            .await
            .unwrap();
        assert!(status.configured && status.set_at.is_some());
        assert!(engine.verify_backup_password(&who, SetBackupPassword { password: password.into() }).await.unwrap());
        assert!(!engine
            .verify_backup_password(&who, SetBackupPassword { password: "my backup secret 1235".into() })
            .await
            .unwrap());

        // 데이터 폴더 어디에도 암호나 키가 평문으로 없다 (Windows는 OS 보호 저장소로 암호화)
        let key_hex = serde_json::to_value(engine.backup_key().unwrap().unwrap()).unwrap()["key"]
            .as_str()
            .unwrap()
            .to_owned();
        if cfg!(windows) {
            for entry in walk(root.path()) {
                let bytes = std::fs::read(&entry).unwrap();
                for needle in [password.as_bytes(), key_hex.as_bytes()] {
                    assert!(!bytes.windows(needle.len()).any(|w| w == needle), "{} leaks a secret", entry.display());
                }
            }
        }

        // 에이전트는 설정·확인·해제할 수 없다
        let agent = Principal::Agent { token_id: "t".into() };
        assert!(engine.set_backup_password(&agent, SetBackupPassword { password: password.into() }).await.is_err());
        assert!(engine.clear_backup_password(&agent).is_err());
        assert!(!engine.clear_backup_password(&who).unwrap().configured);
        assert!(engine.backup_key().unwrap().is_none());
    }

    fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            if entry.file_type().unwrap().is_dir() {
                out.extend(walk(&entry.path()));
            } else {
                out.push(entry.path());
            }
        }
        out
    }
}
