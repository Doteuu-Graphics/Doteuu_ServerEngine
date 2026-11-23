<script lang="ts">
  import {
    api,
    ApiError,
    type InstanceSummary,
    type PermissionLevel,
    type PlayerEntry,
    type PlayersView,
  } from '../lib/api';
  import { PERMISSION_HELP, PERMISSION_LABEL, friendlyError } from '../lib/labels';
  import { href } from '../lib/router.svelte';
  import { store } from '../lib/store.svelte';

  let { instance }: { instance: InstanceSummary } = $props();

  const LEVELS: PermissionLevel[] = ['visitor', 'member', 'operator'];

  let view = $state<PlayersView | null>(null);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);
  let newName = $state('');
  let busy = $state<string | null>(null);
  let viewId: string | null = null;
  let requestNo = 0;

  let changing = $derived(instance.status === 'starting' || instance.status === 'stopping');
  let online = $derived(view?.players.filter((p) => p.online) ?? []);
  let offline = $derived(view?.players.filter((p) => !p.online) ?? []);

  // 접속·퇴장 이벤트와 서버 상태가 바뀔 때만 다시 읽는다 (주기적으로 묻지 않음)
  $effect(() => {
    const id = instance.id;
    void instance.status;
    void store.playersTick[id];
    if (viewId !== id) {
      viewId = id;
      view = null;
    }
    refresh(id);
  });

  async function refresh(id: string) {
    const no = ++requestNo;
    try {
      const next = await api.players(id);
      if (no === requestNo && id === instance.id) view = next;
    } catch (e) {
      if (no === requestNo) error = message(e);
    }
  }

  function message(e: unknown): string {
    return e instanceof ApiError ? `${friendlyError(e.code)} (${e.message})` : '요청을 처리하지 못했어요.';
  }

  const keyOf = (p: PlayerEntry) => p.xuid ?? `name:${p.name}`;
  const displayName = (p: PlayerEntry) => p.name ?? `이름 모름 (…${p.xuid?.slice(-4) ?? ''})`;

  async function run(key: string, action: () => Promise<PlayersView>): Promise<boolean> {
    busy = key;
    error = null;
    notice = null;
    requestNo++;
    try {
      view = await action();
      return true;
    } catch (e) {
      error = message(e);
      refresh(instance.id);
      return false;
    } finally {
      busy = null;
    }
  }

  async function addName(event: SubmitEvent) {
    event.preventDefault();
    const name = newName.trim();
    if (!name) return;
    if (await run('add', () => api.setAllowlisted(instance.id, { name, allowed: true }))) {
      newName = '';
      notice = `${name} 님을 허용 목록에 넣었어요.`;
    }
  }

  async function toggleAllowed(p: PlayerEntry) {
    if (!p.name) return;
    const name = p.name;
    const allowed = !p.allowlisted;
    if (await run(keyOf(p), () => api.setAllowlisted(instance.id, { name, allowed }))) {
      notice = allowed ? `${name} 님을 허용 목록에 넣었어요.` : `${name} 님을 허용 목록에서 뺐어요.`;
    }
  }

  async function changeLevel(p: PlayerEntry, event: Event) {
    const select = event.currentTarget as HTMLSelectElement;
    const level = select.value as PermissionLevel;
    const xuid = p.xuid;
    if (!xuid) return;
    if (
      level === 'operator' &&
      !confirm(`${displayName(p)} 님을 운영자로 바꿀까요? 운영자는 게임 안에서 명령어를 쓰고 다른 플레이어를 관리할 수 있어요.`)
    ) {
      select.value = p.permission;
      return;
    }
    const wasOnline = p.online;
    const ok = await run(keyOf(p), () => api.setPlayerPermission(instance.id, { xuid, level }));
    if (!ok) {
      select.value = p.permission;
      return;
    }
    notice =
      wasOnline && level === 'visitor'
        ? `${displayName(p)} 님의 권한을 방문자로 저장했어요. 다시 접속하면 확실히 적용돼요.`
        : `${displayName(p)} 님의 권한을 ${PERMISSION_LABEL[level]}(으)로 바꿨어요.`;
  }
</script>

