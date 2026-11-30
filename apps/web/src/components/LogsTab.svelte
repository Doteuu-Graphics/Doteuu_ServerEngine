<script lang="ts">
  import { tick, untrack } from 'svelte';
  import {
    api,
    ApiError,
    type ExportFormat,
    type InstanceSummary,
    type LogEntry,
    type LogKind,
    type LogQuery,
  } from '../lib/api';
  import { PERIODS, type PeriodId } from '../lib/eventLabels';
  import { friendlyError } from '../lib/labels';
  import {
    LOG_CATEGORIES,
    LOG_KINDS,
    cardOf,
    clock,
    conditionOf,
    detailOf,
    fullTime,
    matchesLog,
    shortDate,
    shortTime,
    type LogFilter,
  } from '../lib/logView';
  import { readServerLine } from '../lib/logLine';
  import { faceOf } from '../lib/playerFace';
  import { store } from '../lib/store.svelte';
  import Icon from './Icon.svelte';

  let { instance, live = $bindable(true) }: { instance: InstanceSummary; live?: boolean } = $props();

  /** 한 줄 높이(px). 가상 스크롤은 줄 높이가 고정이라는 전제로 보이는 줄만 그린다. */
  const ROW = 58;
  const OVERSCAN = 20;
  const PAGE = 300;
  /** 화면에 들고 있는 최대 줄 수. 넘으면 오래된 줄을 내려놓고 다시 읽게 한다. */
  const KEEP = 20_000;

  let kind = $state<LogKind>('server');
  let period = $state<PeriodId>('24h');
  let qInput = $state('');
  let q = $state('');
  let playerInput = $state('');
  let player = $state('');
  /** 고른 분류 칩 (없으면 전체) */
  let picked = $state<string[]>([]);
  let placeOpen = $state(false);
  let xInput = $state('');
  let zInput = $state('');
  let radiusInput = $state('16');
  let place = $state<{ x: number; z: number; radius: number } | null>(null);

  /** 오래된 것이 위 */
  let entries = $state.raw<LogEntry[]>([]);
  let nextBefore = $state<number | null>(null);
  let searchedTo = $state<number | null>(null);
  let damaged = $state(0);
  let loading = $state(false);
  let error = $state<string | null>(null);
  /** 상세를 펼친 줄 (같은 시각의 줄이 있을 수 있어 객체로 고른다) */
  let selected = $state.raw<LogEntry | null>(null);

  let viewport = $state<HTMLDivElement | null>(null);
  let height = $state(400);
  let scrollTop = $state(0);
  /** 맨 아래를 보고 있으면 새 줄을 따라간다 */
  let follow = $state(true);
  let unseen = $state(0);

  let exportOpen = $state(false);
  let format = $state<ExportFormat>('text');
  let exporting = $state(false);
  let exportNotice = $state<string | null>(null);

  let requestNo = 0;
  /** 화면에 넣은 가장 최근 시각. 실시간 기록은 이보다 새 것만 넣는다. */
  let newest = 0;
  let activeSince: number | null = null;

  let instanceId = $derived(instance.id);
  let total = $derived(entries.length);
  let first = $derived(Math.max(0, Math.floor(scrollTop / ROW) - OVERSCAN));
  let last = $derived(Math.min(total, Math.ceil((scrollTop + height) / ROW) + OVERSCAN));
  let visible = $derived(entries.slice(first, last));
  /** 자바 서버는 활동 수집이 없어 접속·서버 이벤트만 남는다 */
  let categories = $derived(
    kind === 'activity' && instance.kind === 'java'
      ? LOG_CATEGORIES.activity.filter((c) => c.id === 'connection' || c.id === 'server')
      : LOG_CATEGORIES[kind],
  );
  let cond = $derived(conditionOf(kind, picked));
  let action = $derived(cond.action);
  let topic = $derived(cond.topic);
  let filtered = $derived(Boolean(q || player || action || topic || place));
  let kindHelp = $derived(LOG_KINDS.find((k) => k.id === kind)?.help ?? '');
  let today = $derived(shortDate(Date.now() * 1000));

  /** 최근 기록에 나온 플레이어 (이름 고르기 목록) */
  let knownPlayers = $derived.by(() => {
    const names = new Set<string>();
    for (const e of entries.slice(-1500)) {
      const name = kind === 'server' ? readServerLine(e.s, e.m ?? '').player : kind === 'activity' ? e.by : undefined;
      if (name) names.add(name);
      if (names.size >= 50) break;
    }
    return [...names].sort((a, b) => a.localeCompare(b));
  });

  function describe(e: unknown): string {
    if (e instanceof ApiError) {
      if (e.status === 403) return '이 작업은 관리자 권한이 필요해요.';
      return friendlyError(e.code);
    }
    return '로그를 불러오지 못했어요.';
  }

  function since(): number | null {
    const ms = PERIODS.find((p) => p.id === period)?.ms ?? 0;
    return ms ? (Date.now() - ms) * 1000 : null;
  }

  function filter(): LogFilter {
    return { since: activeSince, q, player, action, topic, place };
  }

  function query(before: number | null): LogQuery {
    return {
      kind,
      before,
      since: activeSince,
      limit: PAGE,
      q: q || undefined,
      player: player || undefined,
      action: action || undefined,
      topic: topic || undefined,
      x: place?.x ?? null,
      z: place?.z ?? null,
      radius: place?.radius ?? null,
    };
  }

  async function load() {
    const no = ++requestNo;
    loading = true;
    error = null;
    selected = null;
    activeSince = since();
    try {
      const page = await api.logs(instance.id, query(null));
      if (no !== requestNo) return;
      entries = page.entries;
      nextBefore = page.nextBefore;
      searchedTo = page.searchedTo ?? null;
      damaged = page.damaged;
      newest = entries.at(-1)?.t ?? activeSince ?? 0;
      follow = true;
      unseen = 0;
      ingest();
      await tick();
      scrollToEnd();
    } catch (e) {
      if (no === requestNo) {
        entries = [];
        error = describe(e);
      }
    } finally {
      if (no === requestNo) loading = false;
    }
  }

  /** 위로 이어서 오래된 기록을 읽는다 */
  async function loadOlder() {
    if (!nextBefore || loading) return;
    const no = requestNo;
    loading = true;
    try {
      const page = await api.logs(instance.id, query(nextBefore));
      if (no !== requestNo) return;
      const added = page.entries.length;
      entries = [...page.entries, ...entries];
      nextBefore = page.nextBefore;
      searchedTo = page.searchedTo ?? null;
      damaged += page.damaged;
      await tick();
      // 보던 자리를 유지한다
      if (viewport && added > 0) viewport.scrollTop += added * ROW;
    } catch (e) {
      error = describe(e);
    } finally {
      loading = false;
    }
  }

  /** 실시간으로 받은 기록 중 조건에 맞는 새 것만 아래에 붙인다 */
  function ingest() {
    if (!live) return;
    const f = filter();
    const fresh = store
      .liveLogs(instance.id)
      .filter((l) => l.kind === kind && l.entry.t > newest && matchesLog(kind, l.entry, f))
      .map((l) => l.entry);
    if (fresh.length === 0) return;
    newest = fresh[fresh.length - 1].t;
    let next = [...entries, ...fresh];
    if (next.length > KEEP) {
      next = next.slice(next.length - KEEP);
      nextBefore = next[0].t;
      searchedTo = null;
    }
    entries = next;
    if (!follow) unseen += fresh.length;
  }

  function scrollToEnd() {
    if (viewport) viewport.scrollTop = viewport.scrollHeight;
  }

  function jumpToEnd() {
    follow = true;
    unseen = 0;
    scrollToEnd();
  }

  function onScroll() {
    if (!viewport) return;
    scrollTop = viewport.scrollTop;
    follow = viewport.scrollTop + viewport.clientHeight >= viewport.scrollHeight - ROW;
    if (follow) unseen = 0;
    // 맨 위에 닿으면 이전 기록을 읽는다. 훑는 한도에 걸린 검색은 사람이 눌러 이어 간다.
    if (viewport.scrollTop < ROW * 3 && nextBefore && searchedTo === null && !loading) loadOlder();
  }

  function toggleLive() {
    live = !live;
    if (live) load();
  }

  function applyPlace(event: SubmitEvent) {
    event.preventDefault();
    const x = Number(xInput);
    const z = Number(zInput);
    const radius = Number(radiusInput || 16);
    if (!Number.isFinite(x) || !Number.isFinite(z) || xInput.trim() === '' || zInput.trim() === '') {
      error = '좌표 x와 z를 숫자로 넣어 주세요.';
      return;
    }
    if (!Number.isInteger(radius) || radius < 0 || radius > 100_000) {
      error = '반경은 0~100000 블록으로 넣어 주세요.';
      return;
    }
    place = { x: Math.round(x), z: Math.round(z), radius };
  }

  function clearPlace() {
    place = null;
    xInput = '';
    zInput = '';
  }

  function chooseKind(next: LogKind) {
    if (kind === next) return;
    kind = next;
    picked = [];
    if (next !== 'activity') {
      placeOpen = false;
      place = null;
    }
  }

  function toggleCategory(id: string) {
    picked = picked.includes(id) ? picked.filter((p) => p !== id) : [...picked, id];
  }

  /** 이 플레이어 기록만 */
  function onlyPlayer(name: string) {
    playerInput = name;
    player = name;
  }

  function toggleSelected(e: LogEntry) {
    selected = selected === e ? null : e;
  }

  function cardKey(event: KeyboardEvent, e: LogEntry) {
    if (event.key !== 'Enter' && event.key !== ' ') return;
    event.preventDefault();
    toggleSelected(e);
  }

  async function startExport() {
    exporting = true;
    exportNotice = null;
    error = null;
    try {
      const { limit: _limit, before: _before, ...conditions } = query(null);
      const link = await api.exportLogs(instance.id, {
        ...conditions,
        since: since(),
        format,
        offsetMinutes: -new Date().getTimezoneOffset(),
      });
      const a = document.createElement('a');
      a.href = link.url;
      a.download = link.fileName;
      document.body.append(a);
      a.click();
      a.remove();
      exportNotice = `${link.fileName} 내려받기를 시작했어요.`;
    } catch (e) {
      error = describe(e);
    } finally {
      exporting = false;
    }
  }

  // 서버가 바뀌면 처음부터
  $effect(() => {
    void instanceId;
    untrack(() => {
      entries = [];
      newest = 0;
    });
  });

  // 조건이 바뀌면 다시 읽는다
  $effect(() => {
    void [instanceId, kind, period, q, player, action, topic, place, store.resyncTick];
    untrack(load);
  });

  // 실시간 기록
  $effect(() => {
    void store.logVersion;
    untrack(ingest);
  });

  // 따라가는 중이면 새 줄이 올 때 맨 아래로
  $effect(() => {
    void total;
    if (follow) tick().then(scrollToEnd);
  });

  // 검색어·플레이어 이름은 입력이 멈추면 적용한다
  $effect(() => {
    const value = qInput.trim();
    const timer = setTimeout(() => (q = value), 400);
    return () => clearTimeout(timer);
  });
  $effect(() => {
    const value = playerInput.trim();
    const timer = setTimeout(() => (player = value), 400);
    return () => clearTimeout(timer);
  });
