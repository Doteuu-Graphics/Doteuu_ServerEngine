<script lang="ts">
  // 서버 메모리: GB 단위 슬라이더와 권장값. 값은 MB로 주고받는다 (엔진 API 그대로).
  let {
    value = $bindable(),
    min,
    max,
    proxy = false,
    disabled = false,
  }: { value: number; min: number; max: number; proxy?: boolean; disabled?: boolean } = $props();

  // 0.5GB 단위 (프록시는 256MB 단위)
  let step = $derived(proxy ? 256 : 512);
  let gb = $derived((value / 1024).toFixed(value % 1024 === 0 ? 0 : 1));
  // 권장: 프록시 512MB, 서버 4GB (이 PC가 넉넉할 때), 이 PC 한도의 절반을 넘지 않게
  let recommended = $derived(proxy ? 512 : Math.max(min, Math.min(4096, Math.floor(max / 2 / 512) * 512)));

  function hint(mb: number): string {
    if (proxy) return '프록시는 월드가 없어 512MB면 충분해요.';
    if (mb < 2048) return '혼자 또는 몇 명이 쓰기에 알맞아요. 모드·플러그인이 많으면 부족할 수 있어요.';
    if (mb < 4096) return '친구 몇 명과 쓰기에 알맞아요.';
    if (mb <= 6144) return '10명 안팎이 함께 쓰기에 알맞아요.';
    return '많은 인원이나 큰 월드용이에요. PC의 다른 프로그램이 쓸 메모리도 남겨 두세요.';
  }
</script>

<div class="memory">
  <div class="top">
    <strong>{gb} GB</strong>
    <span class="muted small">권장 {(recommended / 1024).toFixed(recommended % 1024 === 0 ? 0 : 1)} GB</span>
    {#if value !== recommended}
      <button type="button" class="small-btn link" {disabled} onclick={() => (value = recommended)}>권장값으로</button>
    {/if}
  </div>
  <input type="range" {min} {max} {step} bind:value {disabled} aria-label="메모리" />
  <div class="scale muted small">
    <span>{(min / 1024).toFixed(1)} GB</span>
    <span>이 PC 최대 {(max / 1024).toFixed(0)} GB</span>
  </div>
  <p class="muted small">{hint(value)}</p>
</div>

<style>
  .memory {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .top {
    display: flex;
    align-items: baseline;
    gap: 10px;
  }
  input[type='range'] {
    width: 100%;
    accent-color: var(--accent);
  }
  .scale {
    display: flex;
    justify-content: space-between;
  }
  p {
    margin: 2px 0 0;
  }
</style>
