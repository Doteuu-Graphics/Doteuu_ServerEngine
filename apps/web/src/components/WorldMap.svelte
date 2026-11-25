<script lang="ts">
  import type { DimensionChunks, WorldSnapshot } from '../lib/api';
  import { isHostile, mobName } from '../lib/worldLabels';

  let {
    dimension,
    chunks,
    snapshot,
    spawn,
    focus,
  }: {
    /** 0 오버월드, 1 네더, 2 엔드 */
    dimension: number;
    chunks: DimensionChunks | null;
    snapshot: WorldSnapshot | null;
    spawn: [number, number, number] | null;
    /** 이 위치로 화면을 옮긴다 (바뀔 때마다) */
    focus: { x: number; z: number; key: number } | null;
  } = $props();

  const MIN_SCALE = 1 / 64;
  const MAX_SCALE = 16;

  let canvas = $state<HTMLCanvasElement | null>(null);
  let width = $state(600);
  let height = $state(420);
  /** 화면 가운데의 블록 좌표와 블록당 픽셀 */
  let view = $state({ x: 0, z: 0, scale: 1 });
  /** 사람이 지도를 움직이면 데이터가 바뀌어도 자동으로 맞추지 않는다 */
  let moved = false;
  let pointer = $state<{ x: number; z: number } | null>(null);
  let drag: { px: number; py: number; x: number; z: number } | null = null;

  let players = $derived(snapshot?.players.filter((p) => p.w === dimension) ?? []);
  let entities = $derived(snapshot?.entities.filter((e) => e[0] === dimension) ?? []);
  let loaded = $derived(snapshot?.loaded.filter((l) => l[0] === dimension) ?? []);

  /** 처음 열 때 볼 곳: 플레이어 → 생성된 청크 범위 → 스폰 */
  function fit() {
    const box = (() => {
      if (players.length > 0) {
        const xs = players.map((p) => p.x);
        const zs = players.map((p) => p.z);
        return [Math.min(...xs) - 64, Math.min(...zs) - 64, Math.max(...xs) + 64, Math.max(...zs) + 64];
      }
      if (chunks?.bounds) {
        const [a, b, c, d] = chunks.bounds;
        return [a * 16, b * 16, (c + 1) * 16, (d + 1) * 16];
      }
      if (spawn && dimension === 0) return [spawn[0] - 128, spawn[2] - 128, spawn[0] + 128, spawn[2] + 128];
      return [-128, -128, 128, 128];
    })();
    const [x0, z0, x1, z1] = box;
    const scale = Math.min(width / Math.max(32, x1 - x0), height / Math.max(32, z1 - z0)) * 0.9;
    view = { x: (x0 + x1) / 2, z: (z0 + z1) / 2, scale: clampScale(scale) };
  }

  function refit() {
    moved = false;
    fit();
  }

  const clampScale = (s: number) => Math.min(MAX_SCALE, Math.max(MIN_SCALE, s));
  const sx = (x: number) => (x - view.x) * view.scale + width / 2;
  const sz = (z: number) => (z - view.z) * view.scale + height / 2;

  function token(name: string, fallback: string): string {
    return getComputedStyle(document.documentElement).getPropertyValue(name).trim() || fallback;
  }

  function draw() {
    const ctx = canvas?.getContext('2d');
    if (!canvas || !ctx) return;
    const ratio = window.devicePixelRatio || 1;
    canvas.width = Math.round(width * ratio);
    canvas.height = Math.round(height * ratio);
    ctx.setTransform(ratio, 0, 0, ratio, 0, 0);
    const color = {
      bg: token('--surface-2', '#eee'),
      generated: token('--surface-3', '#ddd'),
      loaded: token('--accent-soft', 'rgba(46,122,87,.12)'),
      accent: token('--accent', '#2e7a57'),
      text: token('--text', '#222'),
      surface: token('--surface', '#fff'),
      muted: token('--muted', '#666'),
      danger: token('--danger', '#c4392f'),
      warn: token('--warn', '#9a5a00'),
    };
    ctx.fillStyle = color.bg;
    ctx.fillRect(0, 0, width, height);

    // 생성된 청크 (마지막 집계)
    if (chunks) {
      const size = chunks.cell * 16;
      const px = Math.max(1, size * view.scale);
      ctx.fillStyle = color.generated;
      for (const [cx, cz] of chunks.cells) {
        const x = sx(cx * size);
        const z = sz(cz * size);
        if (x > width || z > height || x + px < 0 || z + px < 0) continue;
        ctx.fillRect(x, z, px, px);
      }
    }
    // 지금 불러온 청크
    ctx.fillStyle = color.loaded;
    const chunkPx = Math.max(1, 16 * view.scale);
    for (const [, cx, cz] of loaded) {
      ctx.fillRect(sx(cx * 16), sz(cz * 16), chunkPx, chunkPx);
    }
    // 축 (x=0, z=0)
    ctx.strokeStyle = color.muted;
    ctx.globalAlpha = 0.25;
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.moveTo(sx(0), 0);
    ctx.lineTo(sx(0), height);
    ctx.moveTo(0, sz(0));
    ctx.lineTo(width, sz(0));
    ctx.stroke();
    ctx.globalAlpha = 1;
    // 스폰
    if (spawn && dimension === 0) {
      const x = sx(spawn[0]);
      const z = sz(spawn[2]);
      ctx.fillStyle = color.warn;
      ctx.beginPath();
      ctx.moveTo(x, z - 6);
      ctx.lineTo(x + 6, z);
      ctx.lineTo(x, z + 6);
      ctx.lineTo(x - 6, z);
      ctx.closePath();
      ctx.fill();
    }
    // 개체
    for (const [, t, x, z] of entities) {
      const hostile = isHostile(snapshot?.types[t] ?? '');
      ctx.fillStyle = hostile ? color.danger : color.muted;
      ctx.beginPath();
      ctx.arc(sx(x + 0.5), sz(z + 0.5), hostile ? 3 : 2.5, 0, Math.PI * 2);
      ctx.fill();
    }
    // 플레이어: 점 둘레에 배경색 고리를 둘러 겹쳐도 구분되게 한다
    ctx.font = '600 12px system-ui, sans-serif';
    ctx.textAlign = 'center';
    for (const p of players) {
      const x = sx(p.x + 0.5);
      const z = sz(p.z + 0.5);
      ctx.fillStyle = color.surface;
      ctx.beginPath();
      ctx.arc(x, z, 7, 0, Math.PI * 2);
      ctx.fill();
      ctx.fillStyle = color.accent;
      ctx.beginPath();
      ctx.arc(x, z, 5, 0, Math.PI * 2);
      ctx.fill();
      ctx.lineWidth = 3;
      ctx.strokeStyle = color.surface;
      ctx.strokeText(p.name, x, z - 11);
      ctx.fillStyle = color.text;
      ctx.fillText(p.name, x, z - 11);
    }
  }

  // 데이터가 오거나 차원을 바꾸면 사람이 움직이기 전까지 화면에 맞춘다
  $effect(() => {
    void [chunks, players.length > 0, width, height, dimension, spawn];
    if (!moved && width > 0) fit();
  });

  $effect(() => {
    if (!focus) return;
    moved = true;
    view = { ...view, x: focus.x, z: focus.z, scale: Math.max(view.scale, 2) };
  });

  $effect(() => {
    void [view, width, height, chunks, snapshot, dimension, spawn];
    draw();
  });

  // 밝기 테마가 바뀌면 다시 그린다
  $effect(() => {
    const media = window.matchMedia('(prefers-color-scheme: dark)');
    const redraw = () => draw();
    media.addEventListener('change', redraw);
    const observer = new MutationObserver(redraw);
    observer.observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme', 'class'] });
    return () => {
      media.removeEventListener('change', redraw);
      observer.disconnect();
    };
  });

  function toWorld(ev: PointerEvent | WheelEvent) {
    const rect = canvas!.getBoundingClientRect();
    const px = ev.clientX - rect.left;
    const py = ev.clientY - rect.top;
    return { px, py, x: view.x + (px - width / 2) / view.scale, z: view.z + (py - height / 2) / view.scale };
  }

  function zoom(factor: number, at?: { px: number; py: number; x: number; z: number }) {
    moved = true;
    const scale = clampScale(view.scale * factor);
    if (!at) {
      view = { ...view, scale };
      return;
    }
    // 커서 아래의 블록이 그대로 있게 한다
    view = { x: at.x - (at.px - width / 2) / scale, z: at.z - (at.py - height / 2) / scale, scale };
  }

  function onWheel(ev: WheelEvent) {
    ev.preventDefault();
    zoom(ev.deltaY < 0 ? 1.25 : 0.8, toWorld(ev));
  }

  function onDown(ev: PointerEvent) {
    canvas?.setPointerCapture(ev.pointerId);
    drag = { px: ev.clientX, py: ev.clientY, x: view.x, z: view.z };
    moved = true;
  }

  function onMove(ev: PointerEvent) {
    const at = toWorld(ev);
    pointer = { x: Math.floor(at.x), z: Math.floor(at.z) };
    if (drag) {
      view = { ...view, x: drag.x - (ev.clientX - drag.px) / view.scale, z: drag.z - (ev.clientY - drag.py) / view.scale };
    }
  }

  function onUp() {
    drag = null;
  }

  function onKey(ev: KeyboardEvent) {
    const step = 64 / view.scale;
    const moves: Record<string, [number, number]> = {
      ArrowLeft: [-step, 0],
      ArrowRight: [step, 0],
      ArrowUp: [0, -step],
      ArrowDown: [0, step],
    };
    if (moves[ev.key]) {
      ev.preventDefault();
      moved = true;
      view = { ...view, x: view.x + moves[ev.key][0], z: view.z + moves[ev.key][1] };
    } else if (ev.key === '+' || ev.key === '=') {
      zoom(1.25);
    } else if (ev.key === '-') {
      zoom(0.8);
    }
  }

  let summary = $derived(
    `월드 지도: 플레이어 ${players.length}명, 개체 ${entities.length}개${chunks ? `, 생성된 청크 ${chunks.chunks.toLocaleString('ko-KR')}개` : ''}. 화살표 키로 이동, +와 -로 확대·축소`,
  );
  let scaleLabel = $derived(view.scale >= 1 ? `1블록 = ${view.scale.toFixed(1)}px` : `1px = ${(1 / view.scale).toFixed(1)}블록`);
  let hostileTypes = $derived(
    [...new Set(entities.map((e) => snapshot?.types[e[1]] ?? ''))].filter(isHostile).map(mobName).slice(0, 3),
  );
