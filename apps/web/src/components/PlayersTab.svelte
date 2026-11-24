<script lang="ts">
  import {
    api,
    ApiError,
    type InstanceSummary,
    type PermissionLevel,
    type PlayerEntry,
    type PlayerListView,
    type PlayersView,
  } from '../lib/api';
  import { askConfirm } from '../lib/confirm.svelte';
  import { PERMISSION_HELP, PERMISSION_LABEL, friendlyError } from '../lib/labels';
  import {
    PLAYER_FILTERS,
    PLAYER_VIEWS,
    banError,
    formatAgo,
    formatDate,
    formatPlayTime,
    playerKey as keyOf,
    playerName as displayName,
    type PlayerFilter,
  } from '../lib/playerLabels';
  import { prefs } from '../lib/preferences.svelte';
  import { href } from '../lib/router.svelte';
  import { store } from '../lib/store.svelte';
  import { withRo } from '../lib/tuningLabels';
  import BanForm from './BanForm.svelte';
  import Icon from './Icon.svelte';
  import PlayerDetail from './PlayerDetail.svelte';
  import PlayerFace from './PlayerFace.svelte';

  let { instance }: { instance: InstanceSummary } = $props();

  const LEVELS: PermissionLevel[] = ['visitor', 'member', 'operator'];

  type SortKey = 'name' | 'status' | 'permission' | 'lastSeen' | 'playSeconds' | 'sessionCount';
  const COLUMNS: { key: SortKey; label: string }[] = [
    { key: 'name', label: '플레이어' },
    { key: 'status', label: '상태' },
    { key: 'permission', label: '권한' },
    { key: 'lastSeen', label: '마지막 접속' },
    { key: 'playSeconds', label: '접속 시간' },
    { key: 'sessionCount', label: '횟수' },
  ];

  let view = $state<PlayersView | null>(null);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);
  let newName = $state('');
  let banName = $state('');
  let busy = $state<string | null>(null);
  let search = $state('');
  let filter = $state<PlayerFilter>('all');
  let selectedKey = $state<string | null>(null);
  let sortBy = $state<SortKey>('lastSeen');
  let sortDesc = $state(true);
  let viewId: string | null = null;
  let requestNo = 0;

  let changing = $derived(instance.status === 'starting' || instance.status === 'stopping');
  let counts = $derived(
    Object.fromEntries(
      PLAYER_FILTERS.map((f) => [f.id, view?.players.filter(f.match).length ?? 0]),
    ) as Record<PlayerFilter, number>,
  );
  let shown = $derived.by(() => {
    const match = PLAYER_FILTERS.find((f) => f.id === filter)?.match ?? (() => true);
    const needle = search.trim().toLowerCase();
    return (view?.players ?? []).filter(
      (p) =>
        match(p) &&
        (!needle || (p.name ?? '').toLowerCase().includes(needle) || (p.xuid ?? '').includes(needle)),
    );
  });
  let online = $derived(shown.filter((p) => p.online));
  let offline = $derived(shown.filter((p) => !p.online));
  let sorted = $derived.by(() => {
    const direction = sortDesc ? -1 : 1;
    return [...shown].sort((a, b) => {
      const order = compare(a, b, sortBy);
      return order !== 0 ? order * direction : displayName(a).localeCompare(displayName(b), 'ko');
    });
  });
  let selected = $derived(view?.players.find((p) => keyOf(p) === selectedKey) ?? null);
  let otherOnline = $derived(
    (view?.players ?? [])
      .filter((p) => p.online && p.name && keyOf(p) !== selectedKey)
      .map((p) => p.name as string),
  );

  // 접속·퇴장 이벤트와 서버 상태가 바뀔 때만 다시 읽는다 (주기적으로 묻지 않음)
  $effect(() => {
    const id = instance.id;
    void instance.status;
    void store.playersTick[id];
    if (viewId !== id) {
      viewId = id;
      view = null;
      selectedKey = null;
    }
    refresh(id);
  });

  function compare(a: PlayerEntry, b: PlayerEntry, key: SortKey): number {
    switch (key) {
      case 'name':
        return displayName(a).localeCompare(displayName(b), 'ko');
      case 'status':
        return Number(a.online) - Number(b.online);
      case 'permission':
        return LEVELS.indexOf(a.permission) - LEVELS.indexOf(b.permission);
      case 'lastSeen':
        return lastSeenValue(a) - lastSeenValue(b);
      case 'playSeconds':
        return a.playSeconds - b.playSeconds;
      case 'sessionCount':
        return a.sessionCount - b.sessionCount;
    }
  }

  function lastSeenValue(p: PlayerEntry): number {
    if (p.online) return Number.MAX_SAFE_INTEGER;
    return p.lastSeen ? new Date(p.lastSeen).getTime() : 0;
  }

  function sortColumn(key: SortKey) {
    if (sortBy === key) {
      sortDesc = !sortDesc;
    } else {
      sortBy = key;
      sortDesc = key !== 'name';
    }
  }

  async function refresh(id: string) {
    const no = ++requestNo;
    try {
      const next = await api.players(id);
      if (no === requestNo && id === instance.id) {
        view = next;
        // 조회가 켜져 있을 때만 묻는다. 받을 것이 없으면 엔진이 바로 끝낸다.
        if (next.skinLookup) api.syncSkins(id).catch(() => {});
      }
    } catch (e) {
      if (no === requestNo) error = message(e);
    }
  }

  function message(e: unknown): string {
    if (!(e instanceof ApiError)) return '요청을 처리하지 못했어요.';
    return banError(e.message) ?? `${friendlyError(e.code)} (${e.message})`;
  }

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

  async function toggleAllowed(p: PlayerEntry): Promise<boolean> {
    if (!p.name) return false;
    const name = p.name;
    const allowed = !p.allowlisted;
    const ok = await run(keyOf(p), () => api.setAllowlisted(instance.id, { name, allowed }));
    if (ok) notice = allowed ? `${name} 님을 허용 목록에 넣었어요.` : `${name} 님을 허용 목록에서 뺐어요.`;
    return ok;
  }

  async function setLevel(p: PlayerEntry, level: PermissionLevel): Promise<boolean> {
    const xuid = p.xuid;
    if (!xuid) return false;
    if (
      level === 'operator' &&
      !(await askConfirm({
        title: `${displayName(p)} 님을 운영자로 지정할까요?`,
        message: '운영자는 게임 안에서 명령어를 쓰고 다른 플레이어를 관리할 수 있어요. 게임 안의 /op 명령과 같아요.',
        confirmLabel: '운영자로 지정',
      }))
    ) {
      return false;
    }
    const wasOnline = p.online;
    const ok = await run(keyOf(p), () => api.setPlayerPermission(instance.id, { xuid, level }));
    if (ok) {
      notice =
        wasOnline && level === 'visitor'
          ? `${displayName(p)} 님의 권한을 방문자로 저장했어요. 다시 접속하면 확실히 적용돼요.`
          : `${displayName(p)} 님의 권한을 ${withRo(PERMISSION_LABEL[level])} 바꿨어요.`;
    }
    return ok;
  }

  function toggleOperator(p: PlayerEntry) {
    setLevel(p, p.permission === 'operator' ? 'member' : 'operator');
  }

  async function banTarget(
    target: { name: string | null; xuid: string | null },
    label: string,
    minutes: number | null,
    reason: string,
  ): Promise<boolean> {
    const ok = await run('ban', () =>
      api.banPlayer(instance.id, { ...target, reason: reason || null, durationMinutes: minutes }),
    );
    if (ok) notice = `${label} 님을 밴했어요.`;
    return ok;
  }

  async function banByName(minutes: number | null, reason: string): Promise<boolean> {
    const name = banName.trim();
    if (!name) return false;
    const ok = await banTarget({ name, xuid: null }, name, minutes, reason);
    if (ok) banName = '';
    return ok;
  }

  async function unban(p: PlayerEntry): Promise<boolean> {
    const ok = await run(keyOf(p), () => api.unbanPlayer(instance.id, { name: p.name, xuid: p.xuid }));
    if (ok) notice = `${displayName(p)} 님의 밴을 해제했어요. 허용 목록이 켜져 있으면 다시 추가해 주세요.`;
    return ok;
  }

  async function chooseView(next: PlayerListView) {
    if (next === prefs.playerView) return;
    try {
      await prefs.setPlayerView(next);
    } catch {
      error = '보기 방식을 저장하지 못했어요.';
    }
  }

  function clearMessages() {
    error = null;
    notice = null;
  }

  function openDetail(p: PlayerEntry) {
    clearMessages();
    selectedKey = keyOf(p);
  }

  function closeDetail() {
    selectedKey = null;
    clearMessages();
  }

  const statusLine = (p: PlayerEntry) =>
    p.ban ? (p.online ? '밴 · 내보내는 중' : '밴') : p.online ? '접속 중' : p.lastSeen ? `${formatAgo(p.lastSeen)} 접속` : '접속 기록 없음';
