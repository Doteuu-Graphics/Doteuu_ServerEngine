<script lang="ts">
  import { api, ApiError, formatBytes, type CloseAction, type ThemePreference } from '../lib/api';
  import { friendlyError } from '../lib/labels';
  import { MODE_LABEL } from '../lib/labels';
  import { prefs } from '../lib/preferences.svelte';
  import { SETTINGS_MENU, type SettingsSection } from '../lib/router.svelte';
  import { store } from '../lib/store.svelte';
  import ExternalServices from './ExternalServices.svelte';
  import PrivateFilesPanel from './PrivateFilesPanel.svelte';
  import BackupEncryptionPanel from './BackupEncryptionPanel.svelte';
  import GoogleDrivePanel from './GoogleDrivePanel.svelte';
  import NetworkSettings from './NetworkSettings.svelte';
  import JavaRuntimesPanel from './JavaRuntimesPanel.svelte';
  import RemoteAccess from './RemoteAccess.svelte';
  import DatabaseSettings from './DatabaseSettings.svelte';

  let { section }: { section: SettingsSection } = $props();

  const THEMES: { value: ThemePreference; label: string }[] = [
    { value: 'system', label: '시스템' },
    { value: 'light', label: '라이트' },
    { value: 'dark', label: '다크' },
  ];

  const CLOSE: { value: CloseAction; label: string; help: string }[] = [
    { value: 'whenRunning', label: '서버가 켜져 있을 때만 트레이에 남기', help: '서버가 모두 꺼져 있으면 앱을 끝내요. 원격 접속을 켜 두었으면 남아요.' },
    { value: 'tray', label: '항상 트레이에 남기', help: '창을 닫아도 앱이 계속 돌아 예약 백업도 계속돼요.' },
    { value: 'quit', label: '앱 끝내기', help: '실행 중인 서버는 저장한 뒤 정상 종료해요.' },
  ];

  let saving = $state(false);
  let opening = $state(false);
  let error = $state<string | null>(null);
  let title = $derived(SETTINGS_MENU.find((m) => m.id === section)?.label ?? '설정');

  async function chooseClose(next: CloseAction) {
    if (next === prefs.closeAction || saving) return;
    saving = true;
    error = null;
    try {
      await prefs.setCloseAction(next);
    } catch {
      error = '설정을 저장하지 못했어요.';
    } finally {
      saving = false;
    }
  }

  async function openDataFolder() {
    opening = true;
    error = null;
    try {
      await api.openDataFolder();
    } catch (e) {
      error = e instanceof ApiError ? friendlyError(e.code) : '폴더를 열지 못했어요.';
    } finally {
      opening = false;
    }
  }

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
    {#if store.info?.canOpenFolder}
      <section class="panel">
        <h2>창을 닫으면</h2>
        <div class="choices" role="radiogroup" aria-label="창을 닫으면">
          {#each CLOSE as option (option.value)}
            <label class="choice">
              <input
                type="radio"
                name="close-action"
                checked={prefs.closeAction === option.value}
                disabled={saving}
                onchange={() => chooseClose(option.value)}
              />
              <span>{option.label}<span class="muted small help">{option.help}</span></span>
            </label>
          {/each}
        </div>
      </section>
    {/if}
  {:else if section === 'network'}
    <NetworkSettings />
  {:else if section === 'remote'}
    <RemoteAccess />
  {:else if section === 'database'}
    <DatabaseSettings />
  {:else if section === 'services'}
    <ExternalServices />
    <section class="panel">
      <h2>비공개 배포 파일</h2>
      <p class="desc">퍼블리셔가 비공개 저장소에 올린 서버 파일(유료 플러그인 등)을 받을 때 써요.</p>
      <PrivateFilesPanel />
    </section>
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
        <dd>
          <code>{store.info.dataRoot}</code>
          {#if store.info.canOpenFolder}
            <button class="small-btn" onclick={openDataFolder} disabled={opening}>{opening ? '여는 중…' : '폴더 열기'}</button>
          {/if}
        </dd>
        <dt>만든 곳</dt>
        <dd>Powered by Dot. Server Engine &amp; Dot. Core</dd>
        <dt>라이선스</dt>
        <dd>GNU GPL v3.0 (추가 조항 포함) · 보증 없음 · github.com/Doteuu-Graphics/Doteuu_ServerEngine</dd>
        {#if store.host}
          <dt>이 기기</dt>
          <dd>
            CPU {store.host.cpuPercent.toFixed(0)}% · 메모리
            {formatBytes(store.host.memoryUsedBytes)} / {formatBytes(store.host.memoryTotalBytes)}
          </dd>
        {/if}
      </dl>
    </section>
    <JavaRuntimesPanel />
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

  .choices {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .choice {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    min-height: 32px;
  }

  .choice input {
    margin-top: 4px;
  }

  .help {
    display: block;
  }

  dd .small-btn {
    margin-left: 8px;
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
