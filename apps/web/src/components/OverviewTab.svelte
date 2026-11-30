<script lang="ts">
  import {
    api,
    formatBytes,
    formatUptime,
    type ConnectionInfo,
    type InstanceSummary,
  } from '../lib/api';
  import { copyText } from '../lib/clipboard';
  import { KIND_LABEL, kindLabel } from '../lib/labels';
  import { store } from '../lib/store.svelte';
  import DistributionCard from './DistributionCard.svelte';
  import NetworkCard from './NetworkCard.svelte';
  import PerfPanel from './PerfPanel.svelte';
  import ShareCard from './ShareCard.svelte';

  let {
    instance,
    onPublish,
    onOpenConsole,
  }: {
    instance: InstanceSummary;
    onPublish: () => void;
    onOpenConsole: () => void;
  } = $props();

  const ADDRESS_LABEL = {
    loopback: '같은 PC',
    lan: '같은 네트워크',
    tailscale: '내 Tailscale',
    other: '기타',
    virtual: '가상 어댑터',
  } as const;

  let conn = $state<ConnectionInfo | null>(null);
  let showVirtual = $state(false);
  let copied = $state<string | null>(null);
  let now = $state(Date.now());

  let addresses = $derived(
    conn ? conn.addresses.filter((a) => showVirtual || a.kind !== 'virtual') : [],
  );
  let virtualCount = $derived(conn ? conn.addresses.filter((a) => a.kind === 'virtual').length : 0);
  let active = $derived(['starting', 'running', 'stopping'].includes(instance.status));
  let stats = $derived(store.stats[instance.id] ?? null);

  $effect(() => {
    const id = instance.id;
    api.connection(id).then((c) => {
      if (id === instance.id) conn = c;
    });
  });

  // 실행 시간 표시는 서버가 켜져 있을 때만 갱신한다
  $effect(() => {
    if (!active) return;
    now = Date.now();
    const clock = setInterval(() => (now = Date.now()), 1000);
    return () => clearInterval(clock);
  });

  async function copy(text: string) {
    if (await copyText(text)) {
      copied = text;
      setTimeout(() => (copied = null), 1500);
    } else {
      prompt('주소를 복사하세요', text);
    }
  }
</script>

<ShareCard {instance} {conn} {onPublish} />

