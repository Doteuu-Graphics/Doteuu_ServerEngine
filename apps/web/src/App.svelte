<script lang="ts">
  import { onDestroy } from 'svelte';
  import {
    api,
    ApiError,
    connectEvents,
    formatBytes,
    formatUptime,
    type EngineEvent,
    type EngineInfo,
    type HostStats,
    type InstanceSummary,
    type ProcessStats,
  } from './lib/api';

  const KIND_LABEL = { bedrock: '베드락', java: '자바' } as const;
  const STATUS_LABEL = {
    stopped: '정지',
    starting: '시작 중',
    running: '실행 중',
    stopping: '종료 중',
    crashed: '비정상 종료',
  } as const;
  const MODE_LABEL = { portable: '포터블', installed: '설치형', custom: '사용자 지정' } as const;

  let info = $state<EngineInfo | null>(null);
  let instances = $state<InstanceSummary[]>([]);
  let selectedId = $state<string | null>(null);
  let error = $state<string | null>(null);
  let actionError = $state<string | null>(null);
  let busy = $state(false);
  let live = $state(false);
  let stats = $state<Record<string, ProcessStats | null>>({});
  let host = $state<HostStats | null>(null);
  let now = $state(Date.now());

  let selected = $derived(instances.find((i) => i.id === selectedId) ?? null);
  let selectedStats = $derived(selected ? (stats[selected.id] ?? null) : null);
  let active = $derived(
    selected !== null && ['starting', 'running', 'stopping'].includes(selected.status),
  );

  async function load() {
    try {
      [info, instances] = await Promise.all([api.engine(), api.instances()]);
      if (!selected && instances.length > 0) selectedId = instances[0].id;
      error = null;
    } catch (e) {
      error =
        e instanceof ApiError && e.status === 401
          ? '인증 토큰이 없거나 만료되었습니다. 엔진이 알려준 주소로 다시 접속해 주세요.'
          : '엔진에 연결할 수 없습니다.';
    }
  }

  async function refreshInstance(id: string) {
    try {
      const fresh = await api.instance(id);
      instances = instances.map((i) => (i.id === id ? fresh : i));
    } catch {
      /* 다음 이벤트에서 다시 시도 */
    }
  }

  function onEvents(events: EngineEvent[]) {
    for (const ev of events) {
      switch (ev.type) {
        case 'status':
          instances = instances.map((i) =>
            i.id === ev.instanceId ? { ...i, status: ev.status } : i,
          );
          // PID·시작 시각·종료 코드 갱신
          refreshInstance(ev.instanceId);
          break;
        case 'stats':
          stats = { ...stats, [ev.instanceId]: ev.stats };
          break;
        case 'host':
          host = ev.stats;
          break;
        case 'resync':
          load();
          break;
      }
    }
  }

  const events = connectEvents(onEvents, (connected) => {
    live = connected;
    if (connected) load();
  });

  // 선택한 서버의 자원 통계 + 호스트 통계만 구독 (보고 있을 때만 엔진이 샘플링)
  $effect(() => {
    events.subscribe({ stats: selectedId ? [selectedId] : [], host: true });
  });

  const clock = setInterval(() => (now = Date.now()), 1000);
  onDestroy(() => {
    clearInterval(clock);
    events.close();
  });

  async function act(action: 'start' | 'stop' | 'restart' | 'kill') {
    if (!selected) return;
    if (action === 'kill' && !confirm('강제 종료하면 저장되지 않은 월드 변경이 사라질 수 있어요. 계속할까요?')) {
      return;
    }
    busy = true;
    actionError = null;
    try {
      const fresh = await api[action](selected.id);
      instances = instances.map((i) => (i.id === fresh.id ? fresh : i));
    } catch (e) {
      actionError = e instanceof ApiError ? e.message : '요청을 처리하지 못했어요.';
    } finally {
      busy = false;
    }
  }

  load();
</script>

