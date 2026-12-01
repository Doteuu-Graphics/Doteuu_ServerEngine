// 화면 전체가 공유하는 엔진 상태. REST로 처음 읽고, 이후는 이벤트 WebSocket으로 갱신한다.

import {
  api,
  ApiError,
  connectEvents,
  type ConsoleLine,
  type AppUpdate,
  type EngineEvent,
  type EngineInfo,
  type EventItem,
  type HostStats,
  type InstanceSummary,
  type LogEntry,
  type LogKind,
  type NetworkDiagnosis,
  type WorldSnapshot,
  type ProcessStats,
  type TaskInfo,
} from './api';
import { PERF_KEEP_MS, type PerfSample } from './perf';

/** 화면에 보관하는 콘솔 최대 줄 수 (엔진과 같음) */
const CONSOLE_KEEP = 5000;
/** 이벤트 화면이 받아 두는 실시간 항목 수 */
const ACTIVITY_KEEP = 1000;
/** 로그 화면이 받아 두는 실시간 기록 수 */
const LOG_KEEP = 5000;

export interface LiveLog {
  kind: LogKind;
  entry: LogEntry;
}

class EngineStore {
  info = $state<EngineInfo | null>(null);
  /** 엔진 자체 업데이트 (위쪽 막대의 판 표시·업데이트 창) */
  appUpdate = $state<AppUpdate | null>(null);
  appUpdateOpen = $state(false);
  instances = $state<InstanceSummary[]>([]);
  error = $state<string | null>(null);
  live = $state(false);
  stats = $state<Record<string, ProcessStats | null>>({});
  host = $state<HostStats | null>(null);
  tasks = $state<Record<string, TaskInfo>>({});
  /** 마지막 외부 접속 진단 결과 (사용자가 실행할 때만 갱신) */
  diagnosis = $state<NetworkDiagnosis | null>(null);
  /** 콘솔 줄은 양이 많아 반응형 배열 대신 일반 Map에 두고, 바뀔 때 이 숫자만 올린다 */
  consoleVersion = $state(0);
  /** 서버별 접속·퇴장 횟수. 플레이어 화면이 이 값이 바뀔 때만 다시 읽는다 */
  playersTick = $state<Record<string, number>>({});
  /** 화면을 옮긴 뒤에도 보여 줄 완료 안내 (서버 삭제 등) */
  flash = $state<{ text: string; path?: string } | null>(null);
  /** 성능 그래프 값이 바뀔 때 올라간다 (값 자체는 일반 Map에 둔다) */
  perfVersion = $state(0);
  /** 성능 그래프 표시 기간 (ms) */
  perfRange = $state(5 * 60_000);
  /** 실시간 이벤트를 받을 때마다 올라간다 (항목은 일반 Map에 둔다) */
  activityVersion = $state(0);
  /** 연결이 밀려 이벤트를 놓쳤을 때 올라간다. 이벤트 화면은 목록을 다시 읽는다. */
  resyncTick = $state(0);
  /** 실시간 로그를 받을 때마다 올라간다 (기록은 일반 Map에 둔다) */
  logVersion = $state(0);
  /** 월드 화면의 마지막 상태 (받은 시각 포함) */
  worldSnapshots = $state<Record<string, { at: number; snapshot: WorldSnapshot }>>({});
  /** 서버 틱 속도 (최근 10초의 틱 번호 차이 ÷ 시간) */
  worldTps = $state<Record<string, number | null>>({});
  #ticks = new Map<string, { at: number; tick: number }[]>();

  #activity = new Map<string, EventItem[]>();
  #logs = new Map<string, LiveLog[]>();

  #perf = new Map<string, PerfSample[]>();
  #perfBreak = new Set<string>();

