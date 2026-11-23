<script lang="ts">
  import { formatBytes, type InstanceSummary } from '../lib/api';
  import { STATUS_LABEL } from '../lib/labels';
  import { SERVER_MENU, SETTINGS_MENU, href, router, type Route } from '../lib/router.svelte';
  import { store } from '../lib/store.svelte';
  import Icon from './Icon.svelte';

  let { route, instance }: { route: Route; instance: InstanceSummary | null } = $props();

  let mode = $derived(
    route.page === 'server' ? 'server' : route.page === 'settings' ? 'settings' : 'main',
  );
  let exitHref = $derived(mode === 'server' ? href.servers : router.settingsExit);
  let liveLabel = $derived(store.live ? '실시간 연결됨' : '연결 끊김, 다시 연결하는 중');

  type Item = { key: string; label: string; icon: string; target: string; on: boolean };

  let items = $derived.by<Item[]>(() => {
    const r = route;
    if (r.page === 'server') {
      return SERVER_MENU.map((m) => ({
        key: m.id,
        label: m.label,
        icon: m.icon,
        target: href.server(r.id, m.id),
        on: r.section === m.id,
      }));
    }
    if (r.page === 'settings') {
      return SETTINGS_MENU.map((m) => ({
        key: m.id,
        label: m.label,
        icon: m.icon,
        target: href.settings(m.id),
        on: r.section === m.id,
      }));
    }
    return [
      { key: 'dashboard', label: '대시보드', icon: 'dashboard', target: href.dashboard, on: r.page === 'dashboard' },
      { key: 'servers', label: '서버', icon: 'server', target: href.servers, on: r.page === 'servers' || r.page === 'create' },
    ];
  });

  let navEl = $state<HTMLElement | null>(null);

  // 휴대폰의 가로 메뉴에서 현재 메뉴가 잘리지 않게 한다
  $effect(() => {
    void items;
    if (!navEl || navEl.scrollWidth <= navEl.clientWidth) return;
    const current = navEl.querySelector('.item.on');
    if (!current) return;
    const item = current.getBoundingClientRect();
    const box = navEl.getBoundingClientRect();
    if (item.left < box.left) navEl.scrollLeft -= box.left - item.left + 8;
    else if (item.right > box.right) navEl.scrollLeft += item.right - box.right + 8;
  });
</script>

<aside class="sidebar {mode}">
  <div class="top">
    {#if mode === 'main'}
      <div class="brand">
        <span class="dot"></span>
        <span>도트 서버 엔진</span>
      </div>
    {:else}
      <a class="exit" href={exitHref}>
        <Icon name="back" />
        <span>나가기</span>
      </a>
    {/if}
    <span class="live" class:on={store.live} title={liveLabel} role="img" aria-label={liveLabel}></span>
    {#if mode === 'server'}
      <div class="context">
        <strong title={instance?.name}>{instance?.name ?? '서버'}</strong>
        {#if instance}
          <span class="badge {instance.status}">{STATUS_LABEL[instance.status]}</span>
        {/if}
      </div>
    {:else if mode === 'settings'}
      <div class="context"><strong>설정</strong></div>
    {/if}
  </div>

  <nav bind:this={navEl} aria-label={mode === 'server' ? '서버 메뉴' : mode === 'settings' ? '설정 메뉴' : '주 메뉴'}>
    {#each items as item (item.key)}
      <a class="item" class:on={item.on} href={item.target} aria-current={item.on ? 'page' : undefined}>
        <Icon name={item.icon} />
        <span>{item.label}</span>
      </a>
    {/each}
  </nav>

  {#if mode === 'main'}
    <div class="bottom">
      <a class="item" href={href.settings()}>
        <Icon name="settings" />
        <span>설정</span>
      </a>
      {#if store.host}
        <p class="muted small host">
          이 기기 CPU {store.host.cpuPercent.toFixed(0)}% · 메모리 {formatBytes(store.host.memoryUsedBytes)}
        </p>
      {/if}
    </div>
  {/if}
</aside>

<style>
  .sidebar {
    display: flex;
    flex-direction: column;
    gap: 16px;
    padding: 16px 12px;
    background: var(--surface);
    border-right: 1px solid var(--border);
    min-width: 0;
    min-height: 0;
  }

  .top {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    min-height: 36px;
    padding: 0 4px;
  }

  .brand {
    display: flex;
    align-items: center;
    gap: 10px;
    font-weight: 700;
    font-size: 1.05rem;
    white-space: nowrap;
    min-width: 0;
  }

  .dot {
    width: 14px;
    height: 14px;
    border-radius: 4px;
    background: var(--accent);
    flex: none;
  }

  .exit {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    min-height: 36px;
    padding: 4px 10px 4px 6px;
    margin-left: -4px;
    border-radius: 8px;
    color: var(--muted);
    text-decoration: none;
    font-weight: 600;
    white-space: nowrap;
  }

  .exit:hover {
    background: var(--surface-2);
    color: var(--text);
  }

  .live {
    margin-left: auto;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--danger);
    flex: none;
  }

  .live.on {
    background: var(--ok);
  }

  .context {
    flex: 1 0 100%;
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 4px;
    min-width: 0;
    margin-top: 6px;
  }

  .context strong {
    max-width: 100%;
    font-size: 1.05rem;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  nav {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
    overflow-y: auto;
  }

  .item {
    display: flex;
    align-items: center;
    gap: 10px;
    min-height: 40px;
    padding: 6px 10px;
    border-radius: 8px;
    color: var(--muted);
    text-decoration: none;
    white-space: nowrap;
  }

  .item:hover {
    background: var(--surface-2);
    color: var(--text);
  }

  .item.on {
    background: var(--surface-2);
    color: var(--text);
    font-weight: 600;
  }

  .bottom {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .host {
    font-size: 0.75rem;
    padding: 0 10px;
    font-variant-numeric: tabular-nums;
  }

  @media (max-width: 720px) {
    .sidebar {
      display: grid;
      grid-template-columns: minmax(0, 1fr) auto;
      gap: 6px;
      padding: 8px 12px 6px;
      border-right: none;
      border-bottom: 1px solid var(--border);
    }

    .top {
      grid-column: 1 / -1;
      flex-wrap: nowrap;
      min-height: 44px;
      padding: 0;
    }

    .exit {
      min-height: 44px;
      margin-left: 0;
      flex: none;
    }

    .context {
      order: 1;
      flex: 1;
      flex-direction: row;
      align-items: center;
      gap: 8px;
      margin-top: 0;
    }

    .context strong {
      min-width: 0;
      font-size: 0.95rem;
    }

    .live {
      order: 2;
    }

    nav {
      flex-direction: row;
      gap: 4px;
      overflow-x: auto;
      scrollbar-width: none;
    }

    .sidebar:not(.main) nav {
      grid-column: 1 / -1;
    }

    /* 서버 메뉴는 항목이 많아 글자만 보여 준다 */
    .sidebar.server .item {
      padding: 6px 8px;
    }

    .sidebar.server .item :global(svg) {
      display: none;
    }

    .item {
      flex: none;
      min-height: 44px;
      gap: 6px;
      padding: 6px 12px;
    }

    .host {
      display: none;
    }
  }
</style>
