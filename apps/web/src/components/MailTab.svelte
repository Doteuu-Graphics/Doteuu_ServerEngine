<script lang="ts">
  // 메일: 글과 아이템을 모두에게 또는 고른 사람에게 보낸다. 메일함과 알림은 서버 안의 도트 메일 모드가 한다.
  import { untrack } from 'svelte';
  import { api, ApiError, type GameItem, type InstanceSummary, type JavaPlayerEntry, type MailEntry, type MailView } from '../lib/api';
  import { askConfirm } from '../lib/confirm.svelte';
  import { friendlyError } from '../lib/labels';
  import { href } from '../lib/router.svelte';

  let { instance }: { instance: InstanceSummary } = $props();

  const SHOWN = 60;
  const MAX_ITEMS = 27;
  const MAX_COUNT = 6400;
  const when = new Intl.DateTimeFormat('ko-KR', { month: 'long', day: 'numeric', hour: '2-digit', minute: '2-digit', hour12: false });

  let view = $state<MailView | null>(null);
  let items = $state<GameItem[]>([]);
  let players = $state<JavaPlayerEntry[]>([]);
  let busy = $state(false);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);

  let title = $state('');
  let body = $state('');
  let from = $state('운영팀');
  let toAll = $state(true);
  let names = $state('');
  let expires = $state('30');
  let attached = $state<{ id: string; count: number }[]>([]);

  let picking = $state(false);
  let query = $state('');
  let source = $state('');
  let showAll = $state(false);

  let byId = $derived(new Map(items.map((i) => [i.id, i])));
  let sources = $derived([...new Set(items.map((i) => i.source).filter(Boolean))].sort((a, b) => a.localeCompare(b)));
  let found = $derived.by(() => {
    const words = query.toLowerCase().split(/\s+/).filter(Boolean);
    return items.filter(
      (i) => (!source || i.source === source) && words.every((w) => `${i.name} ${i.nameEn} ${i.id}`.toLowerCase().includes(w)),
    );
  });
  let nameList = $derived([...new Set(names.split(/[\s,]+/).filter(Boolean))]);
  let suggestions = $derived(players.filter((p) => !nameList.some((n) => n.toLowerCase() === p.name.toLowerCase())).slice(0, 12));
  let ready = $derived(title.trim() !== '' && (toAll || nameList.length > 0) && attached.every((a) => a.count >= 1 && a.count <= MAX_COUNT));

  const itemName = (id: string) => byId.get(id)?.name || byId.get(id)?.nameEn || id;
  const itemText = (m: MailEntry) => m.items.map((i) => `${itemName(i.id)} ${i.count}개`).join(', ');
  const toText = (m: MailEntry) => (m.to.all ? '모두에게' : m.to.names.length > 3 ? `${m.to.names.slice(0, 3).join(', ')} 외 ${m.to.names.length - 3}명` : m.to.names.join(', '));
  const over = (m: MailEntry) => m.expiresAt !== null && Date.parse(m.expiresAt) <= Date.now();

  function describe(e: unknown): string {
    if (!(e instanceof ApiError)) return '요청을 처리하지 못했어요.';
    if (e.message.includes('player name')) return '받는 사람에는 게임 이름만 적어 주세요.';
    if (e.message.includes('unknown item')) return `이 서버에 없는 아이템이에요. (${e.message})`;
    if (e.message.includes('waiting for the server')) return '서버가 아직 가져가지 않은 메일이 너무 많아요. 서버를 켜서 먼저 전해 주세요.';
    return `${friendlyError(e.code)} (${e.message})`;
  }

  $effect(() => {
    void instance.id;
    untrack(() => {
      view = null;
      items = [];
      players = [];
      attached = [];
      picking = false;
      error = null;
      notice = null;
    });
  });

  async function load() {
    const id = instance.id;
    try {
      const v = await api.mail(id);
      if (id !== instance.id) return;
      view = v;
      if (v.hasItems && !items.length) items = await api.mailItems(id);
    } catch (e) {
      error = describe(e);
    }
  }
  $effect(() => {
    void instance.status;
    void instance.id;
    untrack(load);
    api.javaPlayers(instance.id).then((v) => (players = v.players)).catch(() => {});
  });
  // 보낸 메일이 아직 전해지지 않았고 서버가 켜져 있을 때만 잠깐씩 다시 읽는다
  $effect(() => {
    if (instance.status !== 'running' || !view?.addon.installed || !view.mails.some((m) => m.waiting)) return;
    const timer = setInterval(load, 3000);
    return () => clearInterval(timer);
  });

  function attach(item: GameItem) {
    const has = attached.find((a) => a.id === item.id);
    if (has) has.count = Math.min(MAX_COUNT, has.count + 1);
    else if (attached.length < MAX_ITEMS) attached.push({ id: item.id, count: 1 });
  }

  async function run(job: () => Promise<MailView>, done: string): Promise<boolean> {
    busy = true;
    error = null;
    notice = null;
    try {
      view = await job();
      notice = done;
      return true;
    } catch (e) {
      error = describe(e);
      return false;
    } finally {
      busy = false;
    }
  }

  async function send(event: SubmitEvent) {
    event.preventDefault();
    const ok = await askConfirm({
      title: toAll ? '모두에게 메일을 보낼까요?' : `${nameList.length}명에게 메일을 보낼까요?`,
      message: attached.length
        ? `한 사람마다 ${attached.map((a) => `${itemName(a.id)} ${a.count}개`).join(', ')}를 받을 수 있어요. 이미 받은 아이템은 되돌릴 수 없어요.`
        : `“${title.trim()}”`,
      confirmLabel: '보내기',
    });
    if (!ok) return;
    const sent = await run(
      () =>
        api.sendMail(instance.id, {
          from,
          title,
          body,
          to: { all: toAll, names: toAll ? [] : nameList },
          items: $state.snapshot(attached),
          expiresDays: expires === 'never' ? null : Number(expires),
        }),
      instance.status === 'running' && view?.addon.version ? '보냈어요. 곧 메일함에 들어가요.' : '보냈어요. 서버가 메일 모드와 함께 켜지면 메일함에 들어가요.',
    );
    if (sent) {
      title = '';
      body = '';
      attached = [];
      picking = false;
    }
  }

  async function cancel(m: MailEntry) {
    const ok = await askConfirm({
      title: '이 메일을 거둘까요?',
      message: `“${m.title}”${m.claimed ? ` — 이미 ${m.claimed}명이 아이템을 받았어요. 받은 아이템은 그대로예요.` : '을 메일함에서 지워요.'}`,
      confirmLabel: '거두기',
      danger: true,
    });
    if (ok) await run(() => api.cancelMail(instance.id, m.id), '메일을 거뒀어요.');
  }

  // 모드는 이유를 영어로 적는다. 엔진이 미리 걸러 실제로 생기는 것은 없는 아이템뿐이다
  function failure(reason: string): string {
    const item = reason.match(/^unknown item: (.+)$/)?.[1];
    if (item) return `서버에 없는 아이템이 들어 있어요: ${item}`;
    return reason ? `모드가 메일을 읽지 못했어요 (${reason})` : '이유를 알 수 없어요';
  }
