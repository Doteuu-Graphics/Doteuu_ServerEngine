<script lang="ts">
  import { api, ApiError, type CollectorStatus, type InstanceSummary } from '../lib/api';
  import { friendlyError } from '../lib/labels';

  let { instance }: { instance: InstanceSummary } = $props();

  const LABELS: Record<string, { label: string; help: string }> = {
    player: { label: '플레이어', help: '사망, 부활, 게임 모드, 이모트' },
    movement: { label: '차원 이동', help: '네더·엔드 이동' },
    block: { label: '블록', help: '설치, 파괴' },
    interaction: { label: '상호작용', help: '블록·개체 사용, 상자 열기' },
    item: { label: '아이템', help: '사용, 줍기, 버리기' },
    inventory: { label: '인벤토리 변화', help: '기록이 많아요' },
    mob: { label: '생물', help: '길들이기, 처치' },
    spawn: { label: '개체 스폰', help: '기록이 매우 많아요' },
    combat: { label: '전투', help: '피해, 타격, 폭발. 기록이 많아요' },
    redstone: { label: '레드스톤', help: '레버, 버튼, 피스톤. 기록이 많아요' },
    world: { label: '월드', help: '날씨, 게임 규칙' },
  };

  let status = $state<CollectorStatus | null>(null);
  let chosen = $state<string[]>([]);
  let setupOpen = $state(false);
  let accepted = $state(false);
  let saving = $state(false);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);

  let changing = $derived(instance.status === 'starting' || instance.status === 'stopping');
  let running = $derived(instance.status === 'running');
  let badge = $derived.by(() => {
    if (!status?.enabled) return null;
    if (status.restartRequired) return { text: '재시작하면 수집을 시작해요', tone: 'warn' };
    if (status.active) return { text: '수집 중', tone: 'ok' };
    if (running) return { text: '애드온 응답을 기다리는 중', tone: 'warn' };
    return { text: '서버를 시작하면 수집해요', tone: 'muted' };
  });

  // 서버 상태가 바뀔 때만 읽는다. 시작 직후에는 애드온이 응답할 시간을 두고 두 번만 더 읽는다.
  $effect(() => {
    const id = instance.id;
    const current = instance.status;
    notice = null;
    load(id);
    if (current !== 'running') return;
    const timers = [1_500, 5_000].map((delay) => setTimeout(() => load(id), delay));
    return () => timers.forEach(clearTimeout);
  });

  async function load(id: string) {
    try {
      const next = await api.collector(id);
      if (id !== instance.id) return;
      status = next;
      if (!saving) chosen = [...next.categories];
    } catch (e) {
      error = describe(e);
    }
  }

  function describe(e: unknown): string {
    if (!(e instanceof ApiError)) return '요청을 처리하지 못했어요.';
    if (e.message.includes('choose at least one')) return '수집할 분류를 하나 이상 골라 주세요.';
    if (e.message.includes('starting or stopping')) return '서버가 시작하거나 종료하는 중이에요. 잠시 후 다시 시도해 주세요.';
    return friendlyError(e.code);
  }

  async function save(body: { enabled: boolean; categories?: string[]; acceptRisk?: boolean }, done?: string) {
    saving = true;
    error = null;
    notice = null;
    try {
      status = await api.updateCollector(instance.id, body);
      chosen = [...status.categories];
      notice = done ?? null;
      return true;
    } catch (e) {
      error = describe(e);
      if (status) chosen = [...status.categories];
      return false;
    } finally {
      saving = false;
    }
  }

  async function enable(event: SubmitEvent) {
    event.preventDefault();
    if (!accepted || chosen.length === 0) return;
    const ok = await save(
      { enabled: true, categories: chosen, acceptRisk: true },
      running ? '설정했어요. 서버를 재시작하면 수집을 시작해요.' : '설정했어요. 서버를 시작하면 수집해요.',
    );
    if (ok) {
      setupOpen = false;
      accepted = false;
    }
  }

  function disable() {
    save(
      { enabled: false },
      running ? '껐어요. 서버를 재시작하면 애드온이 제거돼요.' : '수집을 끄고 애드온을 제거했어요.',
    );
  }

  function toggle(id: string, on: boolean) {
    const next = on ? [...chosen, id] : chosen.filter((c) => c !== id);
    chosen = next;
    if (status?.enabled) {
      if (next.length === 0) {
        chosen = [...status.categories];
        error = '수집할 분류를 하나 이상 골라 주세요.';
        return;
      }
      save({ enabled: true, categories: next });
    }
  }
</script>

