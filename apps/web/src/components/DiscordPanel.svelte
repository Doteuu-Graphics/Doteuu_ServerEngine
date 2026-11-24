<script lang="ts">
  import { api, ApiError, type DiscordWebhookView, type InstanceSummary } from '../lib/api';
  import { askConfirm } from '../lib/confirm.svelte';
  import { EVENT_CATEGORIES, categoryLabel } from '../lib/eventLabels';
  import { friendlyError } from '../lib/labels';

  let { instance, onClose }: { instance: InstanceSummary; onClose?: () => void } = $props();

  const ALL = Object.keys(EVENT_CATEGORIES);
  const DEFAULT_PICK = ['server', 'connection'];

  let webhooks = $state<DiscordWebhookView[] | null>(null);
  let busy = $state<string | null>(null);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);
  let adding = $state(false);
  let newName = $state('');
  let newUrl = $state('');
  let newPick = $state<string[]>([...DEFAULT_PICK]);
  /** 주소를 바꾸는 중인 웹훅 */
  let replacing = $state<string | null>(null);
  let replaceUrl = $state('');

  let instanceId = $derived(instance.id);

  $effect(() => {
    const id = instanceId;
    webhooks = null;
    api
      .discordWebhooks(id)
      .then((list) => {
        if (id === instance.id) webhooks = list;
      })
      .catch((e) => (error = describe(e)));
  });

  function describe(e: unknown): string {
    if (!(e instanceof ApiError)) return '요청을 처리하지 못했어요.';
    if (e.message.includes('not a Discord webhook URL')) {
      return '디스코드 웹훅 주소가 아니에요. https://discord.com/api/webhooks/… 형식의 주소를 붙여 넣어 주세요.';
    }
    if (e.message.includes('too many webhooks')) return '서버 하나에 웹훅은 10개까지 둘 수 있어요.';
    if (e.message.includes('webhook name')) return '이름은 1~40자로 입력해 주세요.';
    return friendlyError(e.code);
  }

  async function run(key: string, action: () => Promise<DiscordWebhookView[]>, done?: string) {
    busy = key;
    error = null;
    notice = null;
    try {
      webhooks = await action();
      notice = done ?? null;
      return true;
    } catch (e) {
      error = describe(e);
      return false;
    } finally {
      busy = null;
    }
  }

  async function add(event: SubmitEvent) {
    event.preventDefault();
    const ok = await run(
      'add',
      () => api.addDiscordWebhook(instance.id, { name: newName.trim(), url: newUrl.trim(), categories: newPick }),
      '웹훅을 추가했어요. 시험 전송으로 채널에 도착하는지 확인해 보세요.',
    );
    if (ok) {
      adding = false;
      newName = '';
      newUrl = '';
      newPick = [...DEFAULT_PICK];
    }
  }

  function toggleCategory(w: DiscordWebhookView, id: string) {
    const categories = w.categories.includes(id) ? w.categories.filter((c) => c !== id) : [...w.categories, id];
    run(w.id, () => api.updateDiscordWebhook(instance.id, w.id, { categories }));
  }

  function toggleEnabled(w: DiscordWebhookView) {
    run(w.id, () => api.updateDiscordWebhook(instance.id, w.id, { enabled: !w.enabled }));
  }

  async function replace(w: DiscordWebhookView, event: SubmitEvent) {
    event.preventDefault();
    const ok = await run(
      w.id,
      () => api.updateDiscordWebhook(instance.id, w.id, { url: replaceUrl.trim() }),
      '주소를 바꿨어요.',
    );
    if (ok) {
      replacing = null;
      replaceUrl = '';
    }
  }

  async function test(w: DiscordWebhookView) {
    busy = w.id;
    error = null;
    notice = null;
    try {
      const result = await api.testDiscordWebhook(instance.id, w.id);
      if (result.ok) notice = `${w.name}: 시험 메시지를 보냈어요. 디스코드 채널을 확인해 보세요.`;
      else error = `${w.name}: ${result.message ?? '보내지 못했어요.'}`;
      webhooks = await api.discordWebhooks(instance.id);
    } catch (e) {
      error = describe(e);
    } finally {
      busy = null;
    }
  }

  async function remove(w: DiscordWebhookView) {
    if (!(await askConfirm({ title: `${w.name} 웹훅을 지울까요?`, message: '저장한 주소도 함께 지워요.', confirmLabel: '지우기', danger: true }))) {
      return;
    }
    run(w.id, () => api.removeDiscordWebhook(instance.id, w.id), '웹훅을 지웠어요.');
  }

  const stateText = (w: DiscordWebhookView) =>
    w.broken === 'notFound'
      ? '멈춤: 디스코드에서 웹훅을 찾지 못했어요. 주소를 다시 넣어 주세요.'
      : w.broken
        ? '멈춤: 디스코드가 주소를 거절했어요. 주소를 다시 넣어 주세요.'
        : w.enabled
          ? '보내는 중'
          : '꺼짐';
</script>

