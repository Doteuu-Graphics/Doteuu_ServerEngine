//! 자원 사용량 모니터링 (ARCHITECTURE.md §11: 아무도 보고 있지 않으면 샘플링하지 않는다)
//!
//! 화면이나 에이전트가 [`StatsHub::watch_instance`]/[`StatsHub::watch_host`]로 구독하면 그때부터
//! 2초 간격 샘플링 작업이 돌고, 마지막 구독(가드)이 사라지면 작업이 멈춘다.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
use tokio::sync::broadcast;

use crate::{
    InstanceId,
    events::{EngineEvent, HostStats, ProcessStats},
};

/// 샘플링 간격
pub const SAMPLE_INTERVAL: Duration = Duration::from_secs(2);

/// 인스턴스 ID → 실행 중인 프로세스 PID
pub type PidLookup = Arc<dyn Fn(&InstanceId) -> Option<u32> + Send + Sync>;

pub struct StatsHub {
    inner: Mutex<Subscriptions>,
    events: broadcast::Sender<EngineEvent>,
    pid_of: PidLookup,
}

#[derive(Default)]
struct Subscriptions {
    instances: HashMap<InstanceId, usize>,
    host: usize,
    /// 샘플링 작업이 돌고 있는지
    running: bool,
}

impl Subscriptions {
    fn is_empty(&self) -> bool {
        self.instances.is_empty() && self.host == 0
    }
}

impl std::fmt::Debug for StatsHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StatsHub").finish_non_exhaustive()
    }
}

/// 구독 표식. 버리면(drop) 구독이 해제된다.
pub struct StatsGuard {
    hub: Arc<StatsHub>,
    target: Target,
}

enum Target {
    Instance(InstanceId),
    Host,
}

impl Drop for StatsGuard {
    fn drop(&mut self) {
        let mut subs = self.hub.inner.lock().expect("stats lock");
        match &self.target {
            Target::Instance(id) => {
                if let Some(n) = subs.instances.get_mut(id) {
                    *n -= 1;
                    if *n == 0 {
                        subs.instances.remove(id);
                    }
                }
            }
            Target::Host => subs.host = subs.host.saturating_sub(1),
        }
    }
}

impl StatsHub {
    pub fn new(events: broadcast::Sender<EngineEvent>, pid_of: PidLookup) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(Subscriptions::default()),
            events,
            pid_of,
        })
    }

    pub fn watch_instance(self: &Arc<Self>, id: InstanceId) -> StatsGuard {
        let mut subs = self.inner.lock().expect("stats lock");
        *subs.instances.entry(id.clone()).or_default() += 1;
        self.ensure_running(&mut subs);
        StatsGuard {
            hub: Arc::clone(self),
            target: Target::Instance(id),
        }
    }

    pub fn watch_host(self: &Arc<Self>) -> StatsGuard {
        let mut subs = self.inner.lock().expect("stats lock");
        subs.host += 1;
        self.ensure_running(&mut subs);
        StatsGuard {
            hub: Arc::clone(self),
            target: Target::Host,
        }
    }

    /// 현재 샘플링 작업이 도는지 (테스트·진단용)
    pub fn is_sampling(&self) -> bool {
        self.inner.lock().expect("stats lock").running
    }

    fn ensure_running(self: &Arc<Self>, subs: &mut Subscriptions) {
        if subs.running {
            return;
        }
        subs.running = true;
        let hub = Arc::clone(self);
        tokio::spawn(async move { hub.sample_loop().await });
    }

    async fn sample_loop(self: Arc<Self>) {
        let mut sys = match System::new() {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("resource monitoring unavailable: {e}");
                self.inner.lock().expect("stats lock").running = false;
                return;
            }
        };
        let cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
        let mut interval = tokio::time::interval(SAMPLE_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut host_primed = false;
        loop {
            interval.tick().await;
            let (ids, host) = {
                let mut subs = self.inner.lock().expect("stats lock");
                if subs.is_empty() {
                    // 잠금 안에서 멈춤을 표시해, 동시에 들어온 새 구독이 작업을 다시 띄우게 한다
                    subs.running = false;
                    return;
                }
                (subs.instances.keys().cloned().collect::<Vec<_>>(), subs.host > 0)
            };

            let targets: Vec<(InstanceId, Option<Pid>)> = ids
                .into_iter()
                .map(|id| {
                    let pid = (self.pid_of)(&id).map(Pid::from_u32);
                    (id, pid)
                })
                .collect();
            let pids: Vec<Pid> = targets.iter().filter_map(|(_, p)| *p).collect();
            if !pids.is_empty() {
                sys.refresh_processes_specifics(
                    ProcessesToUpdate::Some(&pids),
                    true,
                    ProcessRefreshKind::nothing().with_cpu().with_memory(),
                );
            }
            for (id, pid) in targets {
                let stats = pid.and_then(|p| sys.process(p)).map(|p| ProcessStats {
                    cpu_percent: p.cpu_usage() / cpus as f32,
                    memory_bytes: p.memory(),
                });
                let _ = self.events.send(EngineEvent::Stats {
                    instance_id: id,
                    stats,
                });
            }

            if host {
                sys.refresh_cpu_usage();
                sys.refresh_memory();
                // 첫 CPU 값은 비교할 이전 측정이 없어 부정확하므로 보내지 않는다
                if host_primed {
                    let _ = self.events.send(EngineEvent::Host {
                        stats: HostStats {
                            cpu_percent: sys.global_cpu_usage(),
                            memory_used_bytes: sys.used_memory(),
                            memory_total_bytes: sys.total_memory(),
                            cpu_count: cpus,
                        },
                    });
                }
                host_primed = true;
            } else {
                host_primed = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn samples_only_while_watched() {
        let (tx, mut rx) = broadcast::channel(64);
        let own_pid = std::process::id();
        let hub = StatsHub::new(tx, Arc::new(move |_| Some(own_pid)));
        assert!(!hub.is_sampling());

        let id = InstanceId::generate();
        let guard = hub.watch_instance(id.clone());
        assert!(hub.is_sampling());
        tokio::time::sleep(SAMPLE_INTERVAL * 2).await;
        let mut got = false;
        while let Ok(ev) = rx.try_recv() {
            if let EngineEvent::Stats { instance_id, stats } = ev {
                assert_eq!(instance_id, id);
                assert!(stats.unwrap().memory_bytes > 0);
                got = true;
            }
        }
        assert!(got, "expected stats events");

        drop(guard);
        tokio::time::sleep(SAMPLE_INTERVAL * 2).await;
        assert!(!hub.is_sampling(), "sampler should stop without watchers");
    }
}
