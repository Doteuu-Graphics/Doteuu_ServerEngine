<script lang="ts">
  // 자바 서버의 플러그인 (Paper·Velocity plugins/): 이름·판·만든 사람, 켜고 끄기, 치우기.
  import { api, ApiError, formatBytes, type InstanceSummary, type PluginEntry, type PluginsView } from '../lib/api';
  import { eul } from '../lib/josa';
  import { askConfirm } from '../lib/confirm.svelte';
  import { friendlyError } from '../lib/labels';
  import { href } from '../lib/router.svelte';
  import PluginStore from './PluginStore.svelte';

  let { instance }: { instance: InstanceSummary } = $props();

  let view = $state<PluginsView | null>(null);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);
  let busy = $state<string | null>(null);
  let filter = $state('');

  async function load() {
    try {
      view = await api.javaPlugins(instance.id);
      error = null;
    } catch (e) {
      error = describe(e);
    }
  }
  $effect(() => {
    void instance.id;
    void instance.status;
    load();
  });

  function describe(e: unknown): string {
    if (e instanceof ApiError && e.message.includes('stop the server')) return '서버를 멈춘 뒤에 바꿀 수 있어요.';
    return e instanceof ApiError ? `${friendlyError(e.code)} (${e.message})` : '요청을 처리하지 못했어요.';
  }

  async function run(key: string, job: () => Promise<PluginsView>, done: string) {
    busy = key;
    error = null;
    notice = null;
    try {
      view = await job();
      notice = done;
    } catch (e) {
      error = describe(e);
    } finally {
      busy = null;
    }
  }

  const label = (p: PluginEntry) => p.name ?? p.file.replace(/\.jar(\.disabled)?$/, '');

  async function toggle(p: PluginEntry) {
    const on = !p.enabled;
    if (p.managed && !on) {
      const ok = await askConfirm({
        title: `${eul(label(p))} 끌까요?`,
        message: '배포 연결로 들어온 플러그인이에요. 다음에 배포를 적용하면 다시 켜져요. 계속 빼려면 퍼블리셔에서 빼세요.',
        confirmLabel: '끄기',
      });
      if (!ok) return;
    }
    run(p.file, () => api.setPluginEnabled(instance.id, p.file, on), on ? `${eul(label(p))} 켰어요. 서버를 시작하면 적용돼요.` : `${eul(label(p))} 껐어요.`);
  }

  async function remove(p: PluginEntry) {
    const ok = await askConfirm({
      title: `${eul(label(p))} 치울까요?`,
      message: '지우지 않고 서버 옆 plugins-removed 폴더로 옮겨요. 플러그인의 설정 폴더는 그대로 둬요.'
        + (p.managed ? ' 배포 연결로 들어온 플러그인이라 다음 배포 적용 때 다시 놓여요.' : ''),
      confirmLabel: '치우기',
      danger: true,
    });
    if (ok) run(p.file, () => api.removePlugin(instance.id, p.file), `${eul(label(p))} 치웠어요.`);
  }

  let shown = $derived(
    (view?.plugins ?? []).filter((p) => {
      const q = filter.trim().toLowerCase();
      return !q || label(p).toLowerCase().includes(q) || p.file.toLowerCase().includes(q);
    }),
  );
  let enabledCount = $derived((view?.plugins ?? []).filter((p) => p.enabled).length);
</script>

<section class="panel">
  <div class="head">
    <div class="grow">
      <h2>플러그인</h2>
      <p class="desc">
        {#if view}켜짐 {enabledCount}개 · 전체 {view.plugins.length}개{/if}
        {#if view?.running} · 바꾸려면 서버를 멈춰 주세요{/if}
      </p>
    </div>
    {#if (view?.plugins.length ?? 0) > 6}<input class="search" type="search" bind:value={filter} placeholder="찾기" />{/if}
  </div>

  {#if view && view.plugins.length === 0}
    <p class="muted small">
      아직 플러그인이 없어요. 도트 퍼블리셔에서 플러그인을 정해 게시한 뒤 <a href={href.server(instance.id, 'manage')}>관리 → 배포 연결</a>로 받거나,
      서버 폴더의 <code>plugins</code>에 jar 파일을 넣고 다시 시작하세요.
    </p>
  {/if}

  <ul class="list">
    {#each shown as p (p.file)}
      <li class:off={!p.enabled}>
        <input
          type="checkbox"
          class="switch"
          checked={p.enabled}
          disabled={busy !== null || view?.running}
          title={view?.running ? '서버를 멈춘 뒤에 바꿀 수 있어요' : p.enabled ? '끄기' : '켜기'}
          onchange={() => toggle(p)}
        />
        <div class="text">
          <div class="line">
            <strong>{label(p)}</strong>
            {#if p.version}<code>{p.version}</code>{/if}
            {#if p.managed}<span class="tag" title="도트 퍼블리셔 배포로 들어온 플러그인">배포</span>{/if}
            {#if p.kind === 'velocity'}<span class="tag">Velocity</span>{/if}
          </div>
          <div class="muted small">
            {p.description ?? ''}{p.description && p.authors.length ? ' · ' : ''}{p.authors.length ? p.authors.join(', ') : ''}
          </div>
          <div class="muted small file">{p.file} · {formatBytes(p.size)}</div>
        </div>
        <button class="small-btn" disabled={busy !== null || view?.running} onclick={() => remove(p)}>치우기</button>
      </li>
    {/each}
  </ul>

  {#if notice}<p class="ok small" role="status">{notice}</p>{/if}
  {#if error}<p class="danger-text small" role="alert">{error}</p>{/if}
</section>

{#if instance.software !== 'vanilla'}
  <PluginStore {instance} oninstalled={load} />
{/if}

<style>
  .head {
    display: flex;
    align-items: flex-start;
    gap: 12px;
  }
  .grow {
    flex: 1;
  }
  .search {
    width: 200px;
    padding: 6px 10px;
    border-radius: var(--radius-sm);
  }
  .list {
    list-style: none;
    margin: 10px 0 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  li {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 10px 12px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
  }
  li.off .text {
    opacity: 0.55;
  }
  .text {
    flex: 1;
    min-width: 0;
  }
  .line {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .tag {
    font-size: 0.72rem;
    padding: 1px 7px;
    border-radius: 99px;
    background: var(--surface-3, var(--surface));
    color: var(--muted);
  }
  .file {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
</style>