<div class="layout">
  <aside class="sidebar">
    <div class="brand">
      <span class="dot"></span>
      <span>도트 서버 엔진</span>
      <span class="live" class:on={live} title={live ? '실시간 연결됨' : '연결 끊김 — 다시 연결하는 중'}></span>
    </div>
    <nav class="servers" aria-label="서버 목록">
      <p class="muted small label">서버</p>
      {#each instances as inst (inst.id)}
        <button
          class="server"
          class:active={inst.id === selectedId}
          onclick={() => (selectedId = inst.id)}
        >
          <span class="status {inst.status}" title={STATUS_LABEL[inst.status]}></span>
          <span class="server-name">{inst.name}</span>
          <span class="muted small">{KIND_LABEL[inst.kind]}</span>
        </button>
      {:else}
        <p class="muted small">아직 없음</p>
      {/each}
    </nav>
    <button class="primary new" disabled title="M1-6에서 구현">+ 새 서버</button>
  </aside>

  <main class="content">
    {#if error}
      <div class="banner danger">{error}</div>
    {/if}

    {#if selected}
      <section class="detail">
        <header>
          <h1>{selected.name}</h1>
          <span class="badge {selected.status}">{STATUS_LABEL[selected.status]}</span>
          <div class="actions">
            {#if active}
              <button onclick={() => act('restart')} disabled={busy || selected.status === 'stopping'}>재시작</button>
              <button onclick={() => act('stop')} disabled={busy || selected.status === 'stopping'}>정지</button>
              <button class="danger-text" onclick={() => act('kill')} disabled={busy}>강제 종료</button>
            {:else}
              <button class="primary" onclick={() => act('start')} disabled={busy}>시작</button>
            {/if}
          </div>
        </header>
        {#if actionError}
          <div class="banner danger">{actionError}</div>
        {/if}

        <div class="cards">
          <div class="card">
            <p class="muted small">CPU</p>
            <p class="value">{active && selectedStats ? `${selectedStats.cpuPercent.toFixed(1)}%` : '-'}</p>
          </div>
          <div class="card">
            <p class="muted small">메모리</p>
            <p class="value">{active && selectedStats ? formatBytes(selectedStats.memoryBytes) : '-'}</p>
          </div>
          <div class="card">
            <p class="muted small">실행 시간</p>
            <p class="value">{active ? formatUptime(selected.startedAt, now) : '-'}</p>
          </div>
        </div>

        <dl>
          <dt>종류</dt>
          <dd>{KIND_LABEL[selected.kind]} · {selected.sourceType === 'vanilla' ? '바닐라' : '커스텀'}</dd>
          <dt>버전</dt>
          <dd>{selected.version ?? '알 수 없음'}</dd>
          {#if selected.pid}
            <dt>PID</dt>
            <dd>{selected.pid}</dd>
          {/if}
          {#if !active && selected.lastExitCode !== null}
            <dt>마지막 종료 코드</dt>
            <dd>{selected.lastExitCode}</dd>
          {/if}
          <dt>만든 날짜</dt>
          <dd>{new Date(selected.createdAt).toLocaleString()}</dd>
        </dl>
      </section>
    {:else if info}
      <section class="empty">
        <h1>아직 서버가 없어요</h1>
        <p class="muted">버튼 한 번으로 바닐라 베드락 서버를 만들고 바로 띄울 수 있어요.</p>
        <button class="primary" disabled title="M1-6에서 구현">새 서버 만들기</button>
      </section>
    {:else if !error}
      <section class="empty"><p class="muted">엔진에 연결하는 중…</p></section>
    {/if}

    <footer class="muted small">
      {#if host}
        <span>이 기기 CPU {host.cpuPercent.toFixed(0)}% · 메모리 {formatBytes(host.memoryUsedBytes)} / {formatBytes(host.memoryTotalBytes)}</span>
      {/if}
      {#if info}
        <span>{info.name} v{info.version} · {MODE_LABEL[info.dataRootMode]}</span>
        <span class="path" title={info.dataRoot}>{info.dataRoot}</span>
      {/if}
    </footer>
  </main>
</div>

<style>
  .layout {
    display: grid;
    grid-template-columns: 240px 1fr;
    height: 100%;
  }

  .sidebar {
    display: flex;
    flex-direction: column;
    gap: 16px;
    padding: 16px;
    background: var(--surface);
    border-right: 1px solid var(--border);
    min-width: 0;
  }

  .brand {
    display: flex;
    align-items: center;
    gap: 10px;
    font-weight: 700;
    font-size: 1.05rem;
  }

  .dot {
    width: 14px;
    height: 14px;
    border-radius: 4px;
    background: var(--accent);
  }

  .live {
    margin-left: auto;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--danger);
  }

  .live.on {
    background: var(--ok);
  }

  .servers {
    flex: 1;
    display: flex;
    flex-direction: column;
    gap: 4px;
    overflow-y: auto;
  }

  .label {
    margin-bottom: 4px;
  }

  .server {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    text-align: left;
    border-color: transparent;
    background: transparent;
  }

  .server.active {
    background: var(--bg);
    border-color: var(--border);
  }

  .server-name {
    flex: 1;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .status {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--muted);
    flex: none;
  }

  .status.running {
    background: var(--ok);
  }
  .status.starting,
  .status.stopping {
    background: var(--warn);
  }
  .status.crashed {
    background: var(--danger);
  }

  .content {
    display: flex;
    flex-direction: column;
    padding: 24px;
    min-width: 0;
    overflow: auto;
  }

  .detail {
    flex: 1;
  }

  .detail header {
    display: flex;
    align-items: center;
    gap: 12px;
    flex-wrap: wrap;
  }

  .detail h1 {
    margin: 0;
    font-size: 1.4rem;
  }

  .actions {
    margin-left: auto;
    display: flex;
    gap: 8px;
  }

  .danger-text {
    color: var(--danger);
  }

  .badge {
    font-size: 0.8rem;
    padding: 2px 10px;
    border-radius: 999px;
    border: 1px solid var(--border);
    color: var(--muted);
  }
  .badge.running {
    color: var(--ok);
    border-color: var(--ok);
  }
  .badge.starting,
  .badge.stopping {
    color: var(--warn);
    border-color: var(--warn);
  }
  .badge.crashed {
    color: var(--danger);
    border-color: var(--danger);
  }

  .cards {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 12px;
    margin-top: 20px;
  }

  .card {
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius);
    padding: 12px 16px;
  }

  .card .value {
    margin: 4px 0 0;
    font-size: 1.3rem;
    font-weight: 600;
    font-variant-numeric: tabular-nums;
  }

  dl {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 8px 24px;
    margin-top: 24px;
  }

  dt {
    color: var(--muted);
  }

  dd {
    margin: 0;
  }

  .empty {
    flex: 1;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 8px;
    text-align: center;
  }

  .empty h1 {
    margin: 0;
    font-size: 1.5rem;
  }

  .empty p {
    margin: 0 0 12px;
  }

  .banner {
    padding: 10px 14px;
    border-radius: var(--radius);
    border: 1px solid var(--danger);
    color: var(--danger);
    margin: 12px 0;
  }

  .muted {
    color: var(--muted);
  }

  .small {
    font-size: 0.85rem;
    margin: 0;
  }

  footer {
    display: flex;
    justify-content: flex-end;
    flex-wrap: wrap;
    gap: 4px 16px;
    min-width: 0;
    padding-top: 16px;
  }

  .path {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: 40ch;
  }

  @media (max-width: 720px) {
    .layout {
      grid-template-columns: 1fr;
      grid-template-rows: auto 1fr;
    }

    .sidebar {
      border-right: none;
      border-bottom: 1px solid var(--border);
      gap: 10px;
    }

    .servers {
      flex-direction: row;
      align-items: center;
      overflow-x: auto;
    }

    .label {
      display: none;
    }

    .server {
      width: auto;
      flex: none;
    }

    .new {
      align-self: flex-start;
    }

    .content {
      padding: 16px;
    }

    .cards {
      grid-template-columns: 1fr 1fr;
    }

    .actions {
      margin-left: 0;
      width: 100%;
    }

    .path {
      display: none;
    }

    footer {
      justify-content: flex-start;
    }
  }
</style>
