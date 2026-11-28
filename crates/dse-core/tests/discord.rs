//! 디스코드 웹훅 통합 테스트: 비밀값 저장, 가린 주소, 전송·묶음, 제한 대기(429), 404 정지, 권한

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};

use dse_core::{
    AddDiscordWebhook, DataRoot, DataRootMode, Engine, InstanceId, InstanceStatus, Principal,
    UpdateDiscordWebhook,
    instance::{Channel, INSTANCE_FILE, InstanceManifest, SERVER_DIR, ServerKind, Source, SourceType},
    provision::bedrock::BedrockPlatform,
};
use serde_json::Value;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

const WAIT: Duration = Duration::from_secs(15);
const TOKEN: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-_abcd";

/// 보낼 응답: 상태 코드와 헤더
type Reply = (u16, Vec<(&'static str, &'static str)>);

/// 받은 요청 (경로, 본문)과 보낼 응답 차례
#[derive(Default)]
struct Mock {
    received: Mutex<Vec<(String, Value)>>,
    replies: Mutex<VecDeque<Reply>>,
}

async fn start_mock() -> (Arc<Mock>, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let mock = Arc::new(Mock::default());
    let shared = Arc::clone(&mock);
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else { return };
            let mock = Arc::clone(&shared);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let (head_end, length) = loop {
                    let n = socket.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..pos]).to_lowercase();
                        let length = head
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0)))
                            .unwrap_or(0);
                        break (pos + 4, length);
                    }
                };
                while buf.len() < head_end + length {
                    let n = socket.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                let path = head.split_whitespace().nth(1).unwrap_or_default().to_owned();
                let body: Value = serde_json::from_slice(&buf[head_end..head_end + length]).unwrap_or(Value::Null);
                mock.received.lock().unwrap().push((path, body));
                let (status, headers) = mock.replies.lock().unwrap().pop_front().unwrap_or((204, Vec::new()));
                let mut reply = format!("HTTP/1.1 {status} X\r\nContent-Length: 0\r\nConnection: close\r\n");
                for (k, v) in headers {
                    reply.push_str(&format!("{k}: {v}\r\n"));
                }
                reply.push_str("\r\n");
                let _ = socket.write_all(reply.as_bytes()).await;
            });
        }
    });
    (mock, base)
}

struct Fixture {
    tmp: tempfile::TempDir,
    engine: Arc<Engine>,
    id: InstanceId,
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let root = DataRoot::at(tmp.path().join("dse"), DataRootMode::Custom);
    root.ensure_layout().unwrap();
    let manifest = InstanceManifest::new(
        "디스코드 서버",
        ServerKind::Bedrock,
        Source { source_type: SourceType::Vanilla, channel: Some(Channel::Release), version: Some("1.0.0".into()), software: None, build: None },
    )
    .unwrap();
    let dir = root.instances_dir().join(manifest.id.as_str());
    let server = dir.join(SERVER_DIR);
    std::fs::create_dir_all(server.join("worlds").join("Test World")).unwrap();
    manifest.save(&dir.join(INSTANCE_FILE)).unwrap();
    std::fs::write(server.join("server.properties"), "level-name=Test World\r\nallow-list=false\r\n").unwrap();
    std::fs::write(server.join("allowlist.json"), "[]").unwrap();
    std::fs::write(server.join("permissions.json"), "[]").unwrap();
    let exe = BedrockPlatform::current().unwrap().executable();
    std::fs::copy(env!("CARGO_BIN_EXE_dse-fake-server"), server.join(exe)).unwrap();
    let id = manifest.id.clone();
    Fixture { engine: Arc::new(Engine::open(root).unwrap()), tmp, id }
}

