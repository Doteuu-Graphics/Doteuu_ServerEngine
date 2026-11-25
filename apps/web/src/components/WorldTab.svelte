<script lang="ts">
  import { untrack } from 'svelte';
  import { api, ApiError, type CollectorStatus, type InstanceSummary, type WorldView } from '../lib/api';
  import { copyText } from '../lib/clipboard';
  import { friendlyError } from '../lib/labels';
  import { href } from '../lib/router.svelte';
  import { store } from '../lib/store.svelte';
  import { DIMENSIONS, formatSize, isHostile, mobName } from '../lib/worldLabels';
  import WorldMap from './WorldMap.svelte';

  let { instance }: { instance: InstanceSummary } = $props();

  /** 이 시간보다 오래된 위치는 "멈춤"으로 본다 */
  const STALE_MS = 5_000;

  let view = $state<WorldView | null>(null);
  let collector = $state<CollectorStatus | null>(null);
  let error = $state<string | null>(null);
  let counting = $state(false);
  let dimension = $state(0);
  let focus = $state<{ x: number; z: number; key: number } | null>(null);
  let copied = $state(false);
  let now = $state(Date.now());

  let instanceId = $derived(instance.id);
  let running = $derived(instance.status === 'running');
  let live = $derived(store.worldSnapshots[instance.id] ?? null);
  let snapshot = $derived(running ? (live?.snapshot ?? null) : null);
  let age = $derived(live ? now - live.at : Infinity);
  let tps = $derived(running ? (store.worldTps[instance.id] ?? null) : null);
  let dimChunks = $derived(view?.chunks?.dimensions.find((d) => d.id === DIMENSIONS[dimension].id) ?? null);
  let players = $derived(snapshot?.players ?? []);
  let counts = $derived(
    (snapshot?.counts ?? [])
      .filter(([w]) => w === dimension)
      .map(([, t, n]) => ({ id: snapshot!.types[t], n }))
      .sort((a, b) => b.n - a.n),
  );
  let entityTotal = $derived(counts.reduce((sum, c) => sum + c.n, 0));
  let disk = $derived(view?.disk ?? null);

  function describe(e: unknown): string {
    if (e instanceof ApiError) {
      if (e.message.includes('stop the server')) return '청크는 서버를 정지한 뒤에 셀 수 있어요.';
      if (e.message.includes('started while counting')) return '세는 동안 서버가 시작돼서 멈췄어요. 서버를 정지하면 다시 셀 수 있어요.';
      if (e.message.includes('not been created')) return '아직 월드가 없어요. 서버를 한 번 시작하면 만들어져요.';
      return friendlyError(e.code);
    }
    return '월드 정보를 불러오지 못했어요.';
  }

  async function load(id: string) {
    error = null;
    try {
      const [next, status] = await Promise.all([api.world(id), api.collector(id).catch(() => null)]);
      if (id !== instance.id) return;
      view = next;
      collector = status;
      // 서버가 꺼져 있고 집계가 없거나 지난 것이면 낮은 우선순위로 센다
      if (!next.running && next.exists && (!next.chunks || next.chunksStale) && !next.counting) count();
    } catch (e) {
      error = describe(e);
    }
  }

  async function count() {
    const id = instance.id;
    counting = true;
    error = null;
    try {
      const next = await api.countChunks(id);
      if (id === instance.id) view = next;
    } catch (e) {
      error = describe(e);
    } finally {
      counting = false;
    }
  }

  async function copySeed() {
    if (view?.level?.seed && (await copyText(view.level.seed))) {
      copied = true;
      setTimeout(() => (copied = false), 1500);
    }
  }

  function show(x: number, z: number, w: number) {
    dimension = w;
    focus = { x, z, key: Date.now() };
  }

  // 서버를 바꾸거나 상태가 바뀌면(정지까지 끝나면 청크를 셀 수 있다) 다시 읽는다
  let status = $derived(instance.status);
  $effect(() => {
    const id = instanceId;
    void status;
    untrack(() => load(id));
  });

  // 위치가 멈췄는지 보려고 1초마다 시계를 돌린다 (화면을 보는 동안만)
  $effect(() => {
    if (!running) return;
    const timer = setInterval(() => (now = Date.now()), 1000);
    return () => clearInterval(timer);
  });

  const when = (secs: number | null | undefined) => (secs ? new Date(secs * 1000).toLocaleString('ko-KR') : '-');
