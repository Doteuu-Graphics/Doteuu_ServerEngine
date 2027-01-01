<script lang="ts">
  // 설정 → 원격 접속: 다른 기기의 브라우저로 관리하기
  import { renderSVG } from 'uqr';
  import { api, ApiError, type RemoteAccess } from '../lib/api';
  import { copyText } from '../lib/clipboard';
  import { askConfirm } from '../lib/confirm.svelte';
  import { friendlyError } from '../lib/labels';
  import { store } from '../lib/store.svelte';

  let view = $state<RemoteAccess | null>(null);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);
  let busy = $state(false);

  let password = $state('');
  let again = $state('');
  let changing = $state(false);
  let port = $state(0);
  let shown = $state(0);

  function take(v: RemoteAccess) {
    view = v;
    port = v.port;
    if (shown >= v.addresses.length) shown = 0;
    if (store.info) store.info.remoteEnabled = v.enabled;
  }

  api.remoteAccess().then(take).catch((e) => (error = describe(e)));

  function describe(e: unknown): string {
    if (!(e instanceof ApiError)) return '요청을 처리하지 못했어요.';
    if (e.message.includes('too short')) return `비밀번호는 ${view?.minPasswordChars ?? 10}자 이상이어야 해요.`;
    if (e.message.includes('too long')) return '비밀번호가 너무 길어요.';
    if (e.message.includes('too easy')) return '너무 쉬운 비밀번호예요. 단어 여러 개를 이어 쓰면 외우기 쉽고 안전해요.';
    if (e.message.includes('port must be')) return '포트는 1024~65535 사이로 정해 주세요.';
    return `${friendlyError(e.code)} (${e.message})`;
  }

  async function run(work: () => Promise<RemoteAccess>, done: string | null = null): Promise<boolean> {
    if (busy) return false;
    busy = true;
    error = null;
    notice = null;
    try {
      take(await work());
      notice = done;
      return true;
    } catch (e) {
      error = describe(e);
      return false;
    } finally {
      busy = false;
    }
  }

  async function savePassword(event: SubmitEvent) {
    event.preventDefault();
    if (password !== again) {
      error = '두 번 넣은 비밀번호가 달라요.';
      return;
    }
    const first = !view?.passwordSet;
    const ok = await run(
      () => api.updateRemoteAccess(first ? { password, enabled: true } : { password }),
      first ? '원격 접속을 켰어요.' : '비밀번호를 바꿨어요. 로그인했던 기기는 모두 다시 로그인해야 해요.',
    );
    if (ok) {
      password = again = '';
      changing = false;
    }
  }

  async function toggleInternet() {
    if (!view) return;
    const on = !view.internet;
    if (on) {
      const ok = await askConfirm({
        title: '인터넷에서도 접속을 받을까요?',
        message:
          '공유기에서 포트를 열면 누구나 로그인 화면까지 올 수 있어요. 비밀번호를 길게 정하고, 가능하면 Tailscale을 먼저 써 보세요.\n인터넷에서 온 접속은 HTTPS로만 받고, 비밀번호를 여러 번 틀린 주소는 막아요.',
        confirmLabel: '받기',
        danger: true,
      });
      if (!ok) return;
    }
    await run(() => api.updateRemoteAccess({ internet: on }), on ? '인터넷 접속을 받아요.' : '같은 네트워크와 Tailscale에서만 받아요.');
  }

  async function signOutAll() {
    const ok = await askConfirm({
      title: '모든 기기를 로그아웃할까요?',
      message: '다시 들어오려면 비밀번호를 넣어야 해요.',
      confirmLabel: '모두 로그아웃',
      danger: true,
    });
    if (ok) await run(() => api.endRemoteSessions(), '모두 로그아웃했어요.');
  }

  async function copy(text: string) {
    notice = (await copyText(text)) ? '주소를 복사했어요.' : '복사하지 못했어요.';
  }

  const when = (s: string) => new Date(s).toLocaleString('ko-KR', { dateStyle: 'medium', timeStyle: 'short' });
  let address = $derived(view?.addresses[shown] ?? null);
  let qr = $derived(address ? renderSVG(address.url, { border: 2 }) : '');
  let publicIp = $derived(store.diagnosis?.publicIp ?? null);
  let tailscale = $derived(view?.addresses.some((a) => a.kind === 'tailscale') ?? false);
</script>

