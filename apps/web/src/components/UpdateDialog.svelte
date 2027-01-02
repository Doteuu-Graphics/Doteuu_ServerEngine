<script lang="ts">
  // 엔진 업데이트 창: 위쪽 막대의 판 표시를 누르면 열린다.
  // 확인·받기·설치는 엔진이 하고(받은 파일은 해시로 확인), 설치하면 앱이 서버를 저장·정상 종료한 뒤 새 판으로 다시 켜진다.
  import { api, ApiError, formatBytes } from '../lib/api';
  import { askConfirm } from '../lib/confirm.svelte';
  import { releaseNotes, type Piece } from '../lib/releaseNotes';
  import { store } from '../lib/store.svelte';

  let dialog = $state<HTMLDialogElement | null>(null);
  let checking = $state(false);
  let saving = $state(false);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);
  let token = $state('');
  let showSettings = $state(false);

  let u = $derived(store.appUpdate);
  let latest = $derived(u?.latest ?? null);
  let notes = $derived(latest ? releaseNotes(latest.notes, latest.version) : []);
  let task = $derived(u?.taskId ? (store.tasks[u.taskId] ?? null) : null);
  let downloading = $derived(Boolean(u?.taskId) || task?.state === 'running');
  let percent = $derived(
    task?.progress?.total ? Math.min(100, Math.floor((task.progress.done / task.progress.total) * 100)) : null,
  );
  let running = $derived(store.instances.filter((i) => i.status === 'running' || i.status === 'starting').length);
  let asset = $derived(
    latest && u
      ? latest.assets.find((a) =>
          u.package === 'portable'
            ? a.name.toLowerCase().endsWith('.zip') && a.name.toLowerCase().includes('portable')
            : a.name.toLowerCase().endsWith('x64-setup.exe'),
        )
      : undefined,
  );

  $effect(() => {
    if (!dialog) return;
    if (store.appUpdateOpen && !dialog.open) {
      dialog.showModal();
      error = null;
      notice = null;
    } else if (!store.appUpdateOpen && dialog.open) dialog.close();
  });

  // 받기가 끝나면(앱이 곧 끝남) 또는 실패하면 알린다
  $effect(() => {
    if (task?.state === 'succeeded') notice = '설치를 시작했어요. 서버를 저장·정지하고 앱을 끝낸 뒤 새 버전으로 다시 켜져요.';
    else if (task?.state === 'failed') {
      error = `업데이트하지 못했어요. ${task.error?.message ?? ''}`;
      store.loadAppUpdate();
    }
  });

  const describe = (e: unknown) => (e instanceof ApiError ? e.message : '엔진에 연결하지 못했어요.');
  const when = (iso: string | null) =>
    iso ? new Date(iso).toLocaleString('ko-KR', { dateStyle: 'medium', timeStyle: 'short' }) : '';

  async function check() {
    checking = true;
    error = null;
    notice = null;
    try {
      store.appUpdate = await api.checkAppUpdate();
      if (!store.appUpdate.error && !store.appUpdate.latest) notice = '지금 최신 버전이에요.';
    } catch (e) {
      error = describe(e);
    } finally {
      checking = false;
    }
  }

  async function install() {
    if (!latest) return;
    const ok = await askConfirm({
      title: `v${latest.version}로 업데이트할까요?`,
      message:
        (running
          ? `실행 중인 서버 ${running}개를 저장하고 정상 종료한 뒤 설치해요. 플레이어는 잠시 접속이 끊겨요.\n`
          : '') + '받은 파일을 확인한 뒤 앱을 끝내고 설치해요. 설치가 끝나면 앱이 다시 켜져요(서버는 직접 다시 시작해 주세요).',
      confirmLabel: '받고 설치',
    });
    if (!ok) return;
    error = null;
    try {
      store.appUpdate = await api.installAppUpdate();
    } catch (e) {
      error = describe(e);
    }
  }

  async function save(body: { autoCheck?: boolean; prerelease?: boolean; token?: string }) {
    saving = true;
    error = null;
    try {
      store.appUpdate = await api.setAppUpdate(body);
      if (body.token !== undefined) {
        token = '';
        notice = body.token ? '토큰을 저장했어요. 다시 확인해 보세요.' : '토큰을 지웠어요.';
      }
    } catch (e) {
      error = describe(e);
    } finally {
      saving = false;
    }
  }
