<script lang="ts">
  import { untrack } from 'svelte';
  import { askConfirm } from '../lib/confirm.svelte';
  import { api, ApiError, type InstanceSummary, type WorldResetSettings, type WorldResetView } from '../lib/api';
  import { friendlyError } from '../lib/labels';
  import { store } from '../lib/store.svelte';

  let { instance }: { instance: InstanceSummary } = $props();

  const WEEKDAYS = ['월', '화', '수', '목', '금', '토', '일'];
  const WARN_CHOICES = [60, 30, 15, 10, 5, 3, 1];
  const STEP: Record<string, string> = {
    countdown: '게임 안에 알리고 기다리는 중',
    stopServer: '저장하고 서버를 멈추는 중',
    snapshot: '월드를 백업하는 중',
    archive: '월드를 백업하는 중',
    safetyBackup: '지금 월드를 먼저 백업하는 중',
    install: '지금 월드를 옆으로 치우는 중',
    configure: '새 시드를 정하는 중',
    register: '서버를 다시 시작하는 중',
  };
  const RESULT: Record<string, string> = { ok: '완료', failed: '실패' };

  /** 이 화면의 시간대 (분). 예약 시각은 이 시간대로 저장한다. */
  const myOffset = -new Date().getTimezoneOffset();
  const when = new Intl.DateTimeFormat('ko-KR', {
    month: 'long',
    day: 'numeric',
    weekday: 'short',
    hour: '2-digit',
    minute: '2-digit',
    hour12: false,
  });

  let view = $state<WorldResetView | null>(null);
  let draft = $state<WorldResetSettings | null>(null);
  let saving = $state(false);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);
  let warnNow = $state(true);
  let taskId = $state<string | null>(null);
  let settled = new Set<string>();

  let task = $derived(taskId ? (store.tasks[taskId] ?? null) : null);
  /** 상태가 바뀌어 서버 객체가 새로 와도 같은 서버면 다시 읽지 않는다 */
  let instanceId = $derived(instance.id);
  let running = $derived(task?.state === 'running');
  let serverUp = $derived(instance.status === 'running');

  function describe(e: unknown): string {
    return e instanceof ApiError ? `${friendlyError(e.code)} (${e.message})` : '요청을 처리하지 못했어요.';
  }

  function toDraft(v: WorldResetView): WorldResetSettings {
    // 다른 시간대에서 저장한 시각은 이 화면의 시간대로 옮겨 보여 준다
    const shift = v.schedule === 'off' ? 0 : myOffset - v.utcOffsetMinutes;
    let at = v.atMinutes + shift;
    let weekday = v.weekday;
    let day = v.dayOfMonth;
    if (at < 0) {
      at += 1440;
      weekday = (weekday + 6) % 7;
      day = Math.max(1, day - 1);
    } else if (at >= 1440) {
      at -= 1440;
      weekday = (weekday + 1) % 7;
      day = Math.min(28, day + 1);
    }
    return {
      schedule: v.schedule,
      weekday,
      everyWeeks: v.everyWeeks,
      dayOfMonth: day,
      atMinutes: at,
      utcOffsetMinutes: myOffset,
      seed: v.seed,
      fixedSeed: v.fixedSeed,
      warnMinutes: [...v.warnMinutes],
      keepOldWorlds: v.keepOldWorlds,
    };
  }

  async function load() {
    try {
      const next = await api.worldReset(instanceId);
      view = next;
      draft = toDraft(next);
    } catch (e) {
      error = describe(e);
    }
  }

  $effect(() => {
    void instanceId;
    untrack(() => {
      view = null;
      draft = null;
      taskId = null;
      error = null;
      notice = null;
      void load();
    });
  });

  // 작업이 끝나면 결과를 알리고 다시 읽는다
  $effect(() => {
    const t = task;
    if (!t || t.state === 'running' || settled.has(t.id)) return;
    settled.add(t.id);
    if (t.state === 'succeeded') {
      notice = `월드를 새로 만들었어요${t.detail ? ` (시드 ${t.detail})` : ''}. 이전 월드는 백업 메뉴에 "초기화 전 자동 백업"으로 남겼어요.`;
    } else {
      error = `초기화하지 못했어요. ${t.error ? `${friendlyError(t.error.code)} (${t.error.message})` : ''}`;
    }
    void load();
  });

  let dirty = $derived(view && draft ? JSON.stringify(draft) !== JSON.stringify(toDraft(view)) : false);
  let time = $derived(
    draft ? `${String(Math.floor(draft.atMinutes / 60)).padStart(2, '0')}:${String(draft.atMinutes % 60).padStart(2, '0')}` : '',
  );
  let problem = $derived(
    draft?.seed === 'fixed' && !/^[\p{L}\p{N}_-]{1,32}$/u.test(draft.fixedSeed.trim())
      ? '시드는 1~32자의 글자·숫자로 넣어 주세요.'
      : null,
  );
  let lead = $derived(Math.max(0, ...(view?.warnMinutes ?? [])));

  function setTime(value: string) {
    const [h, m] = value.split(':').map(Number);
    if (draft && Number.isFinite(h) && Number.isFinite(m)) draft.atMinutes = h * 60 + m;
  }

  function toggleWarn(m: number) {
    if (!draft) return;
    draft.warnMinutes = draft.warnMinutes.includes(m)
      ? draft.warnMinutes.filter((x) => x !== m)
      : [...draft.warnMinutes, m].sort((a, b) => b - a);
  }

  async function save(event: SubmitEvent) {
    event.preventDefault();
    if (!draft || problem || !dirty) return;
    saving = true;
    error = null;
    notice = null;
    try {
      const next = await api.updateWorldReset(instance.id, { ...draft, fixedSeed: draft.fixedSeed.trim(), utcOffsetMinutes: myOffset });
      view = next;
      draft = toDraft(next);
      notice = '저장했어요.';
    } catch (e) {
      error = describe(e);
    } finally {
      saving = false;
    }
  }

  async function resetNow() {
    if (!view) return;
    const warn = serverUp && warnNow && view.warnMinutes.length > 0;
    const ok = await askConfirm({
      title: '지금 월드를 초기화할까요?',
      message: [
        `${view.worlds.join(', ') || '월드'} 폴더를 새로 만들어요.`,
        warn ? `게임 안에 ${view.warnMinutes.join('·')}분 전에 알린 뒤 진행해요.` : serverUp ? '서버를 바로 저장하고 멈춰요. 접속 중인 플레이어는 끊겨요.' : '',
        '먼저 지금 월드를 백업해요. 되돌리려면 백업 메뉴에서 복원하세요.',
      ]
        .filter(Boolean)
        .join(' '),
      confirmLabel: '초기화',
      danger: true,
    });
    if (!ok) return;
    error = null;
    notice = null;
    try {
      const t = await api.runWorldReset(instance.id, warn);
      store.tasks = { ...store.tasks, [t.id]: store.tasks[t.id] ?? t };
      taskId = t.id;
    } catch (e) {
      error = describe(e);
    }
  }