  #consoles = new Map<string, ConsoleLine[]>();
  #watch: {
    stats: string | null;
    console: string | null;
    events: string | null;
    logs: string | null;
    world: string | null;
  } = {
    stats: null,
    console: null,
    events: null,
    logs: null,
    world: null,
  };
  #events = connectEvents(
    (events) => this.#onEvents(events),
    (connected) => {
      this.live = connected;
      if (connected) this.load();
    },
  );

  async load() {
    try {
      const [info, instances] = await Promise.all([api.engine(), api.instances()]);
      this.info = info;
      this.instances = instances;
      this.error = null;
      this.loadAppUpdate();
    } catch (e) {
      this.error =
        e instanceof ApiError && e.status === 401
          ? '인증 토큰이 없거나 만료되었습니다. 엔진이 알려준 주소로 다시 접속해 주세요.'
          : '엔진에 연결할 수 없습니다.';
    }
  }

  async loadAppUpdate() {
    try {
      this.appUpdate = await api.appUpdate();
    } catch {
      /* 판 표시만 빠진다 */
    }
  }

  instance(id: string | null): InstanceSummary | null {
    return this.instances.find((i) => i.id === id) ?? null;
  }

  upsert(inst: InstanceSummary) {
    const exists = this.instances.some((i) => i.id === inst.id);
    this.instances = exists
      ? this.instances.map((i) => (i.id === inst.id ? inst : i))
      : [...this.instances, inst];
  }

  remove(id: string) {
    this.instances = this.instances.filter((i) => i.id !== id);
    this.#consoles.delete(id);
    this.#perf.delete(id);
    this.#perfBreak.delete(id);
    const { [id]: _stats, ...stats } = this.stats;
    this.stats = stats;
  }

  perfSamples(id: string): PerfSample[] {
    return this.#perf.get(id) ?? [];
  }

  #recordPerf(id: string, stats: ProcessStats | null) {
    if (!stats) return;
    const t = Date.now();
    const samples = this.#perf.get(id) ?? [];
    samples.push({
      t,
      cpu: stats.cpuPercent,
      mem: stats.memoryBytes,
      brk: this.#perfBreak.delete(id),
    });
    const stale = samples.findIndex((s) => s.t >= t - PERF_KEEP_MS);
    if (stale > 0) samples.splice(0, stale);
    this.#perf.set(id, samples);
    this.perfVersion++;
  }

  /** 보고 있는 인스턴스의 통계·콘솔·이벤트·로그만 구독 (엔진은 구독 중일 때만 샘플링·전송) */
  watch(
    stats: string | null,
    console: string | null,
    events: string | null = null,
    logs: string | null = null,
    world: string | null = null,
  ) {
    if (this.#watch.events && this.#watch.events !== events) this.#activity.delete(this.#watch.events);
    if (this.#watch.logs && this.#watch.logs !== logs) this.#logs.delete(this.#watch.logs);
    this.#watch = { stats, console, events, logs, world };
    this.#events.subscribe({
      stats: stats ? [stats] : [],
      console: console ? [console] : [],
      events: events ? [events] : [],
      logs: logs ? [logs] : [],
      world: world ? [world] : [],
      host: true,
    });
  }

  /** 구독을 시작한 뒤 받은 실시간 로그 (오래된 것부터) */
  liveLogs(id: string): LiveLog[] {
    return this.#logs.get(id) ?? [];
  }

  /** 구독을 시작한 뒤 받은 실시간 이벤트 (오래된 것부터) */
  activity(id: string): EventItem[] {
    return this.#activity.get(id) ?? [];
  }

  #tps(id: string, at: number, tick: number | null): number | null {
    if (tick === null) return null;
    const list = (this.#ticks.get(id) ?? []).filter((s) => s.at >= at - 10_000 && s.tick <= tick);
    list.push({ at, tick });
    this.#ticks.set(id, list);
    const first = list[0];
    // 3초 이상 모여야 계산한다 (받는 시각의 흔들림을 줄인다)
    if (at - first.at < 3_000) return null;
    return ((tick - first.tick) * 1000) / (at - first.at);
  }

  consoleLines(id: string): ConsoleLine[] {
    return this.#consoles.get(id) ?? [];
  }

  /** 콘솔 기록을 REST로 불러와 이미 받은 실시간 줄과 합친다 */
  async loadConsole(id: string) {
    const page = await api.console(id, undefined, 1000);
    const live = (this.#consoles.get(id) ?? []).filter(
      (l) => l.seq > (page.lines.at(-1)?.seq ?? 0),
    );
    this.#consoles.set(id, [...page.lines, ...live].slice(-CONSOLE_KEEP));
    this.consoleVersion++;
  }

  async #refresh(id: string) {
    try {
      this.upsert(await api.instance(id));
    } catch {
      /* 다음 이벤트에서 다시 */
    }
  }

  #onEvents(events: EngineEvent[]) {
    let consoleChanged = false;
    let activityChanged = false;
    let logChanged = false;
    for (const ev of events) {
      switch (ev.type) {
        case 'status':
          this.instances = this.instances.map((i) =>
            i.id === ev.instanceId ? { ...i, status: ev.status } : i,
          );
          // 프로세스가 끝났을 때만 그래프 선을 끊는다 (재시작 한 번에 한 번)
          if (ev.status === 'stopped' || ev.status === 'crashed') this.#perfBreak.add(ev.instanceId);
          this.#refresh(ev.instanceId); // PID·시작 시각·종료 코드
          break;
        case 'console': {
          const lines = this.#consoles.get(ev.instanceId) ?? [];
          if ((lines.at(-1)?.seq ?? 0) < ev.line.seq) {
            lines.push(ev.line);
            if (lines.length > CONSOLE_KEEP) lines.splice(0, lines.length - CONSOLE_KEEP);
            this.#consoles.set(ev.instanceId, lines);
            consoleChanged = true;
          }
          break;
        }
        case 'instanceRemoved':
          this.remove(ev.instanceId);
          break;
        case 'recovery':
          this.instances = this.instances.map((i) =>
            i.id === ev.instanceId ? { ...i, recovery: ev.recovery } : i,
          );
          break;
        case 'players':
          this.instances = this.instances.map((i) =>
            i.id === ev.instanceId ? { ...i, playersOnline: ev.online } : i,
          );
          this.playersTick = {
            ...this.playersTick,
            [ev.instanceId]: (this.playersTick[ev.instanceId] ?? 0) + 1,
          };
          break;
        case 'stats':
          this.stats = { ...this.stats, [ev.instanceId]: ev.stats };
          this.#recordPerf(ev.instanceId, ev.stats);
          break;
        case 'host':
          this.host = ev.stats;
          break;
        case 'task':
          this.tasks = { ...this.tasks, [ev.task.id]: ev.task };
          if (ev.task.state === 'succeeded' && ev.task.instanceId) this.#refresh(ev.task.instanceId);
          break;
        case 'activity': {
          const list = this.#activity.get(ev.instanceId) ?? [];
          list.push(ev.event);
          if (list.length > ACTIVITY_KEEP) list.splice(0, list.length - ACTIVITY_KEEP);
          this.#activity.set(ev.instanceId, list);
          activityChanged = true;
          break;
        }
        case 'log': {
          const list = this.#logs.get(ev.instanceId) ?? [];
          list.push({ kind: ev.kind, entry: ev.entry });
          if (list.length > LOG_KEEP) list.splice(0, list.length - LOG_KEEP);
          this.#logs.set(ev.instanceId, list);
          logChanged = true;
          break;
        }
        case 'world': {
          const at = Date.now();
          this.worldSnapshots = { ...this.worldSnapshots, [ev.instanceId]: { at, snapshot: ev.snapshot } };
          this.worldTps = { ...this.worldTps, [ev.instanceId]: this.#tps(ev.instanceId, at, ev.snapshot.tick) };
          break;
        }
        case 'appUpdate':
          this.loadAppUpdate();
          break;
        case 'resync':
          this.load();
          if (this.#watch.console) this.loadConsole(this.#watch.console);
          this.resyncTick++;
          break;
      }
    }
    if (consoleChanged) this.consoleVersion++;
    if (activityChanged) this.activityVersion++;
    if (logChanged) this.logVersion++;
  }
}

export const store = new EngineStore();
