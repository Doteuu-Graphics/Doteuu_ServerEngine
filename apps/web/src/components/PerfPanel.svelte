<script lang="ts">
  import { formatBytes } from '../lib/api';
  import {
    PERF_RANGES,
    cpuAxisMax,
    formatClock,
    formatCpu,
    memoryAxisMax,
    perfWindowStart,
    type PerfSample,
  } from '../lib/perf';
  import { store } from '../lib/store.svelte';
  import PerfChart from './PerfChart.svelte';

  let { instanceId }: { instanceId: string } = $props();

  /** 표로 보기에 넣는 최근 값 개수 */
  const TABLE_ROWS = 30;

  let hoverT = $state<number | null>(null);
  let tableOpen = $state(false);

  // 새 값이 들어올 때만 다시 계산한다
  let end = $derived.by(() => {
    void store.perfVersion;
    return Date.now();
  });
  let samples = $derived.by(() => {
    void store.perfVersion;
    const from = end - store.perfRange;
    return store.perfSamples(instanceId).filter((s) => s.t >= from);
  });
  let start = $derived(perfWindowStart(end, store.perfRange, samples[0]?.t ?? null));
  let cpuMax = $derived(cpuAxisMax(samples.map((s) => s.cpu)));
  let memMax = $derived(memoryAxisMax(samples.map((s) => s.mem)));
  let active = $derived(hoverT === null ? null : nearest(samples, hoverT));
  let recent = $derived(tableOpen ? samples.slice(-TABLE_ROWS).reverse() : []);

  function nearest(list: PerfSample[], t: number): PerfSample | null {
    let best: PerfSample | null = null;
    for (const s of list) {
      if (!best || Math.abs(s.t - t) < Math.abs(best.t - t)) best = s;
    }
    return best;
  }

  function step(delta: number) {
    if (!samples.length) return;
    const at = active ? samples.indexOf(active) : samples.length - 1;
    const next = Math.min(samples.length - 1, Math.max(0, at + delta));
    hoverT = samples[next].t;
  }
</script>

<section class="perf" aria-label="성능 그래프">
  <div class="head">
    <h2>성능</h2>
    <div class="ranges" role="radiogroup" aria-label="표시 기간">
      {#each PERF_RANGES as range (range.ms)}
        <button
          role="radio"
          aria-checked={store.perfRange === range.ms}
          class:on={store.perfRange === range.ms}
          onclick={() => (store.perfRange = range.ms)}
        >
          {range.label}
        </button>
      {/each}
    </div>
  </div>

  {#if samples.length === 0}
    <p class="muted small">값을 모으는 중이에요. 이 화면을 보는 동안 2초마다 기록해요.</p>
  {:else}
    <div class="charts">
      <PerfChart
        title="CPU (기기 전체 대비)"
        {samples}
        value={(s) => s.cpu}
        format={formatCpu}
        max={cpuMax}
        {start}
        {end}
        {active}
        onHover={(t) => (hoverT = t)}
        onStep={step}
      />
      <PerfChart
        title="메모리"
        {samples}
        value={(s) => s.mem}
        format={formatBytes}
        max={memMax}
        {start}
        {end}
        {active}
        onHover={(t) => (hoverT = t)}
        onStep={step}
      />
    </div>

    <details bind:open={tableOpen}>
      <summary class="small">표로 보기 (최근 {TABLE_ROWS}개)</summary>
      {#if tableOpen}
        <div class="table">
          <table>
            <thead>
              <tr><th scope="col">시각</th><th scope="col">CPU</th><th scope="col">메모리</th></tr>
            </thead>
            <tbody>
              {#each recent as s (s.t)}
                <tr><td>{formatClock(s.t)}</td><td>{formatCpu(s.cpu)}</td><td>{formatBytes(s.mem)}</td></tr>
              {/each}
            </tbody>
          </table>
        </div>
      {/if}
    </details>
  {/if}

  <p class="muted note">이 화면을 보는 동안의 값만 기록해요. 다른 화면에 있던 구간은 선이 끊겨 보여요.</p>
</section>

<style>
  .perf {
    display: flex;
    flex-direction: column;
    gap: 10px;
    margin-top: 12px;
    padding: 12px 16px;
    background: var(--surface);
    border: 1px solid var(--card-border);
    border-radius: var(--radius);
  }

  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
  }

  h2 {
    margin: 0;
    font-size: 0.95rem;
  }

  .ranges {
    display: flex;
    gap: 2px;
    padding: 2px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
  }

  .ranges button {
    border: none;
    background: transparent;
    color: var(--muted);
    padding: 3px 10px;
    font-size: 0.8rem;
    border-radius: var(--radius-xs);
  }

  .ranges button.on {
    background: var(--surface);
    color: var(--text);
    font-weight: 600;
  }

  .charts {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 16px;
  }

  summary {
    cursor: pointer;
    color: var(--muted);
  }

  .table {
    max-height: 220px;
    margin-top: 6px;
    overflow: auto;
    border: 1px solid var(--border);
    border-radius: var(--radius-sm);
  }

  table {
    width: 100%;
    border-collapse: collapse;
    font-size: 0.8rem;
    font-variant-numeric: tabular-nums;
  }

  th {
    position: sticky;
    top: 0;
    background: var(--surface-2);
    color: var(--muted);
    font-weight: 600;
  }

  th,
  td {
    padding: 4px 10px;
    text-align: right;
    border-bottom: 1px solid var(--border);
  }

  th:first-child,
  td:first-child {
    text-align: left;
  }

  tr:last-child td {
    border-bottom: none;
  }

  p {
    margin: 0;
  }

  .note {
    font-size: 0.75rem;
  }

  @media (max-width: 720px) {
    .charts {
      grid-template-columns: minmax(0, 1fr);
    }

    .ranges button {
      min-height: 44px;
      padding: 4px 12px;
    }
  }
</style>
