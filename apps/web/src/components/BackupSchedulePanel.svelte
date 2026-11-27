<script lang="ts">
  import { untrack } from 'svelte';
  import { api, ApiError, type BackupSchedule, type BackupScheduleView } from '../lib/api';
  import { friendlyError } from '../lib/labels';

  let {
    instanceId,
    schedule,
    canExcludeSoftware,
    onsaved,
  }: {
    instanceId: string;
    schedule: BackupScheduleView;
    canExcludeSoftware: boolean;
    onsaved: (view: BackupScheduleView) => void;
  } = $props();

  const EVERY = [1, 2, 3, 4, 6, 8, 12, 24];
  const WEEKDAYS = ['월', '화', '수', '목', '금', '토', '일'];
  const RESULT: Record<string, string> = { ok: '완료', skipped: '바뀐 것이 없어 건너뜀', failed: '실패' };

  /** 이 화면의 시간대 (분). 매일·매주 시각은 이 시간대로 저장한다. */
  const myOffset = -new Date().getTimezoneOffset();

  // 처음 값만 쓰고, 이후 바뀌면 아래 효과가 맞춘다
  let draft = $state<BackupSchedule>(untrack(() => toDraft(schedule)));
  let saving = $state(false);
  let error = $state<string | null>(null);
  let saved = $state(false);

  // 서버가 바뀌거나 저장된 값이 새로 오면 입력을 맞춘다
  $effect(() => {
    draft = toDraft(schedule);
  });

  function toDraft(v: BackupScheduleView): BackupSchedule {
    // 다른 시간대에서 저장한 시각은 이 화면의 시간대로 옮겨 보여 준다
    const shift = v.schedule === 'daily' || v.schedule === 'weekly' ? myOffset - v.utcOffsetMinutes : 0;
    let at = v.atMinutes + shift;
    let weekday = v.weekday;
    if (at < 0) {
      at += 1440;
      weekday = (weekday + 6) % 7;
    } else if (at >= 1440) {
      at -= 1440;
      weekday = (weekday + 1) % 7;
    }
    return {
      schedule: v.schedule,
      everyHours: v.everyHours,
      atMinutes: at,
      weekday,
      utcOffsetMinutes: myOffset,
      keepLast: v.keepLast,
      keepDaily: v.keepDaily,
      keepWeekly: v.keepWeekly,
      skipUnchanged: v.skipUnchanged,
      catchUp: v.catchUp,
      includeServerSoftware: v.includeServerSoftware,
      cloudUpload: v.cloudUpload,
      cloudKeepLast: v.cloudKeepLast,
    };
  }

  let dirty = $derived(JSON.stringify(draft) !== JSON.stringify(toDraft(schedule)));
  let time = $derived(
    `${String(Math.floor(draft.atMinutes / 60)).padStart(2, '0')}:${String(draft.atMinutes % 60).padStart(2, '0')}`,
  );
  let problem = $derived(
    !Number.isInteger(draft.keepLast) || draft.keepLast < 1 || draft.keepLast > 100
      ? '최근 백업은 1~100개 사이로 정해 주세요.'
      : !Number.isInteger(draft.keepDaily) || draft.keepDaily < 0 || draft.keepDaily > 60
        ? '날마다 남길 날 수는 0~60 사이로 정해 주세요.'
        : !Number.isInteger(draft.keepWeekly) || draft.keepWeekly < 0 || draft.keepWeekly > 52
          ? '주마다 남길 주 수는 0~52 사이로 정해 주세요.'
          : !Number.isInteger(draft.cloudKeepLast) || draft.cloudKeepLast < 1 || draft.cloudKeepLast > 100
            ? 'Drive에 남길 백업은 1~100개 사이로 정해 주세요.'
            : null,
  );

  const when = new Intl.DateTimeFormat('ko-KR', {
    month: 'long',
    day: 'numeric',
    weekday: 'short',
    hour: '2-digit',
    minute: '2-digit',
    hour12: false,
  });

  function setTime(value: string) {
    const [h, m] = value.split(':').map(Number);
    if (Number.isFinite(h) && Number.isFinite(m)) draft.atMinutes = h * 60 + m;
  }

  async function save(event: SubmitEvent) {
    event.preventDefault();
    if (problem || !dirty) return;
    saving = true;
    error = null;
    saved = false;
    try {
      const view = await api.updateBackupSchedule(instanceId, { ...draft, utcOffsetMinutes: myOffset });
      onsaved(view);
      saved = true;
    } catch (e) {
      error = e instanceof ApiError ? `${friendlyError(e.code)} (${e.message})` : '저장하지 못했어요.';
    } finally {
      saving = false;
    }
  }
</script>

