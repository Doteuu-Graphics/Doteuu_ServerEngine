<script lang="ts">
  // 자바 서버의 데이터팩: 켜고 끄기, 팩이 준비해 둔 방법으로 켜기, 다시 시작 안내.
  import { api, ApiError, formatBytes, type DatapackEntry, type DatapacksView, type InstanceSummary } from '../lib/api';
  import { askConfirm } from '../lib/confirm.svelte';
  import { eul } from '../lib/josa';
  import { friendlyError } from '../lib/labels';

  let { instance }: { instance: InstanceSummary } = $props();

  let view = $state<DatapacksView | null>(null);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);
  let busy = $state<string | null>(null);
  let showBuiltIn = $state(false);

  async function load() {
    try {
      view = await api.datapacks(instance.id);
      error = null;
    } catch (e) {
      error = describe(e);
    }
  }
  $effect(() => {
    void instance.id;
    void instance.status;
    load();
  });

  function describe(e: unknown): string {
    if (!(e instanceof ApiError)) return '요청을 처리하지 못했어요.';
    if (e.message.includes('did not answer')) return '서버가 바빠 답하지 못했어요. 잠시 뒤 다시 눌러 주세요.';
    if (e.message.includes('did not finish')) return '아직 바꾸는 중이에요. 콘솔을 보고, 잠시 뒤 새로 고쳐 주세요.';
    if (e.message.includes('starting or stopping')) return '서버가 시작하거나 끝나는 중이에요. 잠시 뒤 다시 해 주세요.';
    return `${friendlyError(e.code)} (${e.message})`;
  }

  async function toggle(p: DatapackEntry) {
    const on = !p.enabled;
    const restart = p.needsRestart && view?.running;
    const lines = on
      ? [
          p.together.length ? `함께 켜지는 팩: ${p.together.join(', ')}` : '',
          p.unlockedBy.length ? '게임을 진행하면 저절로 켜지게 만들어진 팩이에요. 지금 켜면 그 전에 새 내용이 열려요.' : '',
          restart ? '접속자는 끊기지 않지만 잠깐 버벅일 수 있고, 새 지형·구조물은 서버를 다시 시작한 뒤에 나와요.' : '',
          p.needsRestart ? '이미 만들어진 땅은 바뀌지 않고, 아직 가 보지 않은 곳부터 적용돼요. 켜기 전에 백업해 두면 안전해요.' : '',
        ]
      : [
          p.needsRestart ? '지형·구조물이 든 팩이에요. 끄면 이미 만들어진 내용이 깨질 수 있으니 먼저 백업하세요.' : '',
        ];
    const message = lines.filter(Boolean).join('\n');
    if (message) {
      const ok = await askConfirm({ title: `${eul(p.name)} ${on ? '켤까요' : '끌까요'}?`, message, confirmLabel: on ? '켜기' : '끄기', danger: !on });
      if (!ok) {
        view = view && { ...view };
        return;
      }
    }
    busy = p.id;
    error = null;
    notice = null;
    try {
      view = await api.setDatapack(instance.id, p.id, on);
      notice = `${eul(p.name)} ${on ? '켰어요' : '껐어요'}.${view.running ? '' : ' 서버를 시작하면 적용돼요.'}`;
    } catch (e) {
      error = describe(e);
      load();
    } finally {
      busy = null;
    }
  }

  async function restart() {
    const people = instance.playersOnline;
    const ok = await askConfirm({
      title: '서버를 다시 시작할까요?',
      message: people ? `지금 접속한 ${people}명의 연결이 끊겨요. 저장한 뒤 다시 시작해요.` : '저장한 뒤 다시 시작해요.',
      confirmLabel: '다시 시작',
    });
    if (!ok) return;
    error = null;
    try {
      await api.restart(instance.id);
      notice = '다시 시작하고 있어요.';
    } catch (e) {
      error = describe(e);
    }
  }

  let files = $derived((view?.packs ?? []).filter((p) => p.place));
  let builtIn = $derived((view?.packs ?? []).filter((p) => !p.place));
  /** 직접 켜고 끄는 팩이 먼저, 모드가 늘 켜 두는 팩은 뒤 */
  let sorted = $derived([...files].sort((a, b) => Number(a.required) - Number(b.required)));
  let locked = $derived(busy !== null || !view || view.busy || view.noWorld);
</script>

