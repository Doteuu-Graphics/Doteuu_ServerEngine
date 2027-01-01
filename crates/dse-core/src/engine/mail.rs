//! 메일 (Doteuu_Core `SERVER_ADDONS.md` §3)
//!
//! 엔진은 보낼 메일을 `<서버 폴더>/dot/mail/outbox/`에 파일로 놓기만 한다. 서버 안의 도트 메일 모드가 가져가
//! 메일함에 넣고, 접속자에게 알리고, 아이템을 준다. 서버가 꺼져 있으면 다음에 켜질 때 전해진다.
//! 아이템 목록은 서버가 켜질 때 모드가 적어 둔 것이라 설치된 모드의 아이템까지 모두 있다.

use std::{
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Engine,
    maintenance::{AddonState, DOT_DIR, read_json, write_json},
};
use crate::{
    CoreError, CoreResult, InstanceId, Principal,
    authz::{Access, authorize},
    instance::SERVER_DIR,
    maintenance::{clean_text, is_player_name, utc},
    util::new_ulid,
};

const MAX_TITLE: usize = 60;
const MAX_BODY: usize = 2000;
const MAX_FROM: usize = 40;
const MAX_ITEMS: usize = 27;
const MAX_COUNT: u32 = 6400;
const MAX_NAMES: usize = 200;
/// 가져가지 않은 메일이 이보다 많으면 더 쌓지 않는다
const MAX_WAITING: usize = 100;
const MAX_STATE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_ITEMS_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MailItem {
    pub id: String,
    pub count: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MailTo {
    #[serde(default)]
    pub all: bool,
    #[serde(default)]
    pub names: Vec<String>,
}

/// 보낸 메일 (모드의 `state.json`) 또는 아직 가져가지 않은 메일
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MailEntry {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub from: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub to: MailTo,
    #[serde(default)]
    pub items: Vec<MailItem>,
    #[serde(default)]
    pub sent_at: Option<String>,
    #[serde(default)]
    pub expires_at: Option<String>,
    /// 읽은 사람 수
    #[serde(default)]
    pub read: u32,
    /// 아이템을 받은 사람 수
    #[serde(default)]
    pub claimed: u32,
    #[serde(default)]
    pub cancelled: bool,
    /// 서버가 아직 가져가지 않았다
    #[serde(default)]
    pub waiting: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FailedMail {
    pub id: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub at: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MailView {
    pub addon: AddonState,
    /// 가장 새것부터
    pub mails: Vec<MailEntry>,
    pub failed: Vec<FailedMail>,
    /// 아이템 목록이 있다 (모드를 넣고 서버를 한 번 켰다)
    pub has_items: bool,
}

/// 이 서버에 있는 아이템
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameItem {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub name_en: String,
    #[serde(default)]
    pub source: String,
    #[serde(default = "one")]
    pub max_count: u32,
}

fn one() -> u32 {
    1
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendMail {
    #[serde(default)]
    pub from: String,
    pub title: String,
    #[serde(default)]
    pub body: String,
    pub to: MailTo,
    #[serde(default)]
    pub items: Vec<MailItem>,
    /// 며칠 뒤 사라질지. 없으면 사라지지 않는다
    #[serde(default)]
    pub expires_days: Option<u32>,
}

fn bad<T>(message: &str) -> CoreResult<T> {
    Err(CoreError::InvalidInput(message.into()))
}

/// 한 줄 글 (줄바꿈도 빈칸으로)
fn line(text: &str, max: usize, what: &str) -> CoreResult<String> {
    let text = clean_text(text).split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() > max { bad(&format!("the {what} is too long")) } else { Ok(text) }
}

fn is_item_id(id: &str) -> bool {
    let part = |s: &str, slash: bool| !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b) || (slash && b == b'/'));
    id.len() <= 256 && id.split_once(':').is_some_and(|(ns, path)| part(ns, false) && part(path, true))
}

/// 메일 파일을 다시 읽을 때도 쓰는 id (밖에서 온 글자를 경로에 넣지 않는다)
fn is_mail_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

impl SendMail {
    /// 확인하고 명세의 파일 내용으로 만든다
    fn document(self, id: &str, now: u64, known: Option<&[GameItem]>) -> CoreResult<Value> {
        let title = line(&self.title, MAX_TITLE, "title")?;
        if title.is_empty() {
            return bad("the mail needs a title");
        }
        let from = line(&self.from, MAX_FROM, "sender name")?;
        let body = clean_text(&self.body);
        if body.chars().count() > MAX_BODY {
            return bad("the body is too long");
        }
        let mut names: Vec<String> = Vec::new();
        if !self.to.all {
            for name in self.to.names.iter().map(|n| n.trim()).filter(|n| !n.is_empty()) {
                if !is_player_name(name) {
                    return bad("a player name has letters, digits and _ only");
                }
                if !names.iter().any(|n| n.eq_ignore_ascii_case(name)) {
                    names.push(name.to_owned());
                }
            }
            if names.is_empty() {
                return bad("choose who gets the mail");
            }
            if names.len() > MAX_NAMES {
                return bad("too many players for one mail");
            }
        }
        if self.items.len() > MAX_ITEMS {
            return bad("at most 27 kinds of items");
        }
        for item in &self.items {
            if !(1..=MAX_COUNT).contains(&item.count) {
                return bad("an item count is 1 to 6400");
            }
            if !is_item_id(&item.id) || known.is_some_and(|k| !k.iter().any(|g| g.id == item.id)) {
                return Err(CoreError::InvalidInput(format!("unknown item: {}", item.id.chars().take(100).collect::<String>())));
            }
        }
        if !self.items.is_empty() && known.is_none() {
            return bad("the item list is not there yet");
        }
        if self.expires_days.is_some_and(|d| !(1..=3650).contains(&d)) {
            return bad("a mail expires after 1 to 3650 days");
        }
        Ok(json!({
            "schemaVersion": 1,
            "id": id,
            "action": "send",
            "from": if from.is_empty() { "운영팀".to_owned() } else { from },
            "title": title,
            "body": body,
            "to": { "all": self.to.all, "names": names },
            "items": self.items,
            "sentAt": utc(now),
            "expiresAt": self.expires_days.map(|d| utc(now + u64::from(d) * 86_400)),
        }))
    }
}

/// 배열 안에서 읽을 수 있는 것만
fn list<T: serde::de::DeserializeOwned>(value: Option<&Value>, key: &str) -> Vec<T> {
    value.and_then(|v| v.get(key)).and_then(Value::as_array).into_iter().flatten().filter_map(|v| serde_json::from_value(v.clone()).ok()).collect()
}

impl Engine {
    fn mail_file(&self, id: &InstanceId, name: &str) -> PathBuf {
        self.instance_dir(id).join(SERVER_DIR).join(DOT_DIR).join(name)
    }

    fn outbox(&self, id: &InstanceId) -> PathBuf {
        self.mail_file(id, "mail/outbox")
    }

    pub fn mail(&self, who: &Principal, id: &InstanceId) -> CoreResult<MailView> {
        authorize(who, Access::Read)?;
        let software = self.java_software(id)?;
        let state = read_json(&self.mail_file(id, "mail/state.json"), MAX_STATE_BYTES);
        let mut mails: Vec<MailEntry> = list(state.as_ref(), "mails");
        let mut cancelling = Vec::new();
        for entry in std::fs::read_dir(self.outbox(id)).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(mail) = name.strip_suffix(".cancel.json") {
                cancelling.push(mail.to_owned());
            } else if name.ends_with(".json")
                && let Some(mut m) = read_json(&entry.path(), 1024 * 1024).and_then(|v| serde_json::from_value::<MailEntry>(v).ok())
                && !mails.iter().any(|o| o.id == m.id)
            {
                m.waiting = true;
                mails.push(m);
            }
        }
        for m in &mut mails {
            m.cancelled |= cancelling.contains(&m.id);
        }
        mails.sort_by(|a, b| b.sent_at.cmp(&a.sent_at));
        Ok(MailView {
            addon: self.addon_state(id, software, "dot-mail", "mail/state.json"),
            mails,
            failed: list(state.as_ref(), "failed"),
            has_items: self.mail_file(id, "items.json").is_file(),
        })
    }

    fn game_items(&self, id: &InstanceId) -> Option<Vec<GameItem>> {
        let items = list(Some(&read_json(&self.mail_file(id, "items.json"), MAX_ITEMS_BYTES)?), "items");
        (!items.is_empty()).then_some(items)
    }

    /// 이 서버의 아이템 목록 (게임과 설치된 모드 모두)
    pub fn mail_items(&self, who: &Principal, id: &InstanceId) -> CoreResult<Vec<GameItem>> {
        authorize(who, Access::Read)?;
        self.java_software(id)?;
        Ok(self.game_items(id).unwrap_or_default())
    }

    pub fn send_mail(&self, who: &Principal, id: &InstanceId, req: SendMail) -> CoreResult<MailView> {
        authorize(who, Access::Manage)?;
        if self.java_software(id)?.is_proxy() {
            return Err(CoreError::Unsupported("a proxy has no mailboxes; send from a server behind it".into()));
        }
        let waiting = std::fs::read_dir(self.outbox(id)).into_iter().flatten().count();
        if waiting >= MAX_WAITING {
            return Err(CoreError::Conflict("too many mails are waiting for the server to start".into()));
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let mail = new_ulid().to_ascii_lowercase();
        let doc = req.document(&mail, now, self.game_items(id).as_deref())?;
        write_json(&self.outbox(id).join(format!("{mail}.json")), &doc)?;
        self.admin_log(
            who,
            id,
            "mail.send",
            json!({ "title": doc["title"], "all": doc["to"]["all"], "names": doc["to"]["names"], "items": doc["items"] }),
        );
        self.mail(who, id)
    }

    /// 메일을 거둔다. 이미 받은 아이템은 그대로 둔다.
    pub fn cancel_mail(&self, who: &Principal, id: &InstanceId, mail: &str) -> CoreResult<MailView> {
        authorize(who, Access::Manage)?;
        let current = self.mail(who, id)?;
        let Some(entry) = current.mails.iter().find(|m| m.id == mail && is_mail_id(mail)) else {
            return bad("no such mail");
        };
        // 서버가 아직 가져가지 않은 것도 그사이 가져갔을 수 있어 거두기 요청을 늘 남긴다
        write_json(&self.outbox(id).join(format!("{mail}.cancel.json")), &json!({ "schemaVersion": 1, "id": mail, "action": "cancel" }))?;
        if entry.waiting {
            let path = self.outbox(id).join(format!("{mail}.json"));
            // 켜진 서버는 지우기 직전에 이미 읽었을 수 있다. 그때는 거두기 요청을 남겨 모드가 치우게 한다
            if std::fs::remove_file(&path).is_ok() && !path.exists() && !self.runtime(id).is_active() {
                let _ = std::fs::remove_file(self.outbox(id).join(format!("{mail}.cancel.json")));
            }
        }
        self.admin_log(who, id, "mail.cancel", json!({ "title": entry.title }));
        self.mail(who, id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DataRoot, DataRootMode, instance::{INSTANCE_FILE, InstanceManifest, ServerKind}};

    fn request(items: &[(&str, u32)]) -> SendMail {
        SendMail {
            from: String::new(),
            title: " 새해\n선물 ".into(),
            body: "모두 §c새해 복 많이 받으세요!\r\n고마워요".into(),
            to: MailTo { all: true, names: vec![] },
            items: items.iter().map(|(id, count)| MailItem { id: (*id).into(), count: *count }).collect(),
            expires_days: Some(30),
        }
    }

    #[test]
    fn mails_wait_as_files_and_come_back_as_sent() {
        let dir = tempfile::tempdir().unwrap();
        let source = toml::from_str("type = \"vanilla\"\nversion = \"1.21.1\"\nsoftware = \"fabric\"").unwrap();
        let m = InstanceManifest::new("메일 서버", ServerKind::Java, source).unwrap();
        let home = dir.path().join("instances").join(m.id.as_str());
        std::fs::create_dir_all(home.join("server")).unwrap();
        m.save(&home.join(INSTANCE_FILE)).unwrap();
        let engine = Engine::open(DataRoot::at(dir.path(), DataRootMode::Custom)).unwrap();
        let (who, id) = (Principal::LocalUi, m.id);

        // 아이템 목록이 없으면 글만 보낼 수 있다
        assert!(engine.send_mail(&who, &id, request(&[("minecraft:diamond", 1)])).is_err());
        let dot = home.join("server/dot");
        write_json(
            &dot.join("items.json"),
            &json!({ "schemaVersion": 1, "items": [{ "id": "minecraft:diamond", "name": "다이아몬드", "nameEn": "Diamond", "source": "Minecraft", "maxCount": 64 }, { "id": "cobblemon:poke_ball", "name": "몬스터볼" }, { "name": "broken" }] }),
        )
        .unwrap();
        assert_eq!(engine.mail_items(&who, &id).unwrap().len(), 2);
        assert!(engine.send_mail(&who, &id, request(&[("foo:bar", 1)])).is_err());
        assert!(engine.send_mail(&who, &id, request(&[("minecraft:diamond", 6401)])).is_err());

        let view = engine.send_mail(&who, &id, request(&[("cobblemon:poke_ball", 100)])).unwrap();
        assert!(view.has_items && view.mails[0].waiting && !view.addon.installed);
        assert_eq!((view.mails[0].title.as_str(), view.mails[0].from.as_str()), ("새해 선물", "운영팀"));
        assert_eq!(view.mails[0].body, "모두 c새해 복 많이 받으세요!\n고마워요");
        let mail = view.mails[0].id.clone();
        let outbox = dot.join("mail/outbox");
        let sent: Value = serde_json::from_slice(&std::fs::read(outbox.join(format!("{mail}.json"))).unwrap()).unwrap();
        assert_eq!((sent["action"].as_str(), sent["items"][0]["count"].as_u64()), (Some("send"), Some(100)));

        // 모드가 가져가 메일함에 넣은 뒤
        std::fs::remove_file(outbox.join(format!("{mail}.json"))).unwrap();
        let mut taken = sent.clone();
        taken["read"] = json!(3);
        write_json(&dot.join("mail/state.json"), &json!({ "schemaVersion": 1, "version": "0.1.0", "mails": [taken], "failed": [{ "id": "x", "reason": "unknown item" }] })).unwrap();
        let view = engine.mail(&who, &id).unwrap();
        assert!(!view.mails[0].waiting && view.mails[0].read == 3 && view.failed.len() == 1);

        assert!(engine.cancel_mail(&who, &id, "../../x").is_err());
        assert!(engine.cancel_mail(&who, &id, &mail).unwrap().mails[0].cancelled);
        assert!(outbox.join(format!("{mail}.cancel.json")).is_file());

        // 아직 가져가지 않은 메일은 파일만 지운다
        let view = engine.send_mail(&who, &id, SendMail { to: MailTo { all: false, names: vec!["Steve".into(), "steve".into()] }, ..request(&[]) }).unwrap();
        let waiting = view.mails.iter().find(|m| m.waiting).unwrap().clone();
        assert_eq!(waiting.to.names, ["Steve"]);
        let view = engine.cancel_mail(&who, &id, &waiting.id).unwrap();
        assert_eq!(view.mails.len(), 1);
        assert_eq!(std::fs::read_dir(&outbox).unwrap().count(), 1);
    }

    #[test]
    fn wrong_mails_are_refused() {
        let ok = |m: SendMail| m.document("m1", 0, Some(&[])).is_ok();
        assert!(ok(request(&[])));
        assert!(!ok(SendMail { title: " ".into(), ..request(&[]) }));
        assert!(!ok(SendMail { title: "가".repeat(61), ..request(&[]) }));
        assert!(!ok(SendMail { to: MailTo::default(), ..request(&[]) }));
        assert!(!ok(SendMail { to: MailTo { all: false, names: vec!["나쁜 이름".into()] }, ..request(&[]) }));
        assert!(!ok(SendMail { expires_days: Some(0), ..request(&[]) }));
        assert!(is_item_id("mod:a/b_c.d-e") && !is_item_id("Mod:a") && !is_item_id("a") && !is_item_id("a:"));
    }
}