{#if active}
  <section class="panel metrics" aria-label="서버 상태">
    <div>
      <p class="muted small">CPU</p>
      <p class="value">{stats ? `${stats.cpuPercent.toFixed(1)}%` : '측정 중'}</p>
    </div>
    <div>
      <p class="muted small">메모리</p>
      <p class="value">{stats ? formatBytes(stats.memoryBytes) : '측정 중'}</p>
    </div>
    <div>
      <p class="muted small">실행 시간</p>
      <p class="value">{formatUptime(instance.startedAt, now)}</p>
    </div>
    <div>
      <p class="muted small">접속자</p>
      <p class="value">{instance.playersOnline}명</p>
    </div>
  </section>
  <PerfPanel instanceId={instance.id} />
{:else if instance.status === 'crashed' && instance.recovery}
  <!-- 화면 위쪽의 자동 재시작 안내가 대신 보여 준다 -->
{:else if instance.status === 'crashed'}
  <section class="panel state crashed" role="alert">
    <div>
      <strong>서버가 비정상 종료됐어요</strong>
      <p class="muted small">
        {instance.lastExitCode !== null ? `종료 코드 ${instance.lastExitCode}. ` : ''}콘솔에서 마지막 로그를 확인해 보세요.
      </p>
    </div>
    <button onclick={onOpenConsole}>콘솔 보기</button>
  </section>
{/if}

<details class="panel">
  <summary>다른 접속 주소</summary>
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
        {showVirtual ? '가상 어댑터 주소 숨기기' : `가상 어댑터 주소 ${virtualCount}개 더 보기 (WSL·VM용)`}
      </button>
    {/if}
  {:else if conn}
    <p class="muted small inner">server.properties에서 포트를 찾지 못했어요.</p>
  {:else}
    <p class="muted small inner">불러오는 중…</p>
  {/if}
</details>

{#if instance.kind === 'bedrock'}
  <details class="panel">
    <summary>접속이 안 되나요?</summary>
    <ul class="help">
      <li>처음 시작할 때 Windows 방화벽 창이 뜨면 <strong>허용</strong>을 눌러 주세요.</li>
      <li>같은 공유기의 기기는 같은 네트워크 주소로 접속해요.</li>
      <li>Tailscale 주소는 서버장 본인 기기용이에요.</li>
      <li>인터넷의 친구는 메뉴의 외부 접속을 확인해 주세요.</li>
    </ul>
  </details>
{/if}

{#if instance.network}
  <NetworkCard {instance} />
{/if}

<DistributionCard {instance} />

<section class="panel">
  <h2>정보</h2>
  <dl>
    <dt>종류</dt>
    <dd>{instance.software ? kindLabel(instance) : `${KIND_LABEL[instance.kind]} · ${instance.sourceType === 'vanilla' ? '바닐라' : '커스텀'}`}</dd>
    <dt>버전</dt>
    <dd>{instance.version ?? '알 수 없음'}{#if instance.build} (빌드 {instance.build}){/if}</dd>
    <dt>만든 날짜</dt>
    <dd>{new Date(instance.createdAt).toLocaleString()}</dd>
  </dl>
  {#if instance.pid || (!active && instance.lastExitCode !== null)}
    <details class="tech">
      <summary class="small muted">문제 해결용 정보</summary>
      <dl>
        {#if instance.pid}
          <dt>프로세스 번호 (PID)</dt>
          <dd>{instance.pid}</dd>
        {/if}
        {#if !active && instance.lastExitCode !== null}
          <dt>마지막 종료 코드</dt>
          <dd>{instance.lastExitCode}</dd>
        {/if}
      </dl>
    </details>
  {/if}
</section>

<style>
  .metrics {
    display: grid;
    grid-template-columns: repeat(4, minmax(0, 1fr));
    gap: 12px;
  }

  .metrics .value {
    margin: 2px 0 0;
    font-size: 1.2rem;
    font-weight: 600;
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .state {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
  }

  .state button {
    flex: none;
    white-space: nowrap;
  }

  .crashed {
    border-color: var(--danger);
  }

  .stopped {
    margin-top: 10px;
    padding: 0 2px;
  }

  summary {
    cursor: pointer;
    font-size: 0.95rem;
    font-weight: 600;
    min-height: 24px;
  }

  .inner {
    margin-top: 10px;
  }

  .addresses {
    list-style: none;
    margin: 10px 0 8px;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .addresses li {
    display: grid;
    grid-template-columns: 96px minmax(0, 1fr) auto;
    align-items: center;
    gap: 10px;
  }

  .addresses code {
    font-size: 0.9rem;
    overflow-wrap: anywhere;
  }

  .tag {
    font-size: 0.75rem;
    padding: 1px 6px;
    border-radius: 999px;
    border: 1px solid transparent;
    background: var(--surface-2);
    color: var(--muted);
    text-align: center;
    white-space: nowrap;
  }

  .tag.lan {
    color: var(--ok);
    background: var(--ok-soft);
  }

  .tag.tailscale {
    color: var(--accent-ink);
    background: var(--accent-soft);
  }

  .link {
    border: none;
    background: transparent;
    color: var(--muted);
    padding: 0;
  }

  .help {
    margin: 10px 0 0;
    padding-left: 18px;
    font-size: 0.85rem;
    color: var(--muted);
  }

  .help strong {
    color: var(--text);
  }

  .tech {
    margin-top: 10px;
  }

  .tech summary {
    font-weight: 400;
  }

  .tech dl {
    margin-top: 8px;
  }

  dl {
    display: grid;
    grid-template-columns: max-content minmax(0, 1fr);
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
    .metrics .value {
      font-size: 1rem;
    }

    .addresses li {
      grid-template-columns: 88px minmax(0, 1fr) auto;
      gap: 6px;
    }

    .metrics {
      grid-template-columns: repeat(2, minmax(0, 1fr));
    }

    .addresses code {
      font-size: 0.8rem;
    }
  }
</style>
