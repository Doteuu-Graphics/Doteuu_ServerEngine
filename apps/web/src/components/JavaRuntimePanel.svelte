<script lang="ts">
  // 자바 서버의 메모리와 자바 런타임 (M6-c)
  import { api, ApiError, formatBytes, type InstanceSummary, type JavaRuntimeStatus, type TaskInfo } from '../lib/api';
  import { friendlyError } from '../lib/labels';
  import { store } from '../lib/store.svelte';

  let { instance }: { instance: InstanceSummary } = $props();

  let status = $state<JavaRuntimeStatus | null>(null);
  let memory = $state(0);
  let saving = $state(false);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);
  let taskId = $state<string | null>(null);

  let task = $derived<TaskInfo | null>(taskId ? (store.tasks[taskId] ?? null) : null);
  let installing = $derived(task?.state === 'running');
  let active = $derived(['starting', 'running', 'stopping'].includes(instance.status));

  async function load(id: string) {
    try {
      status = await api.javaRuntime(id);
      memory = status.memoryMb;
      error = null;
    } catch (e) {
      error = describe(e, '자바 설정을 불러오지 못했어요.');
    }
  }

  $effect(() => {
    load(instance.id);
  });

  // 설치 작업이 끝나면 상태를 다시 읽는다
  $effect(() => {
    if (task && task.state !== 'running') {
      if (task.state === 'succeeded') notice = '자바 런타임을 설치했어요.';
      else error = `설치하지 못했어요. ${task.error ? `${friendlyError(task.error.code)} (${task.error.message})` : ''}`;
      taskId = null;
      load(instance.id);
    }
  });

  function describe(e: unknown, fallback: string): string {
    return e instanceof ApiError ? `${friendlyError(e.code)} (${e.message})` : fallback;
  }

  async function saveMemory() {
    if (!status) return;
    saving = true;
    error = null;
    notice = null;
    try {
      status = await api.updateJavaRuntime(instance.id, Number(memory));
      notice = active ? '저장했어요. 다음에 서버를 시작할 때부터 적용돼요.' : '저장했어요.';
    } catch (e) {
      error = describe(e, '저장하지 못했어요.');
    } finally {
      saving = false;
    }
  }

  async function install() {
    error = null;
    notice = null;
    try {
      const t = await api.installJavaRuntime(instance.id);
      store.tasks = { ...store.tasks, [t.id]: store.tasks[t.id] ?? t };
      taskId = t.id;
    } catch (e) {
      error = describe(e, '설치를 시작하지 못했어요.');
    }
  }
</script>

<section class="panel">
  <h2>메모리와 자바</h2>
  {#if status}
    <form
      class="row"
      onsubmit={(e) => {
        e.preventDefault();
        saveMemory();
      }}
    >
      <label for="java-memory">
        <span>최대 메모리 (MB)</span>
        <span class="muted small block">서버가 쓸 수 있는 메모리예요. 이 PC에서는 {status.maxMemoryMb.toLocaleString('ko-KR')}MB까지 정할 수 있어요.</span>
      </label>
      <input
        id="java-memory"
        type="number"
        min={status.minMemoryMb}
        max={status.maxMemoryMb}
        step="256"
        bind:value={memory}
        disabled={saving}
      />
      <button type="submit" disabled={saving || Number(memory) === status.memoryMb}>저장</button>
    </form>

    <p class="small">
      자바 {status.major}
      {#if status.installed}
        <span class="muted">· Eclipse Temurin {status.version ?? ''} 설치됨</span>
      {:else}
        <span class="warn">· 이 PC에 설치되어 있지 않아요. 설치해야 서버를 시작할 수 있어요.</span>
      {/if}
    </p>
    {#if installing && task}
      <p class="small" role="status">
        설치하는 중…
        {#if task.progress?.total}<span class="muted">{formatBytes(task.progress.done)} / {formatBytes(task.progress.total)}</span>{/if}
      </p>
    {:else if !status.installed}
      <div><button class="primary" onclick={install}>자바 {status.major} 설치</button></div>
      <p class="muted small">Eclipse Adoptium 공식 배포처에서 받아 해시를 확인한 뒤 설치해요.</p>
    {/if}
  {:else if !error}
    <p class="muted small">불러오는 중…</p>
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
    background: var(--surface);
    border: 1px solid var(--card-border);
    border-radius: var(--radius);
    padding: 12px 16px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  h2 {
    margin: 0;
    font-size: 1rem;
  }

  .row {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 120px auto;
    gap: 8px;
    align-items: center;
  }

  .block {
    display: block;
  }

  input {
    font: inherit;
    border-radius: var(--radius-sm);
    border: 1px solid var(--field-border);
    background: var(--field);
    color: var(--text);
    padding: 6px 10px;
    min-height: 36px;
    min-width: 0;
  }

  .warn {
    color: var(--warn, #d9a441);
  }

  .problem {
    color: var(--danger);
    margin: 0;
  }

  .ok {
    color: var(--accent-ink);
    margin: 0;
  }

  @media (max-width: 560px) {
    .row {
      grid-template-columns: 1fr auto;
    }

    .row label {
      grid-column: 1 / -1;
    }
  }
</style>