</script>

<div class="map" bind:clientWidth={width}>
  <canvas
    bind:this={canvas}
    style:height="{height}px"
    tabindex="0"
    aria-label={summary}
    onwheel={onWheel}
    onpointerdown={onDown}
    onpointermove={onMove}
    onpointerup={onUp}
    onpointercancel={onUp}
    onpointerleave={() => (pointer = null)}
    onkeydown={onKey}
  ></canvas>
  <div class="controls">
    <button class="small-btn" aria-label="확대" onclick={() => zoom(1.5)}>+</button>
    <button class="small-btn" aria-label="축소" onclick={() => zoom(1 / 1.5)}>−</button>
    <button class="small-btn" onclick={refit}>맞춤</button>
  </div>
  <div class="readout small">
    {#if pointer}x {pointer.x}, z {pointer.z} · {/if}{scaleLabel}
  </div>
</div>
<ul class="legend small" aria-label="범례">
  <li><span class="key player"></span>플레이어</li>
  <li><span class="key hostile"></span>적대적 몹{hostileTypes.length ? ` (${hostileTypes.join(', ')})` : ''}</li>
  <li><span class="key mob"></span>다른 개체</li>
  {#if dimension === 0 && spawn}<li><span class="key spawn"></span>월드 스폰</li>{/if}
  <li><span class="key loaded"></span>지금 불러온 청크</li>
  {#if chunks}<li><span class="key generated"></span>생성된 청크 (마지막 집계)</li>{/if}
</ul>

<style>
  .map {
    position: relative;
    width: 100%;
  }

  canvas {
    display: block;
    width: 100%;
    border-radius: var(--radius-sm);
    cursor: grab;
    touch-action: none;
  }

  canvas:active {
    cursor: grabbing;
  }

  canvas:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }

  .controls {
    position: absolute;
    top: 10px;
    right: 10px;
    display: flex;
    gap: 4px;
  }

  .controls button {
    min-width: 34px;
    background: var(--surface);
    box-shadow: 0 1px 3px rgb(0 0 0 / 15%);
  }

  .readout {
    position: absolute;
    left: 10px;
    bottom: 8px;
    padding: 2px 8px;
    border-radius: 999px;
    background: var(--surface);
    color: var(--muted);
    font-family: var(--mono);
    font-size: 0.75rem;
    pointer-events: none;
  }

  .legend {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 14px;
    margin: 8px 0 0;
    padding: 0;
    list-style: none;
    color: var(--muted);
  }

  .legend li {
    display: flex;
    align-items: center;
    gap: 6px;
  }

  .key {
    width: 10px;
    height: 10px;
    border-radius: 50%;
  }

  .key.player {
    background: var(--accent);
    box-shadow: 0 0 0 2px var(--surface);
  }

  .key.hostile {
    background: var(--danger);
  }

  .key.mob {
    background: var(--muted);
  }

  .key.spawn {
    border-radius: 1px;
    transform: rotate(45deg) scale(0.85);
    background: var(--warn);
  }

  .key.loaded,
  .key.generated {
    border-radius: 2px;
    background: var(--accent-soft);
    outline: 1px solid var(--separator);
  }

  .key.generated {
    background: var(--surface-3);
  }
</style>
