<script lang="ts">
  import { pixelIcon, type PixelIconName } from '../lib/pixelArt';

  let {
    name,
    size = 32,
  }: {
    name: PixelIconName;
    /** 16의 배수일 때 가장 또렷하다. 배경 타일 없이 글자 옆에 그대로 놓는다 (D-044) */
    size?: number;
  } = $props();

  let paths = $derived(pixelIcon(name));
</script>

<svg viewBox="0 0 16 16" width={size} height={size} shape-rendering="crispEdges" aria-hidden="true">
  {#each paths as part (part.color)}<path d={part.d} fill={part.color} />{/each}
</svg>

<style>
  svg {
    flex: none;
    display: block;
  }
</style>
