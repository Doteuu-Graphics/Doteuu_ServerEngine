<script lang="ts">
  import { api, ApiError, type InstanceSummary } from '../lib/api';
  import { friendlyError } from '../lib/labels';
  import { store } from '../lib/store.svelte';

  let {
    instance,
    onError,
  }: {
    instance: InstanceSummary;
    onError: (message: string) => void;
  } = $props();

  let busy = $state(false);
  let active = $derived(['starting', 'running', 'stopping'].includes(instance.status));

  async function act() {
    busy = true;
    try {
      store.upsert(await (active ? api.stop(instance.id) : api.start(instance.id)));
    } catch (e) {
      const reason = e instanceof ApiError ? friendlyError(e.code) : '요청을 처리하지 못했어요.';
      onError(`${instance.name}: ${reason}`);
    } finally {
      busy = false;
    }
  }
</script>

<button
  class="small-btn"
  class:primary={!active}
  disabled={busy || instance.status === 'stopping'}
  aria-label={`${instance.name} ${active ? '정지' : '시작'}`}
  onclick={act}
>
  {active ? '정지' : '시작'}
</button>

<style>
  button {
    min-width: 56px;
    min-height: 32px;
  }

  @media (max-width: 720px) {
    button {
      min-height: 44px;
    }
  }
</style>
