//! 자동 백업 예약 시각 계산과 보관 정책 (M3-3, D-053). 시각은 모두 유닉스 초다.
//!
//! 매일·매주 예약은 예약을 저장한 화면의 시간대(`utc_offset_minutes`)로 계산한다.
//! 기준 시각(마지막 실행, 없으면 예약을 켠 시각) 다음의 첫 예약 시각이 다음 실행이다.
//! 그 시각이 이미 지났으면(엔진이 꺼져 있었음) `catch_up`일 때 바로 한 번 실행하고, 아니면 다음 예약으로 넘긴다.

use std::collections::HashSet;

use crate::{
    CoreError, CoreResult,
    instance::{BackupPolicy, RestartSchedule, WorldResetPolicy},
};

pub const SCHEDULES: [&str; 4] = ["off", "hourly", "daily", "weekly"];
pub const EVERY_HOURS: [u32; 8] = [1, 2, 3, 4, 6, 8, 12, 24];
/// 이만큼 늦은 실행은 놓친 것으로 보지 않는다 (절전 해제·바쁜 서버)
pub const LATE_GRACE_SECS: u64 = 5 * 60;
const DAY: i64 = 86_400;

/// 정책 값이 올바른지
pub fn validate(p: &BackupPolicy) -> CoreResult<()> {
    let bad = |m: &str| Err(CoreError::InvalidInput(m.into()));
    if !SCHEDULES.contains(&p.schedule.as_str()) {
        return bad("schedule must be off, hourly, daily or weekly");
    }
    if !EVERY_HOURS.contains(&p.every_hours) {
        return bad("every_hours must be 1, 2, 3, 4, 6, 8, 12 or 24");
    }
    if p.at_minutes >= 24 * 60 {
        return bad("time of day is out of range");
    }
    if p.weekday > 6 {
        return bad("weekday must be 0 (Monday) to 6 (Sunday)");
    }
    if !(-14 * 60..=14 * 60).contains(&p.utc_offset_minutes) {
        return bad("time zone offset is out of range");
    }
    if !(1..=100).contains(&p.keep_last) {
        return bad("keep at least 1 and at most 100 recent backups");
    }
    if !(1..=100).contains(&p.cloud_keep_last) {
        return bad("keep at least 1 and at most 100 backups in the cloud");
    }
    if p.keep_daily > 60 || p.keep_weekly > 52 {
        return bad("keep at most 60 daily and 52 weekly backups");
    }
    Ok(())
}

/// 다음 예약 실행 시각. 예약이 꺼져 있으면 `None`. 이미 지난 시각이면 지금 실행해야 한다.
pub fn next_run(p: &BackupPolicy, now: u64) -> Option<u64> {
    if p.schedule == "off" {
        return None;
    }
    let anchor = match (p.last_run, p.since) {
        (Some(a), Some(b)) => a.max(b),
        (Some(a), None) | (None, Some(a)) => a,
        (None, None) => now,
    };
    let next = occurrence_after(p, anchor)?;
    if next + LATE_GRACE_SECS < now && !p.catch_up {
        return occurrence_after(p, now);
    }
    Some(next)
}

/// `t` 다음(같은 시각 제외)의 첫 예약 시각
fn occurrence_after(p: &BackupPolicy, t: u64) -> Option<u64> {
    let offset = i64::from(p.utc_offset_minutes) * 60;
    let local = t as i64 + offset;
    let day = local.div_euclid(DAY);
    let at = i64::from(p.at_minutes) * 60;
    let candidate = match p.schedule.as_str() {
        "hourly" => return Some(t + u64::from(p.every_hours.max(1)) * 3600),
        "daily" => {
            let c = day * DAY + at;
            if c <= local { c + DAY } else { c }
        }
        "weekly" => {
            let ahead = (i64::from(p.weekday) - weekday_of(day)).rem_euclid(7);
            let c = (day + ahead) * DAY + at;
            if c <= local { c + 7 * DAY } else { c }
        }
        _ => return None,
    };
    u64::try_from(candidate - offset).ok()
}

/// 1970-01-01(목요일)부터의 날 수 → 0=월요일 … 6=일요일
fn weekday_of(day: i64) -> i64 {
    (day + 3).rem_euclid(7)
}

// ---------- 월드 주기 초기화 ----------

pub const RESET_SCHEDULES: [&str; 3] = ["off", "weekly", "monthly"];
pub const SEED_MODES: [&str; 3] = ["random", "keep", "fixed"];
/// 게임 안 알림은 1시간 전까지, 여섯 번까지
pub const MAX_WARN_MINUTES: u32 = 60;
pub const MAX_WARNINGS: usize = 6;

