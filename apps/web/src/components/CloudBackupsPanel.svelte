<script lang="ts">
  import { askConfirm } from '../lib/confirm.svelte';
  import {
    api,
    ApiError,
    formatBytes,
    type BackupEntry,
    type CloudBackup,
    type GoogleStatus,
    type TaskInfo,
  } from '../lib/api';
  import { friendlyError } from '../lib/labels';
  import { href, router } from '../lib/router.svelte';
  import { store } from '../lib/store.svelte';

  let {
    instanceId,
    localBackups,
    onchanged,
  }: { instanceId: string; localBackups: BackupEntry[]; onchanged: () => void } = $props();

  let google = $state<GoogleStatus | null>(null);
  let files = $state<CloudBackup[] | null>(null);
  let pick = $state('');
  let taskId = $state<string | null>(null);
  let busy = $state(false);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);
  /** 다른 암호가 필요한 받기 */
  let askPassword = $state<CloudBackup | null>(null);
  let password = $state('');
  let settled = new Set<string>();

  let task = $derived(taskId ? (store.tasks[taskId] ?? null) : null);
  let running = $derived(task?.state === 'running');
  let ready = $derived(!!google?.connected && !!google?.encryptionReady);
  let uploaded = $derived(new Set(files?.map((f) => f.backup) ?? []));
  let candidates = $derived(localBackups.filter((b) => !uploaded.has(b.name)));
  let percent = $derived(
    task?.progress?.total ? Math.min(100, Math.floor((task.progress.done / task.progress.total) * 100)) : null,
  );

  const STEP: Record<string, string> = {
    encrypt: '암호화하는 중',
    upload: 'Google Drive에 올리는 중',
    download: 'Google Drive에서 받는 중',
    decrypt: '암호를 푸는 중',
    verify: '검증하는 중',
  };
  const when = new Intl.DateTimeFormat('ko-KR', { dateStyle: 'medium', timeStyle: 'short' });
  const backupTime = (name: string) => {
    // 2026-11-25T07-27-07Z.dsebak → 시각
    const m = /^(\d{4}-\d{2}-\d{2})T(\d{2})-(\d{2})-(\d{2})Z/.exec(name);
    return m ? when.format(new Date(`${m[1]}T${m[2]}:${m[3]}:${m[4]}Z`)) : name;
  };

  $effect(() => {
    const id = instanceId;
    files = null;
    taskId = null;
    void load(id);
  });

  $effect(() => {
    if (!pick && candidates.length > 0) pick = candidates[0].name;
  });

  $effect(() => {
    const t = task;
    if (!t || t.state === 'running' || settled.has(t.id)) return;
    settled.add(t.id);
    if (t.state === 'failed') {
      const msg = t.error ? `${friendlyError(t.error.code)} (${t.error.message})` : '';
      if (t.kind === 'cloudDownload' && t.error?.message.includes('different password')) {
        error = '이 백업은 다른 암호로 올렸어요. 그때의 암호를 입력해 주세요.';
      } else {
        error = `${t.kind === 'cloudUpload' ? '올리지' : '받지'} 못했어요. ${msg}`;
      }
    } else if (t.kind === 'cloudUpload') {
      notice = 'Google Drive에 올렸어요.';
      pick = '';
    } else {
      notice = '받아서 로컬 백업 목록에 넣었어요. 위 목록에서 복원할 수 있어요.';
      onchanged();
    }
    void load(instanceId);
  });

  async function load(id: string) {
    try {
      const g = await api.googleStatus();
      if (id !== instanceId) return;
      google = g;
      files = g.connected ? await api.cloudBackups(id) : [];
    } catch (e) {
      if (id === instanceId) error = describe(e);
    }
  }

  function describe(e: unknown): string {
    return e instanceof ApiError ? `${friendlyError(e.code)} (${e.message})` : '요청을 처리하지 못했어요.';
  }

  function track(t: TaskInfo) {
    store.tasks = { ...store.tasks, [t.id]: store.tasks[t.id] ?? t };
    taskId = t.id;
  }

  async function start(job: () => Promise<TaskInfo>) {
    busy = true;
    error = null;
    notice = null;
    try {
      track(await job());
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }

  function upload() {
    if (!pick) return;
    void start(() => api.uploadBackup(instanceId, pick));
  }

  function download(f: CloudBackup, withPassword?: string) {
    askPassword = null;
    void start(() => api.downloadCloudBackup(instanceId, f.fileId, withPassword));
  }

  async function remove(f: CloudBackup) {
    const ok = await askConfirm({
      title: 'Google Drive의 백업을 지울까요?',
      message: `${backupTime(f.backup)} 백업을 Drive에서 영구히 지워요(휴지통을 거치지 않아요). 이 기기의 백업은 그대로예요.`,
      confirmLabel: '영구 삭제',
      danger: true,
    });
    if (!ok) return;
    busy = true;
    error = null;
    notice = null;
    try {
      await api.deleteCloudBackup(instanceId, f.fileId);
      notice = 'Drive에서 지웠어요.';
      await load(instanceId);
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }
</script>

<section class="panel">
  <div class="head">
    <h2>Google Drive</h2>
    {#if google?.connected && google.account}<span class="muted small">{google.account}</span>{/if}
  </div>

  {#if !google}
    <p class="muted small">불러오는 중…</p>
  {:else if !google.connected}
    <p class="muted small">
      Google 계정을 연결하면 백업을 암호화해 Drive에 올릴 수 있어요.
      <a href={href.settings('services')} onclick={(e) => { e.preventDefault(); router.go(href.settings('services')); }}>설정 › 외부 서비스</a>에서 연결하세요.
    </p>
  {:else}
    {#if !google.encryptionReady}
      <p class="warn small">
        Drive에는 항상 암호화해서 올려요. <a href={href.settings('services')} onclick={(e) => { e.preventDefault(); router.go(href.settings('services')); }}>백업 암호</a>를 먼저 정해 주세요.
      </p>
    {/if}

    {#if running && task}
      <div class="progress" role="status" aria-live="polite">
        <p class="small">
          {task.step ? STEP[task.step] ?? '준비 중' : '준비 중'}…
          {#if task.progress?.total}<span class="muted">{formatBytes(task.progress.done)} / {formatBytes(task.progress.total)}</span>{/if}
        </p>
        <div class="bar"><div style:width="{percent ?? 0}%"></div></div>
      </div>
    {:else if ready}
      {#if candidates.length > 0}
        <div class="upload">
          <select bind:value={pick} aria-label="올릴 백업" disabled={busy}>
            {#each candidates as b (b.name)}
              <option value={b.name}>{backupTime(b.name)} · {formatBytes(b.bytes)}</option>
            {/each}
          </select>
          <button class="primary" onclick={upload} disabled={busy || !pick}>Drive에 올리기</button>
        </div>
      {:else if localBackups.length > 0}
        <p class="muted small">이 기기의 백업은 모두 Drive에 있어요.</p>
      {/if}
    {/if}

    {#if files === null}
      <p class="muted small">Drive 목록을 불러오는 중…</p>
    {:else if files.length === 0}
      <p class="muted small">Drive에 올린 백업이 없어요.</p>
    {:else}
      <ul class="items">
        {#each files as f (f.fileId)}
          <li>
            <div class="row">
              <div class="info">
                <p class="when">{backupTime(f.backup)}</p>
                <p class="muted small meta">
                  {#if f.reason === 'scheduled'}<span class="tag">자동 백업</span>{/if}
                  {#if f.bytes !== null}<span>{formatBytes(f.bytes)}</span>{/if}
                  {#if f.uploadedAt}<span>올린 때 {when.format(new Date(f.uploadedAt))}</span>{/if}
                  <span>{f.local ? '이 기기에도 있음' : '이 기기에는 없음'}</span>
                </p>
              </div>
              <div class="buttons">
                {#if !f.local}
                  <button class="small-btn" onclick={() => download(f)} disabled={busy || running}>받기</button>
                {/if}
                <button class="small-btn danger-text" onclick={() => remove(f)} disabled={busy || running}>삭제</button>
              </div>
            </div>
            {#if askPassword?.fileId === f.fileId}
              <form class="password" onsubmit={(e) => { e.preventDefault(); download(f, password); password = ''; }}>
                <input type="password" bind:value={password} placeholder="그때의 백업 암호" autocomplete="off" />
                <button type="submit" disabled={!password}>받기</button>
                <button type="button" onclick={() => (askPassword = null)}>취소</button>
              </form>
            {:else if !f.local && error?.includes('다른 암호')}
              <button class="small-btn linkish" onclick={() => (askPassword = f)}>다른 암호로 받기</button>
            {/if}
          </li>
        {/each}
      </ul>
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
    margin: 0;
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

  .head {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    justify-content: space-between;
    gap: 8px;
  }

  .upload,
  .password {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }

  select,
  input {
    font: inherit;
    min-height: 36px;
    padding: 6px 10px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--field-border);
    background: var(--field);
    color: var(--text);
    min-width: 0;
    flex: 1;
  }

  .progress {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .bar {
    height: 6px;
    border-radius: 999px;
    background: var(--border);
    overflow: hidden;
  }

  .bar div {
    height: 100%;
    background: var(--accent);
    transition: width 0.2s;
  }

  .items {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
  }

  .items li {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 10px 0;
    border-top: 1px solid var(--border);
  }

  .items li:first-child {
    border-top: none;
  }

  .row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
  }

  .info {
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .when {
    font-weight: 600;
    font-variant-numeric: tabular-nums;
  }

  .meta {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 12px;
  }

  .buttons {
    display: flex;
    gap: 6px;
    flex: none;
  }

  .buttons button {
    white-space: nowrap;
  }

  .tag {
    color: var(--accent);
    font-weight: 600;
  }

  .linkish {
    align-self: flex-start;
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

  @media (prefers-reduced-motion: reduce) {
    .bar div {
      transition: none;
    }
  }

  @media (max-width: 720px) {
    select,
    input,
    .upload button,
    .password button {
      min-height: 44px;
    }
  }
</style>
