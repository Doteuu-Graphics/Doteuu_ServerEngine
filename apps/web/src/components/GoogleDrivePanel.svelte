<script lang="ts">
  import { askConfirm } from '../lib/confirm.svelte';
  import { api, ApiError, type GoogleStatus } from '../lib/api';
  import { friendlyError } from '../lib/labels';

  let status = $state<GoogleStatus | null>(null);
  let editingClient = $state(false);
  let clientId = $state('');
  let clientSecret = $state('');
  let authUrl = $state<string | null>(null);
  let pasted = $state('');
  let busy = $state(false);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);

  const when = new Intl.DateTimeFormat('ko-KR', { dateStyle: 'long', timeStyle: 'short' });

  $effect(() => {
    void refresh();
  });

  // 브라우저 로그인을 기다리는 동안만 상태를 다시 본다 (2초마다, 이 화면이 열려 있을 때만)
  $effect(() => {
    if (!status?.loginPending) return;
    const timer = setInterval(() => void refresh(), 2000);
    return () => clearInterval(timer);
  });

  async function refresh() {
    try {
      const next = await api.googleStatus();
      if (status?.loginPending && next.connected) {
        notice = 'Google 계정을 연결했어요.';
        authUrl = null;
      }
      status = next;
    } catch (e) {
      error = describe(e);
    }
  }

  function describe(e: unknown): string {
    return e instanceof ApiError ? `${friendlyError(e.code)} (${e.message})` : '요청을 처리하지 못했어요.';
  }

  async function run(job: () => Promise<void>) {
    busy = true;
    error = null;
    notice = null;
    try {
      await job();
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }

  function saveClient(event: SubmitEvent) {
    event.preventDefault();
    void run(async () => {
      status = await api.setGoogleClient(clientId.trim(), clientSecret.trim());
      editingClient = false;
      clientId = '';
      clientSecret = '';
      notice = '클라이언트를 저장했어요. 이제 Google 계정을 연결하세요.';
    });
  }

  function connect() {
    void run(async () => {
      const login = await api.startGoogleLogin();
      status = login.status;
      authUrl = login.authUrl;
      pasted = '';
      // 데스크톱 앱에서는 기본 브라우저로 열린다
      window.open(login.authUrl, '_blank', 'noopener');
    });
  }

  function finish(event: SubmitEvent) {
    event.preventDefault();
    void run(async () => {
      status = await api.finishGoogleLogin(pasted.trim());
      authUrl = null;
      notice = 'Google 계정을 연결했어요.';
    });
  }

  async function disconnect() {
    const ok = await askConfirm({
      title: 'Google 계정 연결을 끊을까요?',
      message: '자동 업로드가 멈춰요. Drive에 이미 올린 백업은 그대로 남고, 다시 연결하면 볼 수 있어요.',
      confirmLabel: '연결 끊기',
      danger: true,
    });
    if (!ok) return;
    void run(async () => {
      status = await api.disconnectGoogle();
      notice = '연결을 끊었어요.';
    });
  }
</script>

<section class="panel">
  <h2>Google Drive 백업</h2>
  <p class="desc" title="엔진은 자기가 만든 파일만 볼 수 있고(drive.file), Drive의 다른 파일은 보지 못해요.">백업을 암호화해 Drive 전용 폴더에 올려요</p>

  {#if !status}
    <p class="muted small">불러오는 중…</p>
  {:else}
    {#if !status.clientConfigured || editingClient}
      <form class="form" onsubmit={saveClient}>
        <p class="small">
          {#if status.builtInClient}
            직접 만든 Google Cloud 데스크톱 앱 클라이언트를 쓰려면 넣어 주세요. 비워 두면 이 프로그램에 들어 있는 클라이언트를 써요.
          {:else}
            이 빌드에는 Google 클라이언트가 들어 있지 않아요. Google Cloud에서 데스크톱 앱 클라이언트를 만들어 넣어 주세요
            (순서: <a href="https://github.com/Doteuu-Graphics/Doteuu_ServerEngine/blob/main/docs/guides/GOOGLE_DRIVE_SETUP.md" target="_blank" rel="noopener noreferrer">Google Drive 연결 안내</a>).
          {/if}
        </p>
        <label class="field">
          <span class="small">클라이언트 ID</span>
          <input bind:value={clientId} placeholder="…apps.googleusercontent.com" autocomplete="off" spellcheck="false" disabled={busy} />
        </label>
        <label class="field">
          <span class="small">클라이언트 보안 비밀번호</span>
          <input type="password" bind:value={clientSecret} placeholder="GOCSPX-…" autocomplete="off" disabled={busy} />
        </label>
        <div class="actions">
          <button class="primary" type="submit" disabled={busy || !clientId.trim() || !clientSecret.trim()}>저장</button>
          {#if status.clientConfigured}
            <button type="button" onclick={() => (editingClient = false)} disabled={busy}>취소</button>
          {/if}
        </div>
      </form>
    {:else if status.connected}
      <p class="small">
        <span class="ok">연결됨</span>{#if status.account} · {status.account}{/if}
        {#if status.connectedAt}<span class="muted"> · {when.format(new Date(status.connectedAt))}</span>{/if}
      </p>
      {#if !status.encryptionReady}
        <p class="warn small">올리려면 아래 "백업 암호"를 먼저 정해 주세요. Drive에는 항상 암호화해서 올려요.</p>
      {/if}
      <div class="actions">
        <button class="danger-text" onclick={disconnect} disabled={busy}>연결 끊기</button>
        {#if !status.builtInClient || status.ownClient}
          <button onclick={() => (editingClient = true)} disabled={busy}>클라이언트 바꾸기</button>
        {/if}
      </div>
    {:else}
      <div class="actions">
        <button class="primary" onclick={connect} disabled={busy}>{busy ? '여는 중…' : 'Google로 연결'}</button>
        {#if status.builtInClient && !status.ownClient}
          <button class="link small" onclick={() => (editingClient = true)} disabled={busy}>직접 만든 클라이언트 쓰기</button>
        {:else}
          <button onclick={() => (editingClient = true)} disabled={busy}>클라이언트 바꾸기</button>
        {/if}
      </div>
      {#if status.loginPending && authUrl}
        <div class="pending">
          <p class="small">브라우저에서 Google 로그인과 권한 허용을 마치면 여기가 자동으로 바뀌어요.</p>
          <p class="small muted">
            브라우저가 열리지 않았다면 <a href={authUrl} target="_blank" rel="noreferrer">이 주소</a>를 이 컴퓨터의 브라우저에서 여세요.
            엔진이 다른 기기에서 돌고 있어 브라우저가 "연결할 수 없음"을 보이면, 그 주소창의 주소 전체를 아래에 붙여 넣으세요.
          </p>
          <form class="paste" onsubmit={finish}>
            <input bind:value={pasted} placeholder="http://127.0.0.1:…/?state=…&code=…" autocomplete="off" spellcheck="false" disabled={busy} />
            <button type="submit" disabled={busy || !pasted.trim()}>연결 마치기</button>
          </form>
        </div>
      {/if}
    {/if}
  {/if}

  {#if error}
    <p class="problem small" role="alert">{error}</p>
  {:else if notice}
    <p class="ok small" role="status">{notice}</p>
  {/if}
</section>

<style>
  .panel {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .panel h2 {
    margin: 0;
  }

  p {
    margin: 0;
  }

  .form,
  .pending {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .form {
    max-width: 440px;
  }

  .field {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  input {
    font: inherit;
    min-height: 36px;
    padding: 6px 10px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--field-border);
    background: var(--field);
    color: var(--text);
    min-width: 0;
  }

  .paste {
    display: flex;
    gap: 8px;
  }

  .paste input {
    flex: 1;
  }

  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 10px;
  }

  .ok {
    color: var(--ok);
  }

  .warn {
    color: var(--warn);
  }

  .problem {
    color: var(--danger);
  }

  @media (max-width: 720px) {
    input,
    .actions button,
    .paste button {
      min-height: 44px;
    }

    .paste {
      flex-direction: column;
    }

    .form {
      max-width: none;
    }
  }
</style>
