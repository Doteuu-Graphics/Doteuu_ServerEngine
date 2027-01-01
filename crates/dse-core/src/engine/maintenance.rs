//! 점검 (Doteuu_Core `SERVER_ADDONS.md` §2)
//!
//! - 계획은 `instance.toml`에 두고, 실제 시각으로 펼쳐 `<서버 폴더>/dot/maintenance.json`에 적는다.
//!   예고·내보내기·접속 막기는 서버 안의 점검 모드(도트 점검)가 그 파일만 보고 한다.
//! - 점검 중에 서버가 꺼져 있으면 엔진이 같은 포트에서 상태 응답과 접속 거절을 대신한다
//!   (런처와 게임의 서버 목록에 "점검 중"이 보이게). 서버를 시작하기 직전에 포트를 놓는다.
//! - 점검 계획이 있는 서버가 없으면 아무 일도 하지 않는다.

use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::Path,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{Semaphore, broadcast::error::RecvError},
};

use super::{Engine, plugins::addon_folder};
use crate::{
    CoreError, CoreResult, InstanceId, InstanceStatus, Principal,
    authz::{Access, authorize},
    events::EngineEvent,
    instance::{INSTANCE_FILE, JavaSoftware, SERVER_DIR, ServerKind},
    maintenance::{self, MaintenanceKind, MaintenancePlan, RegularMaintenance, Window, utc},
    util::{new_ulid, write_atomic},
};

/// 엔진과 서버 안의 도트 모드가 주고받는 폴더
pub(super) const DOT_DIR: &str = "dot";
const MAX_SLEEP: Duration = Duration::from_secs(3600);
/// 포트를 아직 다른 프로그램이 쓰고 있으면 다시 해 보는 간격
const RETRY: Duration = Duration::from_secs(20);

/// 점검 계획이 바뀌면 깨우고, 대신 답하는 중인 포트를 기억한다
#[derive(Debug, Default)]
pub(super) struct MaintenanceState {
    wake: Arc<tokio::sync::Notify>,
    standing: std::sync::Mutex<HashMap<InstanceId, Standing>>,
}

#[derive(Debug)]
struct Standing {
    port: u16,
    window: Window,
    /// 답하는 중. 없으면 포트를 열지 못했다
    task: Option<tokio::task::JoinHandle<()>>,
    problem: Option<String>,
}

