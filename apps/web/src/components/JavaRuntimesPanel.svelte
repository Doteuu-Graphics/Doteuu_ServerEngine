<script lang="ts">
  // 설정 › 정보: 설치된 자바 런타임. 쓰는 서버가 없는 것만 지울 수 있다(필요하면 엔진이 다시 받는다).
  import { onMount } from 'svelte';
  import { api, ApiError, formatBytes, type InstalledRuntime } from '../lib/api';
  import { askConfirm } from '../lib/confirm.svelte';

  let list = $state<InstalledRuntime[] | null>(null);
  let error = $state<string | null>(null);
  let busy = $state<number | null>(null);

  const describe = (e: unknown) => (e instanceof ApiError ? e.message : '엔진에 연결하지 못했어요.');

  onMount(async () => {
    try {
      list = await api.javaRuntimes();
    } catch (e) {
      error = describe(e);
    }
  });

  async function remove(r: InstalledRuntime) {
    const ok = await askConfirm({
      title: `Java ${r.major} 런타임을 지울까요?`,
      message: `${formatBytes(r.bytes)}를 비워요. 쓰는 서버가 없어요. 나중에 이 버전이 필요하면 서버를 시작하거나 복원·업데이트할 때 엔진이 다시 받아요.`,
      confirmLabel: '지우기',
      danger: true,
    });
    if (!ok) return;
    busy = r.major;
    error = null;
    try {
      list = await api.removeJavaRuntime(r.major);
    } catch (e) {
      error = describe(e);
    } finally {
      busy = null;
    }
  }

  let unused = $derived((list ?? []).filter((r) => r.usedBy.length === 0));
</script>

<section class="panel">
  <div class="panel-head">
    <h2>자바 런타임</h2>
    {#if list?.length}<span class="muted small">모두 {formatBytes(list.reduce((n, r) => n + r.bytes, 0))}{unused.length ? ` · 안 쓰는 것 ${unused.length}개` : ''}</span>{/if}
  </div>
  <p class="desc">자바 서버를 돌리려고 엔진이 받은 Temurin 런타임이에요. 아무 서버도 쓰지 않는 것은 지워도 돼요.</p>
  {#if error}<p class="banner">{error}</p>{/if}
  {#if !list}
    <p class="muted small">불러오는 중…</p>
  {:else if list.length === 0}
    <p class="muted small">설치된 자바 런타임이 없어요.</p>
  {:else}
    <ul class="rows">
      {#each list as r (r.major)}
        <li>
          <div class="text">
            <b>Java {r.major}</b>
            <span class="muted small">{r.version ?? ''} · {formatBytes(r.bytes)}</span>
            <span class="small" class:muted={r.usedBy.length === 0}>
              {r.usedBy.length ? `쓰는 서버: ${r.usedBy.join(', ')}` : '쓰는 서버 없음'}
            </span>
          </div>
          {#if r.usedBy.length === 0}
            <button class="delete" disabled={busy !== null} onclick={() => remove(r)}>{busy === r.major ? '지우는 중…' : '지우기'}</button>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}
</section>

<style>
  .rows {
    list-style: none;
    margin: 8px 0 0;
    padding: 0;
    display: grid;
    gap: 8px;
  }
  li {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 10px 12px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
  }
  .text {
    flex: 1;
    display: flex;
    flex-wrap: wrap;
    gap: 4px 12px;
    align-items: baseline;
    min-width: 0;
  }
</style>
