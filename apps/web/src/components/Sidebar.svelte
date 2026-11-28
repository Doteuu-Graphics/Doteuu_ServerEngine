<script lang="ts">
  import { formatBytes, type InstanceSummary } from '../lib/api';
  import { statusText } from '../lib/labels';
  import type { PixelIconName } from '../lib/pixelArt';
  import { SERVER_MENU, SETTINGS_MENU, href, router, sectionAvailable, type Route } from '../lib/router.svelte';
  import { store } from '../lib/store.svelte';
  import Icon from './Icon.svelte';
  import PixelIcon from './PixelIcon.svelte';

  let { route, instance }: { route: Route; instance: InstanceSummary | null } = $props();

  let mode = $derived(
    route.page === 'server' ? 'server' : route.page === 'settings' ? 'settings' : 'main',
  );
  let exitHref = $derived(mode === 'server' ? href.servers : router.settingsExit);
  let liveLabel = $derived(store.live ? '실시간 연결됨' : '연결 끊김, 다시 연결하는 중');

  type Item = { key: string; label: string; pixel: PixelIconName; target: string; on: boolean };

  let items = $derived.by<Item[]>(() => {
    const r = route;
    if (r.page === 'server') {
      const inst = store.instance(r.id);
      return SERVER_MENU.filter((m) => sectionAvailable(m.id, inst)).map((m) => ({
        key: m.id,
        label: m.label,
        pixel: m.pixel,
        target: href.server(r.id, m.id),
        on: r.section === m.id,
      }));
    }
    if (r.page === 'settings') {
      return SETTINGS_MENU.map((m) => ({
        key: m.id,
        label: m.label,
        pixel: m.pixel,
        target: href.settings(m.id),
        on: r.section === m.id,
      }));
    }
    return [
      { key: 'dashboard', label: '대시보드', pixel: 'map', target: href.dashboard, on: r.page === 'dashboard' },
      { key: 'servers', label: '서버', pixel: 'block', target: href.servers, on: r.page === 'servers' || r.page === 'create' },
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
      <a class="brand" href={href.dashboard}>
        <PixelIcon name="block" size={32} />
        <span class="brand-text">
          <span class="brand-name">도트 서버 엔진</span>
          <span class="brand-sub">Doteuu Server Engine</span>
        </span>
      </a>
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
          <span class="badge {instance.status}">{statusText(instance)}</span>
        {/if}
      </div>
    {:else if mode === 'settings'}
      <div class="context"><strong>설정</strong></div>
    {/if}
  </div>

  <nav bind:this={navEl} aria-label={mode === 'server' ? '서버 메뉴' : mode === 'settings' ? '설정 메뉴' : '주 메뉴'}>
    {#each items as item (item.key)}
      <a class="item" class:on={item.on} href={item.target} aria-current={item.on ? 'page' : undefined}>
        <span class="glyph"><PixelIcon name={item.pixel} size={16} /></span>
        <span>{item.label}</span>
      </a>
    {/each}
  </nav>

  {#if mode === 'main'}
    <div class="bottom">
      <a class="item" href={href.settings()}>
        <span class="glyph"><PixelIcon name="gear" size={16} /></span>
        <span>설정</span>
      </a>
      {#if store.host}
        <p class="host">
          <span>CPU {store.host.cpuPercent.toFixed(0)}%</span>
          <span>메모리 {formatBytes(store.host.memoryUsedBytes)}</span>
        </p>
      {/if}
    </div>
  {/if}
</aside>

<style>
  .sidebar {
    display: flex;
    flex-direction: column;
    gap: 18px;
    padding: 18px 12px 14px;
    background: var(--chrome);
    min-width: 0;
    min-height: 0;
  }

  .top {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    min-height: 40px;
    padding: 0 6px;
  }

  .brand {
    display: flex;
    align-items: center;
    gap: 10px;
    min-width: 0;
    color: inherit;
    text-decoration: none;
  }

  .brand-text {
    display: flex;
    flex-direction: column;
    min-width: 0;
    line-height: 1.2;
  }

  .brand-name {
    font-weight: 700;
    font-size: 1rem;
    letter-spacing: -0.02em;
    white-space: nowrap;
  }

  .brand-sub {
    font-size: 0.7rem;
    color: var(--muted);
    white-space: nowrap;
  }

  .exit {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    min-height: 36px;
    padding: 4px 12px 4px 8px;
    margin-left: -4px;
    border-radius: 999px;
    color: var(--accent);
    text-decoration: none;
    font-weight: 600;
    white-space: nowrap;
  }

  .exit:hover {
    background: var(--chrome-hover);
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
    box-shadow: 0 0 0 3px var(--ok-soft);
  }

  .context {
    flex: 1 0 100%;
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 6px;
    min-width: 0;
    margin-top: 8px;
  }

  .context strong {
    max-width: 100%;
    font-size: 1.15rem;
    letter-spacing: -0.02em;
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
    gap: 12px;
    min-height: 42px;
    padding: 5px 10px 5px 12px;
    border-radius: var(--radius-sm);
    color: var(--text);
    font-weight: 500;
    text-decoration: none;
    white-space: nowrap;
    transition: background-color 0.15s ease;
  }

  .glyph {
    display: grid;
    place-items: center;
    flex: none;
  }

  .item:hover {
    background: var(--chrome-hover);
  }

  .item.on {
    background: var(--surface);
    font-weight: 650;
  }

  .bottom {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .host {
    display: flex;
    justify-content: space-between;
    gap: 8px;
    margin: 0;
    padding: 8px 12px;
    border-radius: var(--radius-sm);
    background: var(--chrome-hover);
    color: var(--muted);
    font-size: 0.75rem;
    font-variant-numeric: tabular-nums;
  }

  @media (prefers-reduced-motion: reduce) {
    .item {
      transition: none;
    }
  }

  @media (max-width: 720px) {
    .sidebar {
      display: grid;
      grid-template-columns: minmax(0, 1fr) auto;
      gap: 6px;
      padding: 8px 12px 8px;
    }

    .top {
      grid-column: 1 / -1;
      flex-wrap: nowrap;
      min-height: 44px;
      padding: 0;
    }

    .brand-sub {
      display: none;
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
      font-size: 0.98rem;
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
      padding: 6px 12px;
    }

    .sidebar.server .glyph {
      display: none;
    }

    .item {
      flex: none;
      min-height: 44px;
      gap: 8px;
      padding: 6px 14px 6px 12px;
      border-radius: 999px;
    }

    .bottom .item {
      padding: 6px 14px;
    }

    .bottom .item span:last-child {
      display: none;
    }

    .host {
      display: none;
    }
  }
</style>
