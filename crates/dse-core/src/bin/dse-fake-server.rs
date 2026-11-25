//! 테스트용 가짜 마인크래프트 서버. 통합 테스트(tests/)와 화면 확인에서 사용한다.
//!
//! - 시작 후 `Server started.` 출력
//! - `stop` → 정상 종료(0), `crash` → 종료 코드 3, 그 외 → `echo: <명령>`
//! - `--ignore-stop`: stop 명령을 무시 (강제 종료 경로 시험)
//! - `--crash-on-start`: 시작 직후 종료 코드 3 (재시작 횟수 초과 시험)
//! - `exit-clean`: 서버가 스스로 정상 종료(0)
//! - `join 이름|xuid`, `leave 이름|xuid`: BDS 형식의 접속·퇴장 로그 출력
//! - `tp`, `give`, `effect`, `xp`, `clear`, `kill`: 접속자에게 실제 BDS 형식으로 응답한다
//! - `scriptevent dse:hello 세션|분류`: 수집 애드온처럼 준비 응답을 보낸다
//! - `collect JSON`, `forge 세션|JSON`: 수집 줄 출력 (`forge`는 임의의 세션값)
//! - `spam 개수`: 번호가 붙은 로그 줄을 빠르게 출력 (로그 부하 시험)
//! - `joinslow 이름|xuid`: 접속 직후처럼 첫 `kick`이 실패하는 플레이어
//! - `kick "이름" 사유`: 접속자를 내보내고 BDS 형식의 퇴장 로그 출력
//! - `allowlist add/remove "이름"`, `op/deop "이름"`, `permission reload`: 실제 BDS처럼 작업 폴더의 JSON을 고친다
//! - `save hold/query/resume`: 실제 BDS 형식으로 `worlds/`의 파일 목록과 길이를 알려 준다

use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, Write},
};

use serde_json::{Value, json};

const STAMP: &str = "[2026-01-01 00:00:00:000 INFO]";
const ERROR: &str = "[2026-01-01 00:00:00:000 ERROR]";

fn read_list(file: &str) -> Vec<Value> {
    std::fs::read_to_string(file)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn write_list(file: &str, list: &[Value]) {
    std::fs::write(file, serde_json::to_string(list).unwrap()).unwrap();
}

fn quoted(text: &str) -> &str {
    text.trim().trim_matches('"')
}

/// 명령의 첫 따옴표 이름
fn target_of(args: &str) -> Option<&str> {
    let (_, rest) = args.split_once('"')?;
    rest.split_once('"').map(|(name, _)| name)
}

fn action_reply(verb: &str, args: &str, name: &str) -> String {
    match verb {
        "tp" => format!("Teleported {name} to 1.50, 70.00, 1.50"),
        "give" => format!("Gave Item * 1 to {name}"),
        "effect" if args.ends_with(" clear") => format!("Took all effects from {name}"),
        "effect" => format!("Gave Effect * 1 to {name} for 30 seconds"),
        "xp" => format!("Gave 10 Experience to {name}"),
        "clear" => format!("Cleared the inventory of {name}, removing 3 items"),
        _ => format!("Killed {name}"),
    }
}

fn set_permission(xuid: &str, level: &str) {
    let mut list = read_list("permissions.json");
    list.retain(|e| e["xuid"] != xuid);
    list.push(json!({ "permission": level, "xuid": xuid }));
    write_list("permissions.json", &list);
}

/// `worlds/` 아래 파일을 (월드 폴더 기준 경로, 길이)로 모은다
fn list_world_files(dir: &std::path::Path, prefix: &str, out: &mut Vec<(String, u64)>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
        if entry.path().is_dir() {
            list_world_files(&entry.path(), &format!("{name}/"), out);
        } else if !name.ends_with("/LOCK") {
            out.push((name, entry.metadata().map(|m| m.len()).unwrap_or(0)));
        }
    }
}

