<script lang="ts">
  import {
    api,
    ApiError,
    type ExternalAccess,
    type ExternalRoute,
    type ExternalStatus,
    type InstanceSummary,
    type NatKind,
    type NetworkSettings,
    type UpnpState,
  } from '../lib/api';
  import { friendlyError } from '../lib/labels';
  import { store } from '../lib/store.svelte';

  let {
    instance,
    onPortChanged,
  }: {
    instance: InstanceSummary;
    onPortChanged: () => void;
  } = $props();

  const ROUTE: Record<ExternalRoute, { tone: 'ok' | 'warn' | 'bad'; title: string; body: string }> = {
    portBlockReady: {
      tone: 'ok',
      title: '포트 묶음이 준비됐어요',
      body: '공유기에 포워딩한 범위 안의 서버는 친구가 주소와 포트로 접속할 수 있어요. 첫 접속은 휴대폰 데이터망으로 확인해 보세요.',
    },
    autoPort: {
      tone: 'ok',
      title: '공유기가 포트 자동 개방을 지원해요',
      body: '자동 개방 기능은 곧 추가돼요. 지금은 아래 포트 묶음을 공유기에 한 번 포워딩해 주세요.',
    },
    enableUpnp: {
      tone: 'warn',
      title: '공유기에 포트 묶음을 한 번만 포워딩해 주세요',
      body: '공유기 자동 개방(UPnP)을 쓸 수 없어요. 아래 포트 묶음을 이 PC로 한 번 포워딩하면 이후 서버는 공유기를 다시 설정하지 않아도 돼요.',
    },
    forwardPortBlock: {
      tone: 'warn',
      title: '공유기에 포트 묶음을 한 번만 포워딩해 주세요',
      body: '아래 포트 묶음을 이 PC로 한 번 포워딩하면 이후 서버는 공유기를 다시 설정하지 않아도 돼요.',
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
    unknown: '판별 불가',
  };

  let status = $state<ExternalStatus | null>(null);
  let settings = $state<NetworkSettings | null>(null);
  let error = $state<string | null>(null);
  let busy = $state(false);
  let diagnosing = $state(false);
  let showIp = $state(false);
  let copied = $state(false);

  // 공개 설정 폼
  let editing = $state(false);
  let access = $state<ExternalAccess>('allowlist');
  let playersText = $state('');

  // 포트 묶음 폼
  let showBlock = $state(false);
  let blockStart = $state(0);
  let blockEnd = $state(0);
  let blockForwarded = $state(false);

  let result = $derived(store.diagnosis);
  let route = $derived(result ? ROUTE[result.route] : null);
  let active = $derived(['starting', 'running', 'stopping'].includes(instance.status));
  let friendAddress = $derived(
    status?.exposed && result?.publicIp ? `${result.publicIp}:${status.port}` : null,
  );
  let shownAddress = $derived(
    friendAddress ? (showIp ? friendAddress : `***.***.***.***:${status?.port}`) : null,
  );
  let names = $derived(
    playersText
      .split(/[,\n]/)
      .map((n) => n.trim())
      .filter(Boolean),
  );

  $effect(() => {
    const id = instance.id;
    status = null;
    editing = false;
    Promise.all([api.externalStatus(id), api.networkSettings()])
      .then(([s, n]) => {
        if (id !== instance.id) return;
        status = s;
        settings = n;
        access = s.exposed ? s.access : 'allowlist';
        blockStart = n.portBlock.start;
        blockEnd = n.portBlock.end;
        blockForwarded = n.blockForwarded;
        // 공개된 서버는 친구에게 보낼 주소가 필요하므로 공인 IP를 한 번 확인한다
        if (s.exposed && !store.diagnosis) diagnose();
      })
      .catch((e) => (error = message(e)));
  });

  function message(e: unknown): string {
    return e instanceof ApiError ? `${friendlyError(e.code)} (${e.message})` : '요청을 처리하지 못했어요.';
  }

  async function diagnose() {
    diagnosing = true;
    try {
      store.diagnosis = await api.diagnoseNetwork();
    } catch (e) {
      error = message(e);
    } finally {
      diagnosing = false;
    }
  }

  async function saveBlock() {
    busy = true;
    error = null;
    try {
      settings = await api.updateNetworkSettings({
        portBlockStart: Number(blockStart),
        portBlockEnd: Number(blockEnd),
        blockForwarded,
      });
      status = await api.externalStatus(instance.id);
      showBlock = false;
      await diagnose();
    } catch (e) {
      error = message(e);
    } finally {
      busy = false;
    }
  }

  async function apply(enabled: boolean) {
    if (enabled && access === 'allowlist' && names.length === 0 && !status?.players.length) {
      error = '아는 사람만 접속하게 하려면 게이머태그를 한 명 이상 입력해 주세요.';
      return;
    }
    busy = true;
    error = null;
    try {
      status = await api.configureExternal(instance.id, { enabled, access, players: names });
      playersText = '';
      editing = false;
      onPortChanged();
      if (status.exposed && !store.diagnosis) await diagnose();
    } catch (e) {
      error = message(e);
    } finally {
      busy = false;
    }
  }

  async function copyAddress() {
    if (!friendAddress) return;
    try {
      await navigator.clipboard.writeText(friendAddress);
      copied = true;
      setTimeout(() => (copied = false), 1500);
    } catch {
      showIp = true;
    }
  }
</script>

<section class="panel">
  <div class="head">
    <h2>외부 접속</h2>
    {#if status}
      <span class="badge" class:running={status.exposed && status.blockForwarded}>
        {status.exposed ? (status.blockForwarded ? '인터넷 공개' : '공유기 설정 필요') : '같은 네트워크만'}
      </span>
    {/if}
  </div>

  {#if error}
    <div class="banner danger">{error}</div>
  {/if}

  {#if status?.exposed && status.blockForwarded}
    <div class="friend">
      <p class="muted small">친구에게 보낼 주소</p>
      {#if shownAddress}
        <div class="address">
          <code>{shownAddress}</code>
          <button class="small-btn" onclick={copyAddress}>{copied ? '복사됨' : '복사'}</button>
          <button class="link" onclick={() => (showIp = !showIp)}>{showIp ? '가리기' : '보기'}</button>
        </div>
      {:else}
        <p class="small">{diagnosing ? '공인 IP 확인 중…' : '공인 IP를 확인하지 못했어요. 다시 진단해 주세요.'}</p>
      {/if}
      <p class="muted small">
        {status.access === 'allowlist'
          ? `허용 목록의 사람만 접속할 수 있어요 (${status.players.length}명)`
          : '주소를 아는 Xbox 계정 사용자는 누구나 접속할 수 있어요'}
        {#if status.access === 'allowlist' && status.players.length}: {status.players.join(', ')}{/if}
      </p>
    </div>
  {/if}

  {#if status && !status.blockForwarded}
    <p class="notice small">
      공유기에 포트 묶음 <code>{status.portBlock.start}–{status.portBlock.end}</code>을 포워딩한 뒤 아래 포트 묶음 설정에서 확인해 주세요.
    </p>
  {/if}

  {#if status && editing}
    <div class="form">
      <label class="radio">
        <input type="radio" bind:group={access} value="allowlist" />
        <span>아는 사람만 <span class="muted small">허용 목록의 게이머태그만 접속</span></span>
      </label>
      <label class="radio">
        <input type="radio" bind:group={access} value="anyone" />
        <span>누구나 <span class="muted small">주소를 아는 Xbox 계정 사용자 모두 접속</span></span>
      </label>
      {#if access === 'allowlist'}
        <label class="field">
          <span class="small">추가할 게이머태그 (쉼표로 구분)</span>
          <input bind:value={playersText} placeholder="예: Steve, 도트친구" maxlength="400" />
        </label>
      {/if}
      {#if active}
        <p class="notice small">포트나 접속 범위가 바뀌면 서버를 저장한 뒤 다시 시작해요. 접속 중인 플레이어는 잠시 끊겨요.</p>
      {/if}
      <div class="actions">
        <button class="primary" disabled={busy} onclick={() => apply(true)}>{busy ? '적용 중…' : status.exposed ? '변경 적용' : '인터넷에 공개'}</button>
        <button disabled={busy} onclick={() => (editing = false)}>취소</button>
      </div>
    </div>
  {:else if status}
    <div class="actions">
      {#if status.exposed}
        <button onclick={() => (editing = true)} disabled={busy}>접속 범위·친구 관리</button>
        <button class="danger-text" onclick={() => apply(false)} disabled={busy}>{busy ? '적용 중…' : '공개 끄기'}</button>
      {:else}
        <button class="primary" onclick={() => (editing = true)} disabled={busy}>인터넷에 공개하기</button>
      {/if}
    </div>
  {/if}

  <div class="tools">
    <button class="link" onclick={() => (showBlock = !showBlock)}>{showBlock ? '▾' : '▸'} 포트 묶음 설정</button>
    <button class="link" onclick={diagnose} disabled={diagnosing}>{diagnosing ? '진단 중…' : result ? '네트워크 다시 진단' : '네트워크 진단'}</button>
  </div>

  {#if showBlock && settings}
    <div class="form">
      <p class="muted small">공유기에서 이 PC로 포워딩한 범위를 입력하세요 (TCP/UDP, 외부·내부 같은 번호). 비공개 서버는 {settings.localBlock.start}–{settings.localBlock.end}를 쓰므로 이 범위는 포워딩하지 마세요.</p>
      <div class="row">
        <label class="field"><span class="small">시작 포트</span><input type="number" min="1024" max="65535" bind:value={blockStart} /></label>
        <label class="field"><span class="small">끝 포트</span><input type="number" min="1024" max="65535" bind:value={blockEnd} /></label>
      </div>
      <label class="radio">
        <input type="checkbox" bind:checked={blockForwarded} />
        <span>공유기에 이 범위를 이 PC로 포워딩했어요</span>
      </label>
      <div class="actions"><button class="primary" disabled={busy} onclick={saveBlock}>저장</button></div>
    </div>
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
      <dt>이 PC 주소</dt>
      <dd><code>{result.lanIp ?? '확인 실패'}</code></dd>
      <dt>포트 묶음</dt>
      <dd>
        <code>{result.portBlock.start}–{result.portBlock.end}</code> TCP·UDP
        <span class="muted small">(서버 {result.portsFree}/{result.portCapacity}자리 남음)</span>
      </dd>
    </dl>
  {:else if !diagnosing}
    <p class="muted small">네트워크 진단은 공유기 설정을 바꾸지 않아요. 공인 IP 확인을 위해 Cloudflare에 요청을 한 번 보내요.</p>
  {/if}
</section>

<style>
  .panel {
    margin-top: 12px;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius);
    padding: 12px 16px;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }

  h2 {
    font-size: 0.95rem;
    margin: 0;
  }

  .friend {
    padding: 10px 12px;
    border-radius: 8px;
    background: var(--bg);
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .address {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-wrap: wrap;
  }

  .address code {
    font-size: 1.1rem;
    font-weight: 600;
  }

  .form {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 10px 12px;
    border: 1px solid var(--border);
    border-radius: 8px;
  }

  .radio {
    display: flex;
    gap: 8px;
    align-items: baseline;
    font-size: 0.9rem;
  }

  .field {
    display: flex;
    flex-direction: column;
    gap: 3px;
    flex: 1;
    min-width: 0;
  }

  .field input {
    font: inherit;
    padding: 6px 10px;
    border-radius: 8px;
    border: 1px solid var(--border);
    background: var(--surface);
    color: var(--text);
    width: 100%;
  }

  .row {
    display: flex;
    gap: 10px;
  }

  .actions {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
  }

  .tools {
    display: flex;
    justify-content: space-between;
    gap: 12px;
    flex-wrap: wrap;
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
    padding: 0;
    font-size: 0.8rem;
  }

  .notice {
    color: var(--warn);
  }
</style>