</script>

<div class="stack">
  {#if view && !view.addon.installed}
    <div class="note" role="status">
      <strong>서버에 도트 메일 모드가 아직 없어요.</strong>
      <p>
        메일함과 알림은 서버 안의 <b>도트 메일(Dot Mail)</b>이 맡아요. 퍼블리셔의 모드 목록에서 넣어 배포하거나, 파일을 이 서버의 모드 폴더에 넣고
        <a href={href.server(instance.id, 'plugins')}>모드 화면</a>에서 확인해 주세요. 지금 보낸 메일은 모드를 넣고 서버를 켜면 전해져요.
      </p>
    </div>
  {:else if view?.addon.error}
    <div class="note" role="alert"><strong>메일 모드에 문제가 있어요.</strong><p>{view.addon.error}</p></div>
  {/if}

  {#if !view}
    {#if error}<p class="problem" role="alert">{error}</p>{:else}<p class="muted">불러오는 중…</p>{/if}
  {:else}
    <section class="panel">
      <h2>메일 쓰기</h2>
      <p class="desc">접속한 사람에게는 바로 알림이 떠요. 지금 없는 사람도 나중에 들어와서 메일함에서 읽고 아이템을 받을 수 있어요.</p>
      <form onsubmit={send}>
        <label class="wide">
          <span>제목</span>
          <input bind:value={title} maxlength="60" required placeholder="예: 새해 선물이에요" />
        </label>
        <label class="wide">
          <span>내용</span>
          <textarea rows="5" maxlength="2000" bind:value={body}></textarea>
        </label>

        <div class="wide">
          <span class="cap">받는 사람</span>
          <div class="row" role="group" aria-label="받는 사람">
            <button type="button" class="chip" class:on={toAll} aria-pressed={toAll} onclick={() => (toAll = true)}>모두</button>
            <button type="button" class="chip" class:on={!toAll} aria-pressed={!toAll} onclick={() => (toAll = false)}>고른 사람</button>
          </div>
          {#if !toAll}
            <input bind:value={names} placeholder="게임 이름 (쉼표로 나눠요)" aria-label="받는 사람의 게임 이름" autocomplete="off" spellcheck="false" />
            {#if suggestions.length}
              <div class="row">
                {#each suggestions as p (p.name)}
                  <button type="button" class="chip" onclick={() => (names = [...nameList, p.name].join(', '))}>+ {p.name}</button>
                {/each}
              </div>
            {/if}
          {/if}
        </div>

        <div class="wide">
          <span class="cap">아이템 {#if attached.length}({attached.length}/{MAX_ITEMS}){/if}</span>
          {#if attached.length}
            <ul class="attached">
              {#each attached as a, i (a.id)}
                <li>
                  <span class="grow">{itemName(a.id)} <span class="small muted line">{byId.get(a.id)?.source ?? ''} · {a.id}</span></span>
                  <input class="count" type="number" min="1" max={MAX_COUNT} required bind:value={a.count} aria-label={`${itemName(a.id)} 개수`} />
                  <span class="small muted">개</span>
                  {#if (byId.get(a.id)?.maxCount ?? 1) > 1}
                    <button type="button" class="small" onclick={() => (a.count = byId.get(a.id)!.maxCount)}>한 묶음({byId.get(a.id)!.maxCount})</button>
                  {/if}
                  <button type="button" class="small" onclick={() => attached.splice(i, 1)}>빼기</button>
                </li>
              {/each}
            </ul>
          {/if}
          {#if !view.hasItems}
            <p class="small muted">아이템을 붙이려면 메일 모드를 넣고 서버를 한 번 켜 주세요. 그때 게임과 모드의 아이템 목록을 읽어 와요.</p>
          {:else if !picking}
            <div><button type="button" disabled={attached.length >= MAX_ITEMS} onclick={() => (picking = true)}>아이템 고르기…</button></div>
          {:else}
            <div class="picker">
              <div class="row">
                <input class="grow" type="search" bind:value={query} placeholder="아이템 이름이나 id 찾기" aria-label="아이템 찾기" onkeydown={(e) => e.key === 'Enter' && e.preventDefault()} />
                <select bind:value={source} aria-label="어디의 아이템인지">
                  <option value="">모두 ({items.length})</option>
                  {#each sources as s (s)}<option value={s}>{s}</option>{/each}
                </select>
                <button type="button" onclick={() => (picking = false)}>다 골랐어요</button>
              </div>
              <div class="found">
                {#each found.slice(0, SHOWN) as item (item.id)}
                  {@const on = attached.some((a) => a.id === item.id)}
                  <button type="button" class="item" class:on title={item.id} disabled={!on && attached.length >= MAX_ITEMS} onclick={() => attach(item)}>
                    <span>{item.name || item.nameEn || item.id}{on ? ' ✓' : ''}</span>
                    <span class="small muted line">{item.source}{item.nameEn && item.nameEn !== item.name ? ` · ${item.nameEn}` : ''}</span>
                  </button>
                {/each}
              </div>
              <p class="small muted">
                {#if !found.length}찾는 아이템이 없어요.
                {:else if found.length > SHOWN}{found.length}개 가운데 {SHOWN}개만 보여요. 이름을 더 적으면 좁혀져요.
                {:else}{found.length}개{/if}
              </p>
            </div>
          {/if}
        </div>

        <div class="row options">
          <label><span>보내는 이름</span><input bind:value={from} maxlength="40" /></label>
          <label>
            <span>보관</span>
            <select bind:value={expires}>
              <option value="7">7일 뒤 사라짐</option>
              <option value="30">30일 뒤 사라짐</option>
              <option value="90">90일 뒤 사라짐</option>
              <option value="never">사라지지 않음</option>
            </select>
          </label>
        </div>
        <div class="row">
          <button class="primary" type="submit" disabled={busy || !ready}>{busy ? '보내는 중…' : '보내기'}</button>
          {#if error}<span class="problem small" role="alert">{error}</span>{:else if notice}<span class="ok small" role="status">{notice}</span>{/if}
        </div>
      </form>
    </section>

    {#if view.failed.length}
      <section class="panel">
        <h2>보내지 못한 메일</h2>
        <ul>{#each view.failed as f (f.id)}<li><span class="grow">{failure(f.reason)}</span>{#if f.at}<span class="small muted">{when.format(new Date(f.at))}</span>{/if}</li>{/each}</ul>
      </section>
    {/if}

    <section class="panel">
      <h2>보낸 메일</h2>
      {#if !view.mails.length}
        <p class="muted small">아직 보낸 메일이 없어요.</p>
      {:else}
        <ul>
          {#each showAll ? view.mails : view.mails.slice(0, 10) as m (m.id)}
            <li class:dim={m.cancelled || over(m)}>
              <span class="grow">
                <b>{m.title}</b>
                <span class="small muted line">
                  {toText(m)}{#if m.sentAt}{' · '}{when.format(new Date(m.sentAt))}{/if}
                  {#if m.cancelled}{' · '}거둠{:else if m.waiting}{' · '}{instance.status === 'running' ? '전하는 중이에요' : '서버가 켜지면 전해져요'}{:else}{' · '}{m.read}명 읽음{#if m.items.length}{' · '}{m.claimed}명 받음{/if}{#if over(m)}{' · '}기간 끝남{/if}{/if}
                </span>
                {#if m.items.length}<span class="small muted line">{itemText(m)}</span>{/if}
              </span>
              {#if !m.cancelled && !over(m)}<button class="small" disabled={busy} onclick={() => cancel(m)}>거두기</button>{/if}
            </li>
          {/each}
        </ul>
        {#if view.mails.length > 10}<div><button class="small" onclick={() => (showAll = !showAll)}>{showAll ? '접기' : `${view.mails.length - 10}개 더 보기`}</button></div>{/if}
      {/if}
    </section>
  {/if}
</div>

<style>
  .stack,
  .panel,
  form,
  .wide,
  .picker {
    display: flex;
    flex-direction: column;
  }

  .panel {
    gap: 10px;
  }

  form {
    gap: 14px;
  }

  .wide,
  .picker {
    gap: 6px;
  }

  .panel h2,
  .panel .desc,
  p {
    margin: 0;
  }

  .wide > span:first-child,
  .options span {
    font-size: 0.84rem;
  }

  .note {
    margin-top: 12px;
    padding: 12px 16px;
    border-radius: var(--radius-sm);
    border: 1px solid color-mix(in srgb, var(--warn) 45%, transparent);
    background: color-mix(in srgb, var(--warn) 10%, transparent);
  }

  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }

  .options {
    gap: 10px 18px;
  }

  .options label {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .grow {
    flex: 1;
    min-width: 0;
  }

  input,
  select,
  textarea {
    font: inherit;
    min-height: 36px;
    padding: 6px 10px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--field-border);
    background: var(--field);
    color: var(--text);
  }

  textarea {
    resize: vertical;
  }

  .count {
    width: 90px;
  }

  .chip {
    min-height: 32px;
    padding: 4px 12px;
    border-radius: 999px;
    border: 1px solid var(--border);
    background: transparent;
    font-size: 0.86rem;
  }

  .chip.on,
  .item.on {
    border-color: color-mix(in srgb, var(--accent) 55%, transparent);
    background: var(--accent-soft);
    color: var(--accent-ink);
  }

  .picker {
    padding: 12px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--separator);
  }

  .found {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(190px, 1fr));
    gap: 6px;
    max-height: 340px;
    overflow-y: auto;
  }

  .item {
    display: block;
    text-align: left;
    padding: 7px 10px;
    min-height: 44px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--border);
    background: transparent;
    font-size: 0.88rem;
    overflow-wrap: anywhere;
  }

  .line {
    display: block;
    overflow-wrap: anywhere;
  }

  ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }

  li {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
    padding: 8px 0;
    border-top: 1px solid var(--separator);
  }

  li:first-child {
    border-top: 0;
  }

  .dim {
    opacity: 0.6;
  }

  .problem {
    color: var(--danger);
  }

  .ok {
    color: var(--ok);
  }

  @media (max-width: 720px) {
    input,
    select,
    .chip,
    li button,
    .row button {
      min-height: 44px;
    }

    .attached .grow {
      flex-basis: 100%;
    }
  }
</style>
