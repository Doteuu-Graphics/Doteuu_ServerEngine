<script lang="ts">
  import { onDestroy, untrack } from 'svelte';
  import { askConfirm } from '../lib/confirm.svelte';
  import { api, ApiError, type InstanceSummary, type ServerFile, type ServerFileEntry } from '../lib/api';
  import { friendlyError } from '../lib/labels';
  import { router } from '../lib/router.svelte';

  let { instance }: { instance: InstanceSummary } = $props();

  let files = $state<ServerFileEntry[] | null>(null);
  let query = $state('');
  let open = $state<ServerFile | null>(null);
  let draft = $state('');
  let saving = $state(false);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);
  let instanceId = $derived(instance.id);
  let dirty = $derived(open !== null && draft !== open.text);
  let running = $derived(['starting', 'running'].includes(instance.status));
  let shown = $derived(
    (files ?? []).filter((f) => !query.trim() || f.path.toLowerCase().includes(query.trim().toLowerCase())),
  );

  function describe(e: unknown): string {
    return e instanceof ApiError ? `${friendlyError(e.code)} (${e.message})` : '요청을 처리하지 못했어요.';
  }

  async function load() {
    try {
      files = await api.serverFiles(instanceId);
    } catch (e) {
      error = describe(e);
    }
  }

  $effect(() => {
    void instanceId;
    untrack(() => {
      files = null;
      open = null;
      error = null;
      void load();
    });
  });

  async function pick(path: string) {
    if (dirty && !(await askConfirm({ title: '저장하지 않은 변경이 있어요', message: '다른 파일을 열면 변경이 사라져요.', confirmLabel: '버리고 열기', danger: true }))) return;
    error = null;
    notice = null;
    try {
      open = await api.serverFile(instanceId, path);
      draft = open.text;
    } catch (e) {
      error = describe(e);
    }
  }

  async function save() {
    if (!open || !dirty) return;
    saving = true;
    error = null;
    notice = null;
    try {
      open = await api.saveServerFile(instanceId, { path: open.path, text: draft, revision: open.revision });
      draft = open.text;
      notice = running ? '저장했어요. 서버(또는 플러그인)를 다시 불러와야 적용돼요.' : '저장했어요. 다음 시작 때 적용돼요.';
    } catch (e) {
      error = describe(e);
    } finally {
      saving = false;
    }
  }

  function onKey(e: KeyboardEvent) {
    if ((e.ctrlKey || e.metaKey) && e.key === 's') {
      e.preventDefault();
      void save();
    }
  }

  const releaseGuard = router.setGuard(
    () => !dirty || askConfirm({ title: '저장하지 않은 변경이 있어요', message: '이 화면을 나가면 변경이 사라져요.', confirmLabel: '나가기', danger: true }),
  );
  onDestroy(releaseGuard);

  const size = (n: number) => (n >= 1024 ? `${Math.ceil(n / 1024)}KB` : `${n}B`);
</script>

<div class="files">
  <section class="panel list">
    <input type="search" placeholder="파일 찾기" bind:value={query} aria-label="파일 찾기" />
    {#if files === null}
      <p class="muted small">불러오는 중…</p>
    {:else if files.length === 0}
      <p class="muted small">고칠 수 있는 설정 파일이 없어요. 서버를 한 번 시작하면 플러그인 설정 파일이 생겨요.</p>
    {:else}
      <ul>
        {#each shown as f (f.path)}
          <li>
            <button class:on={open?.path === f.path} onclick={() => pick(f.path)} title={f.path}>
              <span class="path">{f.path}</span>
              <span class="meta">{#if f.managed}<span class="tag">배포</span>{/if}{size(f.size)}</span>
            </button>
          </li>
        {/each}
      </ul>
    {/if}
  </section>

  <section class="panel editor">
    {#if open}
      <div class="head">
        <code class="grow">{open.path}</code>
        {#if dirty}<button disabled={saving} onclick={() => open && (draft = open.text)}>되돌리기</button>{/if}
        <button class="primary" disabled={!dirty || saving} onclick={save}>{saving ? '저장 중…' : '저장'}</button>
      </div>
      {#if open.managed}
        <p class="warn small">연결한 배포가 놓은 파일이에요. 다음 배포 적용 때 배포의 내용으로 다시 바뀔 수 있어요.</p>
      {/if}
      <textarea bind:value={draft} spellcheck="false" autocapitalize="off" autocomplete="off" wrap="off" onkeydown={onKey} aria-label={open.path}></textarea>
      <p class="muted tiny">저장하기 전 내용은 서버 폴더 옆 <code>file-edits</code>에 최근 30번까지 남아요. Ctrl+S로 저장.</p>
    {:else}
      <p class="muted">왼쪽에서 파일을 고르세요. 플러그인·서버 설정의 글자 파일만 보여요(비밀 파일과 서버 설정 화면이 다루는 파일은 빠져요).</p>
    {/if}
    {#if error}<p class="problem small" role="alert">{error}</p>{:else if notice}<p class="ok small" role="status">{notice}</p>{/if}
  </section>
</div>

<style>
  .files {
    display: grid;
    grid-template-columns: minmax(220px, 320px) minmax(0, 1fr);
    gap: 12px;
    align-items: start;
  }

  .panel {
    display: flex;
    flex-direction: column;
    gap: 8px;
    margin: 0;
    min-width: 0;
  }

  input[type='search'] {
    font: inherit;
    min-height: 36px;
    padding: 6px 10px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--field-border);
    background: var(--field);
    color: var(--text);
  }

  ul {
    list-style: none;
    margin: 0;
    padding: 0;
    max-height: calc(100dvh - 260px);
    overflow: auto;
  }

  li button {
    display: flex;
    justify-content: space-between;
    gap: 8px;
    width: 100%;
    min-height: 32px;
    padding: 4px 8px;
    border: 0;
    border-radius: var(--radius-sm);
    background: transparent;
    text-align: left;
    font-size: 0.82rem;
    font-weight: 400;
  }

  li button:hover {
    background: var(--surface-2);
  }

  li button.on {
    background: var(--accent-soft);
    color: var(--accent-ink);
  }

  .path {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-family: var(--mono);
  }

  .meta {
    flex: none;
    color: var(--muted);
    font-size: 0.75rem;
  }

  .tag {
    margin-right: 6px;
    padding: 0 6px;
    border-radius: 6px;
    background: var(--warn-soft);
    color: var(--warn);
  }

  .head {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .grow {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  textarea {
    min-height: calc(100dvh - 300px);
    padding: 10px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--field-border);
    background: var(--console-bg);
    color: var(--console-text);
    font-family: var(--mono);
    font-size: 0.82rem;
    line-height: 1.5;
    resize: vertical;
    tab-size: 2;
  }

  p {
    margin: 0;
  }

  .tiny {
    font-size: 0.75rem;
  }

  .warn {
    color: var(--warn);
  }

  .problem {
    color: var(--danger);
  }

  .ok {
    color: var(--ok);
  }

  @media (max-width: 720px) {
    .files {
      grid-template-columns: 1fr;
    }

    ul {
      max-height: 240px;
    }
  }
</style>