</script>

<div class="logs">
  <section class="panel toolbar">
    <div class="row">
      <div class="seg" role="tablist" aria-label="로그 종류">
        {#each LOG_KINDS as k (k.id)}
          <button role="tab" aria-selected={kind === k.id} class:on={kind === k.id} onclick={() => chooseKind(k.id)}>
            {k.label}
          </button>
        {/each}
      </div>
      <div class="tools">
        <button class="small-btn" class:on={live} aria-pressed={live} onclick={toggleLive}>
          <span class="dot" class:live aria-hidden="true"></span>
          {live ? '실시간 따라가는 중' : '실시간 꺼짐'}
        </button>
        <button
          class="small-btn"
          class:on={exportOpen}
          aria-expanded={exportOpen}
          onclick={() => {
            exportOpen = !exportOpen;
            exportNotice = null;
          }}
        >
          내보내기
        </button>
      </div>
    </div>
    <p class="muted tiny help">{kindHelp}</p>
    <div class="chips" role="group" aria-label="분류">
      <button class="chip all" class:on={picked.length === 0} aria-pressed={picked.length === 0} onclick={() => (picked = [])}>전체</button>
      {#each categories as c (c.id)}
        <button class="chip {c.tone}" class:on={picked.includes(c.id)} aria-pressed={picked.includes(c.id)} onclick={() => toggleCategory(c.id)}>
          <Icon name={c.icon} size={14} />{c.label}
        </button>
      {/each}
    </div>
    {#if kind === 'activity' && instance.kind === 'java'}
      <p class="muted tiny help">
        자바 서버는 블록·전투 같은 활동을 모으지 않아요. 채팅·접속·사망·명령은 <button class="link" onclick={() => chooseKind('server')}>서버 출력</button>의 분류로 볼 수 있어요.
      </p>
    {/if}
    <div class="filters">
      <label class="sr-only" for="log-period">기간</label>
      <select id="log-period" bind:value={period}>
        {#each PERIODS as p (p.id)}<option value={p.id}>{p.label}</option>{/each}
      </select>
      <label class="field grow">
        <Icon name="search" size={15} />
        <span class="sr-only">검색어</span>
        <input type="search" placeholder="내용 검색" bind:value={qInput} autocomplete="off" spellcheck="false" />
      </label>
      <label class="field" class:active={player}>
        <Icon name="person" size={15} />
        <span class="sr-only">플레이어</span>
        <input type="search" placeholder="플레이어" list="log-players" bind:value={playerInput} autocomplete="off" spellcheck="false" />
      </label>
      <datalist id="log-players">
        {#each knownPlayers as name (name)}<option value={name}></option>{/each}
      </datalist>
      {#if kind === 'activity'}
        <button class="small-btn" class:on={placeOpen || place} aria-expanded={placeOpen} onclick={() => (placeOpen = !placeOpen)}>
          {place ? `좌표 ${place.x}, ${place.z} ±${place.radius}` : '좌표로 찾기'}
        </button>
      {/if}
    </div>
    {#if kind === 'activity' && placeOpen}
      <form class="place" onsubmit={applyPlace}>
        <label><span class="small">x</span><input inputmode="numeric" bind:value={xInput} placeholder="예: 120" /></label>
        <label><span class="small">z</span><input inputmode="numeric" bind:value={zInput} placeholder="예: -340" /></label>
        <label><span class="small">반경(블록)</span><input inputmode="numeric" bind:value={radiusInput} /></label>
        <button class="small-btn" type="submit">적용</button>
        {#if place}<button class="small-btn" type="button" onclick={clearPlace}>좌표 조건 지우기</button>{/if}
      </form>
    {/if}
  </section>

  {#if exportOpen}
    <section class="panel export">
      <div class="head">
        <h2>파일로 내보내기</h2>
        <button class="small-btn" onclick={() => (exportOpen = false)}>닫기</button>
      </div>
      <p class="muted small">
        지금 고른 종류·기간·행동·검색어·플레이어{kind === 'activity' ? '·좌표' : ''} 조건에 맞는 기록을 <strong>모두</strong> 오래된 것부터 파일로 받아요.
        관리자 권한 작업이라 관리 로그에 남아요.
      </p>
      <div class="formats" role="radiogroup" aria-label="형식">
        <label><input type="radio" bind:group={format} value="text" /> 텍스트 (.txt) — 메모장으로 읽기</label>
        <label><input type="radio" bind:group={format} value="jsonl" /> JSON 줄 (.jsonl) — 다른 도구로 분석</label>
      </div>
      <div class="buttons">
        <button class="primary" disabled={exporting} onclick={startExport}>{exporting ? '준비하는 중…' : '파일 받기'}</button>
      </div>
      {#if exportNotice}<p class="ok small" role="status">{exportNotice}</p>{/if}
    </section>
  {/if}

  {#if error}<div class="banner danger" role="alert">{error}</div>{/if}

  <section class="panel list-panel">
    <div class="status small">
      <span class="muted">
        {#if loading && total === 0}불러오는 중…{:else}{total.toLocaleString('ko-KR')}줄{filtered ? ' (조건에 맞는 것만)' : ''}{/if}
      </span>
      {#if searchedTo !== null}
        <span class="searched">
          {shortTime(searchedTo)} 이후만 찾았어요.
          <button class="small-btn" disabled={loading} onclick={loadOlder}>{loading ? '찾는 중…' : '더 찾기'}</button>
        </span>
      {:else if nextBefore}
        <button class="small-btn" disabled={loading} onclick={loadOlder}>{loading ? '불러오는 중…' : '이전 기록 더 보기'}</button>
      {:else if total > 0}
        <span class="muted">이 기간의 처음까지 보여 드렸어요.</span>
      {/if}
      {#if damaged > 0}<span class="muted">손상된 기록 {damaged}줄은 건너뛰었어요.</span>{/if}
    </div>
    <div class="viewport" bind:this={viewport} bind:clientHeight={height} onscroll={onScroll} role="log" aria-live="off">
      <div class="spacer" style:height="{total * ROW}px">
        <div class="rows" style:transform="translateY({first * ROW}px)">
          <!-- 같은 시각의 줄이 있을 수 있어 키 없이 그린다 -->
          {#each visible as e}
            {@const c = cardOf(kind, e)}
            <div
              class="card {c.category.tone}"
              class:picked={selected === e}
              class:problem={c.level === 'ERROR' || c.level === 'FATAL' || c.level === 'SEVERE'}
              class:caution={c.level === 'WARN' || c.level === 'WARNING'}
              class:harmless={c.harmless}
              style:height="{ROW}px"
              role="button"
              tabindex="0"
              aria-pressed={selected === e}
              onclick={() => toggleSelected(e)}
              onkeydown={(ev) => cardKey(ev, e)}
            >
              <span class="ico" title={c.category.label}><Icon name={c.category.icon} size={15} /></span>
              <span class="body">
                <span class="top">
                  {#if c.player}
                    {@const name = c.player}
                    <button
                      class="who"
                      title="{name}의 기록만 보기"
                      onclick={(ev) => {
                        ev.stopPropagation();
                        onlyPlayer(name);
                      }}
                    >
                      <svg viewBox="0 0 8 8" width="14" height="14" shape-rendering="crispEdges" aria-hidden="true">
                        {#each faceOf(name) as part (part.color)}<path d={part.d} fill={part.color} />{/each}
                      </svg>
                      {name}
                    </button>
                  {:else if c.actor}
                    <span class="actor">{c.actor}</span>
                  {/if}
                  {#if c.harmless}
                    <span class="cat" title="일부 Windows에서 늘 나오는 시스템 정보 경고예요. 서버 동작에는 영향이 없어요.">무해한 경고</span>
                  {:else if c.category.id !== 'other'}
                    <span class="cat">{c.category.label}</span>
                  {/if}
                  {#if c.source}<span class="src">{c.source}</span>{/if}
                  {#if c.level}<span class="lv">{c.level}</span>{/if}
                </span>
                <span class="msg" class:mono={c.mono} class:quote={c.quote}>{c.text}</span>
              </span>
              <span class="when">
                <span class="clock">{clock(e.t)}</span>
                {#if shortDate(e.t) !== today}<span class="day">{shortDate(e.t)}</span>{/if}
              </span>
            </div>
          {/each}
        </div>
      </div>
      {#if total === 0 && !loading}
        <p class="empty muted small">
          {#if filtered}이 조건에 맞는 기록이 없어요.{:else if kind === 'activity'}활동 기록이 없어요. 관리 탭에서 활동 수집을 켠 서버만 기록돼요.{:else}이 기간의 기록이 없어요.{/if}
        </p>
      {/if}
    </div>
    {#if !follow && total > 0}
      <button class="jump" onclick={jumpToEnd}>맨 아래로 ↓{unseen > 0 ? ` (새 기록 ${unseen.toLocaleString('ko-KR')}줄)` : ''}</button>
    {/if}
  </section>

  {#if selected}
    {@const sel = cardOf(kind, selected)}
    <section class="panel detail-panel">
      <div class="head">
        <h2><span class="ico {sel.category.tone}"><Icon name={sel.category.icon} size={15} /></span>{sel.category.label} · {fullTime(selected.t)}</h2>
        <div class="tools">
          {#if sel.player && sel.player !== player}
            {@const name = sel.player}
            <button class="small-btn" onclick={() => onlyPlayer(name)}>{name}의 기록만 보기</button>
          {/if}
          <button class="small-btn" onclick={() => (selected = null)}>닫기</button>
        </div>
      </div>
      <dl class="detail">
        {#each detailOf(kind, selected) as row, i (i)}
          <div class:wide={row.value.length > 40}><dt>{row.label}</dt><dd>{row.value}</dd></div>
        {/each}
      </dl>
      <p class="muted tiny">서버 출력과 플레이어·아이템 이름은 게임에서 받은 값을 그대로 보여 줘요.</p>
    </section>
  {/if}
</div>

<style>
  .logs {
    display: flex;
    flex-direction: column;
    gap: 12px;
    /* 분류 색. 밝은 화면과 어두운 화면 모두에서 읽히는 중간 밝기 */
    --t-blue: #3f7fd0;
    --t-green: #2f9a4a;
    --t-red: #cf4b3a;
    --t-amber: #c07a10;
    --t-purple: #8a5cc7;
    --t-teal: #1f9a96;
  }

  .t-blue { --tone: var(--t-blue); }
  .t-green { --tone: var(--t-green); }
  .t-red { --tone: var(--t-red); }
  .t-amber { --tone: var(--t-amber); }
  .t-purple { --tone: var(--t-purple); }
  .t-teal { --tone: var(--t-teal); }
  .t-accent { --tone: var(--accent); }
  .t-warn { --tone: var(--warn); }
  .t-muted { --tone: var(--muted); }

  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }

  .chip {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    min-height: 30px;
    padding: 3px 11px;
    border-radius: 999px;
    border: 1px solid var(--border);
    background: transparent;
    font-size: 0.82rem;
    font-weight: 500;
    color: var(--muted);
  }

  .chip :global(svg) {
    color: var(--tone, var(--muted));
  }

  .chip:hover {
    background: var(--surface-2);
  }

  .chip.on {
    border-color: color-mix(in srgb, var(--tone, var(--accent)) 55%, transparent);
    background: color-mix(in srgb, var(--tone, var(--accent)) 15%, transparent);
    color: var(--text);
  }

  .link {
    min-height: 0;
    padding: 0;
    border: 0;
    background: none;
    color: var(--accent-ink);
    font: inherit;
    text-decoration: underline;
  }

  .field {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    padding: 0 10px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--field-border);
    background: var(--field);
    color: var(--muted);
  }

  .field.active {
    border-color: color-mix(in srgb, var(--accent) 50%, transparent);
    color: var(--accent-ink);
  }

  .field input {
    min-height: 34px;
    width: 140px;
    padding: 0;
    border: 0;
    background: transparent;
    outline: none;
  }

  .field.grow {
    flex: 1;
    min-width: 160px;
  }

  .field.grow input {
    width: 100%;
  }

  .field:focus-within {
    outline: 2px solid color-mix(in srgb, var(--accent) 45%, transparent);
    outline-offset: 1px;
  }

  .panel {
    margin: 0;
  }

  .toolbar {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
  }

  .seg {
    display: inline-flex;
    padding: 3px;
    gap: 2px;
    border-radius: 999px;
    background: var(--surface-2);
  }

  .seg button {
    min-height: 32px;
    padding: 4px 14px;
    border-radius: 999px;
    background: transparent;
    font-size: 0.86rem;
  }

  .seg button.on {
    background: var(--surface);
    color: var(--text);
    box-shadow: 0 1px 2px rgb(0 0 0 / 12%);
  }

  .tools {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }

  .tools .on {
    background: var(--accent-soft);
    color: var(--accent-ink);
  }

  .dot {
    display: inline-block;
    width: 8px;
    height: 8px;
    margin-right: 4px;
    border-radius: 50%;
    background: var(--muted);
  }

  .dot.live {
    background: var(--ok);
  }

  .help {
    margin: 0;
  }

  .filters {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }

  .filters .on {
    background: var(--accent-soft);
    color: var(--accent-ink);
  }

  select,
  .place input {
    min-height: 36px;
    padding: 6px 10px;
    border-radius: var(--radius-sm);
    min-width: 0;
  }

  .place {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-end;
    gap: 8px;
    padding: 10px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
  }

  .place label {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .place input {
    width: 110px;
    background: var(--surface);
  }

  .export {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
  }

  h2 {
    margin: 0;
    font-size: 0.98rem;
  }

  .export p,
  .detail-panel p {
    margin: 0;
  }

  .formats {
    display: flex;
    flex-direction: column;
    gap: 6px;
    font-size: 0.9rem;
  }

  .buttons {
    display: flex;
    gap: 8px;
  }

  .ok {
    color: var(--ok);
  }

  .list-panel {
    position: relative;
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px;
  }

  .status {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 12px;
    min-height: 30px;
    padding: 0 6px;
  }

  .searched {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    color: var(--warn);
  }

  .viewport {
    position: relative;
    height: max(320px, calc(100dvh - 360px));
    overflow: auto;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
  }

  .spacer {
    position: relative;
  }

  .rows {
    position: absolute;
    left: 0;
    right: 0;
    top: 0;
  }

  .card {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 0 12px 0 10px;
    border-bottom: 1px solid var(--separator);
    border-left: 3px solid transparent;
    cursor: pointer;
    font-size: 0.86rem;
    box-sizing: border-box;
  }

  .card:hover {
    background: var(--surface-3);
  }

  .card:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: -2px;
  }

  .card.picked {
    background: var(--accent-soft);
  }

  .card.caution {
    border-left-color: var(--warn);
    background: color-mix(in srgb, var(--warn) 6%, transparent);
  }

  .card.harmless,
  .card.harmless.problem,
  .card.harmless.caution {
    opacity: 0.55;
    border-left-color: transparent;
    background: transparent;
  }

  .card.problem {
    border-left-color: var(--danger);
    background: color-mix(in srgb, var(--danger) 7%, transparent);
  }

  .ico {
    flex: none;
    display: inline-grid;
    place-items: center;
    width: 30px;
    height: 30px;
    border-radius: 50%;
    color: var(--tone);
    background: color-mix(in srgb, var(--tone) 15%, transparent);
  }

  .body {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .top {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    white-space: nowrap;
    font-size: 0.76rem;
  }

  .who {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    min-height: 0;
    max-width: 180px;
    padding: 1px 7px 1px 3px;
    border: 0;
    border-radius: 999px;
    background: var(--surface-3);
    color: var(--text);
    font-size: 0.78rem;
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .who:hover {
    background: var(--accent-soft);
    color: var(--accent-ink);
  }

  .who svg {
    flex: none;
    border-radius: 3px;
  }

  .actor {
    font-weight: 600;
    color: var(--text);
  }

  .cat {
    color: var(--tone);
    font-weight: 600;
  }

  .src {
    padding: 0 6px;
    border-radius: 6px;
    background: var(--surface-3);
    color: var(--muted);
    font-family: var(--mono);
    font-size: 0.72rem;
  }

  .lv {
    padding: 0 6px;
    border-radius: 6px;
    font-size: 0.7rem;
    font-weight: 700;
    background: var(--warn-soft);
    color: var(--warn);
  }

  .problem .lv {
    background: var(--danger-soft);
    color: var(--danger);
  }

  .msg {
    min-width: 0;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
    color: var(--text);
  }

  .msg.mono {
    font-family: var(--mono);
    font-size: 0.8rem;
  }

  .msg.quote {
    align-self: flex-start;
    max-width: 100%;
    padding: 1px 10px;
    border-radius: 4px 12px 12px 12px;
    background: color-mix(in srgb, var(--t-blue) 12%, transparent);
  }

  .when {
    flex: none;
    display: flex;
    flex-direction: column;
    align-items: flex-end;
    font-family: var(--mono);
    color: var(--muted);
  }

  .clock {
    font-size: 0.78rem;
  }

  .day {
    font-size: 0.68rem;
  }

  .empty {
    position: absolute;
    inset: 0;
    display: grid;
    place-items: center;
    margin: 0;
    padding: 16px;
    text-align: center;
  }

  .jump {
    position: absolute;
    right: 20px;
    bottom: 20px;
    font-size: 0.8rem;
    padding: 4px 12px;
    box-shadow: 0 2px 8px rgb(0 0 0 / 18%);
  }

  .detail-panel {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .detail-panel h2 {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .detail {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(180px, 1fr));
    gap: 6px 16px;
    margin: 0;
    font-size: 0.84rem;
  }

  .detail .wide {
    grid-column: 1 / -1;
  }

  .detail dt {
    color: var(--muted);
    font-size: 0.75rem;
  }

  .detail dd {
    margin: 0;
    overflow-wrap: anywhere;
    white-space: pre-wrap;
    font-family: var(--mono);
  }

  .tiny {
    font-size: 0.75rem;
  }

  @media (max-width: 720px) {
    .seg {
      width: 100%;
    }

    .seg button {
      flex: 1;
      min-height: 40px;
      padding: 4px 8px;
    }

    .filters select,
    .filters .field {
      flex: 1 1 45%;
      min-height: 44px;
    }

    .field input {
      width: 100%;
    }

    .chip {
      min-height: 36px;
    }

    .viewport {
      height: max(300px, calc(100dvh - 420px));
    }

    .who {
      max-width: 110px;
    }

    .card {
      gap: 8px;
      padding: 0 8px;
    }

    .src {
      display: none;
    }
  }
</style>
