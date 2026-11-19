//! 테스트용 가짜 마인크래프트 서버. Supervisor 통합 테스트(tests/supervisor.rs)에서 사용한다.
//!
//! - 시작 후 `Server started.` 출력
//! - `stop` → 정상 종료(0), `crash` → 종료 코드 3, 그 외 → `echo: <명령>`
//! - `--ignore-stop`: stop 명령을 무시 (강제 종료 경로 시험)

use std::io::{BufRead, Write};

fn main() {
    let ignore_stop = std::env::args().any(|a| a == "--ignore-stop");
    let mut out = std::io::stdout();
    writeln!(out, "Starting fake server").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(100));
    writeln!(out, "[INFO] Server started.").unwrap();
    out.flush().unwrap();

    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        match line.trim() {
            "stop" if !ignore_stop => {
                writeln!(out, "Quit correctly").unwrap();
                std::process::exit(0);
            }
            "crash" => {
                eprintln!("boom");
                std::process::exit(3);
            }
            other => writeln!(out, "echo: {other}").unwrap(),
        }
        out.flush().unwrap();
    }
}
