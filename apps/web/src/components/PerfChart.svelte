<script lang="ts">
  import { formatAgo, formatClock, perfSegments, type PerfSample } from '../lib/perf';

  let {
    title,
    samples,
    value,
    format,
    max,
    start,
    end,
    active,
    onHover,
    onStep,
  }: {
    title: string;
    samples: PerfSample[];
    value: (s: PerfSample) => number;
    format: (v: number) => string;
    max: number;
    start: number;
    end: number;
    /** 두 그래프가 함께 가리키는 시점 */
    active: PerfSample | null;
    onHover: (t: number | null) => void;
    onStep: (delta: number) => void;
  } = $props();

  const HEIGHT = 136;
  const M = { top: 8, right: 10, bottom: 22, left: 58 };

  let width = $state(320);

  let plotRight = $derived(Math.max(M.left + 40, width - M.right));
  let plotBottom = HEIGHT - M.bottom;

  const x = (t: number) => M.left + ((t - start) / Math.max(1, end - start)) * (plotRight - M.left);
  const y = (v: number) => M.top + (1 - Math.min(v, max) / max) * (plotBottom - M.top);

  let paths = $derived(
    perfSegments(samples).map((segment) => {
      const line = segment
        .map((s, i) => `${i ? 'L' : 'M'}${x(s.t).toFixed(1)} ${y(value(s)).toFixed(1)}`)
        .join('');
      const first = x(segment[0].t).toFixed(1);
      const last = x(segment[segment.length - 1].t).toFixed(1);
      return {
        key: segment[0].t,
        line: segment.length === 1 ? `${line}l0.01 0` : line,
        area: `${line}L${last} ${plotBottom}L${first} ${plotBottom}Z`,
      };
    }),
  );
  let ticks = $derived([max, max / 2, 0]);
  let latest = $derived(samples.at(-1) ?? null);
  let shown = $derived(active ?? latest);
  let startLabel = $derived(formatAgo(end - start));
  // 눈금은 0과 불필요한 소수점을 줄여 보여 준다
  const tickLabel = (tick: number) => (tick === 0 ? '0' : format(tick).replace(/\.0(?=%)/, ''));
  let index = $derived(active ? samples.indexOf(active) : samples.length - 1);
  let tooltipLeft = $derived(active ? Math.min(Math.max(x(active.t), 62), Math.max(62, width - 62)) : 0);

  function pointer(event: PointerEvent) {
    const box = (event.currentTarget as SVGElement).getBoundingClientRect();
    const px = event.clientX - box.left;
    const ratio = Math.min(1, Math.max(0, (px - M.left) / Math.max(1, plotRight - M.left)));
    onHover(start + ratio * (end - start));
  }

  function key(event: KeyboardEvent) {
    if (event.key === 'ArrowLeft') onStep(-1);
    else if (event.key === 'ArrowRight') onStep(1);
    else if (event.key === 'Escape') onHover(null);
    else return;
    event.preventDefault();
  }
</script>

<figure class="chart">
  <figcaption>
    <span class="name">{title}</span>
    <span class="now">{shown ? format(value(shown)) : '-'}</span>
    {#if active}<span class="muted when">{formatClock(active.t)}</span>{/if}
  </figcaption>

  <div class="plot" bind:clientWidth={width}>
    <svg
      viewBox={`0 0 ${width} ${HEIGHT}`}
      width={width}
      height={HEIGHT}
      role="slider"
      tabindex="0"
      aria-label={`${title} 그래프. 좌우 화살표로 시점을 옮겨요`}
      aria-valuemin={0}
      aria-valuemax={Math.max(0, samples.length - 1)}
      aria-valuenow={Math.max(0, index)}
      aria-valuetext={shown ? `${formatClock(shown.t)} ${format(value(shown))}` : '데이터 없음'}
      onpointermove={pointer}
      onpointerdown={pointer}
      onpointerleave={() => onHover(null)}
      onblur={() => onHover(null)}
      onkeydown={key}
    >
      {#each ticks as tick (tick)}
        <line class="grid" x1={M.left} x2={plotRight} y1={y(tick)} y2={y(tick)} />
        <text class="axis" x={M.left - 6} y={y(tick) + 3.5} text-anchor="end">{tickLabel(tick)}</text>
      {/each}
      <text class="axis" x={M.left} y={HEIGHT - 6}>{startLabel}</text>
      <text class="axis" x={plotRight} y={HEIGHT - 6} text-anchor="end">지금</text>

      {#each paths as path (path.key)}
        <path class="area" d={path.area} />
        <path class="line" d={path.line} />
      {/each}

      {#if active}
        <line class="cross" x1={x(active.t)} x2={x(active.t)} y1={M.top} y2={plotBottom} />
        <circle class="dot" cx={x(active.t)} cy={y(value(active))} r="4" />
      {:else if latest}
        <circle class="dot" cx={x(latest.t)} cy={y(value(latest))} r="4" />
      {/if}
    </svg>

    {#if active}
      <div class="tip" style={`left:${tooltipLeft}px`} aria-hidden="true">
        <strong>{format(value(active))}</strong>
        <span>{formatClock(active.t)}</span>
      </div>
    {/if}
  </div>
</figure>

<style>
  .chart {
    margin: 0;
    min-width: 0;
  }

  figcaption {
    display: flex;
    align-items: baseline;
    gap: 8px;
    margin-bottom: 4px;
  }

  .name {
    color: var(--muted);
    font-size: 0.82rem;
  }

  .now {
    font-weight: 600;
  }

  .when {
    margin-left: auto;
    font-size: 0.75rem;
    font-variant-numeric: tabular-nums;
  }

  .plot {
    position: relative;
    width: 100%;
    height: 136px;
  }

  svg {
    display: block;
    border-radius: var(--radius-xs);
    touch-action: pan-y;
    cursor: crosshair;
  }

  .grid {
    stroke: var(--border);
    stroke-width: 1;
    shape-rendering: crispEdges;
  }

  .axis {
    fill: var(--muted);
    font-size: 10.5px;
    font-variant-numeric: tabular-nums;
  }

  .line {
    fill: none;
    stroke: var(--chart-line);
    stroke-width: 2;
    stroke-linecap: round;
    stroke-linejoin: round;
  }

  .area {
    fill: var(--chart-line);
    opacity: 0.1;
  }

  .cross {
    stroke: var(--muted);
    stroke-width: 1;
    shape-rendering: crispEdges;
  }

  .dot {
    fill: var(--chart-line);
    stroke: var(--surface);
    stroke-width: 2;
  }

  .tip {
    position: absolute;
    top: 2px;
    transform: translateX(-50%);
    display: flex;
    flex-direction: column;
    align-items: center;
    padding: 3px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-xs);
    background: var(--surface-2);
    font-size: 0.75rem;
    line-height: 1.3;
    white-space: nowrap;
    pointer-events: none;
    font-variant-numeric: tabular-nums;
  }

  .tip span {
    color: var(--muted);
    font-size: 0.68rem;
  }
</style>
