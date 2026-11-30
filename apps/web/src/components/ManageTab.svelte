<script lang="ts">
  import { api, ApiError, formatBytes, type InstanceSummary, type RunSettings } from '../lib/api';
  import { friendlyError } from '../lib/labels';
  import { href, router } from '../lib/router.svelte';
  import { store } from '../lib/store.svelte';
  import CollectorPanel from './CollectorPanel.svelte';
  import VersionPanel from './VersionPanel.svelte';
  import JavaRuntimePanel from './JavaRuntimePanel.svelte';
  import DistributionPanel from './DistributionPanel.svelte';
  import WorldResetPanel from './WorldResetPanel.svelte';
  import RestartSchedulePanel from './RestartSchedulePanel.svelte';
  import DatabasePanel from './DatabasePanel.svelte';

  let { instance }: { instance: InstanceSummary } = $props();

  let draft = $state<string | null>(null);
  let saving = $state(false);
  let renameNotice = $state<string | null>(null);
  let opening = $state(false);
  let error = $state<string | null>(null);

  let deleteOpen = $state(false);
  let keepWorld = $state(true);
  let confirmName = $state('');
  let deleting = $state(false);

  let run = $state<RunSettings | null>(null);
  let savingRun = $state(false);

  $effect(() => {
    const id = instance.id;
    api
      .runSettings(id)
      .then((settings) => {
        if (id === instance.id) run = settings;
      })
      .catch((e) => (error = message(e)));
  });

  async function saveRun(next: RunSettings) {
    savingRun = true;
    error = null;
    try {
      run = await api.updateRunSettings(instance.id, next);
    } catch (e) {
      error = message(e);
    } finally {
      savingRun = false;
    }
  }

  let name = $derived(draft ?? instance.name);
  let trimmed = $derived(name.trim());
  let nameProblem = $derived(
    !trimmed
      ? '이름을 입력해 주세요.'
      : [...trimmed].length > 32
        ? '32자 이하로 입력해 주세요.'
        : trimmed.includes(';')
          ? "';'는 쓸 수 없어요."
          : null,
  );
  let nameChanged = $derived(trimmed !== instance.name);
  let stopped = $derived(instance.status === 'stopped' || instance.status === 'crashed');
  let confirmed = $derived(confirmName === instance.name);

  // 삭제 중에 서버가 시작되면 확인 입력을 접는다
  $effect(() => {
    if (!stopped) {
      deleteOpen = false;
      confirmName = '';
    }
  });

  function message(e: unknown): string {
    return e instanceof ApiError ? `${friendlyError(e.code)} (${e.message})` : '요청을 처리하지 못했어요.';
  }

  async function rename(event: SubmitEvent) {
    event.preventDefault();
    if (nameProblem || !nameChanged) return;
    saving = true;
    error = null;
    renameNotice = null;
    try {
      const result = await api.rename(instance.id, trimmed);
      store.upsert(result.instance);
      draft = null;
      renameNotice = result.restartRequired
        ? '앱의 이름을 바꿨어요. 게임 목록의 이름은 서버를 재시작하면 바뀌어요.'
        : '이름을 바꿨어요.';
    } catch (e) {
      error = message(e);
    } finally {
      saving = false;
    }
  }

  async function openFolder() {
    opening = true;
    error = null;
    try {
      await api.openFolder(instance.id);
    } catch (e) {
      error = message(e);
    } finally {
      opening = false;
    }
  }

  async function remove(event: SubmitEvent) {
    event.preventDefault();
    if (!confirmed || !stopped) return;
    const label = instance.name;
    const id = instance.id;
    deleting = true;
    error = null;
    try {
      const result = await api.deleteInstance(id, { confirmName, keepWorld });
      store.remove(id);
      const pending = result.cleanupPending ? ' 일부 파일은 다음에 앱을 켤 때 마저 지워요.' : '';
      store.flash = result.worldCopy
        ? {
            text: `${label} 서버를 삭제했어요. 월드 사본(${formatBytes(result.worldCopy.bytes)})을 남겼어요.${pending}`,
            path: result.worldCopy.path,
          }
        : { text: `${label} 서버를 삭제했어요.${keepWorld ? ' 남길 월드가 없었어요.' : ''}${pending}` };
      router.go(href.servers);
    } catch (e) {
      error = message(e);
    } finally {
      deleting = false;
    }
  }
</script>

