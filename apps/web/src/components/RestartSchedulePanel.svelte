<script lang="ts">
  import { untrack } from 'svelte';
  import { api, ApiError, type InstanceSummary, type RestartSchedule, type RestartScheduleView } from '../lib/api';
  import { friendlyError } from '../lib/labels';

  let { instance }: { instance: InstanceSummary } = $props();

  const WEEKDAYS = ['월', '화', '수', '목', '금', '토', '일'];
  const WARN_CHOICES = [30, 15, 10, 5, 3, 1];
  const RESULT: Record<string, string> = { ok: '완료', skipped: '꺼져 있어 건너뜀', failed: '실패' };
  const myOffset = -new Date().getTimezoneOffset();
  const when = new Intl.DateTimeFormat('ko-KR', { month: 'long', day: 'numeric', weekday: 'short', hour: '2-digit', minute: '2-digit', hour12: false });

  let view = $state<RestartScheduleView | null>(null);
  let draft = $state<RestartSchedule | null>(null);
  let saving = $state(false);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);
  let instanceId = $derived(instance.id);

  function toDraft(v: RestartScheduleView): RestartSchedule {
    const shift = v.schedule === 'off' ? 0 : myOffset - v.utcOffsetMinutes;
    let at = v.atMinutes + shift;
    let weekday = v.weekday;
    if (at < 0) {
      at += 1440;
      weekday = (weekday + 6) % 7;
    } else if (at >= 1440) {
      at -= 1440;
      weekday = (weekday + 1) % 7;
    }
    return { schedule: v.schedule, weekday, atMinutes: at, utcOffsetMinutes: myOffset, warnMinutes: [...v.warnMinutes] };
  }

  $effect(() => {
    void instanceId;
    untrack(() => {
      view = null;
      error = null;
      notice = null;
      api
        .restartSchedule(instanceId)
        .then((v) => {
          view = v;
          draft = toDraft(v);
        })
        .catch((e) => (error = e instanceof ApiError ? `${friendlyError(e.code)} (${e.message})` : '불러오지 못했어요.'));
    });
  });

  let dirty = $derived(view && draft ? JSON.stringify(draft) !== JSON.stringify(toDraft(view)) : false);
  let time = $derived(draft ? `${String(Math.floor(draft.atMinutes / 60)).padStart(2, '0')}:${String(draft.atMinutes % 60).padStart(2, '0')}` : '');

  function setTime(value: string) {
    const [h, m] = value.split(':').map(Number);
    if (draft && Number.isFinite(h) && Number.isFinite(m)) draft.atMinutes = h * 60 + m;
  }

  function toggleWarn(m: number) {
    if (!draft) return;
    draft.warnMinutes = draft.warnMinutes.includes(m) ? draft.warnMinutes.filter((x) => x !== m) : [...draft.warnMinutes, m].sort((a, b) => b - a);
  }

  async function save(event: SubmitEvent) {
    event.preventDefault();
    if (!draft || !dirty) return;
    saving = true;
    error = null;
    notice = null;
    try {
      view = await api.updateRestartSchedule(instanceId, { ...draft, utcOffsetMinutes: myOffset });
      draft = toDraft(view);
      notice = '저장했어요.';
    } catch (e) {
      error = e instanceof ApiError ? `${friendlyError(e.code)} (${e.message})` : '저장하지 못했어요.';
    } finally {
      saving = false;
    }
  }
</script>

<form class="panel" onsubmit={save}>
  <h2>예약 재시작</h2>
  <p class="desc" title="오래 켜 둔 서버는 메모리가 늘어나요. 서버가 실행 중일 때만 다시 시작하고, 꺼져 있으면 건너뛰어요. 앱(또는 엔진)이 켜져 있어야 돌아요.">
    정한 시각에 알리고 다시 시작해요
  </p>
  {#if draft && view}
    <div class="row">
      <select bind:value={draft.schedule} disabled={saving} aria-label="주기">
        <option value="off">끔</option>
        <option value="daily">매일</option>
        <option value="weekly">매주</option>
      </select>
      {#if draft.schedule === 'weekly'}
        <select bind:value={draft.weekday} disabled={saving} aria-label="요일">
          {#each WEEKDAYS as d, i (i)}<option value={i}>{d}요일</option>{/each}
        </select>
      {/if}
      {#if draft.schedule !== 'off'}
        <input type="time" value={time} onchange={(e) => setTime(e.currentTarget.value)} disabled={saving} aria-label="시각" />
      {/if}
    </div>
    {#if draft.schedule !== 'off'}
      <div class="chips" role="group" aria-label="게임 안 예고">
        <span class="small muted">예고</span>
        {#each WARN_CHOICES as m (m)}
          <button type="button" class="chip" class:on={draft.warnMinutes.includes(m)} aria-pressed={draft.warnMinutes.includes(m)} disabled={saving} onclick={() => toggleWarn(m)}>{m}분 전</button>
        {/each}
      </div>
    {/if}
    <p class="small status">
      {#if view.nextRunAt}<span>다음: <strong>{when.format(new Date(view.nextRunAt))}</strong></span>{/if}
      {#if view.lastRunAt}<span class="muted">마지막: {when.format(new Date(view.lastRunAt))} · {RESULT[view.lastResult ?? ''] ?? '-'}</span>{/if}
    </p>
    <div class="actions">
      <button class="primary" type="submit" disabled={saving || !dirty}>{saving ? '저장 중…' : '저장'}</button>
      {#if dirty}<button type="button" disabled={saving} onclick={() => view && (draft = toDraft(view))}>되돌리기</button>{/if}
    </div>
  {:else if !error}
    <p class="muted small">불러오는 중…</p>
  {/if}
  {#if error}<p class="problem small" role="alert">{error}</p>{:else if notice}<p class="ok small" role="status">{notice}</p>{/if}
</form>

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

  .row,
  .chips,
  .status,
  .actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px 12px;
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

  .problem {
    color: var(--danger);
  }

  .ok {
    color: var(--ok);
  }

  @media (max-width: 720px) {
    select,
    input,
    .chip,
    .actions button {
      min-height: 44px;
    }
  }
</style>
