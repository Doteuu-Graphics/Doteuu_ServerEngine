<script lang="ts">
  import { api, ApiError, type InstanceSummary } from '../lib/api';
  import { STATUS_LABEL, friendlyError } from '../lib/labels';
  import { store } from '../lib/store.svelte';
  import ConsoleTab from './ConsoleTab.svelte';
  import OverviewTab from './OverviewTab.svelte';

  let { instance }: { instance: InstanceSummary } = $props();

  let tab = $state<'overview' | 'console'>('overview');
  let busy = $state(false);
  let actionError = $state<string | null>(null);

  let active = $derived(['starting', 'running', 'stopping'].includes(instance.status));

  // 보고 있는 것만 구독: 통계는 항상, 콘솔은 콘솔 탭일 때만
  $effect(() => {
    store.watch(instance.id, tab === 'console' ? instance.id : null);
  });

  async function act(action: 'start' | 'stop' | 'restart' | 'kill') {
    if (
      action === 'kill' &&
      !confirm('강제 종료하면 저장되지 않은 월드 변경이 사라질 수 있어요. 계속할까요?')
    ) {
      return;
    }
    busy = true;
    actionError = null;
    try {
      store.upsert(await api[action](instance.id));
    } catch (e) {
      actionError =
        e instanceof ApiError ? `${friendlyError(e.code)} (${e.message})` : '요청을 처리하지 못했어요.';
    } finally {
      busy = false;
    }
  }
</script>

<section class="instance">
  <header>
    <h1>{instance.name}</h1>
    <span class="badge {instance.status}">{STATUS_LABEL[instance.status]}</span>
    <div class="actions">
      {#if active}
        <button onclick={() => act('restart')} disabled={busy || instance.status === 'stopping'}>
          재시작
        </button>
        <button onclick={() => act('stop')} disabled={busy || instance.status === 'stopping'}>
          정지
        </button>
        <button class="danger-text" onclick={() => act('kill')} disabled={busy}>강제 종료</button>
      {:else}
        <button class="primary" onclick={() => act('start')} disabled={busy}>시작</button>
      {/if}
    </div>
  </header>

  {#if actionError}
    <div class="banner danger">{actionError}</div>
  {/if}

  <div class="tabs" role="tablist">
    <button role="tab" aria-selected={tab === 'overview'} class:on={tab === 'overview'} onclick={() => (tab = 'overview')}>
      개요
    </button>
    <button role="tab" aria-selected={tab === 'console'} class:on={tab === 'console'} onclick={() => (tab = 'console')}>
      콘솔
    </button>
  </div>

  <div class="body">
    {#if tab === 'overview'}
      <OverviewTab {instance} />
    {:else}
      <ConsoleTab {instance} />
    {/if}
  </div>
</section>

<style>
  .instance {
    /* 내용만큼 자라고(겹침 방지) 남는 공간은 채운다 */
    flex: 1 0 auto;
    display: flex;
    flex-direction: column;
  }

  header {
    display: flex;
    align-items: center;
    gap: 12px;
    flex-wrap: wrap;
  }

  h1 {
    margin: 0;
    font-size: 1.4rem;
  }

  .actions {
    margin-left: auto;
    display: flex;
    gap: 8px;
  }

  .tabs {
    display: flex;
    gap: 4px;
    margin-top: 16px;
    border-bottom: 1px solid var(--border);
  }

  .tabs button {
    border: none;
    border-bottom: 2px solid transparent;
    border-radius: 0;
    background: transparent;
    color: var(--muted);
    padding: 8px 14px;
  }

  .tabs button.on {
    color: var(--text);
    border-bottom-color: var(--accent);
  }

  .body {
    flex: 1 0 auto;
    display: flex;
    flex-direction: column;
    padding-top: 16px;
  }

  @media (max-width: 720px) {
    .actions {
      margin-left: 0;
      width: 100%;
    }
  }
</style>
