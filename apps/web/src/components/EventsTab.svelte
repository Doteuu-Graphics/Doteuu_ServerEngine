<script lang="ts">
  import { untrack } from 'svelte';
  import {
    api,
    ApiError,
    type EventCategoryState,
    type EventItem,
    type EventSettingsView,
    type InstanceSummary,
  } from '../lib/api';
  import {
    EVENT_CATEGORIES,
    PERIODS,
    actorLabel,
    categoryLabel,
    describeEvent,
    detailRows,
    involves,
    type PeriodId,
  } from '../lib/eventLabels';
  import { friendlyError } from '../lib/labels';
  import { href } from '../lib/router.svelte';
  import { store } from '../lib/store.svelte';
  import DiscordPanel from './DiscordPanel.svelte';

  let { instance }: { instance: InstanceSummary } = $props();

  const PAGE = 200;
  const SHOWN_MAX = 2000;

  let settings = $state<EventSettingsView | null>(null);
  /** 최근 것이 위 */
  let events = $state<EventItem[]>([]);
  let nextBefore = $state<number | null>(null);
  let loading = $state(false);
  let error = $state<string | null>(null);
  let damaged = $state(0);
  let paused = $state(false);
  /** 일시 정지 중에 들어온 항목 */
  let waiting = $state<EventItem[]>([]);
  let period = $state<PeriodId>('24h');
  let playerInput = $state('');
  let player = $state('');
  /** 고른 분류 (비어 있으면 화면 표시를 켠 분류 전부) */
  let picked = $state<string[]>([]);
  let openKey = $state<string | null>(null);
  /** 로그 위에 펼친 설정 (한 번에 하나) */
  let openPanel = $state<'settings' | 'discord' | null>(null);
  let saving = $state(false);
  let settingsNotice = $state<string | null>(null);

  let requestNo = 0;
  /** 화면에 넣은 가장 최근 시각. 실시간 항목은 이보다 새 것만 넣는다. */
  let newest = 0;

  /** 상태가 바뀔 때마다 instance 객체가 새로 오므로 ID가 바뀔 때만 처음부터 읽는다 */
  let instanceId = $derived(instance.id);
  let shownKey = $derived((settings?.categories ?? []).filter((c) => c.show).map((c) => c.id).join(','));
  let shown = $derived(settings?.categories.filter((c) => c.show) ?? []);
  let wanted = $derived(picked.length > 0 ? picked : shown.map((c) => c.id));
  let collectorOff = $derived(settings !== null && !settings.collectorEnabled);

  const keyOf = (e: EventItem) => `${e.t}:${e.admin ? 'a' : 'e'}`;

  function describe(e: unknown): string {
    return e instanceof ApiError ? friendlyError(e.code) : '이벤트를 불러오지 못했어요.';
  }

  async function loadSettings(id: string) {
    try {
      const next = await api.eventSettings(id);
      if (id === instance.id) settings = next;
    } catch (e) {
      error = describe(e);
    }
  }

  function since(): number | null {
    const ms = PERIODS.find((p) => p.id === period)?.ms ?? 0;
    return ms ? (Date.now() - ms) * 1000 : null;
  }

  async function load() {
    const no = ++requestNo;
    loading = true;
    error = null;
    waiting = [];
    openKey = null;
    try {
      const page = await api.events(instance.id, {
        limit: PAGE,
        since: since(),
        categories: picked,
        player: player || undefined,
      });
      if (no !== requestNo) return;
      events = page.events.reverse();
      nextBefore = page.nextBefore;
      damaged = page.damaged;
      newest = Math.max(events[0]?.t ?? 0, newest);
      ingest();
    } catch (e) {
      if (no === requestNo) error = describe(e);
    } finally {
      if (no === requestNo) loading = false;
    }
  }

  async function loadMore() {
    if (!nextBefore) return;
    const no = requestNo;
    loading = true;
    try {
      const page = await api.events(instance.id, {
        before: nextBefore,
        limit: PAGE,
        since: since(),
        categories: picked,
        player: player || undefined,
      });
      if (no !== requestNo) return;
      events = [...events, ...page.events.reverse()];
      nextBefore = page.nextBefore;
      damaged += page.damaged;
    } catch (e) {
      error = describe(e);
    } finally {
      loading = false;
    }
  }

  /** 실시간으로 받은 항목 중 조건에 맞는 새 것만 위에 붙인다 */
  function ingest() {
    const fresh = store
      .activity(instance.id)
      .filter((e) => e.t > newest && wanted.includes(e.category) && involves(e, player));
    if (fresh.length === 0) return;
    newest = fresh[fresh.length - 1].t;
    const add = [...fresh].reverse();
    if (paused) {
      waiting = [...add, ...waiting].slice(0, SHOWN_MAX);
    } else {
      events = [...add, ...events].slice(0, SHOWN_MAX);
    }
  }

  function resume() {
    paused = false;
    events = [...waiting, ...events].slice(0, SHOWN_MAX);
    waiting = [];
  }

  // 서버를 바꾸면 처음부터
  $effect(() => {
    const id = instanceId;
    untrack(() => {
      settings = null;
      events = [];
      newest = 0;
      picked = [];
      loadSettings(id);
    });
  });

  // 조건이 바뀌면 다시 읽는다 (설정을 읽은 뒤)
  $effect(() => {
    void [period, player, picked.join(','), shownKey, store.resyncTick];
    if (!settings) return;
    untrack(load);
  });

  // 실시간 항목
  $effect(() => {
    void store.activityVersion;
    untrack(ingest);
  });

  // 플레이어 이름은 입력이 멈추면 적용한다
  $effect(() => {
    const value = playerInput.trim();
    const timer = setTimeout(() => (player = value), 350);
    return () => clearTimeout(timer);
  });

  function togglePick(id: string) {
    picked = picked.includes(id) ? picked.filter((c) => c !== id) : [...picked, id];
  }

  async function changeSetting(category: EventCategoryState, field: 'record' | 'show', on: boolean) {
    if (!settings) return;
    const pick = (f: 'record' | 'show') =>
      settings!.categories.filter((c) => (c.id === category.id && f === field ? on : c[f])).map((c) => c.id);
    saving = true;
    settingsNotice = null;
    try {
      settings = await api.updateEventSettings(instance.id, { record: pick('record'), show: pick('show') });
      picked = picked.filter((id) => settings!.categories.some((c) => c.id === id && c.show));
      settingsNotice = '저장했어요.';
    } catch (e) {
      error = describe(e);
    } finally {
      saving = false;
    }
  }

  function time(t: number): string {
    const date = new Date(t / 1000);
    const today = new Date();
    const sameDay = date.toDateString() === today.toDateString();
    const clock = date.toLocaleTimeString('ko-KR', { hour: '2-digit', minute: '2-digit', second: '2-digit', hour12: false });
    return sameDay ? clock : `${date.getMonth() + 1}/${date.getDate()} ${clock}`;
  }
