//! 서버 점검 계획 (Doteuu_Core `SERVER_ADDONS.md` §2)
//!
//! 엔진은 정기 점검을 실제 시각으로 펼쳐 `<서버 폴더>/dot/maintenance.json`에 적고, 서버 안의 점검 모드가
//! 그 파일만 보고 예고·내보내기·접속 막기를 한다. 여기에는 시각 계산과 파일·상태 응답 모양만 있다.

use std::time::{Duration, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    CoreError, CoreResult,
    util::{civil_from_days, format_rfc3339_utc},
};

const DAY: i64 = 86_400;
/// 정기 점검을 미리 펼쳐 두는 기간. 엔진이 꺼져 있어도 서버 안의 모드는 이만큼 혼자 한다.
const AHEAD_DAYS: i64 = 14;
const MAX_WINDOWS: usize = 64;
const MAX_REGULAR: usize = 10;
const MAX_MESSAGE: usize = 500;
const MAX_ALLOWED: usize = 100;
/// 한 번의 점검은 길어도 일주일
const MAX_LENGTH: u64 = 7 * 86_400;
/// 미리 잡는 점검은 1년 안
const MAX_AHEAD: u64 = 366 * 86_400;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MaintenanceKind {
    /// 정기 점검, 미리 알린 점검
    Scheduled,
    /// 긴급 점검
    Emergency,
}

/// 정한 요일·시각마다 하는 점검
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegularMaintenance {
    /// 비워 두고 보내면 엔진이 정한다
    #[serde(default)]
    pub id: String,
    pub enabled: bool,
    /// 0=월요일 … 6=일요일. 비어 있으면 매일
    #[serde(default)]
    pub weekdays: Vec<u8>,
    pub at_minutes: u32,
    pub utc_offset_minutes: i32,
    /// 점검 시간(분)
    pub minutes: u32,
    #[serde(default)]
    pub message: String,
}

/// 점검 한 번. 시각은 유닉스 초.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Window {
    pub id: String,
    pub kind: MaintenanceKind,
    pub starts_at: u64,
    /// 없으면 끝나는 시각이 정해지지 않음
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ends_at: Option<u64>,
    #[serde(default)]
    pub message: String,
}

