<script lang="ts">
  import { api, ApiError, type InstanceSummary, type RecoveryStatus } from '../lib/api';
  import { friendlyError } from '../lib/labels';
  import { href } from '../lib/router.svelte';
  import { store } from '../lib/store.svelte';

  let { instance, recovery }: { instance: InstanceSummary; recovery: RecoveryStatus } = $props();

  let now = $state(Date.now());
  let busy = $state(false);
  let error = $state<string | null>(null);

  let waiting = $derived(recovery.state === 'waiting');
  let seconds = $derived(
    recovery.retryAt ? Math.max(0, Math.ceil((Date.parse(recovery.retryAt) - now) / 1000)) : 0,
  );

  // 대기 중일 때만 남은 시간을 갱신한다
  $effect(() => {
    if (!waiting) return;
    now = Date.now();
    const timer = setInterval(() => (now = Date.now()), 1000);
    return () => clearInterval(timer);
  });

  async function run(action: () => Promise<unknown>) {
    busy = true;
    error = null;
    try {
      await action();
    } catch (e) {
      error = e instanceof ApiError ? `${friendlyError(e.code)} (${e.message})` : '요청을 처리하지 못했어요.';
    } finally {
      busy = false;
    }
  }

  const startNow = () => run(async () => store.upsert(await api.start(instance.id)));
  const cancel = () => run(() => api.cancelRecovery(instance.id));
</script>

<section class="recovery" class:gave-up={!waiting} role={waiting ? 'status' : 'alert'}>
  <div class="head">
    <div class="text">
      {#if waiting}
        <strong>서버가 비정상 종료돼 다시 시작할게요</strong>
        <p class="muted small">
          {seconds > 0 ? `${seconds}초 뒤` : '곧'} 다시 시작해요 ({recovery.attempt}/{recovery.maxAttempts}회)
        </p>
      {:else}
        <strong>자동 재시작을 멈췄어요</strong>
        <p class="muted small">
          {recovery.attempt}회 다시 시작했지만 계속 종료됐어요. 아래 로그로 원인을 확인해 주세요.
        </p>
      {/if}
    </div>
    <div class="buttons">
      <button class="primary" disabled={busy} onclick={startNow}>{waiting ? '지금 시작' : '다시 시작'}</button>
      <button disabled={busy} onclick={cancel}>{waiting ? '취소' : '닫기'}</button>
    </div>
  </div>

  {#if error}
    <p class="problem small" role="alert">{error}</p>
  {/if}

  {#if !waiting}
    {#if recovery.lastLines.length}
      <details open>
        <summary class="small">마지막 서버 로그</summary>
        <pre>{recovery.lastLines.join('\n')}</pre>
      </details>
    {/if}
    <a class="small" href={href.server(instance.id, 'console')}>콘솔 전체 보기</a>
  {/if}
</section>

<style>
  .recovery {
    flex: none;
    display: flex;
    flex-direction: column;
    gap: 8px;
    margin-top: 12px;
    padding: 12px 16px;
    background: var(--surface);
    border: 1px solid var(--warn);
    border-radius: var(--radius);
  }

  .recovery.gave-up {
    border-color: var(--danger);
  }

  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
  }

  .text {
    min-width: 0;
  }

  p {
    margin: 2px 0 0;
  }

  .buttons {
    display: flex;
    gap: 8px;
    flex: none;
  }

  .problem {
    color: var(--danger);
    overflow-wrap: anywhere;
  }

  summary {
    cursor: pointer;
    color: var(--muted);
  }

  /* 콘솔과 같이 두 테마 모두 어두운 배경 */
  pre {
    margin: 6px 0 0;
    padding: 8px 10px;
    max-height: 220px;
    overflow: auto;
    border-radius: var(--radius-sm);
    background: #0d0f14;
    color: #d7dce5;
    font-size: 0.75rem;
    line-height: 1.5;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }

  a {
    color: var(--accent);
    align-self: flex-start;
  }

  @media (max-width: 720px) {
    .recovery {
      margin-top: 0;
      margin-bottom: 12px;
    }

    .head {
      flex-direction: column;
      align-items: stretch;
    }

    .buttons button {
      flex: 1;
      min-height: 44px;
    }
  }
</style>
