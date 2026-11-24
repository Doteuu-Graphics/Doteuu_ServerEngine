<script lang="ts">
  import { BAN_DURATIONS } from '../lib/playerLabels';

  let {
    target,
    busy,
    disabled = false,
    onSubmit,
  }: {
    /** 확인 문구에 보여 줄 대상 이름 */
    target: string;
    busy: boolean;
    disabled?: boolean;
    onSubmit: (minutes: number | null, reason: string) => Promise<boolean>;
  } = $props();

  let minutes = $state<number | null>(null);
  let reason = $state('');
  let confirming = $state(false);

  let durationLabel = $derived(BAN_DURATIONS.find((d) => d.minutes === minutes)?.label ?? '');

  function ask(event: SubmitEvent) {
    event.preventDefault();
    if (!disabled) confirming = true;
  }

  async function submit() {
    if (await onSubmit(minutes, reason.trim())) reason = '';
    confirming = false;
  }
</script>

<form onsubmit={ask}>
  <div class="row">
    <label class="field short">
      <span>기간</span>
      <select bind:value={minutes} disabled={busy}>
        {#each BAN_DURATIONS as option (option.label)}
          <option value={option.minutes}>{option.label}</option>
        {/each}
      </select>
    </label>
    <label class="field grow">
      <span>사유 (플레이어에게 표시)</span>
      <input bind:value={reason} maxlength="100" placeholder="선택 입력" autocomplete="off" disabled={busy} />
    </label>
  </div>
  {#if confirming}
    <p class="small" role="alert">
      <strong>{target}</strong> 님을 {durationLabel === '영구' ? '영구히' : `${durationLabel} 동안`} 밴할까요? 접속 중이면 바로 내보내고 허용 목록에서도 빼요.
    </p>
    <div class="row end">
      <button type="button" disabled={busy} onclick={() => (confirming = false)}>취소</button>
      <button type="button" class="danger-btn" disabled={busy} onclick={submit}>{busy ? '적용 중…' : '밴'}</button>
    </div>
  {:else}
    <div class="row end">
      <button type="submit" class="danger-outline" disabled={busy || disabled}>밴하기</button>
    </div>
  {/if}
</form>

<style>
  form {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .row {
    display: flex;
    align-items: flex-end;
    gap: 8px;
  }

  .row.end {
    justify-content: flex-end;
  }

  .field {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
    font-size: 0.78rem;
    color: var(--muted);
  }

  .short {
    flex: 0 0 104px;
  }

  .grow {
    flex: 1;
  }

  input,
  select {
    font: inherit;
    font-size: 0.9rem;
    width: 100%;
    min-width: 0;
    min-height: 38px;
    padding: 6px 8px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--field-border);
    background: var(--field);
    color: var(--text);
  }

  button {
    min-height: 38px;
    white-space: nowrap;
  }

  .danger-outline {
    color: var(--danger);
    border-color: var(--danger);
  }

  .danger-btn {
    background: var(--danger);
    border-color: var(--danger);
    color: var(--surface);
    font-weight: 600;
  }

  .danger-btn:hover:not(:disabled) {
    background: var(--danger);
    filter: brightness(1.08);
  }

  @media (max-width: 720px) {
    input,
    select,
    button {
      min-height: 44px;
    }

    .row.end > button {
      flex: 1;
    }
  }
</style>
