<script lang="ts" module>
  // 화면을 다시 열 때마다 배포를 받지 않도록, 이 창을 연 동안 확인한 결과를 서버별로 둔다
  const checked = new Map<string, { at: number; summary: string; upToDate: boolean }>();
</script>

<script lang="ts">
  // 개요의 배포 카드: 도트 퍼블리셔 배포 연결 상태와 새 배포가 있는지 (자세한 미리 보기·적용은 관리 탭)
  import { api, ApiError, type InstanceSummary } from '../lib/api';
  import { friendlyError } from '../lib/labels';
  import { formatDate } from '../lib/playerLabels';
  import { href } from '../lib/router.svelte';

  let { instance }: { instance: InstanceSummary } = $props();

  let link = $derived(instance.publisher ?? null);
  let result = $state<{ summary: string; upToDate: boolean } | null>(null);
  let busy = $state(false);
  let error = $state<string | null>(null);

  const KIND = { updated: '업데이트', added: '새로 넣음', repaired: '원래대로 맞춤', removed: '치움' } as const;

  async function check() {
    busy = true;
    error = null;
    try {
      const c = await api.checkPublisher(instance.id);
      const counts = (Object.keys(KIND) as (keyof typeof KIND)[])
        .map((k) => [k, c.changes.filter((x) => x.kind === k).length] as const)
        .filter(([, n]) => n > 0)
        .map(([k, n]) => `${KIND[k]} ${n}`);
      const upToDate = c.upToDate || counts.length === 0;
      result = { summary: upToDate ? '배포와 같아요' : counts.join(' · '), upToDate };
      checked.set(instance.id, { at: Date.now(), ...result });
    } catch (e) {
      error = e instanceof ApiError ? friendlyError(e.code) : '배포를 확인하지 못했어요.';
    } finally {
      busy = false;
    }
  }

  // 연결돼 있으면 처음 볼 때 한 번 확인한다 (이 창을 연 동안 10분 안이면 다시 받지 않음)
  $effect(() => {
    const id = instance.id;
    if (!link) {
      result = null;
      return;
    }
    const last = checked.get(id);
    if (last && Date.now() - last.at < 10 * 60_000) result = last;
    else check();
  });
</script>

<!-- Bedrock 서버는 배포에 연결한 뒤에만 개요에 보인다 (연결은 관리 탭) -->
{#if instance.kind === 'java' || link}
  <section class="panel dist">
    <div class="text">
      <h2>배포</h2>
      {#if link}
        <p class="small">
          <span class="muted">적용한 버전</span>
          {link.applied ? `${link.applied.version} · ${formatDate(link.applied.at)}` : '아직 없음'}
        </p>
        {#if busy}
          <p class="muted small">새 배포를 확인하는 중…</p>
        {:else if error}
          <p class="danger-text small">{error}</p>
        {:else if result}
          <p class="small" class:new={!result.upToDate}>
            {result.upToDate ? '✓ ' : '새 배포가 있어요 · '}{result.summary}
          </p>
        {/if}
      {:else}
        <p class="muted small">도트 퍼블리셔가 게시한 배포에 연결하면 플러그인·설정 파일을 그대로 맞춰요.</p>
      {/if}
    </div>
    <div class="actions">
      {#if link}
        <button class="small-btn" onclick={check} disabled={busy}>다시 확인</button>
        <a class="button small-btn" class:primary={result && !result.upToDate} href={href.server(instance.id, 'manage')}>
          {result && !result.upToDate ? '미리 보고 적용' : '자세히'}
        </a>
      {:else}
        <a class="button small-btn" href={href.server(instance.id, 'manage')}>배포 연결하기</a>
      {/if}
    </div>
  </section>
{/if}

<style>
  .dist {
    display: flex;
    align-items: center;
    gap: 16px;
  }
  .text {
    flex: 1;
    min-width: 0;
  }
  .text h2 {
    margin: 0 0 4px;
  }
  .text p {
    margin: 2px 0;
  }
  .new {
    color: var(--accent);
    font-weight: 600;
  }
  .actions {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
  }
</style>
