<script lang="ts">
  import AppSettings from './components/AppSettings.svelte';
  import ConfirmDialog from './components/ConfirmDialog.svelte';
  import UpdateDialog from './components/UpdateDialog.svelte';
  import CreateWizard from './components/CreateWizard.svelte';
  import Dashboard from './components/Dashboard.svelte';
  import InstanceView from './components/InstanceView.svelte';
  import ServerList from './components/ServerList.svelte';
  import Sidebar from './components/Sidebar.svelte';
  import TopBar from './components/TopBar.svelte';
  import { href, router } from './lib/router.svelte';
  import { store } from './lib/store.svelte';

  let content = $state<HTMLElement | null>(null);
  let route = $derived(router.route);
  let instance = $derived(route.page === 'server' ? store.instance(route.id) : null);

  // 서버 상세를 보지 않을 때는 서버별 통계·콘솔 구독 해제
  $effect(() => {
    if (route.page !== 'server' || !instance) store.watch(null, null);
  });

  // 다른 화면으로 가면 맨 위부터 보여 준다
  $effect(() => {
    void route;
    if (content) content.scrollTop = 0;
  });

  store.load();
</script>

<div class="app">
<TopBar {route} />
<div class="layout">
  <Sidebar {route} {instance} />

  <main class="content" bind:this={content}>
    {#if store.error}
      <div class="banner danger">{store.error}</div>
    {/if}
    {#if store.flash}
      <div class="flash" role="status">
        <div>
          <p>{store.flash.text}</p>
          {#if store.flash.path}
            <code>{store.flash.path}</code>
          {/if}
        </div>
        <button class="small-btn" onclick={() => (store.flash = null)}>닫기</button>
      </div>
    {/if}

    {#if route.page === 'dashboard'}
      <Dashboard />
    {:else if route.page === 'servers'}
      <ServerList />
    {:else if route.page === 'create'}
      <CreateWizard
        onDone={(id) => router.go(href.server(id))}
        onCancel={() => router.go(href.servers)}
      />
    {:else if route.page === 'settings'}
      <AppSettings section={route.section} />
    {:else if instance}
      {#key instance.id}
        <InstanceView {instance} section={route.section} />
      {/key}
    {:else if store.info}
      <section class="missing">
        <h1>서버를 찾을 수 없어요</h1>
        <p class="muted">삭제되었거나 주소가 잘못됐어요.</p>
        <a class="button" href={href.servers}>서버 목록으로</a>
      </section>
    {:else if !store.error}
      <p class="muted">엔진에 연결하는 중…</p>
    {/if}
  </main>
</div>
</div>

<UpdateDialog />
<ConfirmDialog />

<style>
  .app {
    display: flex;
    flex-direction: column;
    height: 100%;
  }

  .layout {
    flex: 1;
    min-height: 0;
    display: grid;
    grid-template-columns: 240px minmax(0, 1fr);
    gap: 14px;
    padding: 0 14px 14px;
  }

  .content {
    display: flex;
    flex-direction: column;
    padding: 6px 18px 28px 6px;
    min-width: 0;
    min-height: 0;
    overflow: auto;
  }

  .flash {
    flex: none;
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: 12px;
    margin-bottom: 12px;
    padding: 12px 16px;
    border-radius: var(--radius-sm);
    background: var(--ok-soft);
  }

  .flash div {
    min-width: 0;
  }

  .flash p {
    margin: 0 0 2px;
  }

  .flash code {
    font-size: 0.8rem;
    overflow-wrap: anywhere;
  }

  .flash button {
    flex: none;
  }

  .missing h1 {
    margin: 0 0 4px;
    font-size: 1.4rem;
  }

  @media (max-width: 720px) {
    .layout {
      grid-template-columns: minmax(0, 1fr);
      grid-template-rows: auto minmax(0, 1fr);
      gap: 8px;
      padding: 0 8px 8px;
    }

    .content {
      padding: 12px 16px 16px;
    }
  }
</style>
