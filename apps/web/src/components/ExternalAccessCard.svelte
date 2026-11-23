<script lang="ts">
  import { api, ApiError, type ExternalRoute, type NatKind, type UpnpState } from '../lib/api';
  import { friendlyError } from '../lib/labels';
  import { store } from '../lib/store.svelte';

  let { port }: { port: number | null } = $props();

  const ROUTE: Record<ExternalRoute, { tone: 'ok' | 'warn' | 'bad'; title: string; body: string }> = {
    autoPort: {
      tone: 'ok',
      title: '포트 자동 개방을 쓸 수 있어요',
      body: '공유기가 자동 개방을 지원해요. 서버별 외부 공개 기능을 켜면 포트포워딩 없이 친구가 접속할 수 있어요.',
    },
    enableUpnp: {
      tone: 'warn',
      title: '공유기에서 UPnP를 한 번만 켜 주세요',
      body: '공유기 관리 페이지에서 UPnP 항목을 켜면 이후 서버마다 포트를 자동으로 열 수 있어요. 켠 뒤 다시 진단해 주세요.',
    },
    forwardPortBlock: {
      tone: 'warn',
      title: '공유기에 포트 묶음을 한 번만 포워딩해 주세요',
      body: '아래 포트 묶음을 이 PC로 한 번만 포워딩하면, 이후 새 서버를 만들어도 공유기를 다시 설정하지 않아도 돼요.',
    },
    upstreamNat: {
      tone: 'warn',
      title: '공유기가 두 단계로 연결돼 있어요',
      body: '통신사 모뎀과 공유기가 각각 주소를 나누고 있어요. 모뎀을 브리지 모드로 바꾸거나 두 장비 모두 포트를 열어야 해요.',
    },
    needsRelay: {
      tone: 'bad',
      title: '통신사 공유 IP를 쓰고 있어요',
      body: '이 회선은 집에서 포트를 열 수 없어요. 통신사에 공인 IP를 요청하거나 릴레이(후속 기능)가 필요해요.',
    },
    offline: {
      tone: 'bad',
      title: '인터넷 연결을 확인하지 못했어요',
      body: '공인 IP를 확인하지 못했어요. 인터넷 연결이나 보안 프로그램을 확인한 뒤 다시 진단해 주세요.',
    },
  };
  const UPNP: Record<UpnpState, string> = {
    available: '사용 가능',
    controlClosed: '꺼져 있거나 제어 불가',
    notFound: '찾지 못함',
  };
  const NAT: Record<NatKind, string> = {
    direct: '공유기 1단 (공인 IP)',
    doubleNat: '이중 NAT',
    cgnat: '통신사 공유 IP',
    unknown: '판별 불가 (UPnP를 켜면 확인 가능)',
  };

  let running = $state(false);
  let error = $state<string | null>(null);
  let showIp = $state(false);

  let result = $derived(store.diagnosis);
  let route = $derived(result ? ROUTE[result.route] : null);
  let shownIp = $derived.by(() => {
    const ip = result?.publicIp;
    if (!ip) return '확인 실패';
    return showIp ? ip : '***.***.***.***';
  });
  let outsideBlock = $derived(
    result !== null &&
      port !== null &&
      (port < result.portBlock.start || port > result.portBlock.end),
  );

  async function run() {
    running = true;
    error = null;
    try {
      store.diagnosis = await api.diagnoseNetwork();
    } catch (e) {
      error = e instanceof ApiError ? `${friendlyError(e.code)} (${e.message})` : '진단하지 못했어요.';
    } finally {
      running = false;
    }
  }
</script>

<section class="panel">
  <div class="head">
    <h2>외부 접속</h2>
    <button class="small-btn" onclick={run} disabled={running}>
      {running ? '진단 중…' : result ? '다시 진단' : '네트워크 진단'}
    </button>
  </div>

  {#if error}
    <div class="banner danger">{error}</div>
  {/if}

  {#if result && route}
    <div class="verdict {route.tone}">
      <strong>{route.title}</strong>
      <p>{route.body}</p>
    </div>
    <dl>
      <dt>공유기 UPnP</dt>
      <dd>{UPNP[result.upnp]}</dd>
      <dt>네트워크 구조</dt>
      <dd>{NAT[result.nat]}</dd>
      <dt>공인 IP</dt>
      <dd>
        <code>{shownIp}</code>
        {#if result.publicIp}
          <button class="link" onclick={() => (showIp = !showIp)}>{showIp ? '가리기' : '보기'}</button>
        {/if}
      </dd>
      <dt>이 PC 주소</dt>
      <dd><code>{result.lanIp ?? '확인 실패'}</code></dd>
      <dt>포트 묶음</dt>
      <dd>
        <code>{result.portBlock.start}–{result.portBlock.end}</code> TCP·UDP
        <span class="muted small">(서버 {result.portsFree}/{result.portCapacity}자리 남음)</span>
      </dd>
    </dl>
    {#if outsideBlock}
      <p class="notice small">이 서버의 포트({port})는 포트 묶음 밖에 있어요. 묶음을 포워딩해도 이 서버에는 적용되지 않아요.</p>
    {/if}
  {:else if !running}
    <p class="muted small">친구들이 인터넷으로 접속할 수 있는 환경인지 확인해요. 공유기 설정은 바꾸지 않고, 공인 IP 확인을 위해 Cloudflare에 요청을 한 번 보내요.</p>
  {/if}
</section>

<style>
  .panel {
    margin-top: 12px;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius);
    padding: 12px 16px;
  }

  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin-bottom: 10px;
  }

  h2 {
    font-size: 0.95rem;
    margin: 0;
  }

  .small-btn {
    padding: 2px 10px;
    font-size: 0.8rem;
  }

  .verdict {
    padding: 10px 12px;
    border-radius: 8px;
    border-left: 3px solid var(--muted);
    background: var(--bg);
    margin-bottom: 12px;
  }

  .verdict.ok {
    border-left-color: var(--ok);
  }

  .verdict.warn {
    border-left-color: var(--warn);
  }

  .verdict.bad {
    border-left-color: var(--danger);
  }

  .verdict p {
    margin: 4px 0 0;
    font-size: 0.85rem;
    color: var(--muted);
  }

  dl {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 6px 24px;
    margin: 0;
    font-size: 0.9rem;
  }

  dt {
    color: var(--muted);
  }

  dd {
    margin: 0;
    min-width: 0;
  }

  code {
    font-family: ui-monospace, 'Cascadia Mono', Consolas, monospace;
  }

  .link {
    border: none;
    background: transparent;
    color: var(--accent);
    padding: 0 0 0 6px;
    font-size: 0.8rem;
  }

  .notice {
    color: var(--warn);
    margin-top: 10px;
  }
</style>