fn main() {
    let ignore_stop = std::env::args().any(|a| a == "--ignore-stop");
    // 틱 번호: 실제 서버처럼 초당 20틱씩 늘어난다
    let started = std::time::Instant::now();
    let mut out = std::io::stdout();
    let mut online: BTreeMap<String, String> = BTreeMap::new();
    let mut not_ready: BTreeSet<String> = BTreeSet::new();
    let mut session = String::new();
    let mut time_total: u32 = 1_000;
    let mut weather = "clear".to_owned();
    // `save hold` 이후 받은 `save query` 수
    let mut save_hold: Option<u32> = None;
    let mut rules: Vec<(&str, String)> = [
        ("commandBlockOutput", "true"),
        ("doDayLightCycle", "true"),
        ("doWeatherCycle", "true"),
        ("keepInventory", "false"),
        ("mobGriefing", "true"),
        ("pvp", "true"),
        ("randomTickSpeed", "1"),
        ("showCoordinates", "false"),
    ]
    .into_iter()
    .map(|(k, v)| (k, v.to_owned()))
    .collect();
    writeln!(out, "Starting fake server").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(100));
    writeln!(out, "[INFO] Server started.").unwrap();
    out.flush().unwrap();
    if std::env::args().any(|a| a == "--crash-on-start") {
        writeln!(out, "fatal: fake crash reason").unwrap();
        out.flush().unwrap();
        std::process::exit(3);
    }

    // 입력은 전용 스레드가 계속 읽는다. 명령 처리 중에도 콘솔 읽기가 대기 상태여야 입력이 밀리지 않는다.
    let (input_tx, input_rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if input_tx.send(line).is_err() {
                break;
            }
        }
    });

    for line in input_rx {
        let line = line.trim();
        let (verb, rest) = line.split_once(' ').unwrap_or((line, ""));
        match (verb, rest) {
            // 실제 BDS처럼 빈 줄은 오류로 응답한다
            ("", _) => writeln!(out, "{ERROR} Unknown command: . Please check that the command exists").unwrap(),
            ("stop", _) if !ignore_stop => {
                writeln!(out, "Quit correctly").unwrap();
                std::process::exit(0);
            }
            ("crash", _) => {
                eprintln!("boom");
                std::process::exit(3);
            }
            ("exit-clean", _) => std::process::exit(0),
            // 실제 BDS 1.26.66.1의 응답 형식 (2026-11-25 실측). 첫 조회는 아직 저장 중으로 답한다.
            ("save", "hold") if save_hold.is_some() => {
                writeln!(out, "{ERROR} The command is already running").unwrap();
            }
            ("save", "hold") => {
                save_hold = Some(0);
                writeln!(out, "{STAMP} Saving...").unwrap();
            }
            ("save", "query") => match save_hold.as_mut() {
                Some(n) if *n > 0 => {
                    let mut files = Vec::new();
                    list_world_files(std::path::Path::new("worlds"), "", &mut files);
                    writeln!(out, "{STAMP} Data saved. Files are now ready to be copied.").unwrap();
                    let list: Vec<String> = files.iter().map(|(p, len)| format!("{p}:{len}")).collect();
                    writeln!(out, "{}", list.join(", ")).unwrap();
                    // 알려 준 길이 뒤에 쓰기가 이어져도 백업은 알려 준 길이까지만 담아야 한다
                    if let Some((path, _)) = files.iter().find(|(p, _)| p.ends_with(".log")) {
                        let mut f = std::fs::OpenOptions::new()
                            .append(true)
                            .open(std::path::Path::new("worlds").join(path))
                            .unwrap();
                        f.write_all(b"written after save query").unwrap();
                    }
                }
                Some(n) => {
                    *n += 1;
                    writeln!(out, "{ERROR} A previous save has not been completed.").unwrap();
                }
                None => writeln!(out, "{ERROR} A previous save has not been completed.").unwrap(),
            },
            ("save", "resume") if save_hold.take().is_some() => {
                writeln!(out, "{STAMP} Changes to the world are resumed.").unwrap();
            }
            ("save", "resume") => {
                writeln!(out, "{ERROR} A previous save has not been completed.").unwrap();
            }
            ("scriptevent", args) => {
                let (id, message) = args.split_once(' ').unwrap_or((args, ""));
                writeln!(out, "{STAMP} Script event {id} has been sent").unwrap();
                if id == "dse:hello" {
                    session = message.split('|').next().unwrap_or("").to_owned();
                    writeln!(out, "{STAMP} [Scripting] DSE1|{session}|[{{\"k\":\"collector.ready\",\"n\":1}}]").unwrap();
                    writeln!(out).unwrap();
                }
                // 월드 화면: 켜면 상태를 한 번 보내고, 끄면 확인할 수 있게 알린다
                if id == "dse:watch" && message.ends_with("|on") {
                    let tick = 1200 + started.elapsed().as_millis() / 50;
                    let body = format!(
                        r#"{{"p":[["Steve",0,1,64,2]],"t":["minecraft:cow"],"c":[[0,0,2]],"e":[[0,0,5,6]],"l":[[0,0,0]],"cut":0,"tick":{tick},"ms":0.5}}"#
                    );
                    writeln!(out, "{STAMP} [Scripting] DSE1|{session}|W|{body}").unwrap();
                    writeln!(out).unwrap();
                } else if id == "dse:watch" {
                    writeln!(out, "{STAMP} fake world watch off").unwrap();
                }
            }
            ("collect", body) => {
                writeln!(out, "{STAMP} [Scripting] DSE1|{session}|{body}").unwrap();
                writeln!(out).unwrap();
            }
            ("forge", args) => {
                let (fake, body) = args.split_once('|').unwrap_or(("", args));
                writeln!(out, "{STAMP} [Scripting] DSE1|{fake}|{body}").unwrap();
                writeln!(out).unwrap();
            }
            // burst <초당 이벤트> <초>: 부하 측정용. 수집 애드온처럼 1/20초마다 묶어서(줄당 40건까지) 보낸다
            ("burst", args) => {
                let mut parts = args.split_whitespace().map(|v| v.parse::<u32>().unwrap_or(0));
                let (rate, secs) = (parts.next().unwrap_or(0), parts.next().unwrap_or(0));
                let session = session.clone();
                std::thread::spawn(move || burst(&session, rate, secs));
            }
            ("spam", count) => {
                for number in 0..count.parse::<u32>().unwrap_or(0) {
                    writeln!(out, "{STAMP} spam line {number}").unwrap();
                }
            }
            ("join" | "joinslow", who) if who.contains('|') => {
                let (name, xuid) = who.split_once('|').unwrap();
                online.insert(name.to_owned(), xuid.to_owned());
                if verb == "joinslow" {
                    not_ready.insert(name.to_owned());
                }
                writeln!(out, "{STAMP} Player connected: {name}, xuid: {xuid}").unwrap();
            }
            ("leave", who) if who.contains('|') => {
                let (name, xuid) = who.split_once('|').unwrap();
                online.remove(name);
                writeln!(out, "{STAMP} Player disconnected: {name}, xuid: {xuid}, pfid: fake").unwrap();
            }
            ("allowlist", args) if args.starts_with("add ") => {
                let name = quoted(&args[4..]);
                let mut list = read_list("allowlist.json");
                list.push(json!({ "ignoresPlayerLimit": false, "name": name }));
                write_list("allowlist.json", &list);
                writeln!(out, "{STAMP} Added {name} to the allowlist").unwrap();
            }
            ("allowlist", args) if args.starts_with("remove ") => {
                let name = quoted(&args[7..]);
                let mut list = read_list("allowlist.json");
                list.retain(|e| e["name"] != name);
                write_list("allowlist.json", &list);
                writeln!(out, "{STAMP} Removed {name} from the allowlist").unwrap();
            }
            ("op" | "deop", who) => match online.get(quoted(who)) {
                Some(xuid) => {
                    set_permission(xuid, if verb == "op" { "operator" } else { "member" });
                    writeln!(out, "{STAMP} {verb} {}", quoted(who)).unwrap();
                }
                None => writeln!(out, "[2026-01-01 00:00:00:000 ERROR] No targets matched selector").unwrap(),
            },
            ("permission", "reload") => {
                writeln!(out, "{STAMP} Permissions reloaded from file.").unwrap();
            }
            ("time", "query daytime") => writeln!(out, "{STAMP} Daytime is {}", time_total % 24_000).unwrap(),
            ("time", "query day") => writeln!(out, "{STAMP} Day is {}", time_total / 24_000).unwrap(),
            ("time", args) if args.starts_with("add ") => {
                time_total += args[4..].trim().parse::<u32>().unwrap_or(0);
                writeln!(out, "{STAMP} Added {} time to 'minecraft:overworld'. Time is now {time_total}", &args[4..]).unwrap();
            }
            // 실제 BDS처럼 숫자 시각을 지정하면 날짜 수가 되돌아간다
            ("time", args) if args.starts_with("set ") => {
                time_total = args[4..].trim().parse().unwrap_or(0);
                writeln!(out, "{STAMP} Set the time of 'minecraft:overworld' to {time_total}").unwrap();
            }
            ("weather", "query") => writeln!(out, "{STAMP} Weather state is: {weather}").unwrap(),
            ("weather", args) => {
                weather = args.split(' ').next().unwrap_or("clear").to_owned();
                let text = match weather.as_str() {
                    "rain" => "Changing to rainy weather",
                    "thunder" => "Changing to rain and thunder",
                    _ => "Changing to clear weather",
                };
                writeln!(out, "{STAMP} {text}").unwrap();
            }
            ("gamerule", "") => {
                let list: Vec<String> = rules.iter().map(|(k, v)| format!("{k} = {v}")).collect();
                writeln!(out, "{STAMP} {}", list.join(", ")).unwrap();
            }
            ("gamerule", args) => {
                let (key, value) = args.split_once(' ').map_or((args, None), |(k, v)| (k, Some(v)));
                match (rules.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(key)), value) {
                    (Some(rule), Some(value)) => {
                        rule.1 = value.to_owned();
                        writeln!(out, "{STAMP} Game rule {key} has been updated to {value}").unwrap();
                    }
                    (Some(rule), None) => writeln!(out, "{STAMP} {key} = {}", rule.1).unwrap(),
                    (None, _) => writeln!(out, "{ERROR} Syntax error: Unexpected \"{key}\"").unwrap(),
                }
            }
            ("difficulty", value) => {
                writeln!(out, "{STAMP} Set game difficulty to {}", value.to_uppercase()).unwrap();
            }
            ("setmaxplayers", value) => {
                let applied = value.parse::<u32>().unwrap_or(10).min(40);
                writeln!(out, "{STAMP} Set max players to {applied}.").unwrap();
            }
            ("setworldspawn", value) => {
                let coords = value.replace(' ', ", ");
                writeln!(out, "{STAMP} Set the world spawn point to ({coords})").unwrap();
            }
            ("gamemode" | "title", _) if online.is_empty() => {
                writeln!(out, "{ERROR} No targets matched selector").unwrap();
            }
            ("gamemode", args) => {
                let (mode, target) = args.split_once(' ').unwrap_or((args, "@a"));
                writeln!(out, "{STAMP} Set {}'s game mode to {mode}", quoted(target)).unwrap();
            }
            ("title", _) => writeln!(out, "{STAMP} Title command successfully executed").unwrap(),
            ("kick", args) => match target_of(args).map(str::to_owned) {
                Some(name) if not_ready.remove(&name) => {
                    writeln!(out, "{ERROR} No targets matched selector").unwrap();
                }
                Some(name) if online.contains_key(&name) => {
                    let xuid = online.remove(&name).unwrap();
                    writeln!(out, "{STAMP} Kicked {name} from the game").unwrap();
                    writeln!(out, "{STAMP} Player disconnected: {name}, xuid: {xuid}, pfid: fake").unwrap();
                }
                _ => writeln!(out, "{ERROR} No targets matched selector").unwrap(),
            },
            ("tp" | "give" | "effect" | "xp" | "clear" | "kill", args) => {
                match target_of(args).filter(|name| online.contains_key(*name)) {
                    Some(name) => writeln!(out, "{STAMP} {}", action_reply(verb, args, name)).unwrap(),
                    None => writeln!(out, "{ERROR} No targets matched selector").unwrap(),
                }
            }
            _ => writeln!(out, "echo: {line}").unwrap(),
        }
        out.flush().unwrap();
    }
}