impl Window {
    pub fn is_active(&self, now: u64) -> bool {
        self.starts_at <= now && !self.is_over(now)
    }
    fn is_over(&self, now: u64) -> bool {
        self.ends_at.is_some_and(|e| e <= now)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MaintenancePlan {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub regular: Vec<RegularMaintenance>,
    /// 한 번만 하는 점검과, 시간을 바꾼 정기 점검 (그 회차의 id를 그대로 쓴다)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub once: Vec<Window>,
    /// 일찍 끝냈거나 건너뛴 정기 점검 회차
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub closed: Vec<String>,
    #[serde(default = "yes")]
    pub allow_ops: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow_names: Vec<String>,
    /// 점검 중 서버가 꺼져 있으면 엔진이 같은 포트에서 점검 안내를 대신 답한다
    #[serde(default = "yes")]
    pub stand_in: bool,
}

fn yes() -> bool {
    true
}

impl Default for MaintenancePlan {
    fn default() -> Self {
        Self { regular: Vec::new(), once: Vec::new(), closed: Vec::new(), allow_ops: true, allow_names: Vec::new(), stand_in: true }
    }
}

fn bad<T>(message: &str) -> CoreResult<T> {
    Err(CoreError::InvalidInput(message.into()))
}

/// 게임 이름 (자바 3~16자, 옛 계정과 플러드게이트의 앞글자까지 허용)
pub fn is_player_name(name: &str) -> bool {
    (1..=32).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-' | b'*'))
}

/// 줄바꿈을 뺀 제어 문자와 `§`를 지우고 앞뒤 빈칸을 뺀다
pub fn clean_text(text: &str) -> String {
    text.replace("\r\n", "\n").chars().filter(|c| *c == '\n' || (!c.is_control() && *c != '§')).collect::<String>().trim().to_owned()
}

fn message(text: &str) -> CoreResult<String> {
    let text = clean_text(text);
    if text.chars().count() > MAX_MESSAGE { bad("the message is too long (500 characters at most)") } else { Ok(text) }
}

impl MaintenancePlan {
    pub fn is_unused(&self) -> bool {
        *self == Self::default()
    }

    /// 정기 점검과 들어올 수 있는 사람을 바꾼다
    pub fn set_rules(&mut self, regular: Vec<RegularMaintenance>, allow_ops: bool, allow_names: Vec<String>, stand_in: bool, new_id: impl Fn() -> String) -> CoreResult<()> {
        if regular.len() > MAX_REGULAR {
            return bad("at most 10 regular maintenance times");
        }
        let mut next = Vec::new();
        for mut r in regular {
            if r.at_minutes >= 24 * 60 {
                return bad("time of day is out of range");
            }
            if !(-14 * 60..=14 * 60).contains(&r.utc_offset_minutes) {
                return bad("time zone offset is out of range");
            }
            if !(1..=24 * 60).contains(&r.minutes) {
                return bad("a regular maintenance lasts 1 minute to 24 hours");
            }
            if r.weekdays.iter().any(|d| *d > 6) {
                return bad("weekday must be 0 (Monday) to 6 (Sunday)");
            }
            r.weekdays.sort_unstable();
            r.weekdays.dedup();
            if r.weekdays.len() == 7 {
                r.weekdays.clear();
            }
            r.message = message(&r.message)?;
            // 이미 있는 것만 id를 이어 쓴다 (화면이 만든 id는 믿지 않는다)
            if !self.regular.iter().any(|o| o.id == r.id) || next.iter().any(|n: &RegularMaintenance| n.id == r.id) {
                r.id = new_id();
            }
            next.push(r);
        }
        let mut names: Vec<String> = Vec::new();
        for name in allow_names.iter().map(|n| n.trim()).filter(|n| !n.is_empty()) {
            if !is_player_name(name) {
                return bad("a player name has letters, digits and _ only");
            }
            if !names.iter().any(|n| n.eq_ignore_ascii_case(name)) {
                names.push(name.to_owned());
            }
        }
        if names.len() > MAX_ALLOWED {
            return bad("at most 100 allowed players");
        }
        self.regular = next;
        self.allow_ops = allow_ops;
        self.allow_names = names;
        self.stand_in = stand_in;
        Ok(())
    }

    /// 한 번 하는 점검을 넣거나, 같은 id의 점검(정기 점검의 한 회차 포함)을 바꾼다
    pub fn put(&mut self, mut w: Window, now: u64) -> CoreResult<()> {
        w.message = message(&w.message)?;
        if w.starts_at > now + MAX_AHEAD {
            return bad("the maintenance is more than a year away");
        }
        if let Some(end) = w.ends_at {
            if end <= now || end <= w.starts_at {
                return bad("the end is not after the start");
            }
            if end - w.starts_at.max(now) > MAX_LENGTH {
                return bad("a maintenance lasts a week at most");
            }
        }
        self.prune(now);
        self.once.retain(|o| o.id != w.id);
        if self.once.len() >= 20 {
            return bad("too many planned maintenances");
        }
        self.closed.retain(|c| *c != w.id);
        self.once.push(w);
        Ok(())
    }

    /// 점검을 끝내거나 취소한다
    pub fn close(&mut self, id: &str, now: u64) -> CoreResult<()> {
        if !self.windows(now).iter().any(|w| w.id == id) {
            return bad("no such maintenance");
        }
        self.once.retain(|o| o.id != id);
        self.closed.push(id.to_owned());
        self.prune(now);
        Ok(())
    }

    /// 지난 것을 치운다
    pub fn prune(&mut self, now: u64) {
        // 시간을 줄인 정기 회차는 원래 시간이 끝날 때까지 닫힌 것으로 남아야 다시 살아나지 않는다
        let over: Vec<String> = self.once.iter().filter(|w| w.is_over(now)).map(|w| w.id.clone()).collect();
        self.once.retain(|w| !w.is_over(now));
        self.closed.extend(over);
        let live: Vec<String> = self.occurrences(now).into_iter().map(|w| w.id).collect();
        self.closed.retain(|c| live.contains(c));
        self.closed.dedup();
    }

    /// 정기 점검을 펼친다 (끝나지 않은 것부터 [`AHEAD_DAYS`]일)
    fn occurrences(&self, now: u64) -> Vec<Window> {
        let mut out = Vec::new();
        for r in self.regular.iter().filter(|r| r.enabled) {
            let offset = i64::from(r.utc_offset_minutes) * 60;
            let today = (now as i64 + offset).div_euclid(DAY);
            // 어제 시작해 자정을 넘긴 점검도 본다
            for day in today - 1..=today + AHEAD_DAYS {
                let weekday = (day + 3).rem_euclid(7) as u8;
                if !r.weekdays.is_empty() && !r.weekdays.contains(&weekday) {
                    continue;
                }
                let Ok(starts_at) = u64::try_from(day * DAY + i64::from(r.at_minutes) * 60 - offset) else { continue };
                let (y, m, d) = civil_from_days(day);
                let w = Window {
                    id: format!("{}-{y:04}{m:02}{d:02}", r.id),
                    kind: MaintenanceKind::Scheduled,
                    starts_at,
                    ends_at: Some(starts_at + u64::from(r.minutes) * 60),
                    message: r.message.clone(),
                };
                if !w.is_over(now) {
                    out.push(w);
                }
            }
        }
        out
    }

    /// 끝나지 않은 점검 모두, 시작 순서
    pub fn windows(&self, now: u64) -> Vec<Window> {
        let mut out: Vec<Window> = self
            .occurrences(now)
            .into_iter()
            .filter(|w| !self.closed.contains(&w.id) && !self.once.iter().any(|o| o.id == w.id))
            .chain(self.once.iter().filter(|w| !w.is_over(now)).cloned())
            .collect();
        out.sort_by(|a, b| (a.starts_at, &a.id).cmp(&(b.starts_at, &b.id)));
        out.truncate(MAX_WINDOWS);
        out
    }

    /// `dot/maintenance.json`의 내용
    pub fn document(&self, now: u64) -> Value {
        json!({
            "schemaVersion": 1,
            "windows": self.windows(now).iter().map(window_json).collect::<Vec<_>>(),
            "allow": { "ops": self.allow_ops, "names": self.allow_names },
        })
    }
}

/// 지금 점검 중인 것 가운데 가장 늦게 끝나는 것 (끝이 없는 것이 가장 늦다)
pub fn active(windows: &[Window], now: u64) -> Option<&Window> {
    windows.iter().filter(|w| w.is_active(now)).max_by_key(|w| w.ends_at.unwrap_or(u64::MAX))
}

pub fn utc(secs: u64) -> String {
    format_rfc3339_utc(UNIX_EPOCH + Duration::from_secs(secs))
}

fn window_json(w: &Window) -> Value {
    json!({
        "id": w.id,
        "kind": w.kind,
        "startsAt": utc(w.starts_at),
        "endsAt": w.ends_at.map(utc),
        "message": w.message,
    })
}

/// 꺼진 서버를 대신해 보이는 글 (서버 목록의 설명, 접속이 막힌 화면)
pub fn notice_text(w: &Window, now: u64) -> (String, String) {
    let kind = if w.kind == MaintenanceKind::Emergency { "긴급 점검" } else { "정기 점검" };
    let left = match w.ends_at {
        Some(end) => {
            let minutes = end.saturating_sub(now).div_ceil(60);
            match (minutes / 60, minutes % 60) {
                (0, m) => format!("{m}분 뒤에 끝날 예정이에요"),
                (h, 0) => format!("{h}시간 뒤에 끝날 예정이에요"),
                (h, m) => format!("{h}시간 {m}분 뒤에 끝날 예정이에요"),
            }
        }
        None => "끝나는 시각은 아직 정해지지 않았어요".into(),
    };
    let first_line = w.message.lines().next().unwrap_or("").to_owned();
    let list = if first_line.is_empty() { format!("§e{kind} 중§r\n§7{left}") } else { format!("§e{kind} 중§r §7· {left}\n§f{first_line}") };
    let screen = if w.message.is_empty() { format!("§e{kind} 중이에요§r\n\n{left}") } else { format!("§e{kind} 중이에요§r\n\n{}\n\n§7{left}", w.message) };
    (list, screen)
}

/// 꺼진 서버를 대신하는 상태 응답 (SERVER_ADDONS §2.3)
pub fn status_json(w: &Window, now: u64) -> Value {
    let (list, _) = notice_text(w, now);
    json!({
        // 맞지 않는 번호를 주면 게임 목록이 사람 수 자리에 이 이름을 보여 준다
        "version": { "name": "점검 중", "protocol": -1 },
        "players": { "max": 0, "online": 0 },
        "description": { "text": list },
        "dotMaintenance": {
            "schemaVersion": 1,
            "state": "active",
            "kind": w.kind,
            "now": utc(now),
            "startsAt": utc(w.starts_at),
            "endsAt": w.ends_at.map(utc),
            "message": w.message,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2027-01-01 00:00 UTC = 금요일
    const JAN1: u64 = 1_798_761_600;

    fn regular(at: u32, minutes: u32, weekdays: &[u8]) -> RegularMaintenance {
        RegularMaintenance { id: String::new(), enabled: true, weekdays: weekdays.to_vec(), at_minutes: at, utc_offset_minutes: 540, minutes, message: " 정기 점검\u{7}이에요 ".into() }
    }

    fn plan(rules: Vec<RegularMaintenance>) -> MaintenancePlan {
        let mut p = MaintenancePlan::default();
        let n = std::cell::Cell::new(0);
        p.set_rules(rules, true, vec!["Builder".into(), " builder ".into(), "".into()], true, || {
            n.set(n.get() + 1);
            format!("r{}", n.get())
        })
        .unwrap();
        p
    }

    #[test]
    fn every_day_is_written_out_in_real_times() {
        // 매일 한국 시각 05:00 = 전날 20:00 UTC
        let p = plan(vec![regular(5 * 60, 30, &[])]);
        assert_eq!(p.allow_names, ["Builder"]);
        let w = p.windows(JAN1);
        assert_eq!((w[0].id.as_str(), w[0].starts_at, w[0].ends_at), ("r1-20270102", JAN1 + 20 * 3600, Some(JAN1 + 20 * 3600 + 1800)));
        assert_eq!(w[0].message, "정기 점검이에요");
        assert_eq!(w.len(), 14);
        let doc = p.document(JAN1);
        assert_eq!(doc["windows"][0]["startsAt"], "2027-01-01T20:00:00Z");
        assert_eq!(doc["windows"][0]["kind"], "scheduled");
        assert_eq!(doc["allow"], json!({ "ops": true, "names": ["Builder"] }));
    }

    #[test]
    fn weekdays_and_a_maintenance_that_crosses_midnight() {
        // 토요일(5) 23:30 KST부터 1시간. 2027-01-02가 토요일
        let p = plan(vec![regular(23 * 60 + 30, 60, &[5])]);
        let start = JAN1 + 86_400 + 14 * 3600 + 1800;
        assert_eq!(p.windows(JAN1)[0].starts_at, start);
        // 한국 날짜로 일요일이 된 뒤에도 점검 중
        let w = p.windows(start + 45 * 60);
        assert!(active(&w, start + 45 * 60).is_some());
        assert!(active(&p.windows(start + 61 * 60), start + 61 * 60).is_none());
    }

    #[test]
    fn a_regular_one_can_end_early_or_run_longer() {
        let start = JAN1 + 20 * 3600;
        let mut p = plan(vec![regular(5 * 60, 30, &[])]);
        let now = start + 600;
        let current = active(&p.windows(now), now).unwrap().clone();
        // 길게
        p.put(Window { ends_at: Some(start + 7200), ..current.clone() }, now).unwrap();
        let w = p.windows(start + 3600);
        assert_eq!(active(&w, start + 3600).unwrap().id, current.id);
        assert_eq!(w.iter().filter(|w| w.id == current.id).count(), 1);
        // 지금 끝내면 원래 회차로 되살아나지 않는다
        p.close(&current.id, now).unwrap();
        assert!(active(&p.windows(now), now).is_none());
        // 짧게 바꿔 지나가도 마찬가지
        p.put(Window { ends_at: Some(now + 60), ..current.clone() }, now).unwrap();
        p.prune(now + 61);
        assert!(active(&p.windows(now + 61), now + 61).is_none());
        // 하루 지나면 기억도 치운다
        p.prune(now + 86_400);
        assert!(p.closed.is_empty() && p.once.is_empty());
        assert!(!p.windows(now + 86_400).is_empty());
    }

    #[test]
    fn an_emergency_without_an_end_goes_on_until_closed() {
        let mut p = MaintenancePlan::default();
        let w = Window { id: "e1".into(), kind: MaintenanceKind::Emergency, starts_at: JAN1 + 600, ends_at: None, message: "월드를 고치고 있어요.".into() };
        p.put(w.clone(), JAN1).unwrap();
        assert!(active(&p.windows(JAN1), JAN1).is_none());
        let later = JAN1 + 30 * 86_400;
        assert_eq!(active(&p.windows(later), later), Some(&w));
        assert!(notice_text(&w, later).1.contains("아직 정해지지"));
        let status = status_json(&w, later);
        assert_eq!((status["dotMaintenance"]["kind"].as_str(), status["dotMaintenance"]["endsAt"].is_null()), (Some("emergency"), true));
        // 끝나는 시각을 정한다
        p.put(Window { ends_at: Some(later + 5400), ..w }, later).unwrap();
        assert!(notice_text(&p.windows(later)[0], later).0.contains("1시간 30분 뒤"));
        p.close("e1", later).unwrap();
        assert!(p.is_unused());
        assert!(p.close("e1", later).is_err());
    }

    #[test]
    fn wrong_times_are_refused() {
        let mut p = MaintenancePlan::default();
        let w = Window { id: "x".into(), kind: MaintenanceKind::Scheduled, starts_at: JAN1, ends_at: Some(JAN1), message: String::new() };
        assert!(p.put(w.clone(), JAN1).is_err());
        assert!(p.put(Window { ends_at: Some(JAN1 + 8 * 86_400), ..w.clone() }, JAN1).is_err());
        assert!(p.put(Window { message: "가".repeat(501), ends_at: None, ..w }, JAN1).is_err());
        assert!(p.set_rules(vec![regular(1440, 30, &[])], true, vec![], true, String::new).is_err());
        assert!(p.set_rules(vec![], true, vec!["bad name".into()], true, String::new).is_err());
    }
}