/// 초기화 예약 값이 올바른지
pub fn validate_reset(p: &WorldResetPolicy) -> CoreResult<()> {
    let bad = |m: &str| Err(CoreError::InvalidInput(m.into()));
    if !RESET_SCHEDULES.contains(&p.schedule.as_str()) {
        return bad("schedule must be off, weekly or monthly");
    }
    if p.weekday > 6 {
        return bad("weekday must be 0 (Monday) to 6 (Sunday)");
    }
    if !(1..=8).contains(&p.every_weeks) {
        return bad("every_weeks must be 1 to 8");
    }
    if !(1..=28).contains(&p.day_of_month) {
        return bad("day of month must be 1 to 28");
    }
    if p.at_minutes >= 24 * 60 {
        return bad("time of day is out of range");
    }
    if !(-14 * 60..=14 * 60).contains(&p.utc_offset_minutes) {
        return bad("time zone offset is out of range");
    }
    if !SEED_MODES.contains(&p.seed.as_str()) {
        return bad("seed must be random, keep or fixed");
    }
    if p.seed == "fixed" && !valid_seed(&p.fixed_seed) {
        return bad("give a seed of 1 to 32 letters or digits");
    }
    if p.warn_minutes.len() > MAX_WARNINGS || p.warn_minutes.iter().any(|m| !(1..=MAX_WARN_MINUTES).contains(m)) {
        return bad("warnings are 1 to 60 minutes before, at most 6");
    }
    if p.keep_old_worlds > 5 {
        return bad("keep at most 5 old worlds");
    }
    Ok(())
}

/// `server.properties`에 그대로 넣을 수 있는 시드 (숫자나 글자, 줄바꿈·특수 문자 없음)
pub fn valid_seed(seed: &str) -> bool {
    let n = seed.chars().count();
    (1..=32).contains(&n) && seed.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_')
}

/// 다음 초기화 시각. 꺼져 있으면 `None`. 엔진이 꺼져 있어 놓친 초기화는 늦게 하지 않고 다음 예약으로 넘긴다
/// (예고 없이 엉뚱한 시각에 월드가 사라지지 않게).
pub fn next_reset(p: &WorldResetPolicy, now: u64) -> Option<u64> {
    if p.schedule == "off" {
        return None;
    }
    let anchor = match (p.last_run, p.since) {
        (Some(a), Some(b)) => a.max(b),
        (Some(a), None) | (None, Some(a)) => a,
        (None, None) => now,
    };
    let mut next = reset_after(p, anchor)?;
    // 격주 이상은 마지막 초기화 뒤 그만큼 건너뛴다
    if p.schedule == "weekly" && p.last_run.is_some_and(|l| l >= p.since.unwrap_or(0)) {
        next += u64::from(p.every_weeks.max(1) - 1) * 7 * DAY as u64;
    }
    if next + LATE_GRACE_SECS < now {
        return reset_after(p, now);
    }
    Some(next)
}

/// `t` 다음(같은 시각 제외)의 첫 예약 시각
fn reset_after(p: &WorldResetPolicy, t: u64) -> Option<u64> {
    let offset = i64::from(p.utc_offset_minutes) * 60;
    let local = t as i64 + offset;
    let day = local.div_euclid(DAY);
    let at = i64::from(p.at_minutes) * 60;
    let candidate = match p.schedule.as_str() {
        "weekly" => {
            let ahead = (i64::from(p.weekday) - weekday_of(day)).rem_euclid(7);
            let c = (day + ahead) * DAY + at;
            if c <= local { c + 7 * DAY } else { c }
        }
        "monthly" => {
            let (y, m, _) = crate::util::civil_from_days(day);
            let this = crate::util::days_from_civil(y, m, u32::from(p.day_of_month)) * DAY + at;
            if this > local {
                this
            } else {
                let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
                crate::util::days_from_civil(ny, nm, u32::from(p.day_of_month)) * DAY + at
            }
        }
        _ => return None,
    };
    u64::try_from(candidate - offset).ok()
}

// ---------- 예약 재시작 ----------

pub const RESTART_SCHEDULES: [&str; 3] = ["off", "daily", "weekly"];