/// 플레이어 10명이 블록·아이템·전투 이벤트를 만드는 것처럼 보낸다
fn burst(session: &str, rate: u32, secs: u32) {
    const KINDS: [&str; 4] = [
        r#""k":"block.break","w":"overworld","id":"minecraft:stone","o":"minecraft:iron_pickaxe""#,
        r#""k":"block.place","w":"overworld","id":"minecraft:oak_planks""#,
        r#""k":"item.pickup","w":"overworld","id":"minecraft:cobblestone""#,
        r#""k":"combat.hurt","w":"overworld","id":"minecraft:zombie","o":"entity_attack","n":6,"src":"minecraft:player""#,
    ];
    let per_tick = f64::from(rate) / 20.0;
    let mut carry = 0.0;
    let mut sent = 0u64;
    let start = std::time::Instant::now();
    for tick in 0..u64::from(secs) * 20 {
        carry += per_tick;
        let count = carry as u64;
        carry -= count as f64;
        let events: Vec<String> = (0..count)
            .map(|i| {
                let n = sent + i;
                format!(
                    r#"{{{},"p":"Player {}","at":[{},64,{}]}}"#,
                    KINDS[(n % 4) as usize],
                    n % 10,
                    (n * 7) % 500,
                    (n * 13) % 500
                )
            })
            .collect();
        sent += count;
        let mut out = std::io::stdout().lock();
        for chunk in events.chunks(40) {
            writeln!(out, "{STAMP} [Scripting] DSE1|{session}|[{}]", chunk.join(",")).unwrap();
            writeln!(out).unwrap();
        }
        out.flush().unwrap();
        drop(out);
        // 틱 간격을 지키되 밀리면 따라잡는다
        let due = start + std::time::Duration::from_millis((tick + 1) * 50);
        if let Some(wait) = due.checked_duration_since(std::time::Instant::now()) {
            std::thread::sleep(wait);
        }
    }
    println!("{STAMP} burst done: {sent} events");
}