</script>

<div class="world">
  {#if error}<div class="banner danger" role="alert">{error}</div>{/if}

  {#if view && !view.exists}
    <section class="panel">
      <p class="muted">아직 월드가 없어요. 서버를 한 번 시작하면 “{view.levelName}” 월드가 만들어져요.</p>
    </section>
  {/if}

  <div class="cards">
    <section class="panel card">
      <h2>월드 용량</h2>
      {#if disk}
        <p class="big">{formatSize(disk.totalBytes)}</p>
        <p class="muted small">파일 {disk.files.toLocaleString('ko-KR')}개</p>
        <div class="bar" role="img" aria-label="지형 데이터 {formatSize(disk.dbBytes)}, 팩 {formatSize(disk.packBytes)}, 기타 {formatSize(disk.otherBytes)}">
          <span class="db" style:flex-grow={disk.dbBytes}></span>
          <span class="packs" style:flex-grow={disk.packBytes}></span>
          <span class="other" style:flex-grow={disk.otherBytes}></span>
        </div>
        <ul class="parts small">
          <li><span class="key db"></span>지형·개체 데이터 <strong>{formatSize(disk.dbBytes)}</strong></li>
          <li><span class="key packs"></span>월드의 팩 <strong>{formatSize(disk.packBytes)}</strong></li>
          <li><span class="key other"></span>월드 정보 등 <strong>{formatSize(disk.otherBytes)}</strong></li>
        </ul>
      {:else}
        <p class="muted small">{view ? '월드 폴더가 없어요.' : '불러오는 중…'}</p>
      {/if}
    </section>

    <section class="panel card">
      <div class="head">
        <h2>생성된 청크</h2>
        {#if view?.exists && !running}
          <button class="small-btn" disabled={counting} onclick={count}>{counting ? '세는 중…' : '다시 세기'}</button>
        {/if}
      </div>
      {#if view?.chunks}
        <p class="big">{view.chunks.total.toLocaleString('ko-KR')}개</p>
        <ul class="parts small">
          {#each DIMENSIONS as d (d.id)}
            {@const found = view.chunks.dimensions.find((x) => x.id === d.id)}
            <li>{d.label} <strong>{(found?.chunks ?? 0).toLocaleString('ko-KR')}</strong></li>
          {/each}
        </ul>
        <p class="muted tiny">
          {when(view.chunks.countedAt)} 집계 · {view.chunks.tookMs.toLocaleString('ko-KR')}ms{view.chunks.skipped ? ` · 읽지 못한 부분 ${view.chunks.skipped}곳` : ''}
          {#if view.chunksStale}<br /><span class="warn-text">그 뒤로 월드가 바뀌었어요.{running ? ' 서버를 정지하면 다시 셀 수 있어요.' : ''}</span>{/if}
        </p>
      {:else if counting}
        <p class="muted small">월드 파일을 읽어 세는 중…</p>
      {:else if running}
        <p class="muted small">서버가 실행 중이에요. 월드 파일을 직접 읽으므로 서버를 정지했을 때 셀 수 있어요.</p>
      {:else}
        <p class="muted small">-</p>
      {/if}
    </section>

    <section class="panel card">
      <h2>월드 정보</h2>
      <dl class="info small">
        <div><dt>이름</dt><dd>{view?.level?.levelName ?? view?.levelName ?? '-'}</dd></div>
        <div>
          <dt>시드</dt>
          <dd class="seed">
            <code>{view?.level?.seed ?? '-'}</code>
            {#if view?.level?.seed}<button class="small-btn" onclick={copySeed}>{copied ? '복사함' : '복사'}</button>{/if}
          </dd>
        </div>
        <div><dt>월드 스폰</dt><dd>{view?.level?.spawn ? `${view.level.spawn[0]}, ${view.level.spawn[2]}` : '-'}</dd></div>
        <div><dt>마지막 저장</dt><dd>{when(view?.level?.lastPlayed)}</dd></div>
        <div>
          <dt>업적</dt>
          <dd>
            {#if view?.level?.loadedInCreative}
              <span class="warn-text">크리에이티브로 연 적이 있어 업적을 얻을 수 없어요</span>
            {:else if view?.level?.loadedInCreative === false}
              크리에이티브 기록 없음
            {:else}-{/if}
          </dd>
        </div>
      </dl>
    </section>
  </div>

  <section class="panel map-panel">
    <div class="head">
      <h2>지도</h2>
      <div class="seg" role="tablist" aria-label="차원">
        {#each DIMENSIONS as d (d.id)}
          <button role="tab" aria-selected={dimension === d.index} class:on={dimension === d.index} onclick={() => (dimension = d.index)}>
            {d.label}
          </button>
        {/each}
      </div>
    </div>
    <p class="status small">
      {#if !running}
        <span class="muted">서버가 꺼져 있어 실시간 위치는 없어요. 생성된 청크만 보여요.</span>
      {:else if collector && !collector.enabled}
        <span class="muted">
          실시간 위치는 활동 수집 애드온이 보내요. <a href={href.server(instance.id, 'manage')}>관리 탭에서 활동 수집</a>을 켜면 볼 수 있어요.
        </span>
      {:else if !live}
        <span class="muted">위치를 받는 중…</span>
      {:else if age > STALE_MS}
        <span class="warn-text">위치가 {Math.round(age / 1000)}초 전 값이에요.</span>
      {:else}
        <span class="dot" aria-hidden="true"></span> 1초마다 갱신 · 불러온 청크만 보여요{snapshot?.truncated ? ' · 개체가 많아 일부 위치만 표시' : ''}
        {#if tps !== null}
          <span class="tps" class:slow={tps < 18} title="정상은 20이에요. 낮을수록 서버가 밀려 있어요.">
            서버 틱 속도 {Math.min(20, tps).toFixed(1)} TPS
          </span>
        {/if}
      {/if}
    </p>
    <WorldMap {dimension} chunks={dimChunks} {snapshot} spawn={view?.level?.spawn ?? null} {focus} />
  </section>

  {#if running && snapshot}
    <div class="cards two">
      <section class="panel card">
        <h2>접속 중인 플레이어 {players.length}명</h2>
        {#if players.length === 0}
          <p class="muted small">지금 접속한 플레이어가 없어요.</p>
        {:else}
          <ul class="rows">
            {#each players as p (p.name)}
              <li>
                <button class="row" onclick={() => show(p.x, p.z, p.w)}>
                  <strong>{p.name}</strong>
                  <span class="muted small">{DIMENSIONS[p.w]?.label} · {p.x}, {p.y}, {p.z}</span>
                </button>
              </li>
            {/each}
          </ul>
        {/if}
      </section>
      <section class="panel card">
        <h2>{DIMENSIONS[dimension].label} 개체 {entityTotal.toLocaleString('ko-KR')}개</h2>
        <p class="muted tiny">불러온 청크 안의 개체만 셀 수 있어요. 조회에 {snapshot.tookMs.toFixed(1)}ms 걸렸어요.</p>
        {#if counts.length === 0}
          <p class="muted small">이 차원에서 불러온 개체가 없어요.</p>
        {:else}
          <table class="counts small">
            <thead><tr><th scope="col">종류</th><th scope="col">수</th></tr></thead>
            <tbody>
              {#each counts.slice(0, 15) as c (c.id)}
                <tr>
                  <td><span class="key" class:hostile={isHostile(c.id)}></span>{mobName(c.id)}</td>
                  <td>{c.n.toLocaleString('ko-KR')}</td>
                </tr>
              {/each}
            </tbody>
          </table>
          {#if counts.length > 15}<p class="muted tiny">그 밖에 {counts.length - 15}종류</p>{/if}
        {/if}
      </section>
    </div>
  {/if}
</div>

<style>
  .world {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }

  .panel {
    margin: 0;
  }

  .cards {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(240px, 1fr));
    gap: 12px;
  }

  .card {
    display: flex;
    flex-direction: column;
    gap: 6px;
    min-width: 0;
  }

  .head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  h2 {
    margin: 0;
    font-size: 0.95rem;
  }

  p {
    margin: 0;
  }

  .big {
    font-size: 1.6rem;
    font-weight: 700;
    font-variant-numeric: tabular-nums;
  }

  .tiny {
    font-size: 0.75rem;
  }

  .warn-text {
    color: var(--warn);
  }

  .bar {
    display: flex;
    gap: 2px;
    height: 8px;
    margin: 4px 0;
    border-radius: 999px;
    overflow: hidden;
    background: var(--surface-2);
  }

  .bar span {
    flex-basis: 0;
    min-width: 0;
  }

  .db,
  .key.db {
    background: var(--accent);
  }

  .packs,
  .key.packs {
    background: var(--warn);
  }

  .other,
  .key.other {
    background: var(--muted);
  }

  .parts {
    display: flex;
    flex-direction: column;
    gap: 3px;
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .parts li {
    display: flex;
    align-items: center;
    gap: 6px;
  }

  .parts strong {
    margin-left: auto;
    font-variant-numeric: tabular-nums;
  }

  .key {
    display: inline-block;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    margin-right: 6px;
    background: var(--muted);
  }

  .key.hostile {
    background: var(--danger);
  }

  .info {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin: 0;
  }

  .info div {
    display: flex;
    flex-wrap: wrap;
    justify-content: space-between;
    gap: 2px 10px;
  }

  .info dt {
    color: var(--muted);
    flex: none;
  }

  .info dd {
    margin: 0;
    text-align: right;
    overflow-wrap: anywhere;
  }

  .seed {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-left: auto;
  }

  .seed code {
    font-size: 0.8rem;
  }

  .map-panel {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .status {
    display: flex;
    align-items: center;
    gap: 6px;
    min-height: 20px;
  }

  .tps {
    margin-left: auto;
    padding: 1px 8px;
    border-radius: 999px;
    background: var(--surface-2);
    font-variant-numeric: tabular-nums;
    font-weight: 600;
  }

  .tps.slow {
    color: var(--warn);
    background: var(--warn-soft);
  }

  .dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--ok);
  }

  .seg {
    display: inline-flex;
    padding: 3px;
    gap: 2px;
    border-radius: 999px;
    background: var(--surface-2);
  }

  .seg button {
    min-height: 30px;
    padding: 3px 12px;
    border-radius: 999px;
    background: transparent;
    font-size: 0.84rem;
  }

  .seg button.on {
    background: var(--surface);
    box-shadow: 0 1px 2px rgb(0 0 0 / 12%);
  }

  .rows {
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .row {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 1px;
    width: 100%;
    padding: 6px 8px;
    background: transparent;
    font-weight: 400;
    text-align: left;
  }

  .counts {
    width: 100%;
    border-collapse: collapse;
  }

  .counts th {
    color: var(--muted);
    font-weight: 600;
    text-align: left;
    padding: 2px 4px;
  }

  .counts td {
    padding: 4px;
    border-top: 1px solid var(--separator);
  }

  .counts td:last-child,
  .counts th:last-child {
    text-align: right;
    font-variant-numeric: tabular-nums;
  }


</style>
