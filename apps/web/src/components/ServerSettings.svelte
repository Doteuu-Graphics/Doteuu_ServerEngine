<script lang="ts">
  import { askConfirm } from '../lib/confirm.svelte';
  import { onDestroy, untrack } from 'svelte';
  import { api, ApiError, type InstanceSummary, type ServerProperties, type SettingEntry } from '../lib/api';
  import { friendlyError } from '../lib/labels';
  import { href, router } from '../lib/router.svelte';
  import { COMMON_KEYS, EXTERNAL_KEYS, SETTING_GROUPS, SETTING_TEXT, optionLabel, settingLabel } from '../lib/settingLabels';
  import { store } from '../lib/store.svelte';

  let { instance }: { instance: InstanceSummary } = $props();

  let data = $state<ServerProperties | null>(null);
  let drafts = $state<Record<string, string>>({});
  let rawDraft = $state('');
  let mode = $state<'form' | 'raw'>('form');
  let query = $state('');
  let saving = $state(false);
  let restarting = $state(false);
  let error = $state<string | null>(null);
  let conflict = $state(false);
  let saved = $state(false);

  let original = $derived(new Map((data?.settings ?? []).map((s) => [s.key, s.value])));
  let rawOriginal = $derived((data?.raw ?? '').replace(/\r\n/g, '\n'));
  let changedKeys = $derived(
    (data?.settings ?? []).filter((s) => !s.protected && drafts[s.key] !== s.value).map((s) => s.key),
  );
  let dirty = $derived(mode === 'form' ? changedKeys.length > 0 : rawDraft !== rawOriginal);
  let invalidKeys = $derived(
    (data?.settings ?? []).filter((s) => !s.protected && fieldError(s, drafts[s.key] ?? '') !== null).map((s) => s.key),
  );
  let canSave = $derived(
    dirty && !saving && (mode === 'raw' || changedKeys.every((k) => !invalidKeys.includes(k))),
  );
  let active = $derived(['starting', 'running', 'stopping'].includes(instance.status));
  let normalizedQuery = $derived(query.trim().toLowerCase());
  /** 자주 쓰는 설정 (검색 중에는 나누지 않는다) */
  let common = $derived(
    normalizedQuery
      ? []
      : COMMON_KEYS.map((key) => data?.settings.find((s) => s.key === key)).filter((s): s is SettingEntry => s !== undefined && !s.protected),
  );
  let visibleGroups = $derived(
    SETTING_GROUPS.map((group) => ({
      ...group,
      items: (data?.settings ?? []).filter((s) => s.group === group.id && matches(s) && !common.includes(s)),
    })).filter((group) => group.items.length > 0),
  );
  /** 접힌 묶음 안에서 바꾼 항목 수 */
  const changedIn = (items: SettingEntry[]) => items.filter((s) => changedKeys.includes(s.key)).length;

  function matches(s: SettingEntry): boolean {
    if (!normalizedQuery) return true;
    return [s.key, settingLabel(s.key), SETTING_TEXT[s.key]?.help ?? '']
      .some((text) => text.toLowerCase().includes(normalizedQuery));
  }

  function fieldError(s: SettingEntry, value: string): string | null {
    if (s.kind === 'integer') {
      if (!/^-?\d+$/.test(value)) return '숫자를 입력해 주세요.';
      const n = Number(value);
      if ((s.min !== undefined && n < s.min) || (s.max !== undefined && n > s.max)) {
        return s.max !== undefined && s.max < 100000 ? `${s.min}~${s.max} 사이로 입력해 주세요.` : `${s.min} 이상으로 입력해 주세요.`;
      }
    }
    if ((s.key === 'server-name' || s.key === 'level-name') && !value.trim()) return '비워 둘 수 없어요.';
    if (s.key === 'server-name' && [...value].length > 32) return '32자 이하로 입력해 주세요.';
    if ((s.key === 'server-name' || s.key === 'level-name') && value.includes(';')) return "';'는 쓸 수 없어요.";
    if (value !== value.trim()) return '앞뒤 공백은 넣을 수 없어요.';
    return null;
  }

  function fill(next: ServerProperties) {
    data = next;
    drafts = Object.fromEntries(next.settings.map((s) => [s.key, s.value]));
    rawDraft = next.raw.replace(/\r\n/g, '\n');
  }

  function explain(e: unknown): string {
    if (!(e instanceof ApiError)) return '요청을 처리하지 못했어요.';
    const locked = e.message.match(/protected setting: (\S+)/);
    if (locked) {
      return `${settingLabel(locked[1])} 항목은 보호되어 여기서 바꿀 수 없어요. 포트와 접속 범위는 외부 접속 메뉴를 사용해 주세요.`;
    }
    if (e.code === 'conflict') return '다른 곳에서 설정 파일이 바뀌었어요. 다시 불러온 뒤 수정해 주세요.';
    const invalid = e.message.match(/invalid value for ([^:]+):/);
    if (invalid) return `${settingLabel(invalid[1])} 값을 확인해 주세요.`;
    return `${friendlyError(e.code)} (${e.message})`;
  }

  async function load() {
    try {
      fill(await api.serverProperties(instance.id));
      error = null;
      conflict = false;
    } catch (e) {
      error = explain(e);
    }
  }

  // 시작·정지·재시작 뒤 재시작 필요 여부를 다시 확인한다 (입력 중인 내용은 유지)
  $effect(() => {
    void instance.status;
    untrack(() => {
      if (!data || !dirty) load();
    });
  });

  function confirmLeave(): boolean | Promise<boolean> {
    return (
      !dirty ||
      askConfirm({ title: '저장하지 않은 변경이 있어요', message: '이 화면을 나가면 변경이 사라져요.', confirmLabel: '나가기', danger: true })
    );
  }

  function onBeforeUnload(e: BeforeUnloadEvent) {
    if (dirty) e.preventDefault();
  }

  const releaseGuard = router.setGuard(confirmLeave);
  window.addEventListener('beforeunload', onBeforeUnload);
  onDestroy(() => {
    releaseGuard();
    window.removeEventListener('beforeunload', onBeforeUnload);
  });

  function discard() {
    if (data) fill(data);
    error = null;
    conflict = false;
  }

  async function switchMode(next: 'form' | 'raw') {
    if (next === mode) return;
    if (
      dirty &&
      !(await askConfirm({ title: '저장하지 않은 변경을 버리고 전환할까요?', confirmLabel: '버리고 전환', danger: true }))
    ) {
      return;
    }
    discard();
    mode = next;
  }

  async function save() {
    if (!data || !canSave) return;
    saving = true;
    saved = false;
    error = null;
    conflict = false;
    const nameChanged = mode === 'raw' || changedKeys.includes('server-name');
    try {
      const next =
        mode === 'form'
          ? await api.updateProperties(instance.id, {
              revision: data.revision,
              values: Object.fromEntries(changedKeys.map((k) => [k, drafts[k]])),
            })
          : await api.updatePropertiesRaw(instance.id, { revision: data.revision, raw: rawDraft });
      fill(next);
      saved = true;
      setTimeout(() => (saved = false), 2500);
      if (nameChanged) store.upsert(await api.instance(instance.id));
    } catch (e) {
      error = explain(e);
      conflict = e instanceof ApiError && e.code === 'conflict';
    } finally {
      saving = false;
    }
  }

  async function restart() {
    restarting = true;
    error = null;
    try {
      store.upsert(await api.restart(instance.id));
    } catch (e) {
      error = explain(e);
    } finally {
      restarting = false;
    }
  }