{#snippet passwordForm(view: RemoteAccess)}
  <form onsubmit={savePassword}>
    <p class="small">
      {view.passwordSet ? '새 비밀번호를 정해 주세요.' : '먼저 관리자 비밀번호를 정해 주세요. 다른 기기에서 로그인할 때 써요.'}
    </p>
    <input class="hidden" type="text" name="username" value="admin" autocomplete="username" readonly tabindex="-1" aria-hidden="true" />
    <label>
      <span class="small">비밀번호 ({view.minPasswordChars}자 이상)</span>
      <input type="password" autocomplete="new-password" bind:value={password} minlength={view.minPasswordChars} required disabled={busy} />
    </label>
    <label>
      <span class="small">한 번 더</span>
      <input type="password" autocomplete="new-password" bind:value={again} required disabled={busy} />
    </label>
    <div class="actions">
      <button class="primary" type="submit" disabled={busy}>{busy ? '저장 중…' : view.passwordSet ? '비밀번호 바꾸기' : '정하고 켜기'}</button>
      {#if changing}<button type="button" onclick={() => (changing = false)}>취소</button>{/if}
    </div>
  </form>
{/snippet}

{#if view}
  <section class="panel">
    <div class="head">
      <div>
        <h2>다른 기기에서 관리하기</h2>
        <p class="desc">휴대폰이나 다른 컴퓨터의 웹 브라우저로 이 화면을 그대로 써요. 앱을 따로 깔지 않아도 돼요.</p>
      </div>
      {#if view.canChange && view.passwordSet}
        <input
          type="checkbox"
          class="switch"
          checked={view.enabled}
          disabled={busy}
          aria-label="원격 접속"
          onclick={(e) => {
            e.preventDefault();
            run(() => api.updateRemoteAccess({ enabled: !view?.enabled }), view?.enabled ? '원격 접속을 껐어요.' : '원격 접속을 켰어요.');
          }}
        />
      {/if}
    </div>

    {#if !view.canChange}
      <p class="muted small">켜고 끄기, 비밀번호, 포트는 서버 PC의 화면에서만 바꿀 수 있어요.</p>
    {/if}

    {#if view.canChange && !view.passwordSet}
      {@render passwordForm(view)}
    {/if}

    {#if view.enabled && view.error}
      <div class="banner danger" role="alert">포트 {view.port}을(를) 열지 못했어요. 다른 프로그램이 쓰고 있을 수 있어요. 아래에서 번호를 바꿔 보세요. <span class="small">({view.error})</span></div>
    {/if}
  </section>

  {#if notice || error}
    <div class="toast">
      {#if notice}<p class="ok small" role="status">{notice}</p>{/if}
      {#if error}<p class="danger-text small" role="alert">{error}</p>{/if}
    </div>
  {/if}

  {#if view.enabled && view.listening}
    <section class="panel">
      <h2>접속 주소</h2>
      {#if address}
        <div class="connect">
          <div class="qr" role="img" aria-label="{address.url} QR 코드">{@html qr}</div>
          <div class="list">
            <p class="small scan">휴대폰 카메라로 QR을 찍거나 주소를 직접 넣으세요.</p>
            {#each view.addresses as a, i (a.url)}
              <div class="addr" class:on={i === shown}>
                <button class="pick" onclick={() => (shown = i)} aria-pressed={i === shown}>
                  <code>{a.url}</code>
                  <span class="muted small">{a.kind === 'tailscale' ? 'Tailscale — 밖에서도 돼요' : '같은 와이파이·공유기'}</span>
                </button>
                <button class="small-btn" onclick={() => copy(a.url)}>복사</button>
              </div>
            {/each}
          </div>
        </div>
      {:else}
        <p class="muted small">이 PC의 네트워크 주소를 찾지 못했어요. 와이파이나 랜선 연결을 확인해 주세요.</p>
      {/if}
      <p class="muted small">
        접속이 안 되면 윈도우 방화벽 때문일 수 있어요. 처음 켤 때 윈도우가 물으면 <strong>허용</strong>을 눌러 주세요.
      </p>
    </section>

    <section class="panel">
      <h2>집 밖에서 접속하기</h2>
      <h3>방법 1. Tailscale <span class="tag">추천</span></h3>
      <p class="small">
        {#if tailscale}
          이 PC에서 이미 쓰고 있어요. 휴대폰에도 같은 계정으로 깔면 위의 Tailscale 주소로 바로 들어올 수 있어요.
        {:else}
          서버 PC와 휴대폰에 <a href="https://tailscale.com/download" target="_blank" rel="noopener noreferrer">Tailscale</a>을 깔고 같은 계정으로 로그인하면, 위에 밖에서도 되는 주소가 생겨요.
        {/if}
        공유기를 건드리지 않고, 내 기기만 들어올 수 있어 가장 안전해요.
      </p>
      <h3>방법 2. 공유기 포트 열기</h3>
      <label class="check">
        <input
          type="checkbox"
          checked={view.internet}
          disabled={busy || !view.canChange}
          onclick={(e) => {
            e.preventDefault();
            toggleInternet();
          }}
        />
        <span>인터넷에서 온 접속도 받기</span>
      </label>
      {#if view.internet}
        <ol class="small">
          <li>공유기 설정에서 <strong>TCP {view.port}</strong> 포트를 이 PC로 포워딩하세요(외부·내부 같은 번호).</li>
          <li>밖에서 <code>https://{publicIp ?? '공인 IP 또는 도메인'}:{view.port}</code>로 들어오세요. 꼭 <strong>https</strong>예요.</li>
          <li>처음에는 브라우저가 "안전하지 않음" 경고를 보여요. 이 PC가 직접 만든 인증서라서 그래요. 내 주소가 맞으면 고급 → 계속을 누르세요.</li>
        </ol>
      {/if}
    </section>
  {/if}

  {#if view.passwordSet}
    <section class="panel">
      <div class="head">
        <h2>로그인한 기기</h2>
        {#if view.sessions.length > 1}<button class="small-btn" disabled={busy} onclick={signOutAll}>모두 로그아웃</button>{/if}
      </div>
      {#if view.sessions.length}
        <ul>
          {#each view.sessions as s (s.id)}
            <li>
              <div>
                <strong>{s.device}</strong>{#if s.current}<span class="tag">지금 이 기기</span>{/if}
                <div class="muted small">마지막 사용 {when(s.lastUsedAt)} · 로그인 {when(s.createdAt)}</div>
              </div>
              <button class="small-btn" disabled={busy} onclick={() => run(() => api.endRemoteSession(s.id), '로그아웃했어요.')}>로그아웃</button>
            </li>
          {/each}
        </ul>
      {:else}
        <p class="muted small">아직 없어요.</p>
      {/if}
    </section>

    {#if view.canChange}
      <section class="panel">
        <h2>보안과 포트</h2>
        {#if changing}
          {@render passwordForm(view)}
        {:else}
          <button disabled={busy} onclick={() => (changing = true)}>비밀번호 바꾸기</button>
        {/if}
        <form
          class="port"
          onsubmit={(e) => {
            e.preventDefault();
            run(() => api.updateRemoteAccess({ port: Number(port) }), '포트를 바꿨어요. 다른 기기에서는 새 주소로 들어오세요.');
          }}
        >
          <label>
            <span class="small">접속 포트</span>
            <input type="number" min="1024" max="65535" bind:value={port} required disabled={busy} />
          </label>
          <button type="submit" disabled={busy || Number(port) === view.port}>저장</button>
        </form>
      </section>
    {/if}
  {/if}
{:else if error}
  <div class="banner danger" role="alert">{error}</div>
{:else}
  <p class="muted small">불러오는 중…</p>
{/if}

<style>
  .head {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: 12px;
  }
  form {
    display: flex;
    flex-direction: column;
    gap: 10px;
    margin-top: 12px;
    max-width: 420px;
  }
  form p {
    margin: 0;
  }
  label:not(.check) {
    display: flex;
    flex-direction: column;
    gap: 3px;
    min-width: 0;
  }
  input[type='password'],
  input[type='number'] {
    font: inherit;
    padding: 6px 10px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--field-border);
    background: var(--field);
    color: var(--text);
    min-height: 36px;
  }
  .port {
    flex-direction: row;
    align-items: flex-end;
  }
  .port input {
    width: 130px;
  }
  .actions {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
  }
  .hidden {
    position: absolute;
    width: 1px;
    height: 1px;
    opacity: 0;
    pointer-events: none;
  }
  .connect {
    display: flex;
    gap: 18px;
    flex-wrap: wrap;
    margin: 10px 0;
  }
  .qr {
    width: 168px;
    height: 168px;
    flex: none;
    border-radius: var(--radius-sm);
    overflow: hidden;
    background: #fff;
  }
  .qr :global(svg) {
    display: block;
    width: 100%;
    height: 100%;
  }
  .list {
    flex: 1;
    min-width: min(260px, 100%);
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .list p {
    margin: 0 0 4px;
  }
  .addr {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 4px 10px 4px 4px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
  }
  .addr.on {
    box-shadow: inset 0 0 0 1px var(--accent);
  }
  .pick {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 2px;
    padding: 6px 8px;
    background: transparent;
    border: none;
    text-align: left;
  }
  .pick code {
    overflow-wrap: anywhere;
  }
  h3 {
    margin: 14px 0 4px;
    font-size: 0.95rem;
  }
  .tag {
    font-size: 0.72rem;
    font-weight: 500;
    margin-left: 6px;
    padding: 1px 7px;
    border-radius: 99px;
    background: var(--surface-2);
    color: var(--muted);
  }
  ol {
    margin: 8px 0 0;
    padding-left: 20px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  ul {
    list-style: none;
    margin: 8px 0 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  /* 아래쪽 단추를 눌러도 결과가 보이게 위에 붙여 둔다 */
  .toast {
    position: sticky;
    top: 0;
    z-index: 2;
    margin: 12px 0;
    padding: 10px 14px;
    border-radius: var(--radius-sm);
    background: var(--solid);
    box-shadow: var(--shadow-float);
  }
  .toast p {
    margin: 0;
  }
  .ok {
    color: var(--ok);
  }
  @media (max-width: 720px) {
    input[type='password'],
    input[type='number'] {
      min-height: 44px;
      font-size: 16px;
    }
    /* 휴대폰에서 자기 화면의 QR을 찍을 일은 없다 */
    .qr,
    .scan {
      display: none;
    }
  }
  li:not(ol li) {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 10px 12px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
  }
</style>