</script>

{#snippet row(p: PlayerEntry)}
  <li>
    <button class="who" onclick={() => openDetail(p)} aria-label="{displayName(p)} 상세 보기">
      <span class="face" class:on={p.online}><PlayerFace instanceId={instance.id} player={p} size={34} /></span>
      <span class="who-text">
        <span class="name" title={p.name ?? undefined}>{displayName(p)}</span>
        <span class="muted tags">
          {statusLine(p)} · {PERMISSION_LABEL[p.permission]}{p.allowlisted ? ' · 허용 목록' : ''}
        </span>
      </span>
    </button>
    <div class="controls">
      {#if p.xuid}
        <button
          class:op-on={p.permission === 'operator'}
          disabled={busy !== null || changing}
          onclick={() => toggleOperator(p)}
          title={p.permission === 'operator' ? '게임 안의 /deop 명령과 같아요' : '게임 안의 /op 명령과 같아요'}
        >
          {p.permission === 'operator' ? '운영자 해제' : '운영자 지정'}
        </button>
      {:else}
        <span class="muted small waiting">첫 접속 후 권한 설정</span>
      {/if}
      {#if p.ban}
        <button disabled={busy !== null || changing} onclick={() => unban(p)}>
          {busy === keyOf(p) ? '적용 중…' : '밴 해제'}
        </button>
      {:else if p.name}
        <button disabled={busy !== null || changing} onclick={() => toggleAllowed(p)}>
          {busy === keyOf(p) ? '적용 중…' : p.allowlisted ? '허용 해제' : '허용 추가'}
        </button>
      {/if}
    </div>
  </li>
{/snippet}

{#snippet card(p: PlayerEntry)}
  <li>
    <button class="card" onclick={() => openDetail(p)}>
      <span class="face big" class:on={p.online}><PlayerFace instanceId={instance.id} player={p} size={64} /></span>
      <span class="name" title={p.name ?? undefined}>{displayName(p)}</span>
      <span class="muted tags">{statusLine(p)}</span>
      <span class="chips">
        <span class="chip">{PERMISSION_LABEL[p.permission]}</span>
        {#if p.allowlisted}<span class="chip">허용</span>{/if}
        {#if p.ban}<span class="chip banned">밴</span>{/if}
      </span>
    </button>
  </li>
{/snippet}

<div class="players">
  {#if error && !selected}
    <div class="banner danger" role="alert">{error}</div>
  {/if}
  {#if notice && !selected}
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

    <details class="panel ban-add">
      <summary>이름으로 미리 밴</summary>
      <label class="ban-name">
        <span>게이머태그</span>
        <input bind:value={banName} placeholder="아직 접속하지 않은 플레이어도 가능" maxlength="32" autocomplete="off" spellcheck="false" />
      </label>
      <BanForm
        target={banName.trim()}
        busy={busy === 'ban'}
        disabled={!banName.trim() || busy !== null || changing}
        onSubmit={banByName}
      />
    </details>

    <div class="toolbar">
      <div class="search">
        <Icon name="search" />
        <input type="search" bind:value={search} placeholder="이름 또는 XUID 검색" aria-label="플레이어 검색" />
      </div>
      <div class="views" role="radiogroup" aria-label="보기 방식">
        {#each PLAYER_VIEWS as option (option.id)}
          <button
            role="radio"
            aria-checked={prefs.playerView === option.id}
            aria-label={`${option.label} 보기`}
            title={`${option.label} 보기`}
            class:on={prefs.playerView === option.id}
            onclick={() => chooseView(option.id)}
          >
            <Icon name={option.icon} />
          </button>
        {/each}
      </div>
      <div class="filters" role="group" aria-label="플레이어 필터">
        {#each PLAYER_FILTERS as option (option.id)}
          <button class:on={filter === option.id} aria-pressed={filter === option.id} onclick={() => (filter = option.id)}>
            {option.label} <span class="count">{counts[option.id]}</span>
          </button>
        {/each}
      </div>
    </div>

    {#if view.players.length === 0}
      <section class="panel">
        <p class="muted small">허용 목록에 넣었거나 접속한 적 있는 사람이 여기에 표시돼요.</p>
      </section>
    {:else if shown.length === 0}
      <section class="panel">
        <p class="muted small">조건에 맞는 플레이어가 없어요.</p>
      </section>
    {:else if prefs.playerView === 'table'}
      <!-- svelte-ignore a11y_no_noninteractive_tabindex (가로로 스크롤되는 표를 키보드로 움직인다) -->
      <div class="table-wrap" role="region" aria-label="플레이어 표" tabindex="0">
        <table>
          <thead>
            <tr>
              {#each COLUMNS as column (column.key)}
                <th aria-sort={sortBy === column.key ? (sortDesc ? 'descending' : 'ascending') : 'none'}>
                  <button onclick={() => sortColumn(column.key)}>
                    {column.label}{sortBy === column.key ? (sortDesc ? ' ↓' : ' ↑') : ''}
                  </button>
                </th>
              {/each}
            </tr>
          </thead>
          <tbody>
            {#each sorted as p (keyOf(p))}
              <tr>
                <th scope="row">
                  <button class="table-name" onclick={() => openDetail(p)}>
                    <PlayerFace instanceId={instance.id} player={p} size={24} />
                    <span>{displayName(p)}</span>
                  </button>
                </th>
                <td class:live={p.online && !p.ban} class:blocked={!!p.ban}>{p.ban ? '밴' : p.online ? '접속 중' : '오프라인'}</td>
                <td>{PERMISSION_LABEL[p.permission]}{p.allowlisted ? ' · 허용' : ''}</td>
                <td title={formatDate(p.lastSeen)}>{p.online ? '지금' : formatAgo(p.lastSeen)}</td>
                <td class="num">{formatPlayTime(p.playSeconds)}</td>
                <td class="num">{p.sessionCount.toLocaleString('ko-KR')}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    {:else}
      {#each [{ title: '접속 중', list: online }, { title: '다른 플레이어', list: offline }] as group (group.title)}
        {#if group.list.length}
          <section class="panel">
            <div class="head">
              <h2>{group.title}</h2>
              <span class="badge" class:running={group.title === '접속 중'}>{group.list.length}명</span>
            </div>
            {#if prefs.playerView === 'gallery'}
              <ul class="gallery">
                {#each group.list as p (keyOf(p))}
                  {@render card(p)}
                {/each}
              </ul>
            {:else}
              <ul class="rows">
                {#each group.list as p (keyOf(p))}
                  {@render row(p)}
                {/each}
              </ul>
            {/if}
          </section>
        {/if}
      {/each}
    {/if}

    <dl class="legend small">
      <div class="muted default-level">기본 권한: {PERMISSION_LABEL[view.defaultPermission]}</div>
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

{#if selected}
  {#key selectedKey}
    <PlayerDetail
      {instance}
      player={selected}
      others={otherOnline}
      busy={busy !== null}
      outerError={error}
      outerNotice={notice}
      onClearOuter={clearMessages}
      banBusy={busy === 'ban'}
      onBan={(p, minutes, reason) => banTarget({ name: p.name, xuid: p.xuid }, displayName(p), minutes, reason)}
      onUnban={unban}
      onSkinChanged={() => refresh(instance.id)}
      onPermission={setLevel}
      onAllowed={toggleAllowed}
      onClose={closeDetail}
    />
  {/key}
{/if}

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
    border-radius: var(--radius-sm);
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
    margin: 0;
    background: var(--surface);
    border: 1px solid var(--card-border);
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

  input {
    font: inherit;
    border-radius: var(--radius-sm);
    border: 1px solid var(--field-border);
    background: var(--field);
    color: var(--text);
    padding: 6px 10px;
    min-height: 36px;
  }

  input {
    flex: 1;
    min-width: 0;
  }

  .ban-add summary {
    min-height: 28px;
    font-size: 0.85rem;
    font-weight: 600;
    cursor: pointer;
  }

  .ban-name {
    display: flex;
    flex-direction: column;
    gap: 2px;
    font-size: 0.78rem;
    color: var(--muted);
  }

  .toolbar {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto;
    gap: 8px;
    align-items: center;
  }

  .search {
    display: flex;
    align-items: center;
    gap: 8px;
    padding-left: 10px;
    color: var(--muted);
    background: var(--field);
    border: 1px solid var(--field-border);
    border-radius: var(--radius-sm);
  }

  .search:focus-within {
    outline: 2px solid var(--accent);
    outline-offset: 1px;
  }

  .search input {
    border: none;
    background: transparent;
    outline: none;
    padding-left: 0;
  }

  .views {
    display: flex;
    gap: 2px;
    padding: 2px;
    background: var(--surface-3);
    border-radius: var(--radius-sm);
  }

  .views button {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 34px;
    height: 32px;
    padding: 0;
    border: none;
    background: transparent;
    color: var(--muted);
  }

  .views button.on {
    background: var(--surface);
    color: var(--text);
  }

  .filters {
    grid-column: 1 / -1;
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }

  .filters button {
    background: var(--surface);
    padding: 4px 12px;
    min-height: 32px;
    font-size: 0.85rem;
    border-radius: 999px;
  }

  .filters button.on {
    background: var(--accent);
    border-color: var(--accent);
    color: var(--accent-text);
    font-weight: 600;
  }

  .filters .count {
    font-variant-numeric: tabular-nums;
    opacity: 0.8;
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

  .rows li {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 6px 0;
    border-top: 1px solid var(--separator);
    content-visibility: auto;
    contain-intrinsic-size: auto 50px;
  }

  .rows li:first-child {
    border-top: none;
  }

  .who {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 4px 6px;
    margin-left: -6px;
    border: none;
    background: transparent;
    text-align: left;
  }

  .who-text {
    min-width: 0;
    display: flex;
    flex-direction: column;
  }

  .face {
    position: relative;
    display: block;
    flex: none;
  }

  .face.on::after {
    content: '';
    position: absolute;
    right: -3px;
    bottom: -3px;
    width: 11px;
    height: 11px;
    border-radius: 50%;
    background: var(--ok);
    border: 2px solid var(--surface);
  }

  .face.big.on::after {
    width: 15px;
    height: 15px;
  }

  .name {
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: 100%;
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

  .gallery {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(136px, 1fr));
    gap: 8px;
  }

  .card {
    width: 100%;
    height: 100%;
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 4px;
    padding: 14px 8px 10px;
    text-align: center;
    background: var(--surface);
  }

  .card .face {
    margin-bottom: 4px;
  }

  .chips {
    display: flex;
    flex-wrap: wrap;
    justify-content: center;
    gap: 4px;
    margin-top: 2px;
  }

  .chip {
    font-size: 0.72rem;
    padding: 1px 7px;
    border-radius: 999px;
    background: var(--surface-2);
    color: var(--muted);
  }

  .table-wrap {
    overflow-x: auto;
    background: var(--surface);
    border: 1px solid var(--card-border);
    border-radius: var(--radius);
  }

  table {
    width: 100%;
    min-width: 640px;
    border-collapse: collapse;
    font-size: 0.88rem;
  }

  thead th {
    padding: 0;
    text-align: left;
    border-bottom: 1px solid var(--border);
    white-space: nowrap;
  }

  thead button {
    width: 100%;
    min-height: 38px;
    padding: 6px 12px;
    border: none;
    border-radius: 0;
    background: transparent;
    color: var(--muted);
    font-size: 0.8rem;
    font-weight: 600;
    text-align: left;
  }

  tbody tr + tr > * {
    border-top: 1px solid var(--separator);
  }

  tbody th {
    padding: 0;
    font-weight: 600;
    text-align: left;
  }

  td {
    padding: 6px 12px;
    white-space: nowrap;
  }

  td.live {
    color: var(--ok);
    font-weight: 600;
  }

  td.blocked,
  .chip.banned {
    color: var(--danger);
    font-weight: 600;
  }

  td.num {
    font-variant-numeric: tabular-nums;
  }

  .table-name {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    max-width: 220px;
    min-height: 40px;
    padding: 4px 12px;
    border: none;
    border-radius: 0;
    background: transparent;
    font-weight: 600;
    text-align: left;
  }

  .table-name span {
    overflow: hidden;
    text-overflow: ellipsis;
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
    .rows li {
      flex-wrap: wrap;
    }

    .who {
      flex-basis: 100%;
      min-height: 44px;
    }

    .controls {
      width: 100%;
    }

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

    .ban-add summary {
      display: flex;
      align-items: center;
      min-height: 44px;
    }

    .views button {
      width: 44px;
      height: 40px;
    }

    .filters button {
      min-height: 40px;
    }

    .gallery {
      grid-template-columns: repeat(2, minmax(0, 1fr));
    }
  }
</style>
