<script lang="ts">
  import { api, ApiError, type EngineInfo, type InstanceSummary } from './lib/api';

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

  let selected = $derived(instances.find((i) => i.id === selectedId) ?? null);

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

  load();
</script>

<div class="layout">
  <aside class="sidebar">
    <div class="brand">
      <span class="dot"></span>
      <span>도트 서버 엔진</span>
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
    <button class="primary" disabled title="M1-6에서 구현">+ 새 서버</button>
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
        </header>
        <dl>
          <dt>종류</dt>
          <dd>{KIND_LABEL[selected.kind]} · {selected.sourceType === 'vanilla' ? '바닐라' : '커스텀'}</dd>
          <dt>버전</dt>
          <dd>{selected.version ?? '알 수 없음'}</dd>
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
      {#if info}
        {info.name} v{info.version} · {info.os}/{info.arch} · {MODE_LABEL[info.dataRootMode]}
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
  }

  .detail {
    flex: 1;
  }

  .detail header {
    display: flex;
    align-items: center;
    gap: 12px;
  }

  .detail h1 {
    margin: 0;
    font-size: 1.4rem;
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
  .badge.crashed {
    color: var(--danger);
    border-color: var(--danger);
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
    margin-bottom: 16px;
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
    gap: 8px;
    min-width: 0;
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
    }

    .servers {
      flex-direction: row;
      overflow-x: auto;
    }

    .server {
      width: auto;
    }

    .content {
      padding: 16px;
    }

    footer {
      flex-direction: column;
      align-items: flex-end;
    }
  }
</style>