{#snippet categories()}
  <fieldset disabled={saving || changing}>
    <legend class="small">수집할 분류</legend>
    <div class="grid">
      {#each status?.catalog ?? [] as item (item.id)}
        <label class="option">
          <input type="checkbox" checked={chosen.includes(item.id)} onchange={(e) => toggle(item.id, e.currentTarget.checked)} />
          <span>
            <span class="name">{LABELS[item.id]?.label ?? item.id}</span>
            <span class="muted tiny">{LABELS[item.id]?.help ?? ''}</span>
          </span>
        </label>
      {/each}
    </div>
  </fieldset>
{/snippet}

<section class="panel">
  <div class="head">
    <h2>활동 수집</h2>
    {#if badge}<span class="chip {badge.tone}">{badge.text}</span>{/if}
  </div>
  <p class="muted small">블록, 아이템, 상호작용처럼 서버 로그에 없는 행동을 작은 애드온으로 기록해요. 기본은 꺼져 있어요.</p>

  {#if error}<p class="problem small" role="alert">{error}</p>{/if}
  {#if notice}<p class="ok small" role="status">{notice}</p>{/if}

  {#if status?.enabled}
    <dl class="counts small">
      <div><dt>이번 실행 수신</dt><dd>{status.received.toLocaleString('ko-KR')}건</dd></div>
      <div><dt>형식 오류</dt><dd>{status.rejected.toLocaleString('ko-KR')}건</dd></div>
      <div><dt>과부하 누락</dt><dd>{status.dropped.toLocaleString('ko-KR')}건</dd></div>
    </dl>
    {@render categories()}
    <div class="buttons">
      <button disabled={saving} onclick={() => load(instance.id)}>수신 건수 새로고침</button>
      <button disabled={saving || changing} onclick={disable}>{saving ? '처리 중…' : '수집 끄기'}</button>
    </div>
  {:else if status && !setupOpen}
    {#if status.installed}
      <p class="muted small">서버를 재시작하면 남아 있는 애드온을 제거해요.</p>
    {/if}
    <div>
      <button disabled={changing} onclick={() => (setupOpen = true)}>수집 설정…</button>
    </div>
  {:else if status}
    <form class="setup" onsubmit={enable}>
      <div class="risk" role="alert">
        <strong>켜기 전에 확인해 주세요</strong>
        <ul class="small">
          <li><strong>업적:</strong> 행동 팩이 켜진 월드에서는 업적을 얻지 못할 수 있고, 팩을 꺼도 돌아오지 않았다는 보고가 있어요. 중요한 월드는 먼저 사본으로 시험해 주세요.</li>
          <li><strong>개인정보:</strong> 플레이어의 행동과 좌표가 기록돼요. 함께 플레이하는 사람들에게 미리 알려 주세요.</li>
          <li><strong>변경 내용:</strong> 서버 폴더에 애드온을 넣고 콘솔 출력 설정을 켜요. 끄면 원래대로 되돌려요.</li>
        </ul>
      </div>
      {@render categories()}
      <label class="accept">
        <input type="checkbox" bind:checked={accepted} />
        <span>위 내용을 이해했고 이 서버에서 켤게요</span>
      </label>
      <div class="buttons">
        <button class="primary" type="submit" disabled={!accepted || chosen.length === 0 || saving || changing}>
          {saving ? '설정 중…' : '수집 켜기'}
        </button>
        <button
          type="button"
          disabled={saving}
          onclick={() => {
            setupOpen = false;
            accepted = false;
            chosen = [...(status?.categories ?? [])];
          }}
        >
          취소
        </button>
      </div>
    </form>
  {:else if !error}
    <p class="muted small">불러오는 중…</p>
  {/if}
</section>

<style>
  .panel {
    background: var(--surface);
    border: 1px solid var(--card-border);
    border-radius: var(--radius);
    padding: 12px 16px;
    display: flex;
    flex-direction: column;
    gap: 8px;
    margin: 0;
  }

  .head {
    display: flex;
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

  .chip {
    font-size: 0.75rem;
    font-weight: 600;
    padding: 2px 8px;
    border-radius: 999px;
    background: var(--surface-2);
    color: var(--muted);
    text-align: right;
  }

  .chip.ok,
  .ok {
    color: var(--ok);
  }

  .chip.warn {
    color: var(--warn);
  }

  .problem {
    color: var(--danger);
  }

  .counts {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 8px;
    margin: 0;
  }

  dt {
    color: var(--muted);
    font-size: 0.75rem;
  }

  dd {
    margin: 0;
    font-weight: 600;
    font-variant-numeric: tabular-nums;
  }

  fieldset {
    border: none;
    margin: 0;
    padding: 0;
    min-width: 0;
  }

  legend {
    padding: 0;
    margin-bottom: 4px;
    font-weight: 600;
  }

  .grid {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 2px 12px;
  }

  .option,
  .accept {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    min-height: 40px;
    padding: 3px 0;
    cursor: pointer;
  }

  .option input,
  .accept input {
    margin: 3px 0 0;
    width: 16px;
    height: 16px;
    flex: none;
  }

  .option > span {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }

  .name {
    font-size: 0.88rem;
    font-weight: 600;
  }

  .tiny {
    font-size: 0.75rem;
  }

  .setup {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .risk {
    padding: 10px 12px;
    border: 1px solid var(--warn);
    border-radius: var(--radius-sm);
  }

  .risk ul {
    display: grid;
    gap: 4px;
    margin: 6px 0 0;
    padding-left: 18px;
  }

  .accept {
    font-weight: 600;
    font-size: 0.88rem;
  }

  .buttons {
    display: flex;
    gap: 8px;
  }

  @media (max-width: 720px) {
    .grid {
      grid-template-columns: minmax(0, 1fr);
    }

    .option,
    .accept {
      min-height: 44px;
    }

    button {
      min-height: 44px;
    }

    .buttons button {
      flex: 1;
    }
  }
</style>