<form class="panel" onsubmit={save}>
  <h2>자동 백업</h2>
  <p class="muted small">정한 주기마다 백업하고, 오래된 자동 백업은 아래 보관 규칙대로 지워요. 직접 만든 백업은 지우지 않아요.</p>

  <div class="grid">
    <label class="field">
      <span class="small">주기</span>
      <select bind:value={draft.schedule} disabled={saving}>
        <option value="off">끔</option>
        <option value="hourly">몇 시간마다</option>
        <option value="daily">매일</option>
        <option value="weekly">매주</option>
      </select>
    </label>
    {#if draft.schedule === 'hourly'}
      <label class="field">
        <span class="small">간격</span>
        <select bind:value={draft.everyHours} disabled={saving}>
          {#each EVERY as h (h)}<option value={h}>{h}시간마다</option>{/each}
        </select>
      </label>
    {:else if draft.schedule === 'daily' || draft.schedule === 'weekly'}
      {#if draft.schedule === 'weekly'}
        <label class="field">
          <span class="small">요일</span>
          <select bind:value={draft.weekday} disabled={saving}>
            {#each WEEKDAYS as d, i (i)}<option value={i}>{d}요일</option>{/each}
          </select>
        </label>
      {/if}
      <label class="field">
        <span class="small">시각</span>
        <input type="time" value={time} onchange={(e) => setTime(e.currentTarget.value)} disabled={saving} />
      </label>
    {/if}
  </div>

  {#if draft.schedule !== 'off'}
    <fieldset>
      <legend class="small">보관 규칙 (자동 백업만)</legend>
      <div class="grid">
        <label class="field">
          <span class="small">최근 백업</span>
          <span class="unit"><input type="number" min="1" max="100" bind:value={draft.keepLast} disabled={saving} />개</span>
        </label>
        <label class="field">
          <span class="small">그 밖에 날마다 하나씩</span>
          <span class="unit"><input type="number" min="0" max="60" bind:value={draft.keepDaily} disabled={saving} />일</span>
        </label>
        <label class="field">
          <span class="small">그 밖에 주마다 하나씩</span>
          <span class="unit"><input type="number" min="0" max="52" bind:value={draft.keepWeekly} disabled={saving} />주</span>
        </label>
      </div>
    </fieldset>

    <label class="check">
      <input type="checkbox" bind:checked={draft.skipUnchanged} disabled={saving} />
      <span>바뀐 것이 없으면 건너뛰기 <span class="muted">(지난 자동 백업 뒤 접속한 사람도 없고 월드 파일도 그대로일 때)</span></span>
    </label>
    <label class="check">
      <input type="checkbox" bind:checked={draft.catchUp} disabled={saving} />
      <span>앱이 꺼져 있어 놓친 백업은 다음에 켤 때 한 번 실행</span>
    </label>
    <label class="check">
      <input type="checkbox" bind:checked={draft.cloudUpload} disabled={saving} />
      <span>Google Drive에도 올리기 <span class="muted">(암호화, 설정 › 외부 서비스에서 연결·백업 암호 필요)</span></span>
    </label>
    {#if draft.cloudUpload}
      <label class="field inline">
        <span class="small">Drive에 남길 자동 백업</span>
        <span class="unit"><input type="number" min="1" max="100" bind:value={draft.cloudKeepLast} disabled={saving} />개</span>
      </label>
    {/if}
    {#if canExcludeSoftware}
      <label class="check">
        <input type="checkbox" bind:checked={draft.includeServerSoftware} disabled={saving} />
        <span>서버 프로그램도 넣기 <span class="muted">(백업마다 약 200MB 커져요)</span></span>
      </label>
    {/if}
  {/if}

  {#if schedule.schedule !== 'off' || schedule.lastRunAt}
    <p class="small status">
      {#if schedule.nextRunAt}<span>다음 자동 백업: <strong>{when.format(new Date(schedule.nextRunAt))}</strong></span>{/if}
      {#if schedule.lastRunAt}
        <span class="muted">
          마지막: {when.format(new Date(schedule.lastRunAt))} · <span class:fail={schedule.lastResult === 'failed'}>{RESULT[schedule.lastResult ?? ''] ?? '-'}</span>
        </span>
      {/if}
    </p>
  {/if}
  <p class="muted small">앱(또는 엔진)이 켜져 있어야 자동 백업이 돌아요.</p>

  {#if problem}
    <p class="problem small">{problem}</p>
  {/if}
  {#if error}
    <p class="problem small" role="alert">{error}</p>
  {:else if saved && !dirty}
    <p class="ok small" role="status">저장했어요.</p>
  {/if}
  <div class="actions">
    <button class="primary" type="submit" disabled={saving || !dirty || !!problem}>{saving ? '저장 중…' : '자동 백업 저장'}</button>
    {#if dirty}
      <button type="button" disabled={saving} onclick={() => (draft = toDraft(schedule))}>되돌리기</button>
    {/if}
  </div>
</form>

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

  .unit {
    display: flex;
    align-items: center;
    gap: 6px;
  }

  .unit input {
    width: 5.5em;
  }

  fieldset {
    border: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  legend {
    padding: 0;
    margin-bottom: 4px;
    font-weight: 600;
  }

  .check {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 32px;
  }

  .status {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 14px;
  }

  .fail,
  .problem {
    color: var(--danger);
  }

  .ok {
    color: var(--ok);
  }

  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 10px;
  }

  @media (max-width: 720px) {
    .check {
      min-height: 44px;
    }

    select,
    input:not([type='checkbox']),
    .actions button {
      min-height: 44px;
    }

    .actions button {
      flex: 1;
    }
  }
</style>
