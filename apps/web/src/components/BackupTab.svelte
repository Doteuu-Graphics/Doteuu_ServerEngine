<script lang="ts">
  import { askConfirm } from '../lib/confirm.svelte';
  import { api, ApiError, formatBytes, type BackupEntry, type BackupList, type InstanceSummary, type TaskInfo } from '../lib/api';
  import { friendlyError } from '../lib/labels';
  import { store } from '../lib/store.svelte';

  let { instance }: { instance: InstanceSummary } = $props();

  let list = $state<BackupList | null>(null);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);
  let includeSoftware = $state(false);
  let starting = $state(false);
  let opening = $state(false);
  let removing = $state<string | null>(null);
  /** 화면을 다시 열었을 때 이미 진행 중이던 작업 */
  let polled = $state<TaskInfo | null>(null);
  /** 끝난 것을 이미 처리한 작업 */
  let settled = new Set<string>();

  let taskId = $derived(list?.runningTask ?? null);
  let task = $derived(taskId ? (store.tasks[taskId] ?? polled) : null);
  let running = $derived(task?.state === 'running');
  let busyStatus = $derived(instance.status === 'starting' || instance.status === 'stopping');
  let live = $derived(instance.status === 'running');
  let percent = $derived(
    task?.progress?.total ? Math.min(100, Math.floor((task.progress.done / task.progress.total) * 100)) : null,
  );
  let totalBytes = $derived(list?.backups.reduce((sum, b) => sum + b.bytes, 0) ?? 0);

  const STEP_LABEL: Record<string, string> = {
    snapshot: '월드 저장을 잠깐 멈추고 복사하는 중',
    archive: '백업 파일로 묶는 중',
    verify: '다시 읽어 검증하는 중',
  };

  const timeFormat = new Intl.DateTimeFormat('ko-KR', {
    year: 'numeric',
    month: 'long',
    day: 'numeric',
    weekday: 'short',
    hour: '2-digit',
    minute: '2-digit',
    second: '2-digit',
    hour12: false,
  });

  $effect(() => {
    const id = instance.id;
    list = null;
    polled = null;
    void load(id);
  });

  // 작업이 끝나면 목록을 다시 읽는다
  $effect(() => {
    const t = task;
    if (!t || t.state === 'running' || settled.has(t.id)) return;
    settled.add(t.id);
    if (t.state === 'succeeded') {
      notice = '백업을 만들고 검증까지 마쳤어요.';
    } else {
      error = `백업하지 못했어요. ${t.error ? `${friendlyError(t.error.code)} (${t.error.message})` : ''}`;
    }
    void load(instance.id);
  });

  async function load(id: string) {
    try {
      const next = await api.backups(id);
      if (id !== instance.id) return;
      list = next;
      if (next.runningTask && !store.tasks[next.runningTask]) {
        polled = await api.task(next.runningTask);
      }
    } catch (e) {
      if (id === instance.id) error = message(e);
    }
  }

  function message(e: unknown): string {
    return e instanceof ApiError ? `${friendlyError(e.code)} (${e.message})` : '요청을 처리하지 못했어요.';
  }

  async function backupNow() {
    starting = true;
    error = null;
    notice = null;
    try {
      const t = await api.createBackup(instance.id, includeSoftware);
      store.tasks = { ...store.tasks, [t.id]: store.tasks[t.id] ?? t };
      if (list) list = { ...list, runningTask: t.id };
    } catch (e) {
      error = message(e);
    } finally {
      starting = false;
    }
  }

  async function remove(b: BackupEntry) {
    const ok = await askConfirm({
      title: '백업을 지울까요?',
      message: `${timeFormat.format(new Date(b.createdAt))} 백업(${formatBytes(b.bytes)})을 영구히 지워요. 되돌릴 수 없어요.`,
      confirmLabel: '영구 삭제',
      danger: true,
    });
    if (!ok) return;
    removing = b.name;
    error = null;
    notice = null;
    try {
      await api.deleteBackup(instance.id, b.name);
      notice = '백업을 지웠어요.';
      await load(instance.id);
    } catch (e) {
      error = message(e);
    } finally {
      removing = null;
    }
  }

  async function openFolder() {
    opening = true;
    error = null;
    try {
      await api.openBackupFolder(instance.id);
    } catch (e) {
      error = message(e);
    } finally {
      opening = false;
    }
  }
</script>

