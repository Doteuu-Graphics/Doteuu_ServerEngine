<script lang="ts">
  // Modrinth·Hangar에서 이 서버에 맞는 플러그인(모드 서버는 Modrinth의 모드) 찾아 넣기 (해시 검사는 엔진이 한다)
  import { api, ApiError, formatBytes, isModLoader, type InstanceSummary, type PluginHit, type PluginSource, type PluginVersion } from '../lib/api';
  import { eul } from '../lib/josa';
  import { askConfirm } from '../lib/confirm.svelte';
  import { friendlyError } from '../lib/labels';

  let { instance, oninstalled }: { instance: InstanceSummary; oninstalled: () => void } = $props();

  const SOURCES: { id: PluginSource; label: string; title: string }[] = [
    { id: 'modrinth', label: 'Modrinth', title: '모드·플러그인 저장소 Modrinth' },
    { id: 'hangar', label: 'Hangar', title: 'PaperMC의 플러그인 저장소 Hangar (Paper·Velocity 플러그인)' },
  ];
  /** 모드 서버: Modrinth의 서버용 모드만 (Hangar는 플러그인 저장소다) */
  const mods = $derived(isModLoader(instance.software));
  const word = $derived(mods ? '모드' : '플러그인');
  let source = $state<PluginSource>('modrinth');
  const sourceLabel = $derived(SOURCES.find((s) => s.id === source)!.label);
  let query = $state('');
  let hits = $state<PluginHit[] | null>(null);
  let total = $state(0);
  let searching = $state(false);
  let picked = $state<PluginHit | null>(null);
  let versions = $state<PluginVersion[] | null>(null);
  let installing = $state<string | null>(null);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);

  // 시험판이 앞에 있어도 '최신' 표시는 가장 새 정식 판에
  const newest = $derived(versions ? Math.max(0, versions.findIndex((v) => v.versionType === 'release')) : -1);
  const count = (n: number) => (n >= 1_000_000 ? `${(n / 1_000_000).toFixed(1)}M` : n >= 1000 ? `${Math.round(n / 1000)}K` : `${n}`);
  const TYPE: Record<string, string> = { beta: '베타', alpha: '알파' };

  function describe(e: unknown): string {
    return e instanceof ApiError ? `${friendlyError(e.code)} (${e.message})` : `${sourceLabel}에 연결하지 못했어요.`;
  }

  function setSource(s: PluginSource) {
    if (s === source) return;
    source = s;
    picked = null;
    notice = null;
    // 이미 찾은 적이 있으면 같은 말로 새 출처에서 다시 찾는다
    if (hits !== null) void search();
  }

  async function search(event?: SubmitEvent) {
    event?.preventDefault();
    searching = true;
    error = null;
    picked = null;
    try {
      const r = await api.searchPlugins(instance.id, query.trim(), source);
      hits = r.hits;
      total = r.total;
    } catch (e) {
      error = describe(e);
    } finally {
      searching = false;
    }
  }

  async function pick(hit: PluginHit) {
    picked = hit;
    versions = null;
    error = null;
    try {
      versions = await api.pluginVersions(instance.id, hit.projectId, source);
    } catch (e) {
      error = describe(e);
    }
  }

  async function install(v: PluginVersion) {
    const ok = await askConfirm({
      title: `${picked?.title ?? word} ${eul(v.versionNumber)} 넣을까요?`,
      message: `${v.fileName} (${formatBytes(v.size)}) 파일을 ${sourceLabel}에서 받아 해시를 확인한 뒤 ${mods ? 'mods' : 'plugins'} 폴더에 넣어요.${v.required.length ? ` 함께 필요한 ${word}: ${v.required.map((r) => r[1]).join(', ')}` : ''}${mods ? ' 서버에 넣은 모드는 접속하는 사람도 같은 판으로 설치해야 하는 경우가 많아요.' : ''}`,
      confirmLabel: '넣기',
    });
    if (!ok) return;
    installing = v.id;
    error = null;
    notice = null;
    try {
      const r = await api.installPlugin(instance.id, v.id, source);
      notice = `${eul(r.file)} 넣었어요.${r.afterRestart ? ' 서버를 다시 시작하면 적용돼요.' : ''}`;
      oninstalled();
    } catch (e) {
      error = describe(e);
    } finally {
      installing = null;
    }
  }
</script>

