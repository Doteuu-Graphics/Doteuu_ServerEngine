<script lang="ts">
  // 개요 화면의 네트워크 카드 (M6-d): 구성원과 한꺼번에 시작·정지
  import { api, ApiError, type InstanceSummary } from '../lib/api';
  import { STATUS_LABEL, friendlyError } from '../lib/labels';
  import { href } from '../lib/router.svelte';
  import { store } from '../lib/store.svelte';

  let { instance }: { instance: InstanceSummary } = $props();

  let busy = $state(false);
  let error = $state<string | null>(null);

  let network = $derived(instance.network!);
  let members = $derived(
    store.instances
      .filter((i) => i.network?.id === network.id)
      .sort((a, b) => (a.network?.role === 'proxy' ? -1 : b.network?.role === 'proxy' ? 1 : a.id.localeCompare(b.id))),
  );
  let anyActive = $derived(members.some((m) => ['starting', 'running', 'stopping'].includes(m.status)));

  async function act(kind: 'start' | 'stop') {
    busy = true;
    error = null;
    try {
      if (kind === 'start') await api.startNetwork(network.id);
      else await api.stopNetwork(network.id);
      await store.load();
    } catch (e) {
      error = e instanceof ApiError ? `${friendlyError(e.code)} (${e.message})` : '요청을 처리하지 못했어요.';
    } finally {
      busy = false;
    }
  }
</script>

<section class="panel">
  <h2>네트워크 · {network.name}</h2>
  <ul>
    {#each members as m (m.id)}
      <li class:me={m.id === instance.id}>
        <a href={href.server(m.id, 'overview')}>{m.name}</a>
        <span class="muted small">{m.network?.role === 'proxy' ? '프록시' : `서버 · ${m.network?.key}`}</span>
        <span class="small status {m.status}">{STATUS_LABEL[m.status]}</span>
      </li>
    {/each}
  </ul>
  <div class="actions">
    <button class="primary" disabled={busy} onclick={() => act('start')}>모두 시작</button>
    <button disabled={busy || !anyActive} onclick={() => act('stop')}>모두 정지</button>
  </div>
  <p class="muted small">시작은 서버들 다음에 프록시, 정지는 프록시 다음에 서버들 순서로 해요.</p>
  {#if error}
    <p class="small danger-text" role="alert">{error}</p>
  {/if}
</section>

<style>
  ul {
    list-style: none;
    padding: 0;
    margin: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  li {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto auto;
    gap: 10px;
    align-items: center;
    padding: 4px 6px;
    border-radius: var(--radius-sm);
  }

  li.me {
    background: var(--accent-soft);
  }

  .status.running {
    color: var(--accent-ink);
  }

  .actions {
    display: flex;
    gap: 8px;
  }
</style>