</script>

<section class="panel">
  <h2>월드 초기화</h2>
  <p class="desc" title="야생 서버처럼 주기적으로 새 월드가 필요한 서버에 써요. 초기화 전 월드는 항상 백업으로 남아요. 앱(또는 엔진)이 켜져 있어야 예약이 돌아요.">
    정한 날 월드를 새로 만들어요
  </p>

  {#if view && !view.supported}
    <p class="muted small">프록시(Velocity)에는 월드가 없어요. 네트워크의 야생 서버에서 설정하세요.</p>
  {:else if view && draft}
    <form class="form" onsubmit={save}>
      <div class="grid">
        <label class="field">
          <span class="small">주기</span>
          <select bind:value={draft.schedule} disabled={saving}>
            <option value="off">끔 (직접만)</option>
            <option value="weekly">매주</option>
            <option value="monthly">매달</option>
          </select>
        </label>
        {#if draft.schedule === 'weekly'}
          <label class="field">
            <span class="small">간격</span>
            <select bind:value={draft.everyWeeks} disabled={saving}>
              {#each [1, 2, 3, 4] as w (w)}<option value={w}>{w === 1 ? '매주' : `${w}주마다`}</option>{/each}
            </select>
          </label>
          <label class="field">
            <span class="small">요일</span>
            <select bind:value={draft.weekday} disabled={saving}>
              {#each WEEKDAYS as d, i (i)}<option value={i}>{d}요일</option>{/each}
            </select>
          </label>
        {:else if draft.schedule === 'monthly'}
          <label class="field">
            <span class="small">날짜</span>
            <select bind:value={draft.dayOfMonth} disabled={saving}>
              {#each Array.from({ length: 28 }, (_, i) => i + 1) as d (d)}<option value={d}>{d}일</option>{/each}
            </select>
          </label>
        {/if}
        {#if draft.schedule !== 'off'}
          <label class="field">
            <span class="small">시각</span>
            <input type="time" value={time} onchange={(e) => setTime(e.currentTarget.value)} disabled={saving} />
          </label>
        {/if}
      </div>

      <div class="grid">
        <label class="field">
          <span class="small">새 월드의 시드</span>
          <select bind:value={draft.seed} disabled={saving}>
            <option value="random">매번 새 무작위 시드</option>
            <option value="keep">지금 시드 그대로</option>
            <option value="fixed">정한 시드</option>
          </select>
        </label>
        {#if draft.seed === 'fixed'}
          <label class="field">
            <span class="small">시드</span>
            <input bind:value={draft.fixedSeed} maxlength="32" placeholder="예: 20261130" spellcheck="false" disabled={saving} />
          </label>
        {/if}
        <label class="field">
          <span class="small">예전 월드 보관</span>
          <select bind:value={draft.keepOldWorlds} disabled={saving}>
            <option value={0}>남기지 않음 (백업만)</option>
            {#each [1, 2, 3, 4, 5] as n (n)}<option value={n}>최근 {n}개</option>{/each}
          </select>
        </label>
      </div>

      <fieldset>
        <legend class="small">게임 안 예고 (서버가 실행 중일 때)</legend>
        <div class="chips">
          {#each WARN_CHOICES as m (m)}
            <button
              type="button"
              class="chip"
              class:on={draft.warnMinutes.includes(m)}
              aria-pressed={draft.warnMinutes.includes(m)}
              disabled={saving}
              onclick={() => toggleWarn(m)}
            >
              {m >= 60 ? '1시간' : `${m}분`} 전
            </button>
          {/each}
        </div>
        <p class="muted tiny">
          {draft.warnMinutes.length
            ? `가장 이른 예고부터 ${Math.max(...draft.warnMinutes)}분 동안 채팅으로 알린 뒤 초기화해요.`
            : '예고 없이 정한 시각에 바로 초기화해요.'}
        </p>
      </fieldset>

      {#if problem}<p class="problem small">{problem}</p>{/if}
      <div class="actions">
        <button class="primary" type="submit" disabled={saving || !dirty || !!problem}>{saving ? '저장 중…' : '초기화 예약 저장'}</button>
        {#if dirty}
          <button type="button" disabled={saving} onclick={() => view && (draft = toDraft(view))}>되돌리기</button>
        {/if}
      </div>
    </form>

    <dl class="facts small">
      {#if view.nextRunAt}
        <dt>다음 초기화</dt>
        <dd>
          <strong>{when.format(new Date(view.nextRunAt))}</strong>
          {#if lead > 0}<span class="muted"> · {lead}분 전부터 예고</span>{/if}
        </dd>
      {/if}
      {#if view.lastRunAt}
        <dt>마지막</dt>
        <dd>
          {when.format(new Date(view.lastRunAt))} ·
          <span class:fail={view.lastResult === 'failed'}>{RESULT[view.lastResult ?? ''] ?? '-'}</span>
          {#if view.lastSeed}<span class="muted"> · 시드 <code>{view.lastSeed}</code></span>{/if}
        </dd>
      {/if}
      <dt>초기화할 월드</dt>
      <dd>{view.worlds.length ? view.worlds.join(', ') : '아직 월드가 없어요 (처음 시작할 때 만들어져요)'}</dd>
      {#if view.oldWorlds.length}
        <dt>보관 중인 예전 월드</dt>
        <dd>{view.oldWorlds.length}개 <span class="muted">(서버 폴더 옆 <code>world-reset</code>)</span></dd>
      {/if}
    </dl>

    <div class="now">
      <button class="danger-text" disabled={running || saving} onclick={resetNow}>
        {running ? STEP[task?.step ?? ''] ?? '초기화하는 중…' : '지금 초기화'}
      </button>
      {#if serverUp && view.warnMinutes.length > 0}
        <label class="check small">
          <input type="checkbox" bind:checked={warnNow} disabled={running} />
          <span>게임 안에 먼저 알리기 ({Math.max(...view.warnMinutes)}분)</span>
        </label>
      {/if}
    </div>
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
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .panel h2,
  p {
    margin: 0;
  }

  .form {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(150px, 1fr));
    gap: 8px 12px;
  }

  .field {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
  }

  select,
  input:not([type='checkbox']) {
    font: inherit;
    min-height: 36px;
    padding: 6px 10px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--field-border);
    background: var(--field);
    color: var(--text);
    min-width: 0;
  }

  fieldset {
    border: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  legend {
    padding: 0;
    margin-bottom: 4px;
    font-weight: 600;
  }

  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }

  .chip {
    min-height: 30px;
    padding: 3px 12px;
    border-radius: 999px;
    border: 1px solid var(--border);
    background: transparent;
    font-size: 0.84rem;
    color: var(--muted);
  }

  .chip.on {
    border-color: color-mix(in srgb, var(--accent) 55%, transparent);
    background: var(--accent-soft);
    color: var(--accent-ink);
  }

  .tiny {
    font-size: 0.75rem;
  }

  .facts {
    display: grid;
    grid-template-columns: max-content minmax(0, 1fr);
    gap: 4px 14px;
    margin: 4px 0 0;
  }

  .facts dt {
    color: var(--muted);
  }

  .facts dd {
    margin: 0;
    overflow-wrap: anywhere;
  }

  .now {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px 14px;
    padding-top: 8px;
    border-top: 1px solid var(--separator);
  }

  .check {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 10px;
  }

  .fail,
  .problem {
    color: var(--danger);
  }

  .ok {
    color: var(--ok);
  }

  @media (max-width: 720px) {
    select,
    input:not([type='checkbox']),
    .actions button,
    .chip {
      min-height: 44px;
    }

    .facts {
      grid-template-columns: 1fr;
    }
  }
</style>