<div class="backup">
  {#if error}
    <div class="banner" role="alert">{error}</div>
  {/if}

  <section class="panel now">
    <h2>지금 백업</h2>
    {#if live}
      <p class="muted small">
        서버를 끄지 않고 백업해요. 월드 파일을 복사하는 동안만 저장을 잠깐 멈추고, 플레이는 그대로 이어져요.
      </p>
    {:else}
      <p class="muted small">서버가 꺼져 있어 바로 백업해요. 백업하는 동안에는 서버를 시작할 수 없어요.</p>
    {/if}
    <p class="muted small">월드, 서버 설정, 플레이어 기록, 로그, 올린 스킨을 담아요. 디스코드 웹훅 같은 비밀값은 넣지 않아요.</p>

    {#if list}
      {#if list.canExcludeSoftware}
        <label class="check">
          <input type="checkbox" bind:checked={includeSoftware} disabled={running || starting} />
          <span>서버 프로그램도 넣기 <span class="muted">(백업이 약 200MB 커져요. 인터넷 없이 복원해야 할 때만)</span></span>
        </label>
      {:else}
        <p class="muted small">이 서버를 설치한 공식 파일이 기기에 없어 서버 폴더 전체를 백업해요.</p>
      {/if}
    {/if}

    {#if running && task}
      <div class="progress" role="status" aria-live="polite">
        <p class="small">
          {task.step ? STEP_LABEL[task.step] ?? '준비 중' : '준비 중'}…
          {#if task.progress?.total}
            <span class="muted">{formatBytes(task.progress.done)} / {formatBytes(task.progress.total)}</span>
          {/if}
        </p>
        <div class="bar"><div style:width="{percent ?? 0}%"></div></div>
      </div>
    {:else}
      <div class="actions">
        <button class="primary" onclick={backupNow} disabled={!list || starting || busyStatus}>
          {starting ? '시작하는 중…' : '지금 백업'}
        </button>
        {#if busyStatus}
          <span class="muted small">서버가 {instance.status === 'starting' ? '시작' : '정지'}을 마치면 백업할 수 있어요.</span>
        {/if}
      </div>
    {/if}
    {#if notice}
      <p class="ok small" role="status">{notice}</p>
    {/if}
  </section>

  <section class="panel">
    <div class="head">
      <h2>백업 목록</h2>
      {#if list && list.backups.length > 0}
        <span class="muted small">{list.backups.length}개 · 모두 {formatBytes(totalBytes)}</span>
      {/if}
    </div>

    {#if !list}
      <p class="muted small">불러오는 중…</p>
    {:else if list.backups.length === 0}
      <p class="muted small">아직 백업이 없어요.</p>
    {:else}
      <ul class="items">
        {#each list.backups as b (b.name)}
          <li>
            <div class="info">
              <p class="when">{timeFormat.format(new Date(b.createdAt))}</p>
              <p class="muted small meta">
                <span>{formatBytes(b.bytes)}</span>
                <span>{b.mode === 'live' ? '실행 중 백업' : '정지 상태 백업'}</span>
                {#if b.world}<span>월드 {b.world}</span>{/if}
                {#if b.version}<span>버전 {b.version}</span>{/if}
                {#if b.serverSoftware === 'included'}<span>서버 프로그램 포함</span>{/if}
                {#if b.pausedMs !== null}<span>저장 멈춤 {(b.pausedMs / 1000).toFixed(1)}초</span>{/if}
              </p>
            </div>
            <button
              class="small-btn danger-text"
              onclick={() => remove(b)}
              disabled={removing !== null}
              aria-label="{timeFormat.format(new Date(b.createdAt))} 백업 삭제"
            >
              {removing === b.name ? '지우는 중…' : '삭제'}
            </button>
          </li>
        {/each}
      </ul>
    {/if}

    {#if list && list.unreadable.length > 0}
      <p class="warn small">읽을 수 없는 백업 파일이 있어요: {list.unreadable.join(', ')}</p>
    {/if}

    <p class="muted small">복원은 다음 업데이트에서 제공해요. 백업 파일은 데이터 폴더의 <code>backups</code>에 있어요.</p>
    {#if list?.canOpenFolder}
      <div>
        <button onclick={openFolder} disabled={opening}>{opening ? '여는 중…' : '백업 폴더 열기'}</button>
      </div>
    {/if}
  </section>
</div>

<style>
  .backup {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }

  .panel {
    margin: 0;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .panel h2 {
    margin: 0;
  }

  .banner {
    margin: 0;
    overflow-wrap: anywhere;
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

  .check {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 32px;
  }

  .actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 10px;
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

  .ok {
    color: var(--ok);
  }

  .warn {
    color: var(--warn);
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
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 10px 0;
    border-top: 1px solid var(--border);
  }

  .items li:first-child {
    border-top: none;
  }

  .items li button {
    flex: none;
    white-space: nowrap;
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
    overflow-wrap: anywhere;
  }

  code {
    font-family: var(--mono);
    font-size: 0.85em;
  }

  @media (prefers-reduced-motion: reduce) {
    .bar div {
      transition: none;
    }
  }

  @media (max-width: 720px) {
    .check {
      min-height: 44px;
    }

    .actions button {
      flex: 1;
      min-height: 44px;
    }
  }
</style>