impl Drop for Standing {
    fn drop(&mut self) {
        if let Some(t) = &self.task {
            t.abort();
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowView {
    pub id: String,
    pub kind: MaintenanceKind,
    pub starts_at: String,
    pub ends_at: Option<String>,
    pub message: String,
    pub active: bool,
    /// 정기 점검의 한 회차
    pub regular: bool,
}

/// 서버 안의 도트 모드
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddonState {
    /// 켜진 파일이 폴더에 있다
    pub installed: bool,
    /// 서버가 켜졌을 때 모드가 남긴 판 번호
    pub version: Option<String>,
    pub at: Option<String>,
    /// 파일을 읽지 못한 이유
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MaintenanceView {
    pub regular: Vec<RegularMaintenance>,
    /// 가까운 점검부터
    pub windows: Vec<WindowView>,
    pub allow_ops: bool,
    pub allow_names: Vec<String>,
    pub stand_in: bool,
    /// 지금 엔진이 서버를 대신해 답하는 중
    pub standing_in: bool,
    /// 대신 답하지 못한 이유
    pub stand_in_problem: Option<String>,
    pub addon: AddonState,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateMaintenance {
    pub regular: Vec<RegularMaintenance>,
    pub allow_ops: bool,
    #[serde(default)]
    pub allow_names: Vec<String>,
    pub stand_in: bool,
}

/// 점검 하나를 넣거나 바꾼다
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PutMaintenance {
    /// 바꿀 점검. 없으면 새로 만든다
    #[serde(default)]
    pub id: Option<String>,
    pub kind: MaintenanceKind,
    /// 시작까지 남은 초 (0이면 지금). 시각으로 정하면 비운다
    #[serde(default)]
    pub in_secs: Option<u64>,
    /// 유닉스 초
    #[serde(default)]
    pub starts_at: Option<u64>,
    #[serde(default)]
    pub ends_at: Option<u64>,
    #[serde(default)]
    pub message: String,
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// 파일을 바뀔 때만 쓴다
pub(super) fn write_json(path: &Path, value: &Value) -> CoreResult<()> {
    let text = format!("{}\n", serde_json::to_string_pretty(value).expect("json"));
    if std::fs::read_to_string(path).is_ok_and(|old| old == text) {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| CoreError::io(dir, e))?;
    }
    write_atomic(path, text.as_bytes()).map_err(|e| CoreError::io(path, e))
}

/// 서버 안의 모드가 쓴 파일. 없거나 읽을 수 없거나 더 새 형식이면 `None`.
pub(super) fn read_json(path: &Path, max: u64) -> Option<Value> {
    if std::fs::metadata(path).ok()?.len() > max {
        return None;
    }
    let value: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    (value.get("schemaVersion")?.as_u64()? == 1).then_some(value)
}

impl Engine {
    /// 도트 모드 하나가 들어 있는지, 마지막으로 켜졌을 때의 상태
    pub(super) fn addon_state(&self, id: &InstanceId, software: JavaSoftware, jar: &str, state_file: &str) -> AddonState {
        let server = self.instance_dir(id).join(SERVER_DIR);
        let installed = std::fs::read_dir(server.join(addon_folder(software))).into_iter().flatten().flatten().any(|e| {
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            name.starts_with(jar) && name.ends_with(".jar")
        });
        let state = read_json(&server.join(DOT_DIR).join(state_file), 8 * 1024 * 1024);
        let text = |key: &str| state.as_ref().and_then(|s| s.get(key)).and_then(Value::as_str).map(|s| s.chars().take(300).collect::<String>());
        AddonState { installed, version: text("version"), at: text("at"), error: text("error") }
    }

    fn maintenance_plan(&self, id: &InstanceId) -> CoreResult<MaintenancePlan> {
        let instances = self.instances.read().expect("instances lock");
        Ok(instances.get(id).ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?.manifest.maintenance.clone())
    }

    pub fn maintenance(&self, who: &Principal, id: &InstanceId) -> CoreResult<MaintenanceView> {
        authorize(who, Access::Read)?;
        let software = self.java_software(id)?;
        let plan = self.maintenance_plan(id)?;
        let now = now_secs();
        let (standing_in, stand_in_problem) = {
            let standing = self.maintenance.standing.lock().expect("maintenance lock");
            standing.get(id).map_or((false, None), |s| (s.task.is_some(), s.problem.clone()))
        };
        Ok(MaintenanceView {
            windows: plan
                .windows(now)
                .into_iter()
                .map(|w| WindowView {
                    regular: plan.regular.iter().any(|r| w.id.strip_prefix(&r.id).is_some_and(|rest| rest.starts_with('-'))),
                    active: w.is_active(now),
                    starts_at: utc(w.starts_at),
                    ends_at: w.ends_at.map(utc),
                    id: w.id,
                    kind: w.kind,
                    message: w.message,
                })
                .collect(),
            regular: plan.regular,
            allow_ops: plan.allow_ops,
            allow_names: plan.allow_names,
            stand_in: plan.stand_in,
            standing_in,
            stand_in_problem,
            addon: self.addon_state(id, software, "dot-maintenance", "maintenance-state.json"),
        })
    }

    fn change_maintenance(&self, id: &InstanceId, f: impl FnOnce(&mut MaintenancePlan, u64) -> CoreResult<()>) -> CoreResult<()> {
        let now = now_secs();
        let plan = {
            let mut instances = self.instances.write().expect("instances lock");
            let record = instances.get_mut(id).ok_or_else(|| CoreError::InstanceNotFound(id.to_string()))?;
            if record.manifest.kind != ServerKind::Java {
                return Err(CoreError::Unsupported("maintenance mode is for Java servers".into()));
            }
            let mut manifest = record.manifest.clone();
            f(&mut manifest.maintenance, now)?;
            if manifest != record.manifest {
                manifest.save(&self.instance_dir(id).join(INSTANCE_FILE))?;
                record.manifest = manifest;
            }
            record.manifest.maintenance.clone()
        };
        self.write_maintenance(id, &plan, now)?;
        self.maintenance.wake.notify_one();
        Ok(())
    }

    /// 점검 계획을 서버 폴더에 적는다. 한 번도 쓰지 않은 서버에는 만들지 않는다.
    fn write_maintenance(&self, id: &InstanceId, plan: &MaintenancePlan, now: u64) -> CoreResult<()> {
        let path = self.instance_dir(id).join(SERVER_DIR).join(DOT_DIR).join("maintenance.json");
        if plan.is_unused() && !path.exists() {
            return Ok(());
        }
        write_json(&path, &plan.document(now))
    }

    /// 복원한 폴더에는 백업 때의 점검 파일이 들어 있다: 지금 계획으로 다시 쓴다
    pub(super) fn maintenance_after_restore(&self, id: &InstanceId) {
        let written = self.maintenance_plan(id).and_then(|plan| self.write_maintenance(id, &plan, now_secs()));
        if let Err(e) = written {
            tracing::warn!("the maintenance plan of {id} was not written after the restore: {e}");
        }
        self.maintenance.wake.notify_one();
    }

    /// 켜지 못했다: 대신 답하던 자리로 돌아간다
    pub(super) fn step_back(&self) {
        self.maintenance.wake.notify_one();
    }

    /// 정기 점검, 들어올 수 있는 사람
    pub fn update_maintenance(&self, who: &Principal, id: &InstanceId, req: UpdateMaintenance) -> CoreResult<MaintenanceView> {
        authorize(who, Access::Manage)?;
        let count = req.regular.iter().filter(|r| r.enabled).count();
        self.change_maintenance(id, |plan, now| {
            plan.set_rules(req.regular, req.allow_ops, req.allow_names, req.stand_in, new_id)?;
            plan.prune(now);
            Ok(())
        })?;
        self.admin_log(who, id, "maintenance.rules", json!({ "regular": count }));
        self.maintenance(who, id)
    }

    /// 점검을 시작·예약하거나, 끝나는 시각과 메시지를 바꾼다
    pub fn put_maintenance(&self, who: &Principal, id: &InstanceId, req: PutMaintenance) -> CoreResult<MaintenanceView> {
        authorize(who, Access::Manage)?;
        let mut saved = None;
        self.change_maintenance(id, |plan, now| {
            let old = match &req.id {
                Some(wid) => Some(plan.windows(now).into_iter().find(|w| w.id == *wid).ok_or_else(|| CoreError::InvalidInput("no such maintenance".into()))?),
                None => None,
            };
            let starts_at = match (req.in_secs, req.starts_at, &old) {
                // 이미 시작한 점검의 시작 시각은 바꾸지 않는다
                (_, _, Some(o)) if o.starts_at <= now => o.starts_at,
                (Some(s), _, _) => now.saturating_add(s),
                (None, Some(t), _) => t.max(now),
                (None, None, Some(o)) => o.starts_at,
                (None, None, None) => return Err(CoreError::InvalidInput("say when the maintenance starts".into())),
            };
            let window = Window { id: old.map_or_else(new_id, |o| o.id), kind: req.kind, starts_at, ends_at: req.ends_at, message: req.message };
            saved = Some(window.clone());
            plan.put(window, now)
        })?;
        if let Some(w) = saved {
            let action = if req.id.is_some() { "maintenance.change" } else { "maintenance.start" };
            self.admin_log(who, id, action, json!({ "kind": w.kind, "startsAt": utc(w.starts_at), "endsAt": w.ends_at.map(utc) }));
        }
        self.maintenance(who, id)
    }

    /// 점검을 끝내거나 취소한다 (정기 점검이면 그 회차만)
    pub fn close_maintenance(&self, who: &Principal, id: &InstanceId, window: &str) -> CoreResult<MaintenanceView> {
        authorize(who, Access::Manage)?;
        self.change_maintenance(id, |plan, now| plan.close(window, now))?;
        self.admin_log(who, id, "maintenance.end", Value::Null);
        self.maintenance(who, id)
    }

    /// 서버를 시작하기 직전: 대신 답하던 포트를 놓는다
    pub(super) fn step_aside(&self, id: &InstanceId) {
        self.maintenance.standing.lock().expect("maintenance lock").remove(id);
    }

    /// 꺼져 있고(다시 시작을 기다리는 것도 아닌) 점검 중인 서버면 대신 답할 포트와 점검
    fn stand_in_for(&self, id: &InstanceId, plan: &MaintenancePlan, now: u64) -> Option<(u16, Window)> {
        if !plan.stand_in {
            return None;
        }
        let window = maintenance::active(&plan.windows(now), now)?.clone();
        let runtime = self.runtime(id);
        if !matches!(runtime.status(), InstanceStatus::Stopped | InstanceStatus::Crashed) || runtime.snapshot().recovery.is_some() {
            return None;
        }
        // 백업·복원이 파일을 만지는 동안도 꺼져 있는 것이므로 그대로 답한다
        let from_file = std::fs::read_to_string(self.instance_dir(id).join(SERVER_DIR).join("server.properties"))
            .ok()
            .and_then(|t| crate::provision::properties::get(&t, "server-port").and_then(|v| v.parse::<u16>().ok()));
        let set = self.instances.read().expect("instances lock").get(id).and_then(|r| r.manifest.java.as_ref().and_then(|j| j.port));
        from_file.or(set).filter(|p| *p != 0).map(|p| (p, window))
    }

    /// 모든 서버의 점검을 지금 시각에 맞춘다. 다음에 볼 시각과, 점검 중인 서버가 있는지.
    async fn settle_maintenance(&self, bind: IpAddr) -> (Option<u64>, bool) {
        let now = now_secs();
        let plans: Vec<(InstanceId, MaintenancePlan)> = {
            let instances = self.instances.read().expect("instances lock");
            instances.iter().filter(|(_, r)| !r.manifest.maintenance.is_unused()).map(|(i, r)| (i.clone(), r.manifest.maintenance.clone())).collect()
        };
        let mut next: Option<u64> = None;
        let mut any_active = false;
        let mut wanted = HashMap::new();
        for (id, plan) in &plans {
            if let Err(e) = self.write_maintenance(id, plan, now) {
                tracing::warn!("maintenance file of {id} was not written: {e}");
            }
            let windows = plan.windows(now);
            any_active |= maintenance::active(&windows, now).is_some();
            for t in windows.iter().flat_map(|w| [Some(w.starts_at), w.ends_at]).flatten().filter(|t| *t > now) {
                next = Some(next.map_or(t, |n| n.min(t)));
            }
            if let Some(w) = self.stand_in_for(id, plan, now) {
                wanted.insert(id.clone(), w);
            }
        }
        let leaving: Vec<_> = {
            let mut standing = self.maintenance.standing.lock().expect("maintenance lock");
            let old: Vec<InstanceId> = standing
                .iter()
                .filter(|(id, s)| s.task.is_none() || !wanted.get(*id).is_some_and(|(port, w)| *port == s.port && *w == s.window))
                .map(|(id, _)| id.clone())
                .collect();
            wanted.retain(|id, _| !standing.contains_key(id) || old.contains(id));
            old.iter().filter_map(|id| standing.remove(id)).filter_map(|mut s| s.task.take()).collect()
        };
        // 같은 포트를 바로 다시 열 수 있게 완전히 놓을 때까지 기다린다
        for task in leaving {
            task.abort();
            let _ = task.await;
        }
        for (id, (port, window)) in wanted {
            let opened = TcpListener::bind(SocketAddr::new(bind, port)).await;
            let mut standing = self.maintenance.standing.lock().expect("maintenance lock");
            // 여는 사이에 서버를 시작했으면 바로 놓는다
            if self.runtime(&id).is_active() {
                continue;
            }
            let (task, problem) = match opened {
                Ok(listener) => (Some(tokio::spawn(answer_all(listener, window.clone()))), None),
                Err(e) => {
                    let again = now + RETRY.as_secs();
                    next = Some(next.map_or(again, |n| n.min(again)));
                    (None, Some(format!("port {port}: {e}")))
                }
            };
            standing.insert(id, Standing { port, window, task, problem });
        }
        (next, any_active)
    }

    /// 점검 실행기 (끝나지 않는다)
    pub(super) async fn run_maintenance(self: Arc<Self>) {
        self.run_maintenance_on(bind_address()).await;
    }

    async fn run_maintenance_on(self: Arc<Self>, bind: IpAddr) {
        loop {
            // 점검 중일 때만 서버가 켜지고 꺼지는 것을 지켜본다 (놓치지 않게 먼저 구독한다)
            let mut events = self.subscribe();
            let (next, watch) = self.settle_maintenance(bind).await;
            let sleep = next.map(|t| Duration::from_secs(t.saturating_sub(now_secs())).min(MAX_SLEEP));
            tokio::select! {
                () = async {
                    match sleep {
                        Some(d) => tokio::time::sleep(d).await,
                        None => std::future::pending().await,
                    }
                } => {}
                () = self.maintenance.wake.notified() => {}
                () = async {
                    loop {
                        match events.recv().await {
                            Ok(EngineEvent::Status { .. } | EngineEvent::Recovery { .. } | EngineEvent::InstanceRemoved { .. }) | Err(RecvError::Lagged(_)) => break,
                            Ok(_) => {}
                            Err(RecvError::Closed) => std::future::pending().await,
                        }
                    }
                }, if watch => {}
            }
        }
    }
}

fn new_id() -> String {
    new_ulid().to_ascii_lowercase()
}

/// 게임 포트를 여는 주소. 개발 빌드의 시험은 `DSE_REMOTE_BIND`로 이 기기에만 연다 (방화벽 물음이 뜨지 않게).
fn bind_address() -> IpAddr {
    if cfg!(any(debug_assertions, feature = "loopback-probe"))
        && let Some(ip) = std::env::var("DSE_REMOTE_BIND").ok().and_then(|v| v.parse().ok())
    {
        return ip;
    }
    IpAddr::V4(Ipv4Addr::UNSPECIFIED)
}

// ---------------------------------------------------------------- 꺼진 서버 대신 답하기

/// 손님 한 명에게 쓰는 시간과 한 번에 받는 손님 수
const GUEST_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_GUESTS: usize = 32;
/// 악수 패킷은 이보다 크지 않다 (주소 255글자 + 모드 로더가 덧붙이는 표시)
const MAX_PACKET: usize = 4096;

async fn answer_all(listener: TcpListener, window: Window) {
    let window = Arc::new(window);
    let guests = Arc::new(Semaphore::new(MAX_GUESTS));
    loop {
        let Ok(permit) = Arc::clone(&guests).acquire_owned().await else { return };
        match listener.accept().await {
            Ok((stream, _)) => {
                let window = Arc::clone(&window);
                tokio::spawn(async move {
                    let _ = tokio::time::timeout(GUEST_TIMEOUT, answer(stream, &window)).await;
                    drop(permit);
                });
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(200)).await,
        }
    }
}

fn put_varint(out: &mut Vec<u8>, value: usize) {
    let mut v = value as u32;
    while v > 0x7f {
        out.push((v & 0x7f) as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

/// 번호 0번 패킷에 글 하나 (상태 응답과 로그인 거절이 같은 모양이다)
fn text_packet(text: &str) -> Vec<u8> {
    let mut body = vec![0u8];
    put_varint(&mut body, text.len());
    body.extend_from_slice(text.as_bytes());
    framed(&body)
}

fn framed(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 5);
    put_varint(&mut out, body.len());
    out.extend_from_slice(body);
    out
}

fn wrong() -> std::io::Error {
    std::io::ErrorKind::InvalidData.into()
}

async fn read_varint(stream: &mut TcpStream) -> std::io::Result<usize> {
    let mut value = 0u32;
    for i in 0..5 {
        let b = stream.read_u8().await?;
        value |= u32::from(b & 0x7f) << (7 * i);
        if b & 0x80 == 0 {
            return Ok(value as usize);
        }
    }
    Err(wrong())
}

async fn read_packet(stream: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let len = read_varint(stream).await?;
    if len == 0 || len > MAX_PACKET {
        return Err(wrong());
    }
    let mut body = vec![0u8; len];
    stream.read_exact(&mut body).await?;
    Ok(body)
}

async fn answer(mut stream: TcpStream, window: &Window) -> std::io::Result<()> {
    let hello = read_packet(&mut stream).await?;
    // 마지막 바이트가 다음 단계: 1 상태, 2 로그인, 3 다른 서버에서 넘어옴
    let (Some(0), Some(step)) = (hello.first(), hello.last()) else { return Err(wrong()) };
    let now = now_secs();
    if *step == 1 {
        loop {
            let body = read_packet(&mut stream).await?;
            match body[0] {
                0 => stream.write_all(&text_packet(&maintenance::status_json(window, now).to_string())).await?,
                // 핑은 받은 그대로 돌려준다
                1 if body.len() == 9 => {
                    stream.write_all(&framed(&body)).await?;
                    return stream.shutdown().await;
                }
                _ => return Err(wrong()),
            }
        }
    }
    // 로그인 시작을 읽고 거절한다 (읽지 않고 닫으면 글이 전해지지 않을 수 있다)
    read_packet(&mut stream).await?;
    let (_, screen) = maintenance::notice_text(window, now);
    stream.write_all(&text_packet(&json!({ "text": screen }).to_string())).await?;
    stream.shutdown().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DataRoot, DataRootMode};

    fn read_text(packet: &[u8]) -> String {
        // 길이(가변) + 0 + 글 길이(가변) + 글
        let skip = |mut i: usize| {
            while packet[i] & 0x80 != 0 {
                i += 1;
            }
            i + 1
        };
        let body = skip(0) + 1;
        String::from_utf8(packet[skip(body)..].to_vec()).unwrap()
    }

    async fn ask(port: u16, step: u8) -> std::io::Result<String> {
        let mut s = TcpStream::connect(("127.0.0.1", port)).await?;
        let mut hello = vec![0u8, 0xff, 0x05];
        put_varint(&mut hello, 9);
        hello.extend_from_slice(b"localhost");
        hello.extend_from_slice(&port.to_be_bytes());
        hello.push(step);
        s.write_all(&framed(&hello)).await?;
        s.write_all(&framed(if step == 1 { &[0][..] } else { b"\0\x05Steve" })).await?;
        if step == 1 {
            let mut ping = vec![1u8];
            ping.extend_from_slice(&7u64.to_be_bytes());
            s.write_all(&framed(&ping)).await?;
        }
        let mut all = Vec::new();
        s.read_to_end(&mut all).await?;
        if step == 1 {
            assert!(all.ends_with(&7u64.to_be_bytes()));
            all.truncate(all.len() - 10);
        }
        Ok(read_text(&all))
    }

    #[tokio::test]
    async fn a_stopped_server_is_answered_for_during_maintenance() {
        let dir = tempfile::tempdir().unwrap();
        let who = Principal::LocalUi;
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let id = {
            let source: crate::instance::Source = toml::from_str("type = \"vanilla\"\nversion = \"1.21.1\"\nsoftware = \"fabric\"").unwrap();
            let m = crate::instance::InstanceManifest::new("점검 서버", ServerKind::Java, source).unwrap();
            let home = dir.path().join("instances").join(m.id.as_str());
            std::fs::create_dir_all(home.join("server/mods")).unwrap();
            std::fs::write(home.join("server/mods/dot-maintenance-fabric-0.1.0+1.21.1.jar"), b"").unwrap();
            std::fs::write(home.join("server/server.properties"), format!("server-port={port}\n")).unwrap();
            m.save(&home.join(INSTANCE_FILE)).unwrap();
            m.id
        };
        let engine = Arc::new(Engine::open(DataRoot::at(dir.path(), DataRootMode::Custom)).unwrap());
        let task = tokio::spawn(Arc::clone(&engine).run_maintenance_on(Ipv4Addr::LOCALHOST.into()));
        assert!(engine.maintenance(&who, &id).unwrap().windows.is_empty());
        let file = engine.instance_dir(&id).join("server/dot/maintenance.json");
        assert!(!file.exists());

        let start = PutMaintenance { id: None, kind: MaintenanceKind::Emergency, in_secs: Some(0), starts_at: None, ends_at: None, message: "월드를 고치고 있어요.".into() };
        let view = engine.put_maintenance(&who, &id, start).unwrap();
        assert!(view.windows[0].active && view.addon.installed && !view.windows[0].regular);
        let doc: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(doc["windows"][0]["endsAt"], Value::Null);

        let mut status = None;
        for _ in 0..50 {
            if let Ok(s) = ask(port, 1).await {
                status = Some(serde_json::from_str::<Value>(&s).unwrap());
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let status = status.expect("answers");
        assert_eq!(status["dotMaintenance"]["message"], "월드를 고치고 있어요.");
        assert!(engine.maintenance(&who, &id).unwrap().standing_in);
        assert!(ask(port, 2).await.unwrap().contains("긴급 점검 중이에요"));

        // 끝나는 시각을 정하면 새 안내로 답한다
        let change = PutMaintenance {
            id: Some(view.windows[0].id.clone()),
            kind: MaintenanceKind::Emergency,
            in_secs: None,
            starts_at: None,
            ends_at: Some(now_secs() + 1800),
            message: "곧 끝나요".into(),
        };
        engine.put_maintenance(&who, &id, change).unwrap();
        let mut last = String::new();
        for _ in 0..50 {
            last = ask(port, 2).await.unwrap_or_default();
            if last.contains("30분 뒤") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(last.contains("30분 뒤") && last.contains("곧 끝나요"), "{last}");

        // 복원한 폴더의 옛 점검 파일은 지금 계획으로 바뀐다
        let now = std::fs::read(&file).unwrap();
        std::fs::write(&file, br#"{"windows":[]}"#).unwrap();
        engine.maintenance_after_restore(&id);
        let after: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(after["windows"], serde_json::from_slice::<Value>(&now).unwrap()["windows"]);

        // 서버를 켜기 직전에는 포트를 바로 놓는다
        engine.step_aside(&id);
        tokio::time::sleep(Duration::from_millis(100)).await;
        drop(std::net::TcpListener::bind(("127.0.0.1", port)).expect("port is free"));

        let view = engine.close_maintenance(&who, &id, &view.windows[0].id).unwrap();
        assert!(view.windows.is_empty() && !view.standing_in);
        task.abort();
    }
}
