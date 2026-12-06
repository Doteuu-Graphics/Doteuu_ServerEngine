<script lang="ts">
  import { askConfirm } from '../lib/confirm.svelte';
  import { api, ApiError, formatBytes, type BackupEntry, type BackupList, type InstanceSummary, type TaskInfo } from '../lib/api';
  import { friendlyError } from '../lib/labels';
  import { href, router } from '../lib/router.svelte';
  import { store } from '../lib/store.svelte';
  import BackupSchedulePanel from './BackupSchedulePanel.svelte';
  import CloudBackupsPanel from './CloudBackupsPanel.svelte';

  let { instance }: { instance: InstanceSummary } = $props();

  let list = $state<BackupList | null>(null);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);
  /** 새 서버로 복원을 마쳤을 때 그 서버 */
  let restoredId = $state<string | null>(null);
  let includeSoftware = $state(false);
  let starting = $state(false);
  let opening = $state(false);
  let removing = $state<string | null>(null);
  /** 새 서버로 복원하는 작업 (서버 잠금이 없어 목록이 알려 주지 않는다) */
  let localTask = $state<string | null>(null);
  /** 화면을 다시 열었을 때 이미 진행 중이던 작업 */
  let polled = $state<TaskInfo | null>(null);
  /** 끝난 것을 이미 처리한 작업 */
  let settled = new Set<string>();

  // 복원 확인 패널
  let restoreOf = $state<BackupEntry | null>(null);
  let stopping = $state(false);

  async function stopForRestore() {
    stopping = true;
    error = null;
    try {
      await api.stop(instance.id);
    } catch (e) {
      error = message(e);
    } finally {
      stopping = false;
    }
  }
  let target = $state<'newServer' | 'overwrite'>('newServer');
  let newName = $state('');
  let acceptEula = $state(false);
  /** 덮어쓰기 때 백업에 든 데이터베이스도 되돌리기 */
  let restoreDb = $state(false);
  let submitting = $state(false);

  let taskId = $derived(list?.runningTask ?? localTask);
  let task = $derived(taskId ? (store.tasks[taskId] ?? polled) : null);
  let running = $derived(task?.state === 'running');
  let busyStatus = $derived(instance.status === 'starting' || instance.status === 'stopping');
  let live = $derived(instance.status === 'running');
  let stopped = $derived(instance.status === 'stopped' || instance.status === 'crashed');
  let percent = $derived(
    task?.progress?.total ? Math.min(100, Math.floor((task.progress.done / task.progress.total) * 100)) : null,
  );
  let totalBytes = $derived(list?.backups.reduce((sum, b) => sum + b.bytes, 0) ?? 0);
  let older = $derived(
    restoreOf?.version && instance.version ? compareVersions(restoreOf.version, instance.version) < 0 : false,
  );
  let canSubmit = $derived(
    !!restoreOf &&
      !submitting &&
      !running &&
      (target === 'newServer' ? acceptEula && newName.trim().length > 0 : stopped),
  );

  const STEP_LABEL: Record<string, string> = {
    snapshot: '월드 저장을 잠깐 멈추고 복사하는 중',
    archive: '백업 파일로 묶는 중',
    verify: '검증하는 중',
    safetyBackup: '지금 상태를 먼저 백업하는 중',
    install: '백업을 푸는 중',
    download: '같은 버전의 공식 서버 파일을 받는 중',
    configure: '설정을 맞추는 중',
    register: '서버 폴더를 바꿔 넣는 중',
    database: '데이터베이스를 되돌리는 중',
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

  // 상태가 바뀌어 서버 객체가 새로 와도 같은 서버면 열어 둔 복원 창을 닫지 않는다
  let instanceId = $derived(instance.id);
  $effect(() => {
    const id = instanceId;
    list = null;
    polled = null;
    localTask = null;
    restoreOf = null;
    void load(id);
  });

  // 작업이 끝나면 결과를 알리고 목록을 다시 읽는다
  $effect(() => {
    const t = task;
    if (!t || t.state === 'running' || settled.has(t.id)) return;
    settled.add(t.id);
    const what = t.kind === 'restore' ? '복원하지' : '백업하지';
    if (t.state === 'failed') {
      error = `${what} 못했어요. ${t.error ? `${friendlyError(t.error.code)} (${t.error.message})` : ''}`;
    } else if (t.kind === 'backup') {
      notice = '백업을 만들고 검증까지 마쳤어요.';
    } else if (t.instanceId && t.instanceId !== instance.id) {
      restoredId = t.instanceId;
      notice = '새 서버로 복원했어요. 서버 목록에서 바로 시작할 수 있어요.';
    } else {
      notice = '복원했어요. 복원하기 전 상태는 "복원 전 자동 백업"으로 남겨 두었어요.';
    }
    localTask = null;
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

  function clearMessages() {
    error = null;
    notice = null;
    restoredId = null;
  }

  /** 점으로 나눈 버전 비교 (1.26.66.1 < 1.26.70.0) */
  function compareVersions(a: string, b: string): number {
    const pa = a.split('.').map(Number);
    const pb = b.split('.').map(Number);
    for (let i = 0; i < Math.max(pa.length, pb.length); i++) {
      const d = (pa[i] ?? 0) - (pb[i] ?? 0);
      if (d !== 0) return Math.sign(d);
    }
    return 0;
  }

  function track(t: TaskInfo) {
    store.tasks = { ...store.tasks, [t.id]: store.tasks[t.id] ?? t };
  }

  async function backupNow() {
    starting = true;
    clearMessages();
    try {
      const t = await api.createBackup(instance.id, includeSoftware);
      track(t);
      if (list) list = { ...list, runningTask: t.id };
    } catch (e) {
      error = message(e);
    } finally {
      starting = false;
    }
  }

  function openRestore(b: BackupEntry) {
    clearMessages();
    restoreOf = b;
    target = 'newServer';
    newName = `${instance.name.replaceAll(';', '').slice(0, 29).trim()} 복원`;
    acceptEula = false;
    // 서버 혼자 쓰는 데이터베이스면 함께 되돌리는 게 자연스럽다. 네트워크 것은 다른 서버에도 영향이 있어 직접 고른다
    restoreDb = !!b.database?.startsWith('srv_');
  }

  async function restore(event: SubmitEvent) {
    event.preventDefault();
    if (!restoreOf || !canSubmit) return;
    const b = restoreOf;
    if (target === 'overwrite') {
      const ok = await askConfirm({
        title: '이 서버를 백업 시점으로 되돌릴까요?',
        message: `월드, 설정, 플레이어 기록, 로그${b.database && restoreDb ? ', 데이터베이스' : ''}가 ${timeFormat.format(new Date(b.createdAt))} 상태로 바뀌어요. 지금 상태는 먼저 자동으로 백업해 둬요.`,
        confirmLabel: '덮어쓰기 복원',
        danger: true,
      });
      if (!ok) return;
    }
    submitting = true;
    clearMessages();
    try {
      const t = await api.restoreBackup(instance.id, b.name, {
        target,
        name: target === 'newServer' ? newName.trim() : undefined,
        acceptEula: target === 'newServer' && acceptEula,
        restoreDatabase: target === 'overwrite' && !!b.database && restoreDb,
      });
      track(t);
      if (target === 'newServer') localTask = t.id;
      else if (list) list = { ...list, runningTask: t.id };
      restoreOf = null;
    } catch (e) {
      error = message(e);
    } finally {
      submitting = false;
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
    clearMessages();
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
    <p
      class="desc"
      title={`${live ? '월드 파일을 복사하는 동안만 저장을 잠깐 멈추고, 플레이는 그대로 이어져요.' : '백업하는 동안에는 서버를 시작할 수 없어요.'}\n월드, 서버 설정, 플레이어 기록, 로그, 올린 스킨을 담아요. 공유 데이터베이스가 켜져 있으면 그 덤프도 함께 담아요. 디스코드 웹훅 같은 비밀값은 넣지 않아요.`}
    >
      {live ? '서버를 끄지 않고 백업해요' : '월드와 설정을 바로 백업해요'}
    </p>

    {#if list}
      {#if list.canExcludeSoftware}
        <label class="check">
          <input type="checkbox" bind:checked={includeSoftware} disabled={running || starting} />
          <span>서버 프로그램도 넣기 <span class="muted">({instance.kind === 'java' ? 'server.jar와 라이브러리만큼' : '약 200MB'} 커져요. 인터넷 없이 복원해야 할 때만)</span></span>
        </label>
      {/if}
    {/if}

    {#if running && task}
      <div class="progress" role="status" aria-live="polite">
        <p class="small">
          {task.kind === 'restore' ? '복원: ' : ''}{task.step ? STEP_LABEL[task.step] ?? '준비 중' : '준비 중'}…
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
      <p class="ok small" role="status">
        {notice}
        {#if restoredId}
          <a href={href.server(restoredId)} onclick={(e) => { e.preventDefault(); router.go(href.server(restoredId!)); }}>새 서버 열기</a>
        {/if}
      </p>
    {/if}
  </section>

  {#if list}
    <BackupSchedulePanel
      instanceId={instance.id}
      schedule={list.schedule}
      canExcludeSoftware={list.canExcludeSoftware}
      onsaved={(view) => {
        if (list) list = { ...list, schedule: view };
      }}
    />
  {/if}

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
            <div class="row">
              <div class="info">
                <p class="when">{timeFormat.format(new Date(b.createdAt))}</p>
                <p class="muted small meta">
                  {#if b.reason === 'beforeRestore'}<span class="tag">복원 전 자동 백업</span>{:else if b.reason === 'beforeUpdate'}<span class="tag">업데이트 전 자동 백업</span>{:else if b.reason === 'beforeReset'}<span class="tag">초기화 전 자동 백업</span>{:else if b.reason === 'scheduled'}<span class="tag">자동 백업</span>{/if}
                  <span>{formatBytes(b.bytes)}</span>
                  <span>{b.mode === 'live' ? '실행 중 백업' : '정지 상태 백업'}</span>
                  {#if b.world}<span>월드 {b.world}</span>{/if}
                  {#if b.version}<span>버전 {b.version}</span>{/if}
                  {#if b.serverSoftware === 'included'}<span>서버 프로그램 포함</span>{/if}
                  {#if b.database}<span title="LuckPerms·CoreProtect 등이 쓰는 공유 데이터베이스({b.database})">데이터베이스 포함</span>{/if}
                  {#if b.pausedMs !== null}<span>저장 멈춤 {(b.pausedMs / 1000).toFixed(1)}초</span>{/if}
                </p>
              </div>
              <div class="buttons">
                <button
                  class="small-btn"
                  onclick={() => (restoreOf?.name === b.name ? (restoreOf = null) : openRestore(b))}
                  disabled={running || removing !== null}
                  aria-expanded={restoreOf?.name === b.name}
                  aria-label="{timeFormat.format(new Date(b.createdAt))} 백업 복원"
                >
                  복원
                </button>
                <button
                  class="small-btn danger-text"
                  onclick={() => remove(b)}
                  disabled={running || removing !== null}
                  aria-label="{timeFormat.format(new Date(b.createdAt))} 백업 삭제"
                >
                  {removing === b.name ? '지우는 중…' : '삭제'}
                </button>
              </div>
            </div>

            {#if restoreOf?.name === b.name}
              <form class="restore" onsubmit={restore}>
                <fieldset>
                  <legend class="small">어떻게 복원할까요?</legend>
                  <label class="check">
                    <input type="radio" name="target" value="newServer" bind:group={target} />
                    <span><strong>새 서버로 복원</strong> <span class="muted">(권장) 지금 서버는 그대로 두고 옆에 하나 더 만들어요</span></span>
                  </label>
                  <label class="check">
                    <input type="radio" name="target" value="overwrite" bind:group={target} />
                    <span><strong>이 서버 덮어쓰기</strong> <span class="muted">이 서버를 백업 시점으로 되돌려요</span></span>
                  </label>
                </fieldset>

                {#if target === 'newServer'}
                  <label class="field">
                    <span class="small">새 서버 이름</span>
                    <input bind:value={newName} maxlength="32" autocomplete="off" disabled={submitting} />
                  </label>
                  <p class="muted small">같은 기기 전용 포트를 새로 정하고 외부 공개는 꺼진 상태로 만들어요. 디스코드 알림은 다시 연결해야 해요.</p>
                  <label class="check">
                    <input type="checkbox" bind:checked={acceptEula} disabled={submitting} />
                    <span class="small">
                      <a href="https://www.minecraft.net/eula" target="_blank" rel="noreferrer">Minecraft 최종 사용자 사용권 계약(EULA)</a>과
                      <a href="https://go.microsoft.com/fwlink/?LinkId=521839" target="_blank" rel="noreferrer">개인정보 처리방침</a>에 동의해요
                    </span>
                  </label>
                {:else if !stopped}
                  <p class="warn small stop-first">
                    덮어쓰려면 먼저 서버를 정지해야 해요.
                    <button type="button" disabled={busyStatus || stopping} onclick={stopForRestore}>
                      {stopping || instance.status === 'stopping' ? '정지하는 중…' : '서버 정지'}
                    </button>
                  </p>
                {:else}
                  <p class="muted small">지금 상태를 먼저 자동으로 백업한 뒤 되돌려요. 포트와 디스코드 알림 설정은 지금 것을 유지해요.</p>
                {/if}
                {#if restoreOf.database}
                  {#if target === 'overwrite'}
                    <label class="check">
                      <input type="checkbox" bind:checked={restoreDb} disabled={submitting} />
                      <span class="small">
                        <strong>데이터베이스도 이 시점으로 되돌리기</strong>
                        <span class="muted">
                          {restoreOf.database.startsWith('net_')
                            ? '네트워크의 모든 서버가 같이 쓰는 데이터베이스예요. 다른 서버도 모두 멈춘 뒤에만 되돌릴 수 있어요.'
                            : '이 서버의 권한·기록 같은 플러그인 데이터예요.'}
                          지금 데이터베이스는 먼저 덤프로 남겨 둬요.
                        </span>
                      </span>
                    </label>
                  {:else}
                    <p class="muted small">데이터베이스 덤프는 새 서버로 옮기지 않아요. 필요하면 설정 › 데이터베이스에서 따로 되돌려요.</p>
                  {/if}
                {/if}
                {#if older}
                  <p class="warn small">
                    이 백업은 지금 서버({instance.version})보다 낮은 버전({restoreOf.version})이에요. 백업 뒤 새 버전에서 열었던 월드는 낮은 버전에서 문제가 생길 수 있어요.
                  </p>
                {/if}
                {#if restoreOf.serverSoftware === 'excluded'}
                  <p class="muted small">서버 프로그램이 없는 백업이라, 같은 버전({restoreOf.version ?? '알 수 없음'})의 공식 파일을 함께 써요. 기기에 없으면 공식 사이트에서 받아요.</p>
                {/if}

                <div class="actions">
                  <button class={target === 'overwrite' ? 'delete' : 'primary'} type="submit" disabled={!canSubmit}>
                    {submitting ? '시작하는 중…' : target === 'overwrite' ? '덮어쓰기 복원' : '새 서버로 복원'}
                  </button>
                  <button type="button" disabled={submitting} onclick={() => (restoreOf = null)}>취소</button>
                </div>
              </form>
            {/if}
          </li>
        {/each}
      </ul>
    {/if}

    {#if list && list.unreadable.length > 0}
      <p class="warn small">읽을 수 없는 백업 파일이 있어요: {list.unreadable.join(', ')}</p>
    {/if}

    {#if list?.canOpenFolder}
      <div>
        <button onclick={openFolder} disabled={opening}>{opening ? '여는 중…' : '백업 폴더 열기'}</button>
      </div>
    {/if}
  </section>
  {#if list}
    <CloudBackupsPanel instanceId={instance.id} localBackups={list.backups} onchanged={() => void load(instance.id)} />
  {/if}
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

  .stop-first {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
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
    gap: 10px;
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

  .restore {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 12px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
  }

  fieldset {
    border: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  legend {
    padding: 0;
    margin-bottom: 4px;
    font-weight: 600;
  }

  .field {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .field input {
    font: inherit;
    min-height: 36px;
    padding: 6px 10px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--field-border);
    background: var(--field);
    color: var(--text);
  }

  .delete {
    background: var(--danger);
    border-color: var(--danger);
    color: #fff;
    font-weight: 600;
  }

  .delete:hover:not(:disabled) {
    background: var(--danger);
    filter: brightness(1.08);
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
