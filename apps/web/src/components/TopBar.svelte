<script lang="ts">
  // 위쪽 막대 (도트 런처 패밀리 룩): 왼쪽 위 로고, 오른쪽 위 설정·계정과 창 버튼.
  // 데스크톱 앱에서는 막대 빈 곳을 끌어 창을 옮기고, 두 번 누르면 최대화한다.
  import { onMount } from 'svelte';
  import { logout } from '../lib/api';
  import { desktop, inDesktop } from '../lib/desktop';
  import { href, router, type Route } from '../lib/router.svelte';
  import { store } from '../lib/store.svelte';
  import Wordmark from './Wordmark.svelte';

  let { route }: { route: Route } = $props();
  let maximized = $state(false);
  let liveLabel = $derived(store.live ? '엔진에 실시간 연결됨' : '연결 끊김, 다시 연결하는 중');
  let inSettings = $derived(route.page === 'settings' && route.section !== 'services');
  let inServices = $derived(route.page === 'settings' && route.section === 'services');
  // 판 표시: 새 판이 있으면 배지가 깜빡이고, 올려 두면 알려 준다. 누르면 업데이트 창
  let version = $derived(store.appUpdate?.current ?? store.info?.version ?? null);
  let newer = $derived(store.appUpdate?.latest?.version ?? null);
  let versionTip = $derived(newer ? `새 버전이 나왔어요: v${newer} (눌러서 업데이트)` : '도트 서버 엔진 버전 · 눌러서 업데이트 확인');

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
    <Wordmark height={26} />
  </a>

  <div class="spacer" data-tauri-drag-region></div>

  <div class="right" data-tauri-drag-region>
    {#if store.info?.remoteUser}
      <button class="out" title="이 기기에서 로그아웃" onclick={logout}>로그아웃</button>
    {:else if store.info?.remoteEnabled}
      <a class="out" href={href.settings('remote')} title="다른 기기의 브라우저에서 접속할 수 있어요">원격 켜짐</a>
    {/if}
    <span class="live" class:on={store.live} title={liveLabel} role="img" aria-label={liveLabel}></span>
    {#if version}
      <button class="ver" class:has={newer} aria-label={versionTip} onclick={() => (store.appUpdateOpen = true)}>
        <span>v{version}</span>
        {#if newer}<span class="pulse" aria-hidden="true"></span>{/if}
        <span class="tip" role="tooltip">{versionTip}</span>
      </button>
    {/if}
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
    align-items: center;
    color: var(--text);
    text-decoration: none;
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
  .ver {
    position: relative;
    display: inline-flex;
    align-items: center;
    gap: 6px;
    height: 30px;
    padding: 0 11px;
    border: none;
    border-radius: 999px;
    background: var(--glass);
    color: var(--muted);
    font-size: 0.78rem;
    font-variant-numeric: tabular-nums;
    cursor: pointer;
  }
  .ver:hover {
    color: var(--text);
  }
  .ver.has {
    color: var(--text);
    box-shadow: inset 0 0 0 1px var(--accent);
  }
  .pulse {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--accent);
    animation: blink 1.2s ease-in-out infinite;
  }
  @keyframes blink {
    50% {
      opacity: 0.2;
      transform: scale(0.8);
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .pulse {
      animation: none;
    }
  }
  .tip {
    position: absolute;
    top: calc(100% + 8px);
    right: 0;
    z-index: 50;
    width: max-content;
    max-width: 260px;
    padding: 6px 10px;
    border-radius: 8px;
    background: var(--solid);
    color: var(--text);
    box-shadow: var(--shadow-float);
    font-size: 0.78rem;
    opacity: 0;
    pointer-events: none;
    transition: opacity 0.15s;
  }
  .ver:hover .tip,
  .ver:focus-visible .tip {
    opacity: 1;
  }
  .out {
    display: inline-flex;
    align-items: center;
    height: 30px;
    min-height: 0;
    padding: 0 11px;
    border: none;
    border-radius: 999px;
    background: var(--glass);
    color: var(--muted);
    font-size: 0.78rem;
    text-decoration: none;
    white-space: nowrap;
  }
  .out:hover {
    color: var(--text);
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
    .brand :global(.wordmark) {
      height: 20px;
      width: auto;
    }
    /* 좁은 화면에서는 새 판이 있을 때만 판을 보이고, 계정은 설정 안의 외부 서비스로 들어간다 */
    .ver:not(.has) {
      display: none;
    }
    .account span:last-child {
      display: none;
    }
    .account {
      padding: 5px;
    }
  }
  @media (max-width: 480px) {
    .account {
      display: none;
    }
  }
</style>
