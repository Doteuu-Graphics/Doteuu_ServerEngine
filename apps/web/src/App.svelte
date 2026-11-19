<script lang="ts">
  import CreateWizard from './components/CreateWizard.svelte';
  import InstanceView from './components/InstanceView.svelte';
  import Sidebar from './components/Sidebar.svelte';
  import { formatBytes } from './lib/api';
  import { MODE_LABEL } from './lib/labels';
  import { store } from './lib/store.svelte';

  let selectedId = $state<string | null>(null);
  let creating = $state(false);

  let selected = $derived(store.instance(selectedId) ?? store.instances[0] ?? null);
  // 서버가 하나도 없으면 바로 만들기 화면
  let showWizard = $derived(creating || (store.info !== null && store.instances.length === 0));

  // 아무것도 보지 않을 때는 통계·콘솔 구독 해제
  $effect(() => {
    if (showWizard || !selected) store.watch(null, null);
  });

  store.load();
</script>

<div class="layout">
  <Sidebar
    selectedId={selected?.id ?? null}
    creating={showWizard}
    onSelect={(id) => {
      selectedId = id;
      creating = false;
    }}
    onCreate={() => (creating = true)}
  />

  <main class="content">
    {#if store.error}
      <div class="banner danger">{store.error}</div>
    {/if}

    {#if showWizard}
      <CreateWizard
        onDone={(id) => {
          selectedId = id;
          creating = false;
        }}
        onCancel={store.instances.length > 0 ? () => (creating = false) : null}
      />
    {:else if selected}
      {#key selected.id}
        <InstanceView instance={selected} />
      {/key}
    {:else if !store.error}
      <p class="muted">엔진에 연결하는 중…</p>
    {/if}

    <footer class="muted small">
      {#if store.host}
        <span>이 기기 CPU {store.host.cpuPercent.toFixed(0)}% · 메모리 {formatBytes(store.host.memoryUsedBytes)} / {formatBytes(store.host.memoryTotalBytes)}</span>
      {/if}
      {#if store.info}
        <span>{store.info.name} v{store.info.version} · {MODE_LABEL[store.info.dataRootMode]}</span>
        <span class="path" title={store.info.dataRoot}>{store.info.dataRoot}</span>
      {/if}
    </footer>
  </main>
</div>

<style>
  .layout {
    display: grid;
    grid-template-columns: 240px 1fr;
    height: 100%;
  }

  .content {
    display: flex;
    flex-direction: column;
    padding: 24px;
    min-width: 0;
    min-height: 0;
    overflow: auto;
  }

  footer {
    display: flex;
    justify-content: flex-end;
    flex-wrap: wrap;
    gap: 4px 16px;
    min-width: 0;
    padding-top: 16px;
    margin-top: auto;
  }

  .path {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: 40ch;
  }

  @media (max-width: 720px) {
    .layout {
      grid-template-columns: 1fr;
      grid-template-rows: auto 1fr;
    }

    .content {
      padding: 16px;
    }

    .path {
      display: none;
    }

    footer {
      justify-content: flex-start;
    }
  }
</style>
