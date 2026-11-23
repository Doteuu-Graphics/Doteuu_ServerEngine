<script lang="ts">
  import { onDestroy } from 'svelte';
  import {
    api,
    formatBytes,
    formatUptime,
    type ConnectionInfo,
    type InstanceSummary,
  } from '../lib/api';
  import { KIND_LABEL } from '../lib/labels';
  import { store } from '../lib/store.svelte';
  import ExternalAccessCard from './ExternalAccessCard.svelte';

  let { instance }: { instance: InstanceSummary } = $props();

  const ADDRESS_LABEL = {
    loopback: '같은 PC',
    lan: '같은 네트워크',
    tailscale: '내 Tailscale',
    other: '기타',
    virtual: '가상 어댑터',
  } as const;
  const TIP_KEY = 'dse.tip.connect.dismissed';

  let conn = $state<ConnectionInfo | null>(null);
  let showVirtual = $state(false);
  let addresses = $derived(
    conn ? conn.addresses.filter((a) => showVirtual || a.kind !== 'virtual') : [],
  );
  let virtualCount = $derived(conn ? conn.addresses.filter((a) => a.kind === 'virtual').length : 0);
  let copied = $state<string | null>(null);
  let now = $state(Date.now());
  let tipHidden = $state(readTip());

  let active = $derived(['starting', 'running', 'stopping'].includes(instance.status));
  let stats = $derived(store.stats[instance.id] ?? null);

  function loadConnection() {
    const id = instance.id;
    api.connection(id).then((c) => {
      if (id === instance.id) conn = c;
    });
  }

  $effect(() => {
    void instance.id;
    conn = null;
    loadConnection();
  });

  const clock = setInterval(() => (now = Date.now()), 1000);
  onDestroy(() => clearInterval(clock));

  function readTip(): boolean {
    try {
      return localStorage.getItem(TIP_KEY) === '1';
    } catch {
      return false;
    }
  }

  function hideTip() {
    tipHidden = true;
    try {
      localStorage.setItem(TIP_KEY, '1');
    } catch {
      /* 이번 화면에서만 숨김 */
    }
  }

  async function copy(text: string) {
    try {
      await navigator.clipboard.writeText(text);
      copied = text;
      setTimeout(() => (copied = null), 1500);
    } catch {
      prompt('주소를 복사하세요', text);
    }
  }
</script>

<div class="cards">
  <div class="card">
    <p class="muted small">CPU</p>
    <p class="value">{active && stats ? `${stats.cpuPercent.toFixed(1)}%` : '-'}</p>
  </div>
  <div class="card">
    <p class="muted small">메모리</p>
    <p class="value">{active && stats ? formatBytes(stats.memoryBytes) : '-'}</p>
  </div>
  <div class="card">
    <p class="muted small">실행 시간</p>
    <p class="value">{active ? formatUptime(instance.startedAt, now) : '-'}</p>
  </div>
</div>

<section class="panel">
  <h2>접속 주소</h2>
  {#if conn && conn.portV4}
    <ul class="addresses">
      {#each addresses as addr (addr.ip)}
        {@const full = `${addr.ip}:${conn.portV4}`}
        <li>
          <span class="tag {addr.kind}">{ADDRESS_LABEL[addr.kind]}</span>
          <code>{full}</code>
          <button class="small-btn" onclick={() => copy(full)}>{copied === full ? '복사됨' : '복사'}</button>
        </li>
      {/each}
    </ul>
    {#if virtualCount > 0}
      <button class="small-btn link" onclick={() => (showVirtual = !showVirtual)}>
        {showVirtual ? '가상 어댑터 주소 숨기기' : `가상 어댑터 주소 ${virtualCount}개 더 보기 (WSL·VM용, 보통 쓰지 않음)`}
      </button>
    {/if}
    <p class="muted small">
      마인크래프트 → 플레이 → 서버 → 서버 추가에서 주소와 포트({conn.portV4})를 입력하세요.
      {#if conn.portV6}IPv6 포트는 {conn.portV6}입니다.{/if}
    </p>
  {:else if conn}
    <p class="muted small">server.properties에서 포트를 찾지 못했어요.</p>
  {:else}
    <p class="muted small">불러오는 중…</p>
  {/if}

  {#if !tipHidden && instance.kind === 'bedrock'}
    <div class="tip">
      <p>
        <strong>접속이 안 되나요?</strong> 처음 시작할 때 Windows 방화벽 창이 뜨면 <em>허용</em>을 눌러 주세요.
        같은 공유기의 기기는 같은 네트워크 주소로 접속해요. Tailscale 주소는 서버장 본인 기기용이고, 인터넷의 친구는 아래 외부 접속을 확인해 주세요.
      </p>
      <button class="small-btn" onclick={hideTip}>닫기</button>
    </div>
  {/if}
</section>

<ExternalAccessCard {instance} onPortChanged={loadConnection} />

<section class="panel">
  <h2>정보</h2>
  <dl>
    <dt>종류</dt>
    <dd>{KIND_LABEL[instance.kind]} · {instance.sourceType === 'vanilla' ? '바닐라' : '커스텀'}</dd>
    <dt>버전</dt>
    <dd>{instance.version ?? '알 수 없음'}</dd>
    {#if instance.pid}
      <dt>PID</dt>
      <dd>{instance.pid}</dd>
    {/if}
    {#if !active && instance.lastExitCode !== null}
      <dt>마지막 종료 코드</dt>
      <dd>{instance.lastExitCode}</dd>
    {/if}
    <dt>만든 날짜</dt>
    <dd>{new Date(instance.createdAt).toLocaleString()}</dd>
  </dl>
</section>

<style>
  .cards {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 12px;
  }

  .card,
  .panel {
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

  .panel {
    margin-top: 12px;
  }

  h2 {
    font-size: 0.95rem;
    margin: 0 0 10px;
  }

  .addresses {
    list-style: none;
    margin: 0 0 8px;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .addresses li {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-wrap: wrap;
  }

  code {
    font-family: ui-monospace, 'Cascadia Mono', Consolas, monospace;
    font-size: 0.95rem;
  }

  .tag {
    font-size: 0.75rem;
    padding: 1px 8px;
    border-radius: 999px;
    border: 1px solid var(--border);
    color: var(--muted);
    min-width: 88px;
    text-align: center;
  }

  .tag.lan {
    color: var(--ok);
    border-color: var(--ok);
  }

  .tag.tailscale {
    color: var(--accent);
    border-color: var(--accent);
  }

  .small-btn {
    padding: 2px 10px;
    font-size: 0.8rem;
  }

  .link {
    border: none;
    background: transparent;
    color: var(--muted);
    padding: 0;
    margin-bottom: 8px;
  }

  .tip {
    display: flex;
    gap: 12px;
    align-items: flex-start;
    margin-top: 12px;
    padding: 10px 12px;
    border-radius: 8px;
    background: var(--bg);
    font-size: 0.85rem;
  }

  .tip p {
    margin: 0;
    flex: 1;
  }

  dl {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 8px 24px;
    margin: 0;
  }

  dt {
    color: var(--muted);
  }

  dd {
    margin: 0;
  }

  @media (max-width: 720px) {
    .cards {
      grid-template-columns: 1fr 1fr;
    }
  }
</style>