<section class="panel discord">
  <div class="head">
    <h2>디스코드로 보내기</h2>
    <div class="buttons">
      {#if webhooks && !adding}
        <button class="small-btn" onclick={() => (adding = true)}>웹훅 추가</button>
      {/if}
      {#if onClose}<button class="small-btn" onclick={onClose}>닫기</button>{/if}
    </div>
  </div>
  <p class="muted small">
    고른 분류의 이벤트를 디스코드 채널로 보내요. 여러 이벤트는 잠깐 모아 한 메시지로 보내고, 멘션(@everyone 등)은 모두 막아요.
  </p>

  {#if error}<p class="problem small" role="alert">{error}</p>{/if}
  {#if notice}<p class="ok small" role="status">{notice}</p>{/if}

  {#if adding}
    <form class="add" onsubmit={add}>
      <label>
        <span class="small">이름</span>
        <input bind:value={newName} maxlength="40" placeholder="예: 운영 알림" required />
      </label>
      <label>
        <span class="small">웹훅 주소</span>
        <input type="password" bind:value={newUrl} placeholder="https://discord.com/api/webhooks/…" autocomplete="off" spellcheck="false" required />
        <span class="muted tiny">디스코드 채널 설정 → 연동 → 웹후크에서 복사해요. 이 기기에 암호화해 저장하고 다시 보여 주지 않아요.</span>
      </label>
      <div>
        <span class="small">보낼 분류</span>
        <div class="chips">
          {#each ALL as id (id)}
            <button
              type="button"
              class="chip"
              class:on={newPick.includes(id)}
              aria-pressed={newPick.includes(id)}
              onclick={() => (newPick = newPick.includes(id) ? newPick.filter((c) => c !== id) : [...newPick, id])}
            >
              {categoryLabel(id)}
            </button>
          {/each}
        </div>
      </div>
      <div class="buttons">
        <button class="primary" type="submit" disabled={busy !== null || !newName.trim() || !newUrl.trim()}>
          {busy === 'add' ? '추가하는 중…' : '추가'}
        </button>
        <button type="button" onclick={() => (adding = false)}>취소</button>
      </div>
    </form>
  {/if}

  {#if webhooks === null}
    {#if !error}<p class="muted small">불러오는 중…</p>{/if}
  {:else if webhooks.length === 0 && !adding}
    <p class="muted small">등록한 웹훅이 없어요.</p>
  {:else}
    <ul class="hooks">
      {#each webhooks as w (w.id)}
        <li class:off={!w.enabled || w.broken}>
          <div class="top">
            <div class="title">
              <strong>{w.name}</strong>
              <code class="muted tiny">{w.url}</code>
            </div>
            <span class="state" class:bad={w.broken} class:on={w.enabled && !w.broken}>{stateText(w)}</span>
          </div>
          <div class="chips">
            {#each ALL as id (id)}
              <button
                class="chip"
                class:on={w.categories.includes(id)}
                aria-pressed={w.categories.includes(id)}
                disabled={busy !== null}
                onclick={() => toggleCategory(w, id)}
              >
                {categoryLabel(id)}
              </button>
            {/each}
          </div>
          <p class="muted tiny">
            이번 실행에서 {w.sent.toLocaleString('ko-KR')}개 보냄{w.dropped ? ` · ${w.dropped.toLocaleString('ko-KR')}건 생략` : ''}{w.lastError ? ` · 최근 문제: ${w.lastError}` : ''}
          </p>
          {#if replacing === w.id}
            <form class="replace" onsubmit={(e) => replace(w, e)}>
              <input type="password" bind:value={replaceUrl} placeholder="새 웹훅 주소" autocomplete="off" spellcheck="false" required />
              <button class="primary" type="submit" disabled={busy !== null || !replaceUrl.trim()}>저장</button>
              <button type="button" onclick={() => (replacing = null)}>취소</button>
            </form>
          {:else}
            <div class="buttons">
              <button class="small-btn" disabled={busy !== null || !!w.broken} onclick={() => test(w)}>
                {busy === w.id ? '처리 중…' : '시험 전송'}
              </button>
              <button class="small-btn" disabled={busy !== null} onclick={() => toggleEnabled(w)}>{w.enabled ? '끄기' : '켜기'}</button>
              <button class="small-btn" disabled={busy !== null} onclick={() => { replacing = w.id; replaceUrl = ''; }}>주소 바꾸기</button>
              <button class="small-btn danger-text" disabled={busy !== null} onclick={() => remove(w)}>지우기</button>
            </div>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}
</section>

<style>
  .discord {
    margin: 0;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  h2 {
    margin: 0;
    font-size: 0.98rem;
  }

  p {
    margin: 0;
  }

  .problem {
    color: var(--danger);
  }

  .ok {
    color: var(--ok);
  }

  .tiny {
    font-size: 0.75rem;
  }

  .add {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 12px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
  }

  .add label {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .add input,
  .replace input {
    min-height: 36px;
    padding: 6px 10px;
    border-radius: var(--radius-sm);
    min-width: 0;
  }

  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin-top: 4px;
  }

  .chip {
    min-height: 28px;
    padding: 3px 10px;
    border-radius: 999px;
    font-size: 0.78rem;
    background: var(--surface-2);
  }

  .add .chip {
    background: var(--surface);
  }

  .chip.on {
    background: var(--accent-soft);
    color: var(--accent-ink);
  }

  .buttons {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }

  .hooks {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .hooks li {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 12px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
  }

  .hooks .chip {
    background: var(--surface);
  }

  .hooks .chip.on {
    background: var(--accent-soft);
  }

  li.off .title strong {
    color: var(--muted);
  }

  .top {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-start;
    justify-content: space-between;
    gap: 6px 12px;
  }

  .title {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }

  .title code {
    overflow-wrap: anywhere;
  }

  .state {
    font-size: 0.78rem;
    font-weight: 600;
    color: var(--muted);
  }

  .state.on {
    color: var(--ok);
  }

  .state.bad {
    color: var(--danger);
  }

  .replace {
    display: flex;
    gap: 6px;
  }

  .replace input {
    flex: 1;
  }

  @media (max-width: 720px) {
    .buttons button {
      flex: 1;
      min-height: 44px;
    }

    .replace {
      flex-wrap: wrap;
    }
  }
</style>
