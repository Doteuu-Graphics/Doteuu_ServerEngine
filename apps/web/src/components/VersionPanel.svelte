<script lang="ts">
  import { ro } from '../lib/josa';
  import { askConfirm } from '../lib/confirm.svelte';
  import { api, ApiError, formatBytes, isModLoader, type InstanceSummary, type TaskInfo, type UpdateCheck } from '../lib/api';
  import { SOFTWARE_LABEL, friendlyError } from '../lib/labels';
  import { href, router } from '../lib/router.svelte';
  import { store } from '../lib/store.svelte';

  let { instance }: { instance: InstanceSummary } = $props();

  let check = $state<UpdateCheck | null>(null);
  let checking = $state(false);
  let taskId = $state<string | null>(null);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);
  let settled = new Set<string>();

  let task = $derived(taskId ? (store.tasks[taskId] ?? null) : null);
  let running = $derived(task?.state === 'running');
  let stopped = $derived(instance.status === 'stopped' || instance.status === 'crashed');
  let vanilla = $derived(instance.sourceType === 'vanilla');
  let java = $derived(instance.kind === 'java');
  /** 모드 서버: 빌드 자리가 로더 판이다 */
  let mod = $derived(isModLoader(instance.software));
  /** `26.3 (빌드 263)`, 모드 서버는 `26.3 (Fabric 0.20.1)` */
  const withBuild = (v: string | null | undefined, b: string | null | undefined) =>
    v
      ? b
        ? `${v} (${mod && instance.software ? `${SOFTWARE_LABEL[instance.software]} ${b}` : `빌드 ${b}`})`
        : v
      : '알 수 없음';
  let percent = $derived(
    task?.progress?.total ? Math.min(100, Math.floor((task.progress.done / task.progress.total) * 100)) : null,
  );

  const STEP: Record<string, string> = {
    resolve: '새 버전을 확인하는 중',
    download: '공식 서버 파일을 받는 중',
    verify: '받은 파일을 확인하는 중',
    safetyBackup: '지금 상태를 먼저 백업하는 중',
    install: '새 버전을 준비하는 중',
    register: '서버 폴더를 바꿔 넣는 중',
  };

  // 서버가 바뀌면 확인 결과를 지운다
  $effect(() => {
    void instance.id;
    check = null;
    taskId = null;
    error = null;
    notice = null;
  });

  $effect(() => {
    const t = task;
    if (!t || t.state === 'running' || settled.has(t.id)) return;
    settled.add(t.id);
    if (t.state === 'succeeded') {
      notice = `${ro(t.detail ?? '새 버전')} 업데이트했어요. 업데이트 전 상태는 백업 메뉴에 "업데이트 전 자동 백업"으로 남겼어요.`;
      check = null;
    } else {
      error = `업데이트하지 못했어요. 서버는 이전 버전 그대로예요. ${t.error ? `${friendlyError(t.error.code)} (${t.error.message})` : ''}`;
    }
  });

  function describe(e: unknown): string {
    return e instanceof ApiError ? `${friendlyError(e.code)} (${e.message})` : '요청을 처리하지 못했어요.';
  }

  async function checkNow() {
    checking = true;
    error = null;
    notice = null;
    try {
      check = await api.checkUpdate(instance.id);
    } catch (e) {
      error = describe(e);
    } finally {
      checking = false;
    }
  }

  async function update() {
    if (!check) return;
    const ok = await askConfirm({
      title: `${ro(withBuild(check.latest, check.latestBuild))} 업데이트할까요?`,
      message: mod
        ? '먼저 지금 상태를 자동으로 백업하고 같은 게임 버전의 새 로더 판을 공식 설치 파일로 다시 설치해요. 월드·모드·설정은 그대로예요. 모드가 새 로더 판에서 도는지 먼저 확인하세요. 되돌릴 때는 그 백업으로 복원해야 해요.'
        : java
        ? '먼저 지금 상태를 자동으로 백업하고 서버 프로그램(server.jar)만 바꿔요. 월드·플러그인·설정은 그대로이고, 다음 시작 때 서버가 월드를 새 버전으로 바꿔요. 플러그인이 새 버전을 지원하는지 먼저 확인하세요. 되돌릴 때는 그 백업으로 복원해야 해요.'
        : '먼저 지금 상태를 자동으로 백업해요. 새 버전으로 한 번 연 월드는 이전 버전에서 열리지 않을 수 있어서, 되돌릴 때는 그 백업으로 복원해야 해요. 월드·설정·허용 목록·권한·직접 넣은 애드온은 그대로 옮겨요.',
      confirmLabel: '업데이트',
    });
    if (!ok) return;
    error = null;
    notice = null;
    try {
      const t: TaskInfo = await api.updateInstance(instance.id, check.latest, mod ? (check.latestBuild ?? undefined) : undefined);
      store.tasks = { ...store.tasks, [t.id]: store.tasks[t.id] ?? t };
      taskId = t.id;
    } catch (e) {
      error = describe(e);
    }
  }
