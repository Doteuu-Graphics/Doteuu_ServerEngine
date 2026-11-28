//! 서버 설정(`server.properties`) 조회·저장 (M2-2, D-024)
//!
//! 주석·순서·엔진이 모르는 항목을 보존한다. 파일이 그사이 바뀌었으면 덮어쓰지 않는다.
//! 포트·외부 공개는 외부 접속 기능(`Access::Security`)으로만 바뀐다.

use std::{collections::BTreeMap, path::PathBuf};

use serde::{Deserialize, Serialize};

use super::Engine;
use crate::{
    CoreError, CoreResult, InstanceId, Principal,
    authz::{Access, authorize},
    instance::{INSTANCE_FILE, SERVER_DIR, ServerKind},
    provision::{
        properties,
        settings::{self, SettingEntry},
    },
    util::write_atomic,
};

/// 설정 화면에 필요한 내용
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerProperties {
    /// 파일 내용의 지문. 저장할 때 돌려보내 그사이 바뀌지 않았는지 확인한다.
    pub revision: String,
    pub raw: String,
    pub settings: Vec<SettingEntry>,
    /// 실행 중인 서버가 시작할 때와 파일 내용이 다름 (재시작해야 적용)
    pub restart_required: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProperties {
    pub revision: String,
    pub values: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdatePropertiesRaw {
    pub revision: String,
    pub raw: String,
}

/// 값이 달라진 항목의 이름. 값은 로그에 남기지 않는다.
fn changed_keys(previous: &str, next: &str) -> Vec<String> {
    let before: BTreeMap<&str, &str> = properties::entries(previous).rev().collect();
    let after: BTreeMap<&str, &str> = properties::entries(next).rev().collect();
    before
        .keys()
        .chain(after.keys())
        .copied()
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .filter(|key| before.get(key) != after.get(key))
        .map(str::to_owned)
        .collect()
}

impl Engine {
    pub fn server_properties(&self, who: &Principal, id: &InstanceId) -> CoreResult<ServerProperties> {
        authorize(who, Access::Read)?;
        self.settings_kind(id)?;
        let (_, text, revision) = self.read_server_properties(id)?;
        Ok(self.properties_view(id, text, revision))
    }

    /// 항목 편집 저장. 바뀐 항목의 값만 그 줄에서 교체한다.
    pub async fn update_server_properties(
        &self,
        who: &Principal,
        id: &InstanceId,
        req: UpdateProperties,
    ) -> CoreResult<ServerProperties> {
        authorize(who, Access::Manage)?;
        let kind = self.settings_kind(id)?;
        let _guard = self.external_ops.lock().await;
        let (path, text, revision) = self.read_server_properties(id)?;
        ensure_revision(&req.revision, &revision)?;

        let current: BTreeMap<&str, &str> = properties::entries(&text).rev().collect();
        let mut changes: Vec<(&str, String)> = Vec::new();
        for (key, value) in &req.values {
            let Some(old) = current.get(key.as_str()) else {
                return Err(CoreError::InvalidInput(format!("unknown setting: {key}")));
            };
            // 가린 비밀 값을 그대로 돌려보낸 것은 바꾸지 않은 것이다
            if value == settings::HIDDEN_VALUE {
                continue;
            }
            if old != value {
                settings::validate_change_for(kind, key, value)?;
                changes.push((key, value.clone()));
            }
        }
        if changes.is_empty() {
            return Ok(self.properties_view(id, text, revision));
        }
        let next = properties::apply(&text, &changes);
        self.commit_properties(who, id, &path, &text, next)
    }

    /// 원문 저장. 보호 항목이 바뀌면 거부한다.
    pub async fn update_server_properties_raw(
        &self,
        who: &Principal,
        id: &InstanceId,
        req: UpdatePropertiesRaw,
    ) -> CoreResult<ServerProperties> {
        authorize(who, Access::Manage)?;
        let kind = self.settings_kind(id)?;
        let _guard = self.external_ops.lock().await;
        let (path, text, revision) = self.read_server_properties(id)?;
        ensure_revision(&req.revision, &revision)?;

        let next = settings::restore_secrets(kind, &text, &properties::with_newlines_of(&req.raw, &text));
        settings::validate_raw_for(kind, &text, &next)?;
        if next == text {
            return Ok(self.properties_view(id, text, revision));
        }
        self.commit_properties(who, id, &path, &text, next)
    }

    /// 설정 편집기를 쓸 수 있는 서버의 종류 (프록시는 `server.properties`가 없다)
    fn settings_kind(&self, id: &InstanceId) -> CoreResult<ServerKind> {
        let instances = self.instances.read().expect("instances lock");
        let record = instances
            .get(id)
            .ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?;
        if record.manifest.source.software.is_some_and(|s| s.is_proxy()) {
            return Err(CoreError::Unsupported("a proxy is configured in velocity.toml".into()));
        }
        Ok(record.manifest.kind)
    }

    pub(super) fn ensure_bedrock(&self, id: &InstanceId) -> CoreResult<()> {
        let instances = self.instances.read().expect("instances lock");
        let record = instances
            .get(id)
            .ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?;
        if record.manifest.kind == ServerKind::Bedrock {
            Ok(())
        } else {
            // 자바 서버는 M6-b·M6-c에서 연다
            Err(CoreError::Unsupported("not available for Java servers yet".into()))
        }
    }

    pub(super) fn read_server_properties(&self, id: &InstanceId) -> CoreResult<(PathBuf, String, String)> {
        let path = self.instance_dir(id).join(SERVER_DIR).join("server.properties");
        let bytes = std::fs::read(&path).map_err(|e| CoreError::io(&path, e))?;
        let revision = properties::revision(&bytes);
        let text = String::from_utf8(bytes).map_err(|_| CoreError::InvalidFile {
            path: path.clone(),
            message: "server.properties is not UTF-8".into(),
        })?;
        Ok((path, text, revision))
    }

    fn commit_properties(
        &self,
        who: &Principal,
        id: &InstanceId,
        path: &std::path::Path,
        previous: &str,
        next: String,
    ) -> CoreResult<ServerProperties> {
        write_atomic(path, next.as_bytes()).map_err(|e| CoreError::io(path, e))?;
        self.admin_log(
            who,
            id,
            "settings.update",
            serde_json::json!({ "keys": changed_keys(previous, &next) }),
        );

        // 게임에 보이는 서버 이름과 앱의 서버 이름을 맞춘다
        let new_name = properties::get(&next, "server-name");
        if let Some(name) = new_name
            && new_name != properties::get(previous, "server-name")
        {
            let mut instances = self.instances.write().expect("instances lock");
            if let Some(record) = instances.get_mut(id) {
                let mut manifest = record.manifest.clone();
                manifest.name = name.to_owned();
                manifest.save(&self.instance_dir(id).join(INSTANCE_FILE))?;
                record.manifest = manifest;
            }
        }
        let revision = properties::revision(next.as_bytes());
        Ok(self.properties_view(id, next, revision))
    }

    pub(super) fn properties_view(&self, id: &InstanceId, raw: String, revision: String) -> ServerProperties {
        let runtime = self.runtimes.lock().expect("runtimes lock").get(id).cloned();
        let restart_required = runtime.is_some_and(|r| {
            r.is_active() && r.snapshot().settings_revision.is_some_and(|started| started != revision)
        });
        let kind = self
            .instances
            .read()
            .expect("instances lock")
            .get(id)
            .map_or(ServerKind::Bedrock, |r| r.manifest.kind);
        ServerProperties {
            settings: settings::describe_for(kind, &raw),
            revision,
            // 비밀 값(RCON 비밀번호 등)은 화면·API에 보내지 않는다
            raw: settings::redact(kind, &raw),
            restart_required,
        }
    }
}

fn ensure_revision(sent: &str, current: &str) -> CoreResult<()> {
    if sent == current {
        Ok(())
    } else {
        Err(CoreError::Conflict("server.properties changed; reload and try again".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        DataRoot, DataRootMode,
        instance::{Channel, InstanceManifest, Source, SourceType},
    };

    const SAMPLE: &str = "server-name=old\r\n# keep me\r\ngamemode=survival\r\n\r\nserver-port=19233\r\nallow-list=false\r\nfuture-option=1\r\n";

    fn engine() -> (tempfile::TempDir, Engine, InstanceId) {
        let tmp = tempfile::tempdir().unwrap();
        let root = DataRoot::at(tmp.path().join("dse"), DataRootMode::Custom);
        root.ensure_layout().unwrap();
        let manifest = InstanceManifest::new(
            "old",
            ServerKind::Bedrock,
            Source {
                source_type: SourceType::Vanilla,
                channel: Some(Channel::Release),
                version: Some("1.0.0".into()),
                software: None,
                build: None,
            },
        )
        .unwrap();
        let dir = root.instances_dir().join(manifest.id.as_str());
        std::fs::create_dir_all(dir.join(SERVER_DIR)).unwrap();
        manifest.save(&dir.join(INSTANCE_FILE)).unwrap();
        std::fs::write(dir.join(SERVER_DIR).join("server.properties"), SAMPLE).unwrap();
        let id = manifest.id.clone();
        (tmp, Engine::open(root).unwrap(), id)
    }

    fn values(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }

    #[tokio::test]
    async fn form_save_keeps_file_structure_and_syncs_name() {
        let (_tmp, engine, id) = engine();
        let who = Principal::LocalUi;
        let view = engine.server_properties(&who, &id).unwrap();
        let saved = engine
            .update_server_properties(
                &who,
                &id,
                UpdateProperties {
                    revision: view.revision,
                    values: values(&[("gamemode", "creative"), ("server-name", "새 이름")]),
                },
            )
            .await
            .unwrap();
        assert_eq!(
            saved.raw,
            "server-name=새 이름\r\n# keep me\r\ngamemode=creative\r\n\r\nserver-port=19233\r\nallow-list=false\r\nfuture-option=1\r\n"
        );
        assert_eq!(engine.get_instance(&who, &id).unwrap().name, "새 이름");
    }

    #[tokio::test]
    async fn stale_revision_is_rejected() {
        let (_tmp, engine, id) = engine();
        let who = Principal::LocalUi;
        let view = engine.server_properties(&who, &id).unwrap();
        let path = engine.instance_dir(&id).join(SERVER_DIR).join("server.properties");
        std::fs::write(&path, format!("{SAMPLE}# edited elsewhere\r\n")).unwrap();
        let r = engine
            .update_server_properties(
                &who,
                &id,
                UpdateProperties { revision: view.revision, values: values(&[("gamemode", "creative")]) },
            )
            .await;
        assert!(matches!(r, Err(CoreError::Conflict(_))));
        assert!(std::fs::read_to_string(&path).unwrap().contains("edited elsewhere"));
    }

    #[tokio::test]
    async fn protected_and_unknown_keys_change_nothing() {
        let (_tmp, engine, id) = engine();
        let who = Principal::LocalUi;
        for pairs in [
            &[("server-port", "25580")][..],
            &[("gamemode", "creative"), ("allow-list", "true")][..],
            &[("new-key", "1")][..],
        ] {
            let revision = engine.server_properties(&who, &id).unwrap().revision;
            let r = engine
                .update_server_properties(&who, &id, UpdateProperties { revision, values: values(pairs) })
                .await;
            assert!(matches!(r, Err(CoreError::InvalidInput(_))), "{pairs:?}");
        }
        assert_eq!(engine.server_properties(&who, &id).unwrap().raw, SAMPLE);
    }

    #[tokio::test]
    async fn raw_save_keeps_line_endings_and_blocks_protected_changes() {
        let (_tmp, engine, id) = engine();
        let who = Principal::LocalUi;
        let view = engine.server_properties(&who, &id).unwrap();
        // 브라우저 입력창은 줄바꿈을 \n으로 보낸다
        let edited = view.raw.replace("\r\n", "\n").replace("# keep me", "# my note");
        let saved = engine
            .update_server_properties_raw(&who, &id, UpdatePropertiesRaw { revision: view.revision, raw: edited })
            .await
            .unwrap();
        assert_eq!(saved.raw, SAMPLE.replace("# keep me", "# my note"));

        let bad = saved.raw.replace("server-port=19233", "server-port=25580");
        let r = engine
            .update_server_properties_raw(&who, &id, UpdatePropertiesRaw { revision: saved.revision, raw: bad })
            .await;
        assert!(matches!(r, Err(CoreError::InvalidInput(_))));
    }

    #[tokio::test]
    async fn agents_cannot_edit_settings() {
        let (_tmp, engine, id) = engine();
        let view = engine.server_properties(&Principal::LocalUi, &id).unwrap();
        let agent = Principal::Agent { token_id: "t".into() };
        let r = engine
            .update_server_properties(
                &agent,
                &id,
                UpdateProperties { revision: view.revision, values: values(&[("gamemode", "creative")]) },
            )
            .await;
        assert!(matches!(r, Err(CoreError::PermissionDenied)));
    }
}
