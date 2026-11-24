<script lang="ts">
  import { confirmState } from '../lib/confirm.svelte';

  let dialog = $state<HTMLDialogElement | null>(null);
  let pending = $derived(confirmState.current);

  $effect(() => {
    if (!dialog) return;
    if (pending && !dialog.open) dialog.showModal();
    else if (!pending && dialog.open) dialog.close();
  });
</script>

<!-- Esc로 닫으면 cancel 이벤트가 온다 -->
<dialog
  bind:this={dialog}
  aria-labelledby="confirm-title"
  oncancel={(e) => {
    e.preventDefault();
    confirmState.answer(false);
  }}
>
  {#if pending}
    <h2 id="confirm-title">{pending.title}</h2>
    {#if pending.message}<p>{pending.message}</p>{/if}
    <div class="actions">
      <button type="button" onclick={() => confirmState.answer(false)}>{pending.cancelLabel ?? '취소'}</button>
      <button
        type="button"
        class="primary"
        class:danger={pending.danger}
        onclick={() => confirmState.answer(true)}
      >
        {pending.confirmLabel ?? '확인'}
      </button>
    </div>
  {/if}
</dialog>

<style>
  dialog {
    width: min(420px, calc(100vw - 32px));
    padding: 22px 22px 18px;
    border: none;
    border-radius: var(--radius-lg);
    background: var(--surface);
    color: var(--text);
    box-shadow: var(--shadow-float);
  }

  dialog::backdrop {
    background: rgba(10, 14, 12, 0.35);
  }

  h2 {
    margin: 0 0 8px;
    font-size: 1.05rem;
  }

  p {
    margin: 0;
    color: var(--muted);
    font-size: 0.92rem;
    line-height: 1.55;
    white-space: pre-line;
  }

  .actions {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 18px;
  }

  .primary.danger {
    background: var(--danger);
    border-color: var(--danger);
  }

  .primary.danger:hover:not(:disabled) {
    background: var(--danger);
    filter: brightness(0.94);
  }
</style>