</script>

{#snippet inline(pieces: Piece[])}
  {#each pieces as part}{#if part.kind === 'bold'}<strong>{part.text}</strong>{:else if part.kind === 'code'}<code>{part.text}</code>{:else if part.kind === 'link'}<a href={part.href} target="_blank" rel="noopener noreferrer">{part.text}</a>{:else}{part.text}{/if}{/each}
{/snippet}

<dialog
  bind:this={dialog}
  aria-labelledby="update-title"
  oncancel={(e) => {
    e.preventDefault();
    store.appUpdateOpen = false;
  }}
>
  <div class="head">
    <h2 id="update-title">도트 서버 엔진 업데이트</h2>
    <button class="ghost close" aria-label="닫기" onclick={() => (store.appUpdateOpen = false)}>✕</button>
  </div>

  {#if !u}
    <p class="muted">업데이트 정보를 불러오는 중…</p>
  {:else}
    <dl class="facts">
      <dt>지금 버전</dt>
      <dd>v{u.current}</dd>
      <dt>받는 곳</dt>
      <dd>
        {#if u.repo && u.pageUrl}<a href={u.pageUrl} target="_blank" rel="noopener noreferrer">{u.repo}</a>{:else}<span class="warn">이 빌드에는 저장소가 정해져 있지 않아요</span>{/if}
      </dd>
      <dt>마지막 확인</dt>
      <dd>{u.checkedAt ? when(u.checkedAt) : '아직 확인하지 않았어요'}</dd>
    </dl>

    {#if latest}
      <section class="release">
        <div class="rel-head">
          <strong>새 버전 v{latest.version}</strong>
          {#if latest.prerelease}<span class="tag">시험판</span>{/if}
          <span class="muted small">{when(latest.publishedAt)}{asset ? ` · ${formatBytes(asset.size)}` : ''}</span>
        </div>
        {#if notes.length}
          <div class="notes">
            {#each notes as block}
              {#if block.kind === 'list'}
                <svelte:element this={block.ordered ? 'ol' : 'ul'}>
                  {#each block.items as item}<li>{@render inline(item)}</li>{/each}
                </svelte:element>
              {:else if block.kind === 'heading'}
                <h3>{@render inline(block.pieces)}</h3>
              {:else}
                <p>{@render inline(block.pieces)}</p>
              {/if}
            {/each}
          </div>
        {/if}
      </section>
    {/if}

    {#if u.error}<p class="banner danger small">{u.error}</p>{/if}
    {#if error}<p class="banner danger small">{error}</p>{/if}
    {#if notice}<p class="ok-note small">{notice}</p>{/if}

    {#if downloading && task}
      <div class="progress">
        <span class="small"
          >{task.step === 'verify' ? '받은 파일 확인 중…' : task.step === 'install' ? '설치 준비 중…' : '받는 중…'}{percent !== null
            ? ` ${percent}%`
            : ''}</span
        >
        <div class="bar"><div style:width={`${percent ?? 5}%`}></div></div>
      </div>
    {/if}

    <div class="actions">
      <button disabled={checking || downloading} onclick={check}>{checking ? '확인하는 중…' : '지금 확인'}</button>
      {#if latest}
        {#if u.canInstall && asset}
          <button class="primary" disabled={downloading || task?.state === 'succeeded'} onclick={install}>받고 설치</button>
        {:else}
          <a class="button primary" href={latest.pageUrl} target="_blank" rel="noopener noreferrer">릴리스 페이지 열기</a>
        {/if}
      {/if}
    </div>
    {#if latest && !u.canInstall}
      <p class="muted small">이 실행 방식(헤드리스·브라우저·다른 OS)은 릴리스 페이지에서 직접 받아 바꿔 주세요.</p>
    {:else if latest && !asset}
      <p class="muted small">이 릴리스에는 {u.package === 'portable' ? '포터블 zip' : '설치 파일'}이 없어요. 릴리스 페이지에서 받아 주세요.</p>
    {/if}

    <button class="link small" onclick={() => (showSettings = !showSettings)}>{showSettings ? '설정 닫기' : '업데이트 설정'}</button>
    {#if showSettings}
      <div class="settings">
        <label class="row">
          <input type="checkbox" checked={u.autoCheck} disabled={saving} onchange={(e) => save({ autoCheck: e.currentTarget.checked })} />
          <span>자동으로 확인 <span class="muted small">(켜 둔 동안 12시간마다)</span></span>
        </label>
        <label class="row">
          <input type="checkbox" checked={u.prerelease} disabled={saving} onchange={(e) => save({ prerelease: e.currentTarget.checked })} />
          <span>시험판(pre-release)도 받기</span>
        </label>
        <div class="token">
          <span class="small">비공개 저장소 토큰</span>
          <p class="muted small">
            저장소가 비공개면 그 저장소의 내용을 읽을 수 있는 GitHub 토큰이 필요해요(세분화된 토큰, Contents 읽기만).
            {#if u.tokenSet}지금은 여기서 넣은 토큰을 써요.{:else if u.buildToken}지금은 빌드에 넣은 토큰을 써요.{:else}지금은 토큰 없이 공개 저장소로 확인해요.{/if}
          </p>
          <div class="row">
            <input type="password" autocomplete="off" placeholder="github_pat_…" bind:value={token} disabled={saving} />
            <button disabled={saving || !token.trim()} onclick={() => save({ token: token.trim() })}>저장</button>
            {#if u.tokenSet}<button disabled={saving} onclick={() => save({ token: '' })}>지우기</button>{/if}
          </div>
        </div>
      </div>
    {/if}
  {/if}
</dialog>

<style>
  dialog {
    width: min(520px, calc(100vw - 32px));
    max-height: calc(100vh - 48px);
    padding: 20px 22px 18px;
    border: none;
    border-radius: var(--radius-lg);
    background: var(--solid);
    color: var(--text);
    box-shadow: var(--shadow-float);
  }
  dialog::backdrop {
    background: rgba(10, 14, 12, 0.35);
  }
  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin-bottom: 10px;
  }
  h2 {
    margin: 0;
    font-size: 1.05rem;
  }
  .close {
    padding: 4px 8px;
  }
  .facts {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: 4px 14px;
    margin: 0 0 12px;
    font-size: 0.9rem;
  }
  dt {
    color: var(--muted);
  }
  dd {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .release {
    border: 1px solid var(--border);
    border-radius: var(--radius);
    padding: 10px 12px;
    margin-bottom: 10px;
  }
  .rel-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
  .tag {
    font-size: 0.75rem;
    padding: 1px 6px;
    border-radius: 999px;
    background: var(--warn-soft);
    color: var(--warn);
  }
  .notes {
    margin: 8px 0 0;
    max-height: 180px;
    overflow: auto;
    font-size: 0.85rem;
    line-height: 1.55;
    overflow-wrap: anywhere;
  }
  .notes h3 {
    margin: 10px 0 4px;
    font-size: 0.9rem;
  }
  .notes p {
    margin: 6px 0;
  }
  .notes :is(ul, ol) {
    margin: 4px 0;
    padding-left: 18px;
  }
  .notes li + li {
    margin-top: 4px;
  }
  .notes > :first-child {
    margin-top: 0;
  }
  .progress {
    margin: 8px 0;
  }
  .bar {
    height: 6px;
    border-radius: 999px;
    background: var(--glass);
    overflow: hidden;
    margin-top: 4px;
  }
  .bar > div {
    height: 100%;
    background: var(--accent);
    transition: width 0.3s;
  }
  .actions {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
    margin: 12px 0 6px;
  }
  .button {
    text-decoration: none;
  }
  .link {
    background: none;
    border: none;
    padding: 4px 0;
    color: var(--accent);
    cursor: pointer;
  }
  .settings {
    display: grid;
    gap: 10px;
    margin-top: 6px;
    padding-top: 10px;
    border-top: 1px solid var(--border);
  }
  .row {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .token p {
    margin: 2px 0 6px;
  }
  .token input {
    flex: 1;
    min-width: 0;
  }
  .banner {
    margin: 8px 0 0;
  }
  .ok-note {
    margin: 8px 0 0;
    padding: 10px 14px;
    border-radius: var(--radius-sm);
    background: var(--ok-soft);
    color: var(--ok);
  }
  .warn {
    color: var(--warn);
  }
</style>