</script>

<section class="panel">
  <h2>서버 버전</h2>
  <p class="small">
    지금 버전 <strong>{withBuild(instance.version, instance.build)}</strong>
    {#if check}
      · 최신 {check.channel === 'preview' ? '미리 보기' : '정식'} <strong>{withBuild(check.latest, check.latestBuild)}</strong>
    {/if}
  </p>

  {#if !vanilla}
    <p class="muted small">직접 올린 서버 파일로 만든 서버는 앱에서 업데이트할 수 없어요.</p>
  {:else if running && task}
    <div class="progress" role="status" aria-live="polite">
      <p class="small">
        {task.step ? STEP[task.step] ?? '준비 중' : '준비 중'}…
        {#if task.progress?.total}<span class="muted">{formatBytes(task.progress.done)} / {formatBytes(task.progress.total)}</span>{/if}
      </p>
      <div class="bar"><div style:width="{percent ?? 0}%"></div></div>
    </div>
  {:else if check?.updateAvailable}
    {#if stopped}
      <p class="muted small">
        {#if mod}
          업데이트하면 먼저 지금 상태를 백업하고 로더를 새 판으로 다시 설치해요. 게임 버전은 그대로라 모드는 바꾸지 않아요.
        {:else if java}
          업데이트하면 먼저 지금 상태를 백업하고 server.jar를 새 빌드로 바꿔요.{check.cached ? '' : ' 공식 배포처에서 서버 파일을 받아요.'}
        {:else}
          업데이트하면 먼저 지금 상태를 백업하고, 월드와 설정·애드온을 새 버전으로 옮겨요.{check.cached ? '' : ' 공식 사이트에서 서버 파일(약 90MB)을 받아요.'}
        {/if}
      </p>
      <div class="actions">
        <button class="primary" onclick={update}>{ro(withBuild(check.latest, check.latestBuild))} 업데이트</button>
      </div>
    {:else}
      <p class="warn small">새 버전이 있어요. 업데이트하려면 먼저 서버를 정지해 주세요.</p>
    {/if}
  {:else}
    {#if check}
      <p class="ok small">최신 버전이에요.</p>
    {/if}
    <div class="actions">
      <button onclick={checkNow} disabled={checking}>{checking ? '확인하는 중…' : '새 버전 확인'}</button>
    </div>
  {/if}

  {#if error}
    <p class="problem small" role="alert">{error}</p>
  {:else if notice}
    <p class="ok small" role="status">
      {notice}
      <a href={href.server(instance.id, 'backup')} onclick={(e) => { e.preventDefault(); router.go(href.server(instance.id, 'backup')); }}>백업 메뉴</a>
    </p>
  {/if}
</section>

<style>
  .panel {
    background: var(--surface);
    border: 1px solid var(--card-border);
    border-radius: var(--radius);
    padding: 12px 16px;
    display: flex;
    flex-direction: column;
    gap: 8px;
    margin: 0;
  }

  h2 {
    margin: 0;
    font-size: 0.95rem;
  }

  p {
    margin: 0;
  }

  .actions {
    display: flex;
    flex-wrap: wrap;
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

  .problem {
    color: var(--danger);
  }

  @media (prefers-reduced-motion: reduce) {
    .bar div {
      transition: none;
    }
  }

  @media (max-width: 720px) {
    .actions button {
      flex: 1;
      min-height: 44px;
    }
  }
</style>