impl Fixture {
    async fn wait_status(&self, want: InstanceStatus) {
        let end = tokio::time::Instant::now() + WAIT;
        while self.engine.get_instance(&Principal::LocalUi, &self.id).unwrap().status != want {
            assert!(tokio::time::Instant::now() < end, "timed out waiting for {want:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

async fn wait_for(mock: &Mock, count: usize) {
    let end = tokio::time::Instant::now() + WAIT;
    while mock.received.lock().unwrap().len() < count {
        assert!(tokio::time::Instant::now() < end, "only {} requests arrived", mock.received.lock().unwrap().len());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn webhook_url(n: u8) -> String {
    format!("https://discord.com/api/webhooks/12345678901234567{n}/{TOKEN}")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn events_are_sent_batched_and_rate_limits_are_followed() {
    let f = fixture();
    let who = Principal::LocalUi;
    let (mock, base) = start_mock().await;
    f.engine.set_discord_endpoint_for_tests(&base);

    // 에이전트는 비밀값을 다룰 수 없다
    let agent = Principal::Agent { token_id: "t".into() };
    let req = AddDiscordWebhook { name: "알림".into(), url: webhook_url(1), categories: vec!["connection".into()] };
    assert!(f.engine.add_discord_webhook(&agent, &f.id, req.clone()).await.is_err());
    let bad = AddDiscordWebhook { url: "https://example.com/hook".into(), ..req.clone() };
    assert!(f.engine.add_discord_webhook(&who, &f.id, bad).await.is_err());

    let list = f.engine.add_discord_webhook(&who, &f.id, req).await.unwrap();
    assert_eq!(list.len(), 1);
    assert!(!list[0].url.contains(TOKEN), "masked: {}", list[0].url);
    let manifest = std::fs::read_to_string(f.tmp.path().join("dse").join("instances").join(f.id.as_str()).join(INSTANCE_FILE)).unwrap();
    assert!(!manifest.contains(TOKEN), "the URL is not stored in instance.toml");
    let secrets = std::fs::read(f.tmp.path().join("dse").join("secrets.bin")).unwrap();
    if cfg!(windows) {
        assert!(!secrets.windows(20).any(|w| w == &TOKEN.as_bytes()[..20]), "secrets are encrypted");
    }

    // 시험 메시지
    let result = f.engine.test_discord_webhook(&who, &f.id, &list[0].id).await.unwrap();
    assert!(result.ok, "{:?}", result.message);
    wait_for(&mock, 1).await;
    {
        let received = mock.received.lock().unwrap();
        let (path, body) = &received[0];
        assert_eq!(path, &format!("/api/webhooks/123456789012345671/{TOKEN}"));
        assert_eq!(body["allowed_mentions"]["parse"], serde_json::json!([]));
    }

    // 첫 전송은 제한에 걸리고, 기다렸다 다시 보낸다
    mock.replies.lock().unwrap().push_back((429, vec![("Retry-After", "0.3")]));
    f.engine.start_instance(&who, &f.id).unwrap();
    f.wait_status(InstanceStatus::Running).await;
    f.engine.send_command(&who, &f.id, "join Steve|2535400000000001").unwrap();
    f.engine.send_command(&who, &f.id, "join Alex Kim|2535400000000002").unwrap();
    wait_for(&mock, 3).await;
    let received = mock.received.lock().unwrap().clone();
    let delivered = &received.last().unwrap().1;
    let text = delivered["embeds"][0]["description"].as_str().unwrap();
    assert!(text.contains("입장 \\· Steve") || text.contains("**입장** · Steve"), "{text}");
    assert!(text.contains("Alex Kim"), "{text}");
    assert_eq!(text.lines().count(), 2, "two joins in one message: {text}");
    assert_eq!(received[1].1, received[2].1, "the rate-limited message is sent again");
    let views = f.engine.discord_webhooks(&who, &f.id).unwrap();
    assert!(views[0].sent >= 2);

    // 디스코드가 웹훅을 지웠으면 멈춘다
    mock.replies.lock().unwrap().push_back((404, Vec::new()));
    f.engine.send_command(&who, &f.id, "leave Steve|2535400000000001").unwrap();
    let end = tokio::time::Instant::now() + WAIT;
    while f.engine.discord_webhooks(&who, &f.id).unwrap()[0].broken.is_none() {
        assert!(tokio::time::Instant::now() < end, "webhook was not stopped");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let before = mock.received.lock().unwrap().len();
    f.engine.send_command(&who, &f.id, "leave Alex Kim|2535400000000002").unwrap();
    tokio::time::sleep(Duration::from_millis(2_600)).await;
    assert_eq!(mock.received.lock().unwrap().len(), before, "a stopped webhook gets nothing");

    // 주소를 다시 넣으면 풀린다
    let id = views[0].id.clone();
    let req = UpdateDiscordWebhook { url: Some(webhook_url(2)), ..UpdateDiscordWebhook::default() };
    let views = f.engine.update_discord_webhook(&who, &f.id, &id, req).await.unwrap();
    assert!(views[0].broken.is_none());

    let views = f.engine.remove_discord_webhook(&who, &f.id, &id).await.unwrap();
    assert!(views.is_empty());
    f.engine.stop_instance(&who, &f.id).unwrap();
    f.wait_status(InstanceStatus::Stopped).await;
}

#[tokio::test]
async fn discord_categories_are_collected() {
    let f = fixture();
    let who = Principal::LocalUi;
    let req = AddDiscordWebhook { name: "전투".into(), url: webhook_url(3), categories: vec!["combat".into()] };
    f.engine.add_discord_webhook(&who, &f.id, req).await.unwrap();
    let status = f.engine.collector_status(&who, &f.id).unwrap();
    assert!(status.categories.contains(&"combat".to_owned()), "{:?}", status.categories);
}