{#if view && (view.packs.length || view.noWorld)}
  <section class="panel">
    <h2>데이터팩</h2>
    <p class="desc">
      새 지역·규칙처럼 월드에 더하는 내용이에요. 모드팩에 따라 나중에 직접 켜야 하는 팩이 있어요.
      {#if view.running}서버를 켜 둔 채로 바꿀 수 있어요.{/if}
    </p>

    {#if view.restartPending}
      <div class="notice" role="status">
        <p><strong>서버를 한 번 다시 시작해 주세요.</strong> 이번 실행 중에 켜진 팩이 있어요. 새 지형과 구조물은 다시 시작한 뒤에 나와요.</p>
        <button onclick={restart}>다시 시작</button>
      </div>
    {/if}
    {#if view.noWorld}
      <p class="muted small">서버를 한 번 시작해 월드를 만들면 여기서 켜고 끌 수 있어요.</p>
    {/if}

    {#snippet row(p: DatapackEntry)}
      <li class:off={!p.enabled}>
        <input
          type="checkbox"
          class="switch"
          checked={p.enabled}
          disabled={locked || p.required}
          aria-label={p.name}
          title={p.required ? '모드가 늘 켜 두는 팩이에요' : p.enabled ? '끄기' : '켜기'}
          onclick={(e) => {
            e.preventDefault();
            toggle(p);
          }}
        />
        <div class="text">
          <div class="line">
            <strong>{p.name}</strong>
            {#if p.required}<span class="tag">늘 켜짐</span>{/if}
            {#if p.restartPending}<span class="tag warn">다시 시작하면 적용</span>{/if}
            {#if !p.enabled && p.unlockedBy.length}
              <span class="tag" title={p.unlockedBy.join(', ')}>게임을 진행하면 켜져요</span>
            {/if}
            {#if busy === p.id}<span class="muted small">{p.enabled ? '끄는 중' : '켜는 중'}이에요. 큰 모드팩은 1분쯤 걸려요…</span>{/if}
          </div>
          {#if p.description}<div class="muted small">{p.description}</div>{/if}
          {#if !p.enabled && p.together.length}<div class="muted small">켜면 {p.together.join(', ')}도 함께 켜져요.</div>{/if}
          {#if p.size}<div class="muted small">{formatBytes(p.size)}{p.place === 'global' ? ' · 모드팩이 넣은 팩' : ' · 이 월드에 넣은 팩'}</div>{/if}
        </div>
      </li>
    {/snippet}

    <ul>
      {#each sorted as p (p.id)}{@render row(p)}{/each}
    </ul>
    {#if builtIn.length}
      <button class="small-btn more" aria-expanded={showBuiltIn} onclick={() => (showBuiltIn = !showBuiltIn)}>
        모드에 들어 있는 팩 {builtIn.length}개 {showBuiltIn ? '접기' : '보기'}
      </button>
      {#if showBuiltIn}
        <ul>
          {#each builtIn as p (p.id)}{@render row(p)}{/each}
        </ul>
      {/if}
    {/if}

    {#if notice}<p class="ok small" role="status">{notice}</p>{/if}
    {#if error}<p class="danger-text small" role="alert">{error}</p>{/if}
  </section>
{:else if error}
  <section class="panel">
    <h2>데이터팩</h2>
    <p class="danger-text small" role="alert">{error}</p>
    <button class="small-btn" onclick={load}>다시 보기</button>
  </section>
{/if}

<style>
  ul {
    list-style: none;
    margin: 10px 0 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  li {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 10px 12px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
  }
  li.off .text {
    opacity: 0.7;
  }
  .text {
    flex: 1;
    min-width: 0;
  }
  .line {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .line strong {
    overflow-wrap: anywhere;
  }
  .tag {
    font-size: 0.72rem;
    padding: 1px 7px;
    border-radius: 99px;
    background: var(--surface-3, var(--surface));
    color: var(--muted);
  }
  .tag.warn {
    color: var(--warn);
  }
  .notice {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    flex-wrap: wrap;
    margin-top: 10px;
    padding: 12px 14px;
    border-radius: var(--radius-sm);
    background: var(--warn-soft, var(--surface-2));
  }
  .notice p {
    margin: 0;
    flex: 1;
    min-width: 220px;
  }
  .ok {
    color: var(--ok);
  }
  .more {
    margin-top: 10px;
  }
</style>
