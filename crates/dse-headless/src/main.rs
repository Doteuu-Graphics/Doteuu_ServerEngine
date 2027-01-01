//! 도트 서버 엔진 Headless 실행 파일.
//! GUI 없이 엔진 + API + 웹 UI를 띄운다. 브라우저로 출력된 주소에 접속해 사용한다.

use std::{net::IpAddr, path::PathBuf, process::ExitCode, sync::Arc};

use dse_api::{ApiState, DEFAULT_PORT};
use dse_core::{DataRoot, ENGINE_NAME, ENGINE_VERSION, Engine};
use tokio::net::TcpListener;

struct Args {
    bind: IpAddr,
    /// 인자로 지정한 포트 (없으면 config.toml → 기본 포트)
    port: Option<u16>,
    data_dir: Option<PathBuf>,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        bind: IpAddr::from([127, 0, 0, 1]),
        port: None,
        data_dir: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--port" => {
                let v = it.next().ok_or("--port needs a value")?;
                args.port = Some(v.parse().map_err(|_| format!("invalid port: {v}"))?);
            }
            "--data-dir" => {
                let v = it.next().ok_or("--data-dir needs a value")?;
                args.data_dir = Some(PathBuf::from(v));
            }
            "--bind" => {
                let v = it.next().ok_or("--bind needs a value")?;
                args.bind = v.parse().map_err(|_| format!("invalid address: {v}"))?;
            }
            "-h" | "--help" => {
                println!(
                    "{ENGINE_NAME} (headless) {ENGINE_VERSION}\n\n\
                     USAGE: dse-headless [--bind <ip>] [--port <port>] [--data-dir <path>]\n\n\
                     Data directory: --data-dir > DSE_DATA_DIR > portable (data/ next to exe) > OS default"
                );
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    // 이 입구는 이 기기용이다. 다른 기기는 설정의 원격 접속(로그인)으로 들어온다.
    if !args.bind.is_loopback() {
        return Err("--bind is for this computer only; turn on remote access in Settings to use other devices".into());
    }
    Ok(args)
}

fn main() -> ExitCode {
    tracing_subscriber::fmt().with_target(false).init();

    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };

    // 엔진은 가볍게: 작업자 스레드 2개면 충분 (무거운 작업은 spawn_blocking)
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("failed to build tokio runtime");

    let engine = match DataRoot::detect(args.data_dir).map_err(|e| e.to_string()).and_then(|root| {
        Engine::open(root).map_err(|e| e.to_string())
    }) {
        Ok(engine) => Arc::new(engine),
        Err(e) => {
            eprintln!("error: cannot open data directory: {e}");
            return ExitCode::FAILURE;
        }
    };
    let port = args
        .port
        .or(engine.config().api.port)
        .unwrap_or(DEFAULT_PORT);

    rt.block_on(async move {
        let listener = match TcpListener::bind((args.bind, port)).await {
            Ok(l) => l,
            Err(e) => {
                eprintln!("error: cannot listen on {}:{port}: {e}", args.bind);
                if let Some(hint) = dse_api::bind_error_hint(&e) {
                    eprintln!("hint: {hint}");
                }
                return ExitCode::FAILURE;
            }
        };
        let addr = listener.local_addr().expect("local addr");
        let token = dse_api::generate_token();
        let data_dir = engine.data_root().path().display().to_string();
        let state = ApiState::new(Arc::clone(&engine), token.clone());
        // 자동 백업 예약 (예약이 없으면 깨울 때까지 잠들어 있다)
        tokio::spawn(Arc::clone(&engine).run_backup_scheduler());
        // 다른 기기의 브라우저 접속 (켰을 때만 포트를 연다, M4)
        tokio::spawn(dse_api::run_remote(Arc::clone(&engine)));
        // 새 판 확인만 (헤드리스는 스스로 설치하지 않고 릴리스 페이지를 안내한다)
        tokio::spawn(Arc::clone(&engine).run_update_checker());

        println!("{ENGINE_NAME} {ENGINE_VERSION} (headless)");
        println!("Data: {data_dir}");
        println!("Open: http://{addr}/#token={token}");

        let code = tokio::select! {
            res = dse_api::serve(listener, state) => match res {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("error: server stopped: {e}");
                    ExitCode::FAILURE
                }
            },
            _ = tokio::signal::ctrl_c() => {
                println!("Shutting down (stopping running servers, up to {}s)…", dse_core::STOP_GRACE.as_secs());
                ExitCode::SUCCESS
            }
        };
        // 실행 중인 마인크래프트 서버를 저장·정상 종료시킨 뒤 끝낸다
        engine.shutdown().await;
        code
    })
}
