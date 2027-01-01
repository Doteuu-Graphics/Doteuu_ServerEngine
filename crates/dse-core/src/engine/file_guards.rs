//! 설정 파일 편집기에서 엔진이 맞추는 값 지키기
//!
//! - 엔진이 맞추는 값(네트워크 전달 설정·서버 목록, 공유 DB 접속, 프록시 Geyser 베드락 포트)은 편집기에서 바꾸지 못한다.
//!   바꾸면 다음 시작이나 다음 적용 때 엔진이 되돌리거나, 네트워크가 끊어진다.
//! - 비밀값(Velocity 전달 비밀값, DB 비밀번호)은 화면에 보내지 않고 [`MASK`]로 가린다. 저장할 때 원래 값을 되돌려 넣는다.
//!   지난 내용(기록)과 다른 서버에 함께 적용할 때도 가린 채로 다룬다.

use serde::Serialize;

use super::Engine;
use crate::{
    CoreError, CoreResult, InstanceId,
    instance::JavaSoftware,
    provision::{
        config_keys,
        network::{yaml_get, yaml_quote, yaml_set},
    },
};

/// 화면에 보내는 비밀값 자리
pub const MASK: &str = "엔진이 관리하는 비밀값";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardKind {
    /// 바꿀 수 없다
    Locked,
    /// 가리고, 바꿀 수 없다
    Secret,
    /// 가리지만, 새 값으로 바꿀 수는 있다 (엔진이 다시 쓰지 않는 비밀값)
    SecretReplaceable,
}

#[derive(Debug, Clone)]
pub struct Guard {
    pub key: Vec<String>,
    pub kind: GuardKind,
    /// 화면에 보여 줄 이유 (어디서 바꾸는지)
    pub why: &'static str,
}

impl Guard {
    pub fn locked<S: AsRef<str>>(key: &[S], why: &'static str) -> Self {
        Self { key: key.iter().map(|k| k.as_ref().to_owned()).collect(), kind: GuardKind::Locked, why }
    }
    pub fn secret<S: AsRef<str>>(key: &[S], why: &'static str) -> Self {
        Self { kind: GuardKind::Secret, ..Self::locked(key, why) }
    }
    fn is_secret(&self) -> bool {
        self.kind != GuardKind::Locked
    }
}

/// 화면에 알리는 지키는 값
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuardedKey {
    pub key: String,
    pub secret: bool,
    /// 여기서 바꿀 수 없다
    pub locked: bool,
    pub why: String,
}

pub fn describe(guards: &[Guard]) -> Vec<GuardedKey> {
    guards
        .iter()
        .map(|g| GuardedKey {
            key: g.key.join("."),
            secret: g.is_secret(),
            locked: g.kind != GuardKind::SecretReplaceable,
            why: g.why.to_owned(),
        })
        .collect()
}

fn is_toml(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".toml")
}

fn is_yaml(path: &str) -> bool {
    config_keys::format_of(path) == Some(config_keys::Format::Yaml)
}

/// 글자 값 읽기·바꾸기 (yml은 지금까지처럼, 나머지는 형식에 맞춰)
fn get(path: &str, text: &str, key: &[String]) -> Option<String> {
    if is_yaml(path) { yaml_get(text, &key.iter().map(String::as_str).collect::<Vec<_>>()) } else { config_keys::get(path, text, key) }
}

fn set(path: &str, text: &str, key: &[String], value: &str) -> Option<String> {
    if is_yaml(path) { yaml_set(text, &key.iter().map(String::as_str).collect::<Vec<_>>(), &yaml_quote(value), path).ok() } else { config_keys::set(path, text, key, value) }
}

/// 비교용 값 (없으면 None). toml은 값을 정규화한 글자로, yml은 따옴표를 뺀 스칼라로.
fn value_of(path: &str, text: &str, key: &[String]) -> Option<String> {
    if is_toml(path) {
        let table: toml::Table = toml::from_str(text).ok()?;
        let (last, parents) = key.split_last()?;
        let mut t = &table;
        for p in parents {
            t = t.get(p)?.as_table()?;
        }
        return t.get(last).map(ToString::to_string);
    }
    get(path, text, key)
}

/// 비밀값을 가린다 (화면·기록·비교용)
pub fn mask(path: &str, text: &str, guards: &[Guard]) -> String {
    let mut out = text.to_owned();
    for g in guards.iter().filter(|g| g.is_secret()) {
        if get(path, &out, &g.key).is_some()
            && let Some(t) = set(path, &out, &g.key, MASK)
        {
            out = t;
        }
    }
    out
}