</script>

{#snippet row(s: SettingEntry)}
  {@const fieldId = `setting-${s.key}`}
  {@const message = s.protected ? null : fieldError(s, drafts[s.key] ?? '')}
  <div class="row" class:changed={!s.protected && drafts[s.key] !== original.get(s.key)}>
    <div class="info">
      <label for={fieldId}>{instance.kind === 'java' && s.key === 'online-mode' ? '정품 계정 인증' : settingLabel(s.key)}</label>
      {#if SETTING_TEXT[s.key]?.help}<p class="muted small">{SETTING_TEXT[s.key].help}</p>{/if}
      <code class="key">{s.key}</code>
    </div>
    <div class="control">
      {#if s.protected}
        <output id={fieldId}><code>{s.value || '(비어 있음)'}</code></output>
        {#if instance.kind === 'bedrock' && EXTERNAL_KEYS.has(s.key)}
          <a class="hint" href={href.server(instance.id, 'network')}>외부 접속에서 변경</a>
        {:else}
          <span class="muted hint">보안을 위해 잠김</span>
        {/if}
      {:else if s.kind === 'bool'}
        <label class="switch">
          <input
            id={fieldId}
            type="checkbox"
            checked={drafts[s.key] === 'true'}
            onchange={(e) => (drafts[s.key] = e.currentTarget.checked ? 'true' : 'false')}
          />
          <span>{drafts[s.key] === 'true' ? '켜짐' : '꺼짐'}</span>
        </label>
      {:else if s.kind === 'choice'}
        <select id={fieldId} bind:value={drafts[s.key]}>
          {#if !s.options?.includes(original.get(s.key) ?? '')}
            <option value={original.get(s.key)}>{original.get(s.key)}</option>
          {/if}
          {#each s.options ?? [] as option (option)}
            <option value={option}>{optionLabel(s.key, option)}</option>
          {/each}
        </select>
      {:else if s.kind === 'integer'}
        <input
          id={fieldId}
          type="text"
          inputmode="numeric"
          bind:value={drafts[s.key]}
          aria-invalid={message !== null}
        />
      {:else}
        <input id={fieldId} type="text" maxlength="512" bind:value={drafts[s.key]} aria-invalid={message !== null} />
      {/if}
      {#if message}<p class="field-error small" role="alert">{message}</p>{/if}
    </div>
  </div>
{/snippet}

<div class="settings">
  <div class="toolbar">
    <div class="segments" role="radiogroup" aria-label="편집 방식">
      <button role="radio" aria-checked={mode === 'form'} class:on={mode === 'form'} onclick={() => switchMode('form')}>항목 편집</button>
      <button role="radio" aria-checked={mode === 'raw'} class:on={mode === 'raw'} onclick={() => switchMode('raw')}>원문 편집</button>
    </div>
    {#if mode === 'form'}
      <input class="search" type="search" placeholder="설정 검색" aria-label="설정 검색" bind:value={query} />
    {/if}
  </div>

  {#if error}
    <div class="banner danger" role="alert">
      {error}
      {#if conflict}
        <button class="small-btn reload" onclick={load}>다시 불러오기</button>
      {/if}
    </div>
  {/if}

  {#if data?.restartRequired && active}
    <section class="restart" role="status">
      <p>변경한 설정은 서버를 재시작해야 적용돼요. 접속 중인 플레이어는 잠시 끊겨요.</p>
      <button class="primary" disabled={restarting || instance.status === 'stopping'} onclick={restart}>
        {restarting ? '재시작 중…' : '지금 재시작'}
      </button>
    </section>
  {/if}

  {#if !data}
    {#if !error}<p class="muted">설정을 불러오는 중…</p>{/if}
  {:else if mode === 'raw'}
    <section class="panel">
      <p class="muted small">
        주석과 항목 순서를 그대로 저장해요. 포트·허용 목록·Xbox 인증처럼 보호된 항목은 바꿀 수 없어요.
      </p>
      <textarea
        aria-label="server.properties 원문"
        spellcheck="false"
        autocapitalize="off"
        autocomplete="off"
        wrap="off"
        bind:value={rawDraft}
      ></textarea>
    </section>
  {:else}
    {#if common.length > 0}
      <section class="panel group">
        <h2>자주 쓰는 설정</h2>
        <div class="rows">
          {#each common as s (s.key)}{@render row(s)}{/each}
        </div>
      </section>
      <p class="muted small more">나머지 설정은 아래 묶음을 펼치거나 위에서 검색하세요.</p>
    {/if}
    {#each visibleGroups as group (group.id)}
      {#if group.collapsed && !normalizedQuery}
        <details class="panel group">
          <summary>
            {group.label} <span class="muted count">{group.items.length}</span>
            {#if changedIn(group.items) > 0}<span class="changed-count">바꾼 것 {changedIn(group.items)}</span>{/if}
          </summary>
          <div class="rows">
            {#each group.items as s (s.key)}{@render row(s)}{/each}
          </div>
        </details>
      {:else}
        <section class="panel group">
          <h2>{group.label}</h2>
          <div class="rows">
            {#each group.items as s (s.key)}{@render row(s)}{/each}
          </div>
        </section>
      {/if}
    {:else}
      <p class="muted empty">검색 결과가 없어요.</p>
    {/each}
  {/if}

  {#if dirty || saved}
    <div class="savebar" role="status">
      {#if dirty}
        <span class="small">{mode === 'form' ? `변경 ${changedKeys.length}개` : '원문 변경됨'}</span>
        <button disabled={saving} onclick={discard}>되돌리기</button>
        <button class="primary" disabled={!canSave} onclick={save}>{saving ? '저장 중…' : '저장'}</button>
      {:else}
        <span class="small ok">저장했어요</span>
      {/if}
    </div>
  {/if}
</div>

<style>
  .toolbar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    flex-wrap: wrap;
  }

  .segments {
    display: inline-flex;
    padding: 3px;
    gap: 3px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
  }

  .segments button {
    border-color: transparent;
    background: transparent;
    color: var(--muted);
    min-height: 34px;
    padding: 4px 14px;
  }

  .segments button.on {
    background: var(--surface);
    border-color: transparent;
    color: var(--text);
    font-weight: 600;
  }

  input[type='text'],
  input[type='search'],
  select,
  textarea {
    font: inherit;
    color: var(--text);
    background: var(--field);
    border: 1px solid var(--field-border);
    border-radius: var(--radius-sm);
    padding: 6px 10px;
  }

  .search {
    width: min(260px, 100%);
  }

  .restart {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    margin-top: 12px;
    padding: 10px 14px;
    border: 1px solid var(--warn);
    border-radius: var(--radius);
    background: var(--surface);
  }

  .restart p {
    margin: 0;
    font-size: 0.9rem;
  }

  .restart button {
    flex: none;
  }

  .reload {
    margin-left: 8px;
  }

  .group h2 {
    margin-bottom: 4px;
  }

  summary {
    cursor: pointer;
    font-size: 0.95rem;
    font-weight: 600;
  }

  .count {
    font-weight: 400;
    font-size: 0.85rem;
  }

  .changed-count {
    margin-left: 6px;
    padding: 1px 8px;
    border-radius: 999px;
    background: var(--accent-soft);
    color: var(--accent-ink);
    font-size: 0.75rem;
    font-weight: 600;
  }

  .more {
    margin: -4px 4px 0;
  }

  .row {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 240px);
    align-items: center;
    gap: 16px;
    padding: 10px 8px;
    margin: 0 -8px;
    border-top: 1px solid var(--separator);
    border-left: 2px solid transparent;
  }

  .rows .row:first-child {
    border-top: none;
  }

  details .rows {
    margin-top: 6px;
  }

  .row.changed {
    border-left-color: var(--accent);
    background: var(--surface-2);
  }

  .info {
    min-width: 0;
  }

  .info label {
    font-weight: 600;
    font-size: 0.92rem;
  }

  .key {
    display: block;
    margin-top: 2px;
    color: var(--muted);
    font-size: 0.72rem;
    overflow-wrap: anywhere;
  }

  .control {
    display: flex;
    flex-direction: column;
    gap: 3px;
    min-width: 0;
  }

  .control input[type='text'],
  .control select {
    width: 100%;
  }

  .control input[aria-invalid='true'] {
    border-color: var(--danger);
  }

  .control output code {
    font-size: 0.88rem;
    overflow-wrap: anywhere;
  }

  .hint {
    font-size: 0.75rem;
    color: var(--accent);
    text-decoration: none;
  }

  .hint.muted {
    color: var(--muted);
  }

  .field-error {
    color: var(--danger);
  }

  .switch {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    cursor: pointer;
  }

  .switch input {
    width: 18px;
    height: 18px;
    accent-color: var(--accent);
  }

  textarea {
    display: block;
    width: 100%;
    height: max(320px, calc(100dvh - 300px));
    margin-top: 10px;
    font-family: var(--mono);
    font-size: 13px;
    line-height: 20px;
    resize: vertical;
    white-space: pre;
    overflow: auto;
  }

  .empty {
    margin-top: 16px;
  }

  .savebar {
    position: sticky;
    z-index: 5;
    bottom: 0;
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 12px;
    padding: 10px 14px;
    background: var(--surface);
    border: 1px solid transparent;
    box-shadow: var(--shadow-float);
    border-radius: var(--radius);
  }

  .savebar .small {
    margin-right: auto;
  }

  .ok {
    color: var(--ok);
  }

  @media (max-width: 720px) {
    .toolbar {
      margin-bottom: 2px;
    }

    .segments,
    .search {
      width: 100%;
    }

    .segments button {
      flex: 1;
      min-height: 44px;
    }

    .search,
    .control input[type='text'],
    .control select {
      min-height: 44px;
    }

    .row {
      grid-template-columns: minmax(0, 1fr);
      gap: 8px;
    }

    .restart {
      flex-direction: column;
      align-items: stretch;
    }

    .restart button,
    .savebar button {
      min-height: 44px;
    }

    .savebar {
      /* 하단 고정 시작·정지 버튼 위에 놓는다 */
      bottom: calc(72px + env(safe-area-inset-bottom));
    }

    textarea {
      height: max(280px, calc(100dvh - 400px));
    }
  }
</style>