pub fn validate_restart(p: &RestartSchedule) -> CoreResult<()> {
    let bad = |m: &str| Err(CoreError::InvalidInput(m.into()));
    if !RESTART_SCHEDULES.contains(&p.schedule.as_str()) {
        return bad("schedule must be off, daily or weekly");
    }
    if p.weekday > 6 || p.at_minutes >= 24 * 60 || !(-14 * 60..=14 * 60).contains(&p.utc_offset_minutes) {
        return bad("day or time is out of range");
    }
    if p.warn_minutes.len() > MAX_WARNINGS || p.warn_minutes.iter().any(|m| !(1..=MAX_WARN_MINUTES).contains(m)) {
        return bad("warnings are 1 to 60 minutes before, at most 6");
    }
    Ok(())
}

/// 다음 재시작 시각. 놓친 것은 건너뛴다 (늦은 재시작은 플레이어에게 예고 없는 끊김이다).
pub fn next_restart(p: &RestartSchedule, now: u64) -> Option<u64> {
    if p.schedule == "off" {
        return None;
    }
    let after = |t: u64| -> Option<u64> {
        let offset = i64::from(p.utc_offset_minutes) * 60;
        let local = t as i64 + offset;
        let day = local.div_euclid(DAY);
        let at = i64::from(p.at_minutes) * 60;
        let c = match p.schedule.as_str() {
            "daily" => {
                let c = day * DAY + at;
                if c <= local { c + DAY } else { c }
            }
            _ => {
                let ahead = (i64::from(p.weekday) - weekday_of(day)).rem_euclid(7);
                let c = (day + ahead) * DAY + at;
                if c <= local { c + 7 * DAY } else { c }
            }
        };
        u64::try_from(c - offset).ok()
    };
    let anchor = p.last_run.into_iter().chain(p.since).max().unwrap_or(now);
    let next = after(anchor)?;
    if next + LATE_GRACE_SECS < now { after(now) } else { Some(next) }
}

/// 예약 백업 목록(이름, 만든 시각)에서 보관 정책으로 지울 이름. 가장 최근 것은 항상 남는다.
pub fn to_delete(backups: &[(String, u64)], p: &BackupPolicy) -> Vec<String> {
    let mut sorted: Vec<&(String, u64)> = backups.iter().collect();
    // 같은 초에 만든 백업은 이름 끝 번호(`-2`, `-3`)가 클수록 나중 것이다
    sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| same_second_seq(&b.0).cmp(&same_second_seq(&a.0))).then_with(|| b.0.cmp(&a.0)));
    let offset = i64::from(p.utc_offset_minutes) * 60;
    let day_of = |t: u64| (t as i64 + offset).div_euclid(DAY);
    let mut keep: HashSet<&str> = sorted.iter().take(p.keep_last.max(1) as usize).map(|b| b.0.as_str()).collect();
    let mut days = HashSet::new();
    let mut weeks = HashSet::new();
    for (name, at) in &sorted {
        let day = day_of(*at);
        // 날·주마다 가장 최근 것 하나만 센다
        if days.len() < p.keep_daily as usize && days.insert(day) {
            keep.insert(name.as_str());
        }
        let week = (day + 3).div_euclid(7);
        if weeks.len() < p.keep_weekly as usize && weeks.insert(week) {
            keep.insert(name.as_str());
        }
    }
    sorted
        .iter()
        .filter(|b| !keep.contains(b.0.as_str()))
        .map(|b| b.0.clone())
        .collect()
}

/// 백업 이름 `<시각>-<번호>.dsebak`의 번호 (없으면 1)
fn same_second_seq(name: &str) -> u32 {
    let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
    stem.rsplit_once('-')
        .filter(|(head, _)| head.ends_with('Z'))
        .and_then(|(_, n)| n.parse().ok())
        .unwrap_or(1)
}

