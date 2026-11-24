<script lang="ts">
  import type { SkinModel } from '../lib/api';
  import { createSkinRenderer, type SkinRenderer } from '../lib/skin3d';
  import type { LoadedSkin } from '../lib/skins';

  let {
    skin,
    model,
    label,
    onUnavailable,
  }: {
    skin: LoadedSkin;
    model: SkinModel;
    label: string;
    /** WebGL을 쓸 수 없을 때 */
    onUnavailable: () => void;
  } = $props();

  const WIDTH = 170;
  const HEIGHT = 250;
  const DRAG_SPEED = 0.012;
  const KEY_STEP = 0.26;

  let holder: HTMLDivElement;
  let renderer: SkinRenderer | null = null;
  let dragging = false;
  let lastX = 0;
  let lastY = 0;

  // 모델이 바뀌면 WebGL 문맥을 새로 만들어야 해서 캔버스도 새로 만든다
  $effect(() => {
    const canvas = document.createElement('canvas');
    const scale = Math.min(window.devicePixelRatio || 1, 2);
    canvas.width = Math.round(WIDTH * scale);
    canvas.height = Math.round(HEIGHT * scale);
    canvas.style.width = '100%';
    canvas.style.height = '100%';
    canvas.style.display = 'block';
    holder.replaceChildren(canvas);
    const created = createSkinRenderer(canvas, skin.bitmap, model, skin.showHat, onUnavailable);
    renderer = created;
    if (!created) onUnavailable();
    return () => {
      created?.dispose();
      renderer = null;
      canvas.remove();
    };
  });

  function down(event: PointerEvent) {
    dragging = true;
    lastX = event.clientX;
    lastY = event.clientY;
    holder.setPointerCapture(event.pointerId);
  }

  function move(event: PointerEvent) {
    if (!dragging) return;
    // 터치의 세로 움직임은 화면 스크롤에 양보한다
    const pitch = event.pointerType === 'touch' ? 0 : (event.clientY - lastY) * DRAG_SPEED;
    renderer?.rotate((event.clientX - lastX) * DRAG_SPEED, pitch);
    lastX = event.clientX;
    lastY = event.clientY;
  }

  function up() {
    dragging = false;
  }

  function key(event: KeyboardEvent) {
    const steps: Record<string, [number, number]> = {
      ArrowLeft: [-KEY_STEP, 0],
      ArrowRight: [KEY_STEP, 0],
      ArrowUp: [0, -KEY_STEP],
      ArrowDown: [0, KEY_STEP],
    };
    if (event.key === 'Home') {
      event.preventDefault();
      renderer?.reset();
    } else if (steps[event.key]) {
      event.preventDefault();
      renderer?.rotate(...steps[event.key]);
    }
  }
</script>

<!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
<div
  bind:this={holder}
  class="viewer"
  role="img"
  aria-label={`${label}의 3D 스킨. 드래그하거나 화살표 키로 돌려 볼 수 있어요.`}
  title="드래그해서 돌려 보기"
  tabindex="0"
  style:width="{WIDTH}px"
  style:height="{HEIGHT}px"
  onpointerdown={down}
  onpointermove={move}
  onpointerup={up}
  onpointercancel={up}
  ondblclick={() => renderer?.reset()}
  onkeydown={key}
></div>

<style>
  .viewer {
    flex: none;
    cursor: grab;
    touch-action: pan-y;
    border-radius: var(--radius-sm);
  }

  .viewer:active {
    cursor: grabbing;
  }
</style>
