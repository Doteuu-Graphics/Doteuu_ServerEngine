<script lang="ts">
  import { formatBytes, type ThemePreference } from '../lib/api';
  import { MODE_LABEL } from '../lib/labels';
  import { prefs } from '../lib/preferences.svelte';
  import { SETTINGS_MENU, type SettingsSection } from '../lib/router.svelte';
  import { store } from '../lib/store.svelte';
  import ExternalServices from './ExternalServices.svelte';
  import BackupEncryptionPanel from './BackupEncryptionPanel.svelte';
  import GoogleDrivePanel from './GoogleDrivePanel.svelte';
  import NetworkSettings from './NetworkSettings.svelte';

  let { section }: { section: SettingsSection } = $props();

  const THEMES: { value: ThemePreference; label: string }[] = [
    { value: 'system', label: '시스템' },
    { value: 'light', label: '라이트' },
    { value: 'dark', label: '다크' },
  ];

  let saving = $state(false);
  let error = $state<string | null>(null);
  let title = $derived(SETTINGS_MENU.find((m) => m.id === section)?.label ?? '설정');

  async function choose(next: ThemePreference) {
    if (next === prefs.theme || saving) return;
    saving = true;
    error = null;
    try {
      await prefs.setTheme(next);
    } catch {
      error = '테마를 저장하지 못했어요.';
    } finally {
      saving = false;
    }
  }
</script>

<section class="settings">
  <h1>{title}</h1>

  {#if error}
    <div class="banner danger" role="alert">{error}</div>
  {/if}

  {#if section === 'appearance'}
    <section class="panel">
      <h2>화면 테마</h2>
      <div class="segments" role="radiogroup" aria-label="화면 테마">
        {#each THEMES as option (option.value)}
          <button
            role="radio"
            aria-checked={prefs.theme === option.value}
            class:on={prefs.theme === option.value}
            onclick={() => choose(option.value)}
          >
            {option.label}
          </button>
        {/each}
      </div>
    </section>
  {:else if section === 'network'}
    <NetworkSettings />
  {:else if section === 'services'}
    <ExternalServices />
    <GoogleDrivePanel />
    <BackupEncryptionPanel />
  {:else if store.info}
    <section class="panel">
      <h2>이 엔진</h2>
      <dl>
        <dt>버전</dt>
        <dd>{store.info.version}</dd>
        <dt>실행 방식</dt>
        <dd>{MODE_LABEL[store.info.dataRootMode]}</dd>
        <dt>데이터 폴더</dt>
        <dd><code>{store.info.dataRoot}</code></dd>
        {#if store.host}
          <dt>이 기기</dt>
          <dd>
            CPU {store.host.cpuPercent.toFixed(0)}% · 메모리
            {formatBytes(store.host.memoryUsedBytes)} / {formatBytes(store.host.memoryTotalBytes)}
          </dd>
        {/if}
      </dl>
    </section>
  {/if}
</section>

<style>
  h1 {
    margin: 0;
    font-size: 1.75rem;
  }

  .settings {
    width: 100%;
    max-width: 760px;
  }

  .segments {
    display: inline-flex;
    max-width: 100%;
    padding: 3px;
    gap: 3px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
  }

  .segments button {
    border-color: transparent;
    background: transparent;
    color: var(--muted);
    min-height: 36px;
    padding: 4px 16px;
  }

  .segments button.on {
    background: var(--surface);
    border-color: transparent;
    color: var(--text);
    font-weight: 600;
  }

  dl {
    display: grid;
    grid-template-columns: max-content minmax(0, 1fr);
    gap: 8px 24px;
    margin: 0;
  }

  dt {
    color: var(--muted);
  }

  dd {
    margin: 0;
    min-width: 0;
    overflow-wrap: anywhere;
  }

  code {
    font-size: 0.85rem;
  }

  @media (max-width: 720px) {
    h1 {
      font-size: 1.2rem;
    }

    .segments button {
      min-height: 44px;
    }
  }
</style>