</script>

<div class="events">
  <section class="panel toolbar">
    <div class="row">
      <div class="live">
        {#if paused}
          <button class="primary" onclick={resume}>
            이어서 보기{waiting.length > 0 ? ` (새 이벤트 ${waiting.length}건)` : ''}
          </button>
        {:else}
          <span class="dot" class:on={instance.status === 'running'} aria-hidden="true"></span>
          <span class="small">{instance.status === 'running' ? '실시간으로 받는 중' : '서버가 꺼져 있어요'}</span>
          <button class="small-btn" onclick={() => (paused = true)}>일시 정지</button>
        {/if}
      </div>
      <div class="tools">
        <button
          class="small-btn"
          class:on={openPanel === 'settings'}
          aria-expanded={openPanel === 'settings'}
          onclick={() => (openPanel = openPanel === 'settings' ? null : 'settings')}
        >
          분류 설정
        </button>
        <button
          class="small-btn"
          class:on={openPanel === 'discord'}
          aria-expanded={openPanel === 'discord'}
          onclick={() => (openPanel = openPanel === 'discord' ? null : 'discord')}
        >
          디스코드
        </button>
      </div>
      <div class="filters">
        <label class="sr-only" for="event-period">기간</label>
        <select id="event-period" bind:value={period}>
          {#each PERIODS as p (p.id)}<option value={p.id}>{p.label}</option>{/each}
        </select>
        <label class="sr-only" for="event-player">플레이어</label>
        <input id="event-player" type="search" placeholder="플레이어 이름" bind:value={playerInput} autocomplete="off" />
      </div>
    </div>
    {#if shown.length > 0}
      <div class="chips" role="group" aria-label="분류">
        {#each shown as c (c.id)}
          <button
            class="chip"
            class:on={picked.includes(c.id)}
            aria-pressed={picked.includes(c.id)}
            onclick={() => togglePick(c.id)}
          >
            {categoryLabel(c.id)}
          </button>
        {/each}
        {#if picked.length > 0}
          <button class="chip clear" onclick={() => (picked = [])}>모두</button>
        {/if}
      </div>
    {/if}
  </section>

  {#if openPanel === 'settings'}
  <section class="panel settings">
    <div class="head">
      <h2>분류 설정</h2>
      <button class="small-btn" onclick={() => (openPanel = null)}>닫기</button>
    </div>
    {#if settings}
      <p class="muted small">
        <strong>기록</strong>은 디스크에 오래 남기고, <strong>화면</strong>은 이 목록에 보여 줘요. 활동 수집 애드온은 둘 중 하나라도 켠 분류만 보내요.
      </p>
      {#if settingsNotice}<p class="ok small" role="status">{settingsNotice}</p>{/if}
      <table>
        <thead>
          <tr><th scope="col">분류</th><th scope="col">기록</th><th scope="col">화면</th></tr>
        </thead>
        <tbody>
          {#each settings.categories as c (c.id)}
            <tr class:dim={c.source === 'collector' && collectorOff}>
              <th scope="row">
                <span class="name">{categoryLabel(c.id)}</span>
                <span class="muted tiny">
                  {EVENT_CATEGORIES[c.id]?.help ?? ''}{c.source === 'collector' ? ' · 활동 수집 필요' : ''}
                </span>
              </th>
              <td>
                <input
                  type="checkbox"
                  aria-label="{categoryLabel(c.id)} 기록"
                  checked={c.record}
                  disabled={saving || c.recordLocked}
                  onchange={(ev) => changeSetting(c, 'record', ev.currentTarget.checked)}
                />
              </td>
              <td>
                <input
                  type="checkbox"
                  aria-label="{categoryLabel(c.id)} 화면 표시"
                  checked={c.show}
                  disabled={saving}
                  onchange={(ev) => changeSetting(c, 'show', ev.currentTarget.checked)}
                />
              </td>
            </tr>
          {/each}
        </tbody>
      </table>
    {/if}
  </section>
  {:else if openPanel === 'discord'}
    <DiscordPanel {instance} onClose={() => (openPanel = null)} />
  {/if}

  {#if error}<div class="banner danger" role="alert">{error}</div>{/if}
  {#if collectorOff}
    <p class="muted small note">
      활동 수집이 꺼져 있어 서버·접속·관리 이벤트만 보여요. 블록·아이템·전투 같은 플레이어 행동은
      <a href={href.server(instance.id, 'manage')}>관리 탭의 활동 수집</a>을 켜야 받을 수 있어요.
    </p>
  {/if}

  <section class="panel list-panel">
    {#if events.length === 0}
      <p class="muted small empty">
        {loading ? '불러오는 중…' : settings && shown.length === 0 ? '화면에 보여 줄 분류가 없어요. 위의 분류 설정에서 켜 주세요.' : '이 조건에 맞는 이벤트가 없어요.'}
      </p>
    {:else}
      <ul class="list">
        {#each events as e (keyOf(e))}
          {@const text = describeEvent(e)}
          <li class:open={openKey === keyOf(e)}>
            <button class="item" onclick={() => (openKey = openKey === keyOf(e) ? null : keyOf(e))} aria-expanded={openKey === keyOf(e)}>
              <span class="time">{time(e.t)}</span>
              <span class="cat c-{e.category}">{categoryLabel(e.category)}</span>
              <span class="text">
                <span class="action">{text.action}</span>
                {#if text.target}<span class="target">{text.target}</span>{/if}
                {#if text.extra}<span class="muted extra">{text.extra}</span>{/if}
              </span>
              {#if e.by}<span class="who" title={e.admin ? '작업한 주체' : '플레이어'}>{e.admin ? actorLabel(e.by) : e.by}</span>{/if}
            </button>
            {#if openKey === keyOf(e)}
              <dl class="detail">
                {#each detailRows(e) as row (row.label)}
                  <div><dt>{row.label}</dt><dd>{row.value}</dd></div>
                {/each}
                <div><dt>시각</dt><dd>{new Date(e.t / 1000).toLocaleString('ko-KR')}</dd></div>
              </dl>
            {/if}
          </li>
        {/each}
      </ul>
      <div class="foot">
        {#if nextBefore}
          <button disabled={loading} onclick={loadMore}>{loading ? '불러오는 중…' : '이전 이벤트 더 보기'}</button>
        {:else}
          <span class="muted small">이 기간의 이벤트를 모두 보여 드렸어요.</span>
        {/if}
        {#if damaged > 0}<span class="muted small">손상된 기록 {damaged}줄은 건너뛰었어요.</span>{/if}
      </div>
    {/if}
    <p class="muted tiny trust">플레이어 이름과 아이템 이름은 게임에서 받은 값을 그대로 보여 줘요.</p>
  </section>

</div>

<style>
  .events {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }

  .panel {
    margin: 0;
  }

  .toolbar {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
  }

  .live {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--muted);
  }

  .dot.on {
    background: var(--ok);
    box-shadow: 0 0 0 3px var(--ok-soft);
  }

  .filters {
    display: flex;
    gap: 8px;
    min-width: 0;
  }

  select,
  input[type='search'] {
    min-height: 36px;
    padding: 6px 10px;
    border-radius: var(--radius-sm);
  }

  input[type='search'] {
    width: 160px;
    min-width: 0;
  }

  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }

  .chip {
    min-height: 30px;
    padding: 4px 12px;
    border-radius: 999px;
    font-size: 0.82rem;
    background: var(--surface-2);
  }

  .chip.on {
    background: var(--accent-soft);
    color: var(--accent-ink);
  }

  .chip.clear {
    background: transparent;
    color: var(--accent);
  }

  .note {
    margin: 0;
    padding: 0 4px;
  }

  .list-panel {
    padding: 6px 8px;
  }

  .empty {
    margin: 0;
    padding: 18px 10px;
  }

  .list {
    list-style: none;
    margin: 0;
    padding: 0;
  }

  .list li + li {
    border-top: 1px solid var(--separator);
  }

  .item {
    display: grid;
    grid-template-columns: 74px 82px minmax(0, 1fr) auto;
    align-items: center;
    gap: 10px;
    width: 100%;
    min-height: 40px;
    padding: 6px 8px;
    background: transparent;
    border-radius: var(--radius-sm);
    font-weight: 400;
    text-align: left;
  }

  .item:hover:not(:disabled) {
    background: var(--surface-2);
  }

  li.open .item {
    background: var(--surface-2);
  }

  .time {
    font-variant-numeric: tabular-nums;
    font-size: 0.8rem;
    color: var(--muted);
    white-space: nowrap;
  }

  .cat {
    justify-self: start;
    padding: 2px 8px;
    border-radius: 999px;
    font-size: 0.74rem;
    font-weight: 600;
    background: var(--surface-3);
    color: var(--muted);
    white-space: nowrap;
  }

  .cat.c-server,
  .cat.c-connection {
    background: var(--accent-soft);
    color: var(--accent-ink);
  }

  .cat.c-admin {
    background: var(--warn-soft);
    color: var(--warn);
  }

  .cat.c-combat {
    background: var(--danger-soft);
    color: var(--danger);
  }

  /* 목록은 한 줄로 줄이고, 긴 값은 상세 보기에서 전부 보여 준다 */
  .text {
    display: flex;
    align-items: baseline;
    gap: 8px;
    min-width: 0;
    overflow: hidden;
  }

  .action {
    flex: none;
    font-weight: 600;
  }

  .target,
  .extra {
    flex: 0 1 auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .extra {
    flex-shrink: 2;
    font-size: 0.82rem;
  }

  .who {
    max-width: 160px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 0.85rem;
    font-weight: 600;
  }

  .detail {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(180px, 1fr));
    gap: 6px 16px;
    margin: 4px 0 8px;
    padding: 10px 12px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
    font-size: 0.82rem;
  }

  .detail dt {
    color: var(--muted);
    font-size: 0.75rem;
  }

  .detail dd {
    margin: 0;
    overflow-wrap: anywhere;
    font-family: var(--mono);
  }

  .foot {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 10px 8px 4px;
  }

  .trust {
    margin: 4px 8px 6px;
  }

  .tiny {
    font-size: 0.75rem;
  }

  .tools {
    display: flex;
    gap: 6px;
    margin-left: auto;
  }

  .tools .on {
    background: var(--accent-soft);
    color: var(--accent-ink);
  }

  .settings .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
  }

  .settings h2 {
    margin: 0;
    font-size: 0.98rem;
  }

  .settings > p {
    margin: 10px 0 0;
  }

  .ok {
    color: var(--ok);
  }

  table {
    width: 100%;
    margin-top: 10px;
    border-collapse: collapse;
  }

  thead th {
    font-size: 0.78rem;
    color: var(--muted);
    font-weight: 600;
    text-align: center;
    padding: 4px 8px;
  }

  thead th:first-child {
    text-align: left;
  }

  tbody tr + tr {
    border-top: 1px solid var(--separator);
  }

  tbody th {
    display: flex;
    flex-direction: column;
    gap: 1px;
    padding: 8px 8px 8px 0;
    text-align: left;
    font-weight: 400;
  }

  tbody td {
    width: 64px;
    text-align: center;
  }

  tbody input {
    width: 18px;
    height: 18px;
  }

  tr.dim .name {
    color: var(--muted);
  }

  .name {
    font-weight: 600;
    font-size: 0.9rem;
  }

  @media (max-width: 720px) {
    .filters {
      width: 100%;
    }

    .tools {
      margin-left: 0;
    }

    .filters select,
    .filters input {
      flex: 1;
      min-height: 44px;
    }

    .item {
      grid-template-columns: auto minmax(0, 1fr);
      grid-template-areas:
        'time cat'
        'text text'
        'who who';
      gap: 4px 8px;
      padding: 8px;
    }

    .time {
      grid-area: time;
    }

    .cat {
      grid-area: cat;
    }

    .text {
      grid-area: text;
    }

    .who {
      grid-area: who;
      max-width: none;
      font-size: 0.8rem;
      color: var(--muted);
    }

    tbody td {
      width: 52px;
    }

    tbody input {
      width: 22px;
      height: 22px;
    }
  }
</style>