{#snippet row(p: PlayerEntry)}
  <li>
    <span class="dot" class:on={p.online} aria-hidden="true"></span>
    <div class="who">
      <span class="name" title={p.name ?? undefined}>{displayName(p)}</span>
      <span class="muted tags">
        {p.online ? '접속 중' : '오프라인'}{p.allowlisted ? ' · 허용 목록' : ''}{p.customPermission ? '' : ' · 기본 권한'}
      </span>
    </div>
    <div class="controls">
      {#if p.xuid}
        <select
          aria-label="{displayName(p)} 권한"
          value={p.permission}
          disabled={busy !== null || changing}
          onchange={(e) => changeLevel(p, e)}
        >
          {#each LEVELS as level (level)}
            <option value={level}>{PERMISSION_LABEL[level]}</option>
          {/each}
        </select>
      {:else}
        <span class="muted small waiting">첫 접속 후 권한 설정</span>
      {/if}
      {#if p.name}
        <button disabled={busy !== null || changing} onclick={() => toggleAllowed(p)}>
          {busy === keyOf(p) ? '적용 중…' : p.allowlisted ? '허용 해제' : '허용 추가'}
        </button>
      {/if}
    </div>
  </li>
{/snippet}

<div class="players">
  {#if error}
    <div class="banner danger" role="alert">{error}</div>
  {/if}
  {#if notice}
    <p class="ok small" role="status">{notice}</p>
  {/if}

  {#if view}
    {#if !view.allowlistEnabled}
      <p class="hint small">
        허용 목록이 꺼져 있어 주소를 아는 사람은 누구나 접속할 수 있어요.
        <a href={href.server(instance.id, 'network')}>외부 접속에서 변경</a>
      </p>
    {/if}
    {#if changing}
      <p class="hint small">서버가 시작하거나 종료하는 중이에요. 잠시 후 변경할 수 있어요.</p>
    {/if}

    <form class="panel add" onsubmit={addName}>
      <label for="new-player">허용 목록에 추가</label>
      <div class="add-row">
        <input
          id="new-player"
          bind:value={newName}
          placeholder="게이머태그 (예: Steve)"
          maxlength="32"
          autocomplete="off"
          spellcheck="false"
        />
        <button class="primary" type="submit" disabled={!newName.trim() || busy !== null || changing}>
          {busy === 'add' ? '추가 중…' : '추가'}
        </button>
      </div>
    </form>

    <section class="panel">
      <div class="head">
        <h2>접속 중</h2>
        <span class="badge" class:running={view.online > 0}>{view.online}명</span>
      </div>
      {#if online.length}
        <ul>
          {#each online as p (keyOf(p))}
            {@render row(p)}
          {/each}
        </ul>
      {:else}
        <p class="muted small">{view.running ? '지금 접속한 사람이 없어요.' : '서버가 실행 중일 때 접속자가 표시돼요.'}</p>
      {/if}
    </section>

    <section class="panel">
      <div class="head">
        <h2>다른 플레이어</h2>
        <span class="muted small">기본 권한: {PERMISSION_LABEL[view.defaultPermission]}</span>
      </div>
      {#if offline.length}
        <ul>
          {#each offline as p (keyOf(p))}
            {@render row(p)}
          {/each}
        </ul>
      {:else}
        <p class="muted small">허용 목록에 넣었거나 접속한 적 있는 사람이 여기에 표시돼요.</p>
      {/if}
    </section>

    <dl class="legend small">
      {#each LEVELS as level (level)}
        <div>
          <dt>{PERMISSION_LABEL[level]}</dt>
          <dd class="muted">{PERMISSION_HELP[level]}</dd>
        </div>
      {/each}
    </dl>
  {:else if !error}
    <p class="muted">불러오는 중…</p>
  {/if}
</div>

<style>
  .players {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }

  .banner {
    margin: 0;
  }

  .ok,
  .hint {
    margin: 0;
    padding: 8px 12px;
    border-radius: 8px;
    background: var(--surface-2);
  }

  .ok {
    color: var(--ok);
  }

  .hint a {
    color: var(--accent);
    white-space: nowrap;
  }

  .panel {
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius);
    padding: 12px 16px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .add label {
    font-size: 0.85rem;
    font-weight: 600;
  }

  .add-row {
    display: flex;
    gap: 8px;
  }

  input,
  select {
    font: inherit;
    border-radius: 8px;
    border: 1px solid var(--border);
    background: var(--surface);
    color: var(--text);
    padding: 6px 10px;
    min-height: 36px;
  }

  input {
    flex: 1;
    min-width: 0;
  }

  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  h2 {
    margin: 0;
    font-size: 0.95rem;
  }

  ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }

  li {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 0;
    border-top: 1px solid var(--border);
  }

  li:first-child {
    border-top: none;
  }

  .dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--border);
    flex: none;
  }

  .dot.on {
    background: var(--ok);
  }

  .who {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }

  .name {
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .tags {
    font-size: 0.78rem;
  }

  .controls {
    display: flex;
    align-items: center;
    gap: 6px;
    flex: none;
  }

  .controls button {
    min-height: 36px;
    white-space: nowrap;
  }

  .waiting {
    white-space: nowrap;
  }

  .legend {
    display: grid;
    gap: 2px;
    margin: 0;
    padding: 0 4px;
  }

  .legend div {
    display: flex;
    gap: 8px;
  }

  .legend dt {
    flex: none;
    width: 48px;
    font-weight: 600;
  }

  .legend dd {
    margin: 0;
    min-width: 0;
  }

  @media (max-width: 720px) {
    li {
      flex-wrap: wrap;
    }

    .who {
      flex-basis: calc(100% - 18px);
    }

    .controls {
      width: 100%;
    }

    .controls select,
    .controls button,
    .waiting {
      flex: 1;
      min-width: 0;
      min-height: 44px;
    }

    .waiting {
      display: flex;
      align-items: center;
      min-height: 0;
    }

    input,
    .add-row button {
      min-height: 44px;
    }
  }
</style>
