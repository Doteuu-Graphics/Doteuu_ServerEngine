//! 이벤트 WebSocket `/api/v1/events`
//!
//! - **인증**: 브라우저 WebSocket은 헤더를 못 붙이므로 하위 프로토콜로 토큰을 보낸다.
//!   `new WebSocket(url, ["dse.v1", "auth.<토큰>"])` → 서버는 `dse.v1`로 응답. (URL에 토큰을 넣지 않아 로그에 안 남음)
//! - **전송**: 서버 → 클라이언트 메시지는 항상 이벤트 **배열**(JSON). 이벤트가 생기면 최대 50ms 모아서 보낸다.
//!   상태·작업 이벤트는 항상, 콘솔·자원 통계·이벤트 메뉴 항목은 구독한 인스턴스만 보낸다.
//! - **구독**: 클라이언트 → 서버 `{"type":"subscribe","console":[id...],"stats":[id...],"events":[id...],"logs":[id...],"world":[id...],"host":true}`
//!   (보낼 때마다 구독 전체를 교체). 자원 통계는 구독자가 있을 때만 샘플링된다.
//! - 느려서 이벤트를 놓치면 `{"type":"resync"}`를 보낸다 → 클라이언트는 REST로 다시 조회.

use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

use axum::{
    extract::{
        State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, StatusCode, header::SEC_WEBSOCKET_PROTOCOL},
    response::{IntoResponse, Response},
};
use dse_core::{
    ENGINE_VERSION, EventsGuard, InstanceId, LogsGuard, Principal, WorldGuard, events::EngineEvent, monitor::StatsGuard,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{sync::broadcast::error::RecvError, time::Instant};

use crate::{ApiState, auth};

const PROTOCOL: &str = "dse.v1";
const AUTH_PREFIX: &str = "auth.";
const BATCH_WINDOW: Duration = Duration::from_millis(50);
const BATCH_MAX: usize = 500;

pub async fn events(
    State(state): State<ApiState>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let token = headers
        .get(SEC_WEBSOCKET_PROTOCOL)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| {
            v.split(',')
                .map(str::trim)
                .find_map(|p| p.strip_prefix(AUTH_PREFIX))
        });
    let Some((token, who)) = token.and_then(|t| Some((t.to_owned(), auth::principal_for(&state, t)?))) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    ws.protocols([PROTOCOL])
        .max_message_size(64 * 1024)
        .on_upgrade(move |socket| session(socket, state, who, token))
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum ClientMessage {
    Subscribe {
        #[serde(default)]
        console: Vec<String>,
        #[serde(default)]
        stats: Vec<String>,
        /// 이벤트 메뉴 실시간 항목
        #[serde(default)]
        events: Vec<String>,
        /// 로그 메뉴 실시간 기록
        #[serde(default)]
        logs: Vec<String>,
        /// 월드 화면 위치
        #[serde(default)]
        world: Vec<String>,
        #[serde(default)]
        host: bool,
    },
}

#[derive(Default)]
struct Subscriptions {
    console: HashSet<InstanceId>,
    stats: HashMap<InstanceId, StatsGuard>,
    events: HashMap<InstanceId, EventsGuard>,
    logs: HashMap<InstanceId, LogsGuard>,
    world: HashMap<InstanceId, WorldGuard>,
    host: Option<StatsGuard>,
}

impl Subscriptions {
    fn wants(&self, ev: &EngineEvent) -> bool {
        match ev {
            EngineEvent::Status { .. }
            | EngineEvent::Task { .. }
            | EngineEvent::Players { .. }
            | EngineEvent::Recovery { .. }
            | EngineEvent::InstanceRemoved { .. }
            | EngineEvent::AppUpdate { .. } => true,
            EngineEvent::Console { instance_id, .. } => self.console.contains(instance_id),
            EngineEvent::Stats { instance_id, .. } => self.stats.contains_key(instance_id),
            EngineEvent::Host { .. } => self.host.is_some(),
            EngineEvent::Activity { instance_id, .. } => self.events.contains_key(instance_id),
            EngineEvent::Log { instance_id, .. } => self.logs.contains_key(instance_id),
            EngineEvent::World { instance_id, .. } => self.world.contains_key(instance_id),
        }
    }
}

async fn session(mut socket: WebSocket, state: ApiState, who: Principal, token: String) {
    // 로그아웃하거나 기기를 내보내면 열려 있던 연결도 바로 끊는다
    let mut logouts = state.engine.remote_session_changes();
    // 원격 접속을 끄거나 바꾸면 포트를 다시 연다: 원격 연결은 끊고, 아직 들어올 수 있으면 화면이 다시 잇는다
    let mut settings = state.engine.remote_settings_changes();
    let remote = matches!(who, Principal::RemoteUser { .. });
    let mut events = state.engine.subscribe();
    let mut subs = Subscriptions::default();
    let mut pending: Vec<Value> = vec![json!({ "type": "hello", "version": ENGINE_VERSION })];
    let mut deadline: Option<Instant> = Some(Instant::now());

    loop {
        let flush_at = deadline;
        tokio::select! {
            msg = socket.recv() => match msg {
                Some(Ok(Message::Text(text))) => {
                    if let Some(err) = handle_client(&state, &who, &mut subs, &text) {
                        pending.push(json!({ "type": "error", "message": err }));
                        deadline.get_or_insert_with(Instant::now);
                    }
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                Some(Ok(_)) => {}
            },
            Ok(()) = logouts.changed() => {
                if auth::principal_for(&state, &token).is_none() {
                    break;
                }
            }
            Ok(()) = settings.changed(), if remote => break,
            ev = events.recv() => match ev {
                Ok(ev) => {
                    if subs.wants(&ev) {
                        pending.push(serde_json::to_value(&ev).unwrap_or(Value::Null));
                        deadline.get_or_insert_with(|| Instant::now() + BATCH_WINDOW);
                        if pending.len() >= BATCH_MAX {
                            deadline = Some(Instant::now());
                        }
                    }
                }
                Err(RecvError::Lagged(_)) => {
                    pending.push(json!({ "type": "resync" }));
                    deadline = Some(Instant::now());
                }
                Err(RecvError::Closed) => break,
            },
            _ = tokio::time::sleep_until(flush_at.unwrap_or_else(Instant::now)), if flush_at.is_some() => {
                let batch = Value::Array(std::mem::take(&mut pending));
                deadline = None;
                if socket.send(Message::Text(batch.to_string().into())).await.is_err() {
                    break;
                }
            }
        }
    }
    // subs(통계 구독 가드)가 여기서 버려지며 샘플링 구독도 해제된다
}

/// 구독 메시지 처리. 오류가 있으면 설명을 돌려준다.
fn handle_client(
    state: &ApiState,
    who: &Principal,
    subs: &mut Subscriptions,
    text: &str,
) -> Option<String> {
    let msg: ClientMessage = match serde_json::from_str(text) {
        Ok(m) => m,
        Err(e) => return Some(format!("invalid message: {e}")),
    };
    match msg {
        ClientMessage::Subscribe {
            console,
            stats,
            events,
            logs,
            world,
            host,
        } => {
            let parse = |ids: Vec<String>| -> Result<Vec<InstanceId>, String> {
                ids.iter()
                    .map(|s| InstanceId::parse(s).map_err(|e| e.to_string()))
                    .collect()
            };
            let console = match parse(console) {
                Ok(v) => v,
                Err(e) => return Some(e),
            };
            let stats_ids = match parse(stats) {
                Ok(v) => v,
                Err(e) => return Some(e),
            };
            let event_ids = match parse(events) {
                Ok(v) => v,
                Err(e) => return Some(e),
            };
            let log_ids = match parse(logs) {
                Ok(v) => v,
                Err(e) => return Some(e),
            };
            let world_ids = match parse(world) {
                Ok(v) => v,
                Err(e) => return Some(e),
            };

            // 콘솔: 읽기 권한 확인 (존재하지 않는 인스턴스는 무시하지 않고 오류)
            for id in &console {
                if let Err(e) = state.engine.get_instance(who, id) {
                    return Some(e.to_string());
                }
            }
            // 통계: 이미 있는 가드는 유지, 빠진 것은 해제, 새것은 구독
            let mut next_stats = HashMap::new();
            for id in stats_ids {
                let guard = match subs.stats.remove(&id) {
                    Some(g) => g,
                    None => match state.engine.watch_instance_stats(who, &id) {
                        Ok(g) => g,
                        Err(e) => return Some(e.to_string()),
                    },
                };
                next_stats.insert(id, guard);
            }
            // 이벤트: 통계와 같이 가드로 구독 수를 센다
            let mut next_events = HashMap::new();
            for id in event_ids {
                let guard = match subs.events.remove(&id) {
                    Some(g) => g,
                    None => match state.engine.watch_instance_events(who, &id) {
                        Ok(g) => g,
                        Err(e) => return Some(e.to_string()),
                    },
                };
                next_events.insert(id, guard);
            }
            let mut next_logs = HashMap::new();
            for id in log_ids {
                let guard = match subs.logs.remove(&id) {
                    Some(g) => g,
                    None => match state.engine.watch_instance_logs(who, &id) {
                        Ok(g) => g,
                        Err(e) => return Some(e.to_string()),
                    },
                };
                next_logs.insert(id, guard);
            }
            let mut next_world = HashMap::new();
            for id in world_ids {
                let guard = match subs.world.remove(&id) {
                    Some(g) => g,
                    None => match state.engine.watch_world(who, &id) {
                        Ok(g) => g,
                        Err(e) => return Some(e.to_string()),
                    },
                };
                next_world.insert(id, guard);
            }
            subs.console = console.into_iter().collect();
            subs.logs = next_logs;
            subs.world = next_world;
            subs.stats = next_stats;
            subs.events = next_events;
            subs.host = match (host, subs.host.take()) {
                (true, Some(g)) => Some(g),
                (true, None) => state.engine.watch_host_stats(who).ok(),
                (false, _) => None,
            };
            None
        }
    }
}