/// RFC 3339 UTC(`2026-11-25T07-27-07Z` 형식이 아닌 `2026-11-25T07:27:07Z`) → 유닉스 초
pub fn parse_utc(text: &str) -> Option<u64> {
    let b = text.as_bytes();
    if b.len() != 20 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' || b[19] != b'Z' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| text.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (hh, mm, ss) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    // 날짜 → 일 수 (Howard Hinnant의 days_from_civil)
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * DAY + hh * 3600 + mm * 60 + ss).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(schedule: &str) -> BackupPolicy {
        BackupPolicy {
            schedule: schedule.into(),
            ..BackupPolicy::default()
        }
    }

    /// 2026-11-25(수) 00:00:00 UTC
    const WED: u64 = 1_795_564_800;

    #[test]
    fn same_second_backups_keep_the_later_one() {
        let p = BackupPolicy { keep_last: 1, ..BackupPolicy::default() };
        let list = vec![
            ("2026-11-28T07-38-49Z.dsebak".to_owned(), 100),
            ("2026-11-28T07-38-49Z-2.dsebak".to_owned(), 100),
        ];
        assert_eq!(to_delete(&list, &p), vec!["2026-11-28T07-38-49Z.dsebak".to_owned()]);
        assert_eq!(same_second_seq("2026-11-28T07-38-49Z-12.dsebak"), 12);
        assert_eq!(same_second_seq("2026-11-28T07-38-49Z.dsebak"), 1);
    }

    #[test]
    fn parses_utc_times() {
        assert_eq!(parse_utc("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_utc("2026-11-25T00:00:00Z"), Some(WED));
        assert_eq!(parse_utc("2000-02-29T12:30:05Z"), Some(951_827_405));
        assert_eq!(parse_utc("2026-11-25T07-27-07Z"), None);
        assert_eq!(parse_utc("garbage"), None);
        assert_eq!(weekday_of((WED / 86_400) as i64), 2);
    }

    #[test]
    fn hourly_runs_after_the_last_run() {
        let mut p = policy("hourly");
        p.every_hours = 6;
        p.since = Some(WED);
        assert_eq!(next_run(&p, WED + 10), Some(WED + 6 * 3600));
        p.last_run = Some(WED + 7 * 3600);
        assert_eq!(next_run(&p, WED + 8 * 3600), Some(WED + 13 * 3600));
        assert_eq!(next_run(&policy("off"), WED), None);
    }

    #[test]
    fn daily_uses_the_saved_time_zone() {
        // 한국 시각 04:00 = UTC 19:00 전날
        let mut p = policy("daily");
        p.utc_offset_minutes = 9 * 60;
        p.at_minutes = 4 * 60;
        p.since = Some(WED); // 한국 시각 09:00
        assert_eq!(next_run(&p, WED + 60), Some(WED + 19 * 3600));
        // 정확히 그 시각에 실행했다면 다음은 하루 뒤
        p.last_run = Some(WED + 19 * 3600);
        assert_eq!(next_run(&p, WED + 19 * 3600 + 5), Some(WED + 43 * 3600));
    }

    #[test]
    fn weekly_picks_the_weekday() {
        let mut p = policy("weekly");
        p.weekday = 0; // 월요일
        p.at_minutes = 3 * 60 + 30;
        p.since = Some(WED);
        // 다음 월요일 = 12월 1일(+5일) 03:30 UTC
        assert_eq!(next_run(&p, WED + 1), Some(WED + 5 * 86_400 + 3 * 3600 + 1800));
        p.weekday = 2; // 같은 수요일, 아직 시각 전
        assert_eq!(next_run(&p, WED + 1), Some(WED + 3 * 3600 + 1800));
    }

    #[test]
    fn missed_runs_catch_up_once_or_skip() {
        let mut p = policy("daily");
        p.at_minutes = 60;
        p.last_run = Some(WED + 3600);
        // 사흘 꺼져 있다가 켜짐
        let now = WED + 3 * 86_400 + 7200;
        assert_eq!(next_run(&p, now), Some(WED + 86_400 + 3600));
        p.catch_up = false;
        assert_eq!(next_run(&p, now), Some(WED + 4 * 86_400 + 3600));
        // 조금 늦은 것은 놓친 것이 아니다
        let late = WED + 86_400 + 3600 + 60;
        assert_eq!(next_run(&p, late), Some(WED + 86_400 + 3600));
    }

    #[test]
    fn validation() {
        assert!(validate(&BackupPolicy::default()).is_ok());
        let mut p = policy("monthly");
        assert!(validate(&p).is_err());
        p = policy("hourly");
        p.every_hours = 5;
        assert!(validate(&p).is_err());
        p = policy("daily");
        p.keep_last = 0;
        assert!(validate(&p).is_err());
        p = policy("weekly");
        p.weekday = 7;
        assert!(validate(&p).is_err());
    }

    #[test]
    fn retention_keeps_recent_daily_and_weekly() {
        // 6시간마다 20일 동안 = 80개
        let backups: Vec<(String, u64)> =
            (0..80).map(|i| (format!("b{i:02}"), WED + i * 6 * 3600)).collect();
        let mut p = policy("hourly");
        p.keep_last = 4;
        let gone = to_delete(&backups, &p);
        assert_eq!(gone.len(), 76);
        assert!(!gone.contains(&"b79".to_owned()));

        p.keep_daily = 7;
        p.keep_weekly = 4;
        let gone: HashSet<String> = to_delete(&backups, &p).into_iter().collect();
        let kept: Vec<&String> = backups.iter().map(|b| &b.0).filter(|n| !gone.contains(*n)).collect();
        // 최근 4개 + 그 앞 6일의 날마다 마지막 하나 + 그 앞 주마다 마지막 하나
        assert!(kept.contains(&&"b79".to_owned()));
        assert!(kept.contains(&&"b71".to_owned())); // 하루 전 마지막
        assert!(!kept.contains(&&"b70".to_owned()));
        assert!(kept.len() >= 4 + 6 && kept.len() <= 4 + 6 + 3, "{kept:?}");
        // 빈 목록
        assert!(to_delete(&[], &p).is_empty());
    }
    fn reset(schedule: &str) -> WorldResetPolicy {
        WorldResetPolicy { schedule: schedule.into(), ..WorldResetPolicy::default() }
    }

    #[test]
    fn weekly_reset_lands_on_the_weekday_and_time() {
        // 2026-11-30 is a Monday; 06:00 UTC+9 that day
        let monday = crate::util::days_from_civil(2026, 11, 30) as u64 * 86_400;
        let mut p = reset("weekly");
        p.weekday = 2; // Wednesday
        p.at_minutes = 6 * 60;
        p.utc_offset_minutes = 540;
        p.since = Some(monday);
        let next = next_reset(&p, monday).unwrap();
        let wednesday_6_kst = monday + 2 * 86_400 + 6 * 3600 - 9 * 3600;
        assert_eq!(next, wednesday_6_kst);
        // every two weeks after a reset
        p.every_weeks = 2;
        p.last_run = Some(wednesday_6_kst);
        assert_eq!(next_reset(&p, wednesday_6_kst + 60).unwrap(), wednesday_6_kst + 14 * 86_400);
    }

    #[test]
    fn monthly_reset_rolls_into_next_month_and_year() {
        let p = WorldResetPolicy { day_of_month: 1, at_minutes: 0, ..reset("monthly") };
        let dec_15 = crate::util::days_from_civil(2026, 12, 15) as u64 * 86_400;
        let jan_1 = crate::util::days_from_civil(2027, 1, 1) as u64 * 86_400;
        assert_eq!(next_reset(&WorldResetPolicy { since: Some(dec_15), ..p.clone() }, dec_15), Some(jan_1));
    }

    #[test]
    fn missed_resets_wait_for_the_next_one() {
        let start = crate::util::days_from_civil(2026, 11, 30) as u64 * 86_400;
        let p = WorldResetPolicy { weekday: 0, at_minutes: 60, since: Some(start), ..reset("weekly") };
        // the engine was off for ten days
        let now = start + 10 * 86_400;
        let next = next_reset(&p, now).unwrap();
        assert!(next > now);
        assert!(next - now <= 7 * 86_400);
    }

    #[test]
    fn daily_restart_is_the_next_local_time_and_skips_missed() {
        let day0 = crate::util::days_from_civil(2026, 11, 30) as u64 * 86_400;
        let p = RestartSchedule { schedule: "daily".into(), at_minutes: 5 * 60, utc_offset_minutes: 540, since: Some(day0), ..RestartSchedule::default() };
        // 05:00 KST = 20:00 UTC the day before; from midnight UTC the next one is 20:00 UTC the same day
        assert_eq!(next_restart(&p, day0), Some(day0 + 20 * 3600));
        let late = day0 + 3 * 86_400;
        let next = next_restart(&p, late).unwrap();
        assert!(next > late && next - late <= 86_400);
        assert!(validate_restart(&RestartSchedule { schedule: "hourly".into(), ..p.clone() }).is_err());
        assert!(validate_restart(&p).is_ok());
    }

    #[test]
    fn reset_values_are_checked() {
        assert!(validate_reset(&reset("weekly")).is_ok());
        assert!(validate_reset(&reset("daily")).is_err());
        assert!(validate_reset(&WorldResetPolicy { seed: "fixed".into(), fixed_seed: "a b".into(), ..reset("weekly") }).is_err());
        assert!(validate_reset(&WorldResetPolicy { seed: "fixed".into(), fixed_seed: "-12345".into(), ..reset("weekly") }).is_ok());
        assert!(validate_reset(&WorldResetPolicy { warn_minutes: vec![90], ..reset("weekly") }).is_err());
        assert!(validate_reset(&WorldResetPolicy { day_of_month: 31, ..reset("monthly") }).is_err());
        assert_eq!(crate::util::days_from_civil(1970, 1, 1), 0);
        assert_eq!(crate::util::civil_from_days(crate::util::days_from_civil(2024, 2, 29)), (2024, 2, 29));
    }
}