/// 화면에서 고친 내용(가린 채)을 확인하고, 가린 비밀값을 `current`(디스크의 지금 내용)에서 되돌려 넣는다
pub fn restore(path: &str, current: &str, edited: &str, guards: &[Guard]) -> CoreResult<String> {
    let shown = mask(path, current, guards);
    let mut out = edited.to_owned();
    let refuse = |g: &Guard| CoreError::InvalidInput(format!("{} is set by the engine and cannot be changed here", g.key.join(".")));
    for g in guards {
        let before = value_of(path, &shown, &g.key);
        let after = value_of(path, edited, &g.key);
        if g.kind == GuardKind::Locked {
            if before != after {
                return Err(refuse(g));
            }
            continue;
        }
        if get(path, edited, &g.key).as_deref() == Some(MASK) {
            let real = get(path, current, &g.key).ok_or_else(|| refuse(g))?;
            out = set(path, &out, &g.key, &real).ok_or_else(|| refuse(g))?;
        } else if g.kind == GuardKind::Secret && before != after {
            return Err(refuse(g));
        }
    }
    Ok(out)
}

impl Engine {
    /// 이 서버의 이 파일에서 엔진이 맞추는 값
    pub(super) fn file_guards(&self, id: &InstanceId, path: &str) -> Vec<Guard> {
        let (in_network, software) = {
            let instances = self.instances.read().expect("instances lock");
            let Some(r) = instances.get(id) else { return Vec::new() };
            (r.manifest.network.is_some(), r.manifest.source.software)
        };
        const NETWORK: &str = "네트워크 연결 (엔진이 맞춰요)";
        let mut out = Vec::new();
        match path {
            "config/paper-global.yml" => {
                let secret = ["proxies", "velocity", "secret"];
                if in_network {
                    out.push(Guard::locked(&["proxies", "velocity", "enabled"], NETWORK));
                    out.push(Guard::locked(&["proxies", "velocity", "online-mode"], NETWORK));
                    out.push(Guard::secret(&secret, NETWORK));
                } else {
                    out.push(Guard {
                        key: secret.map(str::to_owned).to_vec(),
                        kind: GuardKind::SecretReplaceable,
                        why: "Velocity 전달 비밀값 (가려 두었어요. 새 값을 넣으면 바뀌어요)",
                    });
                }
            }
            "velocity.toml" => {
                // 엔진이 --port로 띄우고 시작할 때마다 bind 포트를 맞춘다
                out.push(Guard::locked(&["bind"], "외부 접속 화면 (포트는 엔진이 맞춰요)"));
                if in_network {
                    out.push(Guard::locked(&["player-info-forwarding-mode"], NETWORK));
                    out.push(Guard::locked(&["forwarding-secret-file"], NETWORK));
                    out.push(Guard::locked(&["servers"], NETWORK));
                }
            }
            "plugins/Geyser-Velocity/config.yml" if software == Some(JavaSoftware::Velocity) => {
                out.push(Guard::locked(&["bedrock", "port"], "외부 접속 화면 (포트를 엔진이 맞춰요)"));
            }
            _ => {}
        }
        out.extend(self.db_link_guards(id, path, in_network));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAPER: &str = "proxies:\n  velocity:\n    enabled: true\n    online-mode: true\n    secret: 'abc123'\nchunk-loading: 4\n";

    fn guards() -> Vec<Guard> {
        vec![
            Guard::locked(&["proxies", "velocity", "enabled"], "n"),
            Guard::secret(&["proxies", "velocity", "secret"], "n"),
        ]
    }

    #[test]
    fn secrets_are_masked_and_put_back() {
        let shown = mask("config/paper-global.yml", PAPER, &guards());
        assert!(!shown.contains("abc123"));
        assert!(shown.contains(MASK));
        let edited = shown.replace("chunk-loading: 4", "chunk-loading: 8");
        let saved = restore("config/paper-global.yml", PAPER, &edited, &guards()).unwrap();
        assert!(saved.contains("secret: 'abc123'"));
        assert!(saved.contains("chunk-loading: 8"));
    }

    #[test]
    fn engine_values_cannot_be_changed() {
        let shown = mask("config/paper-global.yml", PAPER, &guards());
        let off = shown.replace("enabled: true", "enabled: false");
        assert!(restore("config/paper-global.yml", PAPER, &off, &guards()).is_err());
        let other = shown.replace(MASK, "guess");
        assert!(restore("config/paper-global.yml", PAPER, &other, &guards()).is_err());
    }

    #[test]
    fn a_replaceable_secret_takes_a_new_value() {
        let g = vec![Guard { key: ["proxies", "velocity", "secret"].map(str::to_owned).to_vec(), kind: GuardKind::SecretReplaceable, why: "s" }];
        let shown = mask("config/paper-global.yml", PAPER, &g);
        let saved = restore("config/paper-global.yml", PAPER, &shown.replace(MASK, "fresh"), &g).unwrap();
        assert!(saved.contains("fresh") && !saved.contains("abc123"));
    }

    #[test]
    fn toml_tables_are_compared_by_value() {
        let text = "bind = \"0.0.0.0:25565\"\n[servers]\nlobby = \"127.0.0.1:19400\"\ntry = [\"lobby\"]\n";
        let g = vec![Guard::locked(&["servers"], "n")];
        let comment = text.replace("[servers]", "# my note\n[servers]").replace("25565", "25577");
        assert!(restore("velocity.toml", text, &comment, &g).is_ok());
        let moved = text.replace("19400", "19401");
        assert!(restore("velocity.toml", text, &moved, &g).is_err());
    }
}
