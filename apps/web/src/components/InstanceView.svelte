<script lang="ts">
  import { askConfirm } from '../lib/confirm.svelte';
  import { api, ApiError, type InstanceSummary } from '../lib/api';
  import { friendlyError } from '../lib/labels';
  import { SERVER_MENU, href, router, sectionAvailable, sectionLabel, type ServerSection } from '../lib/router.svelte';
  import { store } from '../lib/store.svelte';
  import ConsoleTab from './ConsoleTab.svelte';
  import EventsTab from './EventsTab.svelte';
  import LogsTab from './LogsTab.svelte';
  import WorldTab from './WorldTab.svelte';
  import BackupTab from './BackupTab.svelte';
  import ExternalAccessCard from './ExternalAccessCard.svelte';
  import FilesTab from './FilesTab.svelte';
  import MailTab from './MailTab.svelte';
  import MaintenanceTab from './MaintenanceTab.svelte';
  import ManageTab from './ManageTab.svelte';
  import OverviewTab from './OverviewTab.svelte';
  import PlayersTab from './PlayersTab.svelte';
  import JavaPlayersTab from './JavaPlayersTab.svelte';
  import PluginsTab from './PluginsTab.svelte';
  import RecoveryBanner from './RecoveryBanner.svelte';
  import ServerSettings from './ServerSettings.svelte';
  import TuningTab from './TuningTab.svelte';

  let { instance, section }: { instance: InstanceSummary; section: ServerSection } = $props();

  let publishIntent = $state(false);
  let busy = $state(false);
  let actionError = $state<string | null>(null);

  let active = $derived(['starting', 'running', 'stopping'].includes(instance.status));
  let title = $derived(sectionLabel(section, instance));

  /** 로그 화면에서 실시간 따라가기를 켰는지 (로그 화면이 정한다) */
  let logsLive = $state(true);

  // 보고 있는 것만 구독: 통계는 개요, 콘솔은 콘솔 화면, 실시간 이벤트·로그는 그 화면일 때만
  $effect(() => {
    store.watch(
      section === 'overview' ? instance.id : null,
      section === 'console' ? instance.id : null,
      section === 'events' ? instance.id : null,
      section === 'logs' && logsLive ? instance.id : null,
      section === 'world' && instance.status === 'running' ? instance.id : null,
    );
  });

  $effect(() => {
    if (section !== 'network') publishIntent = false;
  });

  function openPublish() {
    publishIntent = true;
    router.go(href.server(instance.id, 'network'));
  }

  async function act(action: 'start' | 'stop' | 'restart' | 'kill') {
    if (
      action === 'kill' &&
      !(await askConfirm({
        title: '서버를 강제 종료할까요?',
        message: '저장되지 않은 월드 변경이 사라질 수 있어요.',
        confirmLabel: '강제 종료',
        danger: true,
      }))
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
    <h1>{title}</h1>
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
    <div class="banner danger" role="alert">{actionError}</div>
  {/if}

  {#if instance.recovery}
    <RecoveryBanner {instance} recovery={instance.recovery} />
  {/if}

  <div class="body">
    {#if !sectionAvailable(section, instance)}
      <p class="muted">이 서버에서는 아직 쓸 수 없는 화면이에요.</p>
    {:else if section === 'overview'}
      <OverviewTab
        {instance}
        onPublish={openPublish}
        onOpenConsole={() => router.go(href.server(instance.id, 'console'))}
      />
    {:else if section === 'console'}
      <ConsoleTab {instance} />
    {:else if section === 'events'}
      <EventsTab {instance} />
    {:else if section === 'logs'}
      <LogsTab {instance} bind:live={logsLive} />
    {:else if section === 'world'}
      <WorldTab {instance} />
    {:else if section === 'players' && instance.kind === 'java'}
      <JavaPlayersTab {instance} />
    {:else if section === 'plugins'}
      <PluginsTab {instance} />
    {:else if section === 'files'}
      <FilesTab {instance} />
    {:else if section === 'players'}
      <PlayersTab {instance} />
    {:else if section === 'tuning'}
      <TuningTab {instance} />
    {:else if section === 'properties'}
      <ServerSettings {instance} />
    {:else if section === 'mail'}
      <MailTab {instance} />
    {:else if section === 'maintenance'}
      <MaintenanceTab {instance} />
    {:else if section === 'backup'}
      <BackupTab {instance} />
    {:else if section === 'manage'}
      <ManageTab {instance} />
    {:else}
      <ExternalAccessCard {instance} startEditing={publishIntent} />
    {/if}
  </div>
</section>

<style>
  .instance {
    /* 내용만큼 자라고(겹침 방지) 남는 공간은 채운다 */
    flex: 1 0 auto;
    display: flex;
    flex-direction: column;
    width: 100%;
    max-width: 960px;
  }

  header {
    display: flex;
    align-items: center;
    gap: 12px;
    min-width: 0;
    min-height: 38px;
  }

  h1 {
    margin: 0;
    font-size: 1.75rem;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .actions {
    margin-left: auto;
    display: flex;
    gap: 8px;
    flex: none;
  }

  /* 작업 영역 위의 버튼은 카드색으로 띄운다 */
  .actions button:not(.primary) {
    background: var(--surface);
  }

  .actions button:not(.primary):hover:not(:disabled) {
    background: var(--surface-3);
  }

  .body {
    flex: 1 0 auto;
    display: flex;
    flex-direction: column;
    padding-top: 16px;
  }

  @media (max-width: 720px) {
    .instance {
      /* 하단 고정 버튼에 내용이 가려지지 않게 */
      padding-bottom: calc(72px + env(safe-area-inset-bottom));
    }

    header {
      min-height: 0;
    }

    /* 휴대폰은 위쪽 메뉴에 현재 화면이 표시된다 */
    h1 {
      position: absolute;
      width: 1px;
      height: 1px;
      overflow: hidden;
      clip-path: inset(50%);
    }

    .body {
      padding-top: 0;
    }

    .actions {
      position: fixed;
      z-index: 10;
      left: 0;
      right: 0;
      bottom: 0;
      margin: 0;
      padding: 10px 16px calc(10px + env(safe-area-inset-bottom));
      background: color-mix(in srgb, var(--solid) 88%, transparent);
      backdrop-filter: blur(16px);
      border-top: 1px solid var(--separator);
    }

    .actions button:not(.primary) {
      background: var(--surface-2);
    }

    .actions button {
      flex: 1;
      min-height: 44px;
      padding: 8px 6px;
    }
  }
</style>