<div class="manage">
  {#if error}
    <div class="banner danger" role="alert">{error}</div>
  {/if}

  <form class="panel" onsubmit={rename}>
    <h2>서버 이름</h2>
    <div class="row">
      <input
        aria-label="서버 이름"
        aria-invalid={nameProblem ? 'true' : undefined}
        value={name}
        maxlength="40"
        autocomplete="off"
        oninput={(e) => {
          draft = e.currentTarget.value;
          renameNotice = null;
        }}
      />
      <button class="primary" type="submit" disabled={saving || !nameChanged || !!nameProblem}>
        {saving ? '저장 중…' : '이름 저장'}
      </button>
    </div>
    {#if nameProblem}
      <p class="problem small">{nameProblem}</p>
    {:else if renameNotice}
      <p class="ok small" role="status">{renameNotice}</p>
    {/if}
  </form>

  <VersionPanel {instance} />
  {#if instance.kind === 'java'}
    <JavaRuntimePanel {instance} />
    <DistributionPanel {instance} />
  {/if}
  <DatabasePanel {instance} />
  <RestartSchedulePanel {instance} />
  <WorldResetPanel {instance} />

  {#if run}
    <section class="panel">
      <div class="panel-head">
        <div class="grow">
          <h2>자동 재시작</h2>
          <p class="desc" title="5초, 15초, 45초처럼 간격을 늘려 다시 시작해요. 직접 정지한 경우에는 시작하지 않아요.">
            비정상 종료되면 다시 시작해요
          </p>
        </div>
        <input
          type="checkbox"
          class="switch"
          aria-label="비정상 종료 시 자동으로 다시 시작"
          checked={run.restartOnCrash}
          disabled={savingRun}
          onchange={(e) => saveRun({ ...run!, restartOnCrash: e.currentTarget.checked })}
        />
      </div>
      <label class="count" title="10분 이상 정상으로 실행된 뒤의 종료는 새 문제로 보고 횟수를 처음부터 세요.">
        <span class="small">연속 재시작 최대 횟수</span>
        <select
          value={run.maxRestarts}
          disabled={savingRun || !run.restartOnCrash}
          onchange={(e) => saveRun({ ...run!, maxRestarts: Number(e.currentTarget.value) })}
        >
          {#each Array.from({ length: 10 }, (_, i) => i + 1) as count (count)}
            <option value={count}>{count}회</option>
          {/each}
        </select>
      </label>
    </section>
  {/if}

  {#if instance.kind === 'bedrock'}
    <CollectorPanel {instance} />
  {/if}

  {#if store.info?.canOpenFolder}
    <section class="panel">
      <div class="panel-head">
        <h2 class="grow">서버 폴더</h2>
        <button onclick={openFolder} disabled={opening}>{opening ? '여는 중…' : '폴더 열기'}</button>
      </div>
    </section>
  {/if}

  <section class="panel danger-zone">
    {#if !stopped || !deleteOpen}
      <div class="panel-head">
        <div class="grow">
          <h2>서버 삭제</h2>
          <p class="desc">{stopped ? '서버 파일과 월드를 이 기기에서 지워요' : '먼저 서버를 정지해 주세요'}</p>
        </div>
        <button class="danger-text" disabled={!stopped} onclick={() => (deleteOpen = true)}>삭제…</button>
      </div>
    {:else}
      <h2>서버 삭제</h2>
      <form class="confirm" onsubmit={remove}>
        <label class="check">
          <input type="checkbox" bind:checked={keepWorld} disabled={deleting} />
          <span>삭제 전에 월드 사본 남기기</span>
        </label>
        {#if keepWorld}
          <p class="muted small">월드와 설정 파일을 데이터 폴더의 백업 위치에 복사한 뒤 삭제해요. 월드가 크면 시간이 걸려요.</p>
        {:else}
          <p class="problem small" role="alert">월드가 영구히 사라지고 되돌릴 수 없어요.</p>
        {/if}
        <label class="field">
          <span class="small">확인을 위해 서버 이름을 그대로 입력해 주세요: <strong>{instance.name}</strong></span>
          <input bind:value={confirmName} autocomplete="off" spellcheck="false" disabled={deleting} />
        </label>
        <div class="row-buttons">
          <button class="delete" type="submit" disabled={!confirmed || deleting}>
            {deleting ? (keepWorld ? '사본 만들고 삭제 중…' : '삭제 중…') : '영구 삭제'}
          </button>
          <button
            type="button"
            disabled={deleting}
            onclick={() => {
              deleteOpen = false;
              confirmName = '';
              keepWorld = true;
            }}
          >
            취소
          </button>
        </div>
      </form>
    {/if}
  </section>
</div>

<style>
  .manage {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }

  /* 안에 든 패널 컴포넌트도 같은 간격으로 */
  .manage > :global(.panel) {
    margin-top: 0;
  }

  .banner {
    margin: 0;
    overflow-wrap: anywhere;
  }

  .panel {
    background: var(--surface);
    border: 1px solid var(--card-border);
    border-radius: var(--radius);
    padding: 12px 16px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .danger-zone {
    border-color: var(--danger);
  }

  h2 {
    margin: 0;
    font-size: 0.95rem;
  }

  p {
    margin: 0;
  }

  .row,
  .row-buttons {
    display: flex;
    gap: 8px;
  }

  input:not([type='checkbox']) {
    font: inherit;
    flex: 1;
    min-width: 0;
    min-height: 36px;
    padding: 6px 10px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--field-border);
    background: var(--field);
    color: var(--text);
  }

  .row button {
    flex: none;
  }

  .problem {
    color: var(--danger);
  }

  .ok {
    color: var(--ok);
  }

  .confirm {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .check {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 32px;
  }

  .field {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .count {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
  }

  select {
    font: inherit;
    min-height: 36px;
    padding: 6px 10px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--field-border);
    background: var(--field);
    color: var(--text);
  }

  .field strong {
    overflow-wrap: anywhere;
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

  @media (max-width: 720px) {
    input:not([type='checkbox']),
    select,
    button {
      min-height: 44px;
    }

    .check {
      min-height: 44px;
    }

    .row-buttons button {
      flex: 1;
    }
  }
</style>
