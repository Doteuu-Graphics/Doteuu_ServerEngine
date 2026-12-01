<script lang="ts">
  import { api, type ConnectionInfo, type ExternalStatus, type InstanceSummary } from '../lib/api';
  import { copyText } from '../lib/clipboard';
  import { store } from '../lib/store.svelte';

  let {
    instance,
    conn,
    onPublish,
  }: {
    instance: InstanceSummary;
    conn: ConnectionInfo | null;
    onPublish: () => void;
  } = $props();

  let status = $state<ExternalStatus | null>(null);
  let failed = $state(false);
  let diagnosing = $state(false);
  let showIp = $state(false);
  let copied = $state(false);
  let copyFailed = $state(false);

  let isPublic = $derived(Boolean(status?.exposed && status.blockForwarded));
  let needsRouter = $derived(Boolean(status?.exposed && !status.blockForwarded));
  let lanIp = $derived(conn?.addresses.find((a) => a.kind === 'lan')?.ip ?? null);
  let host = $derived(isPublic ? (store.diagnosis?.publicIp ?? null) : lanIp);
  let port = $derived(status?.port ?? conn?.portV4 ?? null);
  let shownHost = $derived(isPublic && !showIp ? '***.***.***.***' : host);

  $effect(() => {
    const id = instance.id;
    api
      .externalStatus(id)
      .then((s) => {
        if (id !== instance.id) return;
        status = s;
        // 공개된 서버는 친구에게 보낼 주소가 필요하므로 공인 IP를 한 번 확인한다
        if (s.exposed && s.blockForwarded && !store.diagnosis) diagnose();
      })
      .catch(() => (failed = true));
  });

  async function diagnose() {
    diagnosing = true;
    try {
      store.diagnosis = await api.diagnoseNetwork();
    } catch {
      /* 아래에 다시 확인 버튼을 보여 준다 */
    } finally {
      diagnosing = false;
    }
  }

  async function copy() {
    if (!host || !port) return;
    copyFailed = false;
    if (await copyText(`주소: ${host}\n포트: ${port}`)) {
      copied = true;
      setTimeout(() => (copied = false), 1500);
    } else {
      showIp = true;
      copyFailed = true;
    }
  }
</script>

<section class="share" class:public={isPublic} aria-live="polite">
  {#if failed}
    <p class="muted small">접속 정보를 불러오지 못했어요.</p>
  {:else if !status}
    <p class="muted small">접속 정보를 불러오는 중…</p>
  {:else if needsRouter}
    <div class="head">
      <h2>공유기 설정이 필요해요</h2>
      <span class="badge starting">설정 필요</span>
    </div>
    <p class="small">
      공유기에서 포트 묶음 <code>{status.portBlock.start}–{status.portBlock.end}</code>번을 이 PC로 포워딩하면 친구가 접속할 수 있어요.
      {#if port}이 서버는 그중 <code>{port}</code>번을 써요.{/if}
    </p>
    <div class="actions">
      <button class="primary" onclick={onPublish}>외부 접속 설정 열기</button>
    </div>
  {:else}
    <div class="head">
      <h2>{isPublic ? '친구에게 보낼 주소' : '같은 네트워크 접속 주소'}</h2>
      <span class="badge" class:running={isPublic}>{isPublic ? '인터넷 공개' : '같은 네트워크만'}</span>
    </div>

    {#if host && port}
      <div class="fields">
        <div class="field">
          <span class="muted small">주소</span>
          <code class="value">{shownHost}</code>
        </div>
        <div class="field">
          <span class="muted small">포트</span>
          <code class="value">{port}</code>
        </div>
      </div>
      <div class="actions">
        <button class:primary={isPublic} onclick={copy}>{copied ? '복사됨' : '주소와 포트 복사'}</button>
        {#if isPublic}
          <button onclick={() => (showIp = !showIp)}>{showIp ? '주소 가리기' : '주소 보기'}</button>
        {:else}
          <button class="primary" onclick={onPublish}>인터넷에 공개하기</button>
        {/if}
      </div>
      {#if copyFailed}
        <p class="small danger-text">자동 복사가 안 돼요. 주소를 직접 선택해 복사해 주세요.</p>
      {/if}
    {:else if isPublic}
      <p class="small">{diagnosing ? '공인 IP를 확인하는 중…' : '공인 IP를 확인하지 못했어요.'}</p>
      {#if !diagnosing}
        <div class="actions"><button onclick={diagnose}>다시 확인</button></div>
      {/if}
    {:else}
      <p class="small">이 PC의 네트워크 주소를 찾지 못했어요.</p>
      <div class="actions"><button class="primary" onclick={onPublish}>인터넷에 공개하기</button></div>
    {/if}

    <p class="muted small">
      {#if isPublic}
        {status.access === 'allowlist'
          ? `허용 목록의 ${status.players.length}명만 접속할 수 있어요.`
          : '주소를 아는 Xbox 계정 사용자는 누구나 접속할 수 있어요.'}
      {:else}
        인터넷의 친구가 접속하려면 공개가 필요해요.
      {/if}
      마인크래프트의 플레이 → 서버 → 서버 추가에 입력하세요.
    </p>
  {/if}
</section>

<style>
  .share {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 14px 16px;
    background: var(--surface);
    border: 1px solid var(--card-border);
    border-radius: var(--radius);
  }

  .share.public {
    background: color-mix(in srgb, var(--ok) 7%, var(--surface));
  }

  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  h2 {
    margin: 0;
    font-size: 1rem;
  }

  .fields {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto;
    gap: 8px;
  }

  .field {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
    padding: 8px 12px;
    border-radius: var(--radius-sm);
    background: var(--bg);
  }

  .value {
    font-size: 1.2rem;
    font-weight: 600;
    overflow-wrap: anywhere;
    user-select: all;
  }

  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }

  @media (max-width: 720px) {
    .actions button {
      flex: 1 1 140px;
      min-height: 44px;
    }

    .value {
      font-size: 1.05rem;
    }
  }
</style>