<section class="panel store">
  <div class="head">
    <h2>{word} 찾기 <span class="muted small">이 서버의 버전({instance.version ?? '?'}){mods ? '과 로더에 맞고 서버에서 도는' : '에 맞는'} 것만</span></h2>
    {#if !mods}
      <div class="seg" role="tablist" aria-label="찾을 곳">
        {#each SOURCES as s (s.id)}
          <button role="tab" aria-selected={source === s.id} class:on={source === s.id} title={s.title} disabled={searching} onclick={() => setSource(s.id)}>{s.label}</button>
        {/each}
      </div>
    {/if}
  </div>
  <form class="row" onsubmit={search}>
    <input type="search" placeholder={mods ? '예: Lithium, 비워 두면 인기순' : '예: LuckPerms, 비워 두면 인기순'} bind:value={query} aria-label="{word} 찾기" />
    <button class="primary" type="submit" disabled={searching}>{searching ? '찾는 중…' : '찾기'}</button>
  </form>

  {#if error}<p class="problem small" role="alert">{error}</p>{:else if notice}<p class="ok small" role="status">{notice}</p>{/if}

  {#if picked}
    <div class="detail">
      <div class="row">
        <button onclick={() => (picked = null)}>← 결과로</button>
        <strong class="grow">{picked.title}</strong>
        <a href={picked.pageUrl} target="_blank" rel="noopener noreferrer" class="small">{sourceLabel}에서 보기</a>
      </div>
      {#if versions === null}
        <p class="muted small">버전을 불러오는 중…</p>
      {:else if versions.length === 0}
        <p class="muted small">이 서버의 버전에 맞는 파일이 없어요.{source === 'hangar' ? ' 다른 사이트에서만 받는 판은 해시를 확인할 수 없어 여기에 보이지 않아요.' : ''}</p>
      {:else}
        <ul class="versions">
          {#each versions as v, i (v.id)}
            <li>
              <span class="grow">
                <strong>{v.versionNumber}</strong>
                {#if TYPE[v.versionType]}<span class="tag">{TYPE[v.versionType]}</span>{/if}
                {#if i === newest}<span class="tag new" title="가장 새 정식 판">최신</span>{/if}
                <span class="muted small"> · {v.published.slice(0, 10)} · {formatBytes(v.size)}</span>
                {#if v.required.length}
                  <span class="small need">함께 필요: {#each v.required as r, j (r[0])}{j ? ', ' : ''}<button class="link" onclick={() => { query = r[1]; void search(); }}>{r[1]}</button>{/each}</span>
                {/if}
              </span>
              <button disabled={installing !== null} onclick={() => install(v)}>{installing === v.id ? '넣는 중…' : '넣기'}</button>
            </li>
          {/each}
        </ul>
      {/if}
    </div>
  {:else if hits}
    {#if hits.length === 0}
      <p class="muted small">찾은 {word}이 없어요.</p>
    {:else}
      <ul class="hits">
        {#each hits as h (h.projectId)}
          <li>
            <button class="hit" onclick={() => pick(h)}>
              {#if h.iconUrl}<img src={h.iconUrl} alt="" width="36" height="36" loading="lazy" />{:else}<span class="noicon"></span>{/if}
              <span class="grow">
                <strong>{h.title}</strong> <span class="muted small">{h.author} · 내려받기 {count(h.downloads)}</span>
                <span class="desc small">{h.description}</span>
              </span>
            </button>
          </li>
        {/each}
      </ul>
      {#if total > hits.length}<p class="muted tiny">{total.toLocaleString('ko-KR')}개 중 {hits.length}개. 이름으로 찾아 좁혀 보세요.</p>{/if}
    {/if}
  {/if}
</section>

<style>
  .store {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  h2,
  p {
    margin: 0;
  }

  .head {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px 12px;
  }

  .head h2 {
    flex: 1;
    min-width: 0;
  }

  .seg {
    display: inline-flex;
    padding: 2px;
    gap: 2px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
  }

  .seg button {
    min-height: 28px;
    padding: 2px 12px;
    border: 0;
    background: transparent;
    font-size: 0.85rem;
    color: var(--muted);
  }

  .seg button.on {
    background: var(--surface);
    color: var(--text);
    box-shadow: var(--shadow-sm, none);
  }

  .row {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .row input {
    flex: 1;
    min-width: 0;
    font: inherit;
    min-height: 36px;
    padding: 6px 10px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--field-border);
    background: var(--field);
    color: var(--text);
  }

  ul {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .hit {
    display: flex;
    gap: 10px;
    width: 100%;
    padding: 8px;
    border: 0;
    border-radius: var(--radius-sm);
    background: transparent;
    text-align: left;
    font-weight: 400;
  }

  .hit:hover {
    background: var(--surface-2);
  }

  img,
  .noicon {
    flex: none;
    width: 36px;
    height: 36px;
    border-radius: 8px;
    background: var(--surface-2);
  }

  .grow {
    flex: 1;
    min-width: 0;
  }

  .desc {
    display: block;
    color: var(--muted);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .versions li {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 4px;
    border-top: 1px solid var(--separator);
  }

  .tag {
    margin-left: 6px;
    padding: 0 6px;
    border-radius: 6px;
    background: var(--warn-soft);
    color: var(--warn);
    font-size: 0.72rem;
  }

  .tag.new {
    background: var(--accent-soft);
    color: var(--accent-ink);
  }

  .need {
    display: block;
    color: var(--warn);
  }

  .link {
    min-height: 0;
    padding: 0;
    border: 0;
    background: none;
    color: var(--accent-ink);
    text-decoration: underline;
    font: inherit;
  }

  .tiny {
    font-size: 0.75rem;
  }

  .problem {
    color: var(--danger);
  }

  .ok {
    color: var(--ok);
  }
</style>
