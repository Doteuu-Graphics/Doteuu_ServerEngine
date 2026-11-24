<script lang="ts">
  import type { PlayerEntry } from '../lib/api';
  import { faceOf } from '../lib/playerFace';
  import { loadSkin } from '../lib/skins';

  let { instanceId, player, size = 36 }: { instanceId: string; player: PlayerEntry; size?: number } = $props();

  let photo = $state<string | null>(null);
  let generated = $derived(faceOf(player.xuid ?? player.name ?? ''));

  $effect(() => {
    const { xuid, skin } = player;
    if (!xuid || !skin) {
      photo = null;
      return;
    }
    let current = true;
    loadSkin(instanceId, xuid, skin.version).then((loaded) => {
      if (current) photo = loaded?.face ?? null;
    });
    return () => {
      current = false;
    };
  });
</script>

{#if photo}
  <img src={photo} alt="" width={size} height={size} />
{:else}
  <svg viewBox="0 0 8 8" width={size} height={size} shape-rendering="crispEdges" aria-hidden="true">
    {#each generated as part (part.color)}
      <path d={part.d} fill={part.color} />
    {/each}
  </svg>
{/if}

<style>
  svg,
  img {
    flex: none;
    display: block;
    border-radius: 4px;
  }

  img {
    image-rendering: pixelated;
  }
</style>
