<script lang="ts">
  // 위쪽 막대 (도트 런처 패밀리 룩): 왼쪽 위 로고, 오른쪽 위 설정·계정과 창 버튼.
  // 데스크톱 앱에서는 막대 빈 곳을 끌어 창을 옮기고, 두 번 누르면 최대화한다.
  import { onMount } from 'svelte';
  import { desktop, inDesktop } from '../lib/desktop';
  import { href, router, type Route } from '../lib/router.svelte';
  import { store } from '../lib/store.svelte';

  let { route }: { route: Route } = $props();
  let maximized = $state(false);
  let liveLabel = $derived(store.live ? '엔진에 실시간 연결됨' : '연결 끊김, 다시 연결하는 중');
  let inSettings = $derived(route.page === 'settings' && route.section !== 'services');
  let inServices = $derived(route.page === 'settings' && route.section === 'services');

  onMount(() => {
    if (!inDesktop) return;
    const sync = async () => {
      maximized = await desktop.isMaximized().catch(() => false);
    };
    sync();
    window.addEventListener('resize', sync);
    return () => window.removeEventListener('resize', sync);
  });
</script>

<header class="topbar" data-tauri-drag-region>
  <a class="brand" href={href.dashboard} aria-label="도트 서버 엔진 대시보드">
    <span class="logo">dot<span class="logo-dot"></span></span>
    <span class="product">Server Engine</span>
  </a>

  <div class="spacer" data-tauri-drag-region></div>

  <div class="right" data-tauri-drag-region>
    <span class="live" class:on={store.live} title={liveLabel} role="img" aria-label={liveLabel}></span>
    <a
      class="icon"
      class:active={inSettings}
      href={inSettings ? router.settingsExit : href.settings()}
      title="설정"
      aria-label="설정"
    >
      <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
        <circle cx="12" cy="12" r="3" />
        <path d="M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z" />
      </svg>
    </a>
    <a class="account" class:active={inServices} href={href.settings('services')} title="외부 서비스 계정 (Google Drive·디스코드)">
      <span class="avatar" aria-hidden="true">
        <svg viewBox="0 0 24 24" width="14" height="14" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><circle cx="12" cy="8" r="4" /><path d="M4 21c1.5-4 4.5-6 8-6s6.5 2 8 6" /></svg>
      </span>
      <span>계정</span>
    </a>
    {#if inDesktop}
      <span class="gap"></span>
      <button class="win" title="최소화" aria-label="최소화" onclick={() => desktop.minimize()}>
        <svg viewBox="0 0 12 12" width="12" height="12" aria-hidden="true"><path d="M2 6h8" stroke="currentColor" stroke-width="1.2" /></svg>
      </button>
      <button class="win" title={maximized ? '이전 크기로' : '최대화'} aria-label={maximized ? '이전 크기로' : '최대화'} onclick={() => desktop.toggleMaximize()}>
        {#if maximized}
          <svg viewBox="0 0 12 12" width="12" height="12" fill="none" stroke="currentColor" stroke-width="1.1" aria-hidden="true"><rect x="2" y="3.5" width="6.5" height="6.5" rx="1" /><path d="M4 3.5V2.5a.5.5 0 0 1 .5-.5H9.5a.5.5 0 0 1 .5.5V7.5a.5.5 0 0 1-.5.5H8.5" /></svg>
        {:else}
          <svg viewBox="0 0 12 12" width="12" height="12" fill="none" stroke="currentColor" stroke-width="1.1" aria-hidden="true"><rect x="2" y="2" width="8" height="8" rx="1.2" /></svg>
        {/if}
      </button>
      <button class="win close" title="닫기" aria-label="닫기" onclick={() => desktop.close()}>
        <svg viewBox="0 0 12 12" width="12" height="12" aria-hidden="true"><path d="M2.5 2.5l7 7M9.5 2.5l-7 7" stroke="currentColor" stroke-width="1.2" /></svg>
      </button>
    {/if}
  </div>
</header>

<style>
  .topbar {
    height: 56px;
    flex: none;
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 0 8px 0 22px;
    user-select: none;
  }
  .brand {
    display: flex;
    align-items: flex-end;
    gap: 10px;
    color: inherit;
    text-decoration: none;
    padding-bottom: 4px;
  }
  .logo {
    font-size: 24px;
    font-weight: 800;
    letter-spacing: -0.04em;
    line-height: 1;
    display: inline-flex;
    align-items: flex-end;
  }
  .logo-dot {
    width: 7px;
    height: 7px;
    border-radius: 4px;
    background: var(--accent);
    margin: 0 0 3px 2px;
  }
  .product {
    font-size: 13px;
    color: var(--muted);
    white-space: nowrap;
  }
  .spacer {
    flex: 1;
    align-self: stretch;
  }
  .right {
    display: flex;
    align-items: center;
    gap: 6px;
    align-self: stretch;
  }
  .live {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--danger);
    margin-right: 6px;
    flex: none;
  }
  .live.on {
    background: var(--ok);
    box-shadow: 0 0 0 3px var(--ok-soft);
  }
  .icon {
    width: 36px;
    height: 36px;
    display: grid;
    place-items: center;
    border-radius: 999px;
    background: var(--glass);
    color: var(--muted);
  }
  .icon:hover,
  .icon.active {
    background: var(--glass-strong);
    color: var(--text);
  }
  .account {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 5px 14px 5px 6px;
    border-radius: 999px;
    background: var(--glass);
    color: var(--text);
    text-decoration: none;
    font-size: 13px;
    font-weight: 600;
  }
  .account:hover,
  .account.active {
    background: var(--glass-strong);
  }
  .avatar {
    width: 26px;
    height: 26px;
    border-radius: 13px;
    background: var(--accent-soft);
    color: var(--accent-ink);
    display: grid;
    place-items: center;
  }
  .gap {
    width: 8px;
  }
  .win {
    width: 40px;
    height: 34px;
    min-height: 0;
    padding: 0;
    display: grid;
    place-items: center;
    background: transparent;
    color: var(--muted);
    border-radius: 8px;
  }
  .win:hover:not(:disabled) {
    background: var(--glass-strong);
    color: var(--text);
  }
  .win:active:not(:disabled) {
    transform: none;
  }
  .win.close:hover:not(:disabled) {
    background: #c42b1c;
    color: #fff;
  }
  @media (max-width: 720px) {
    .topbar {
      height: 50px;
      padding: 0 10px 0 14px;
    }
    .product,
    .account span:last-child {
      display: none;
    }
    .account {
      padding: 5px;
    }
  }
</style>
