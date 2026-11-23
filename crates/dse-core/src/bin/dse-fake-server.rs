//! 테스트용 가짜 마인크래프트 서버. 통합 테스트(tests/)와 화면 확인에서 사용한다.
//!
//! - 시작 후 `Server started.` 출력
//! - `stop` → 정상 종료(0), `crash` → 종료 코드 3, 그 외 → `echo: <명령>`
//! - `--ignore-stop`: stop 명령을 무시 (강제 종료 경로 시험)
//! - `--crash-on-start`: 시작 직후 종료 코드 3 (재시작 횟수 초과 시험)
//! - `exit-clean`: 서버가 스스로 정상 종료(0)
//! - `join 이름|xuid`, `leave 이름|xuid`: BDS 형식의 접속·퇴장 로그 출력
//! - `allowlist add/remove "이름"`, `op/deop "이름"`, `permission reload`: 실제 BDS처럼 작업 폴더의 JSON을 고친다

use std::{
    collections::BTreeMap,
    io::{BufRead, Write},
};

use serde_json::{Value, json};

const STAMP: &str = "[2026-01-01 00:00:00:000 INFO]";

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

fn set_permission(xuid: &str, level: &str) {
    let mut list = read_list("permissions.json");
    list.retain(|e| e["xuid"] != xuid);
    list.push(json!({ "permission": level, "xuid": xuid }));
    write_list("permissions.json", &list);
}

fn main() {
    let ignore_stop = std::env::args().any(|a| a == "--ignore-stop");
    let mut out = std::io::stdout();
    let mut online: BTreeMap<String, String> = BTreeMap::new();
    writeln!(out, "Starting fake server").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(100));
    writeln!(out, "[INFO] Server started.").unwrap();
    out.flush().unwrap();
    if std::env::args().any(|a| a == "--crash-on-start") {
        writeln!(out, "fatal: fake crash reason").unwrap();
        out.flush().unwrap();
        std::process::exit(3);
    }

    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        let (verb, rest) = line.split_once(' ').unwrap_or((line, ""));
        match (verb, rest) {
            ("stop", _) if !ignore_stop => {
                writeln!(out, "Quit correctly").unwrap();
                std::process::exit(0);
            }
            ("crash", _) => {
                eprintln!("boom");
                std::process::exit(3);
            }
            ("exit-clean", _) => std::process::exit(0),
            ("join", who) if who.contains('|') => {
                let (name, xuid) = who.split_once('|').unwrap();
                online.insert(name.to_owned(), xuid.to_owned());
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
            _ => writeln!(out, "echo: {line}").unwrap(),
        }
        out.flush().unwrap();
    }
}
