<script lang="ts">
  import { tick } from 'svelte';
  import { api, ApiError, type ConsoleLine, type InstanceSummary } from '../lib/api';
  import { friendlyError } from '../lib/labels';
  import { isHarmlessWarning, isStackLine } from '../lib/logLine';
  import { store } from '../lib/store.svelte';

  let { instance }: { instance: InstanceSummary } = $props();

  /** 한 줄 높이(px) — 가상 스크롤은 줄 높이가 고정이라는 전제로 보이는 줄만 그린다 */
  const ROW = 20;
  const OVERSCAN = 30;
  const HISTORY_MAX = 50;

  let viewport = $state<HTMLDivElement | null>(null);
  let height = $state(400);
  let scrollTop = $state(0);
  let follow = $state(true);
  let input = $state('');
  let sendError = $state<string | null>(null);
  let sending = $state(false);
  let history: string[] = [];
  let historyIndex = -1;

  /** 콘솔에서 찾기: 입력하면 그 글자가 든 줄만 보여 준다 (대소문자 무시) */
  let query = $state('');
  let needle = $derived(query.trim().toLowerCase());
  /** 알려진 무해한 경고와 그 스택을 펼쳐 보기 */
  let showHarmless = $state(false);

  interface Shown {
    line: ConsoleLine;
    /** 무해한 경고 머리 줄이면 접은 줄 수 */
    folded?: number;
  }

  /** 무해한 경고의 스택 줄을 머리 줄 하나로 접는다 */
  let folding = $derived.by(() => {
    void store.consoleVersion;
    const all = store.consoleLines(instance.id);
    const shown: Shown[] = [];
    let harmless = 0;
    let head: Shown | null = null;
    for (const line of all) {
      if (head && isStackLine(line.text)) {
        head.folded = (head.folded ?? 0) + 1;
        if (showHarmless) shown.push({ line });
        continue;
      }
      head = null;
      if (line.stream === 'stdout' && isHarmlessWarning(line.text)) {
        harmless += 1;
        head = { line, folded: 0 };
        shown.push(head);
        continue;
      }
      shown.push({ line });
    }
    return { shown, harmless };
  });
  let lines = $derived(needle ? folding.shown.filter((l) => l.line.text.toLowerCase().includes(needle)) : folding.shown);
  let total = $derived(lines.length);
  let first = $derived(Math.max(0, Math.floor(scrollTop / ROW) - OVERSCAN));
  let last = $derived(Math.min(total, Math.ceil((scrollTop + height) / ROW) + OVERSCAN));
  let visible = $derived(lines.slice(first, last));
  let canSend = $derived(instance.status === 'starting' || instance.status === 'running');

  // 서버를 바꾸면 기록을 불러오고 맨 아래로
  $effect(() => {
    const id = instance.id;
    follow = true;
    query = '';
    history = [];
    historyIndex = -1;
    store.loadConsole(id).catch(() => {});
  });

  // 새 줄이 오면 맨 아래를 보고 있을 때만 따라간다
  $effect(() => {
    void total;
    if (follow && viewport) {
      tick().then(() => {
        if (viewport) viewport.scrollTop = viewport.scrollHeight;
      });
    }
  });

  function onScroll() {
    if (!viewport) return;
    scrollTop = viewport.scrollTop;
    follow = viewport.scrollTop + viewport.clientHeight >= viewport.scrollHeight - ROW;
  }

  function jumpToEnd() {
    follow = true;
    if (viewport) viewport.scrollTop = viewport.scrollHeight;
  }

  function lineClass(l: ConsoleLine): string {
    if (l.stream === 'stdout' && isHarmlessWarning(l.text)) return 'harmless';
    if (l.stream !== 'stdout') return l.stream;
    if (l.text.includes(' ERROR]')) return 'error';
    if (l.text.includes(' WARN]')) return 'warn';
    return '';
  }

  async function send() {
    const command = input.trim();
    // 한글 입력 중 Enter는 입력 확정과 보내기가 겹쳐 두 번 올 수 있다
    if (!command || !canSend || sending) return;
    sending = true;
    sendError = null;
    try {
      await api.command(instance.id, command);
      if (history[0] !== command) history = [command, ...history].slice(0, HISTORY_MAX);
      historyIndex = -1;
      input = '';
      jumpToEnd();
    } catch (e) {
      sendError = e instanceof ApiError ? `${friendlyError(e.code)} (${e.message})` : '보내지 못했어요.';
    } finally {
      sending = false;
    }
  }

  function onKey(e: KeyboardEvent) {
    if (e.key === 'Enter' && !e.isComposing) {
      e.preventDefault();
      send();
    } else if (e.key === 'ArrowUp' && history.length > 0) {
      e.preventDefault();
      historyIndex = Math.min(history.length - 1, historyIndex + 1);
      input = history[historyIndex];
    } else if (e.key === 'ArrowDown') {
      e.preventDefault();
      historyIndex = Math.max(-1, historyIndex - 1);
      input = historyIndex >= 0 ? history[historyIndex] : '';
    }
  }
</script>

<div class="console">
  <div class="find">
    <input
      type="search"
      bind:value={query}
      placeholder="콘솔에서 찾기"
      aria-label="콘솔에서 찾기"
      autocomplete="off"
      spellcheck="false"
      onkeydown={(e) => {
        if (e.key === 'Escape') query = '';
      }}
    />
    {#if needle}
      <span class="muted small" role="status">{total.toLocaleString('ko-KR')}줄 찾음</span>
    {/if}
    {#if folding.harmless > 0}
      <button
        class="small-btn harmless-toggle"
        aria-pressed={showHarmless}
        title="일부 Windows에서 늘 나오는 시스템 정보 경고예요. 서버 동작에는 영향이 없어요."
        onclick={() => (showHarmless = !showHarmless)}
      >
        {showHarmless ? '무해한 경고 접기' : `무해한 경고 ${folding.harmless}개 접힘`}
      </button>
    {/if}
  </div>

  <div
    class="viewport"
    bind:this={viewport}
    bind:clientHeight={height}
    onscroll={onScroll}
    role="log"
    aria-live="off"
  >
    <div class="spacer" style:height="{total * ROW}px">
      <div class="rows" style:transform="translateY({first * ROW}px)">
        {#each visible as { line, folded } (line.seq)}
          <div class="row {lineClass(line)}" style:height="{ROW}px" title={line.time}>
            {line.stream === 'command' ? `> ${line.text}` : line.text}{#if folded && !showHarmless}<span class="fold"> · 무해한 경고, 자세한 내용 {folded}줄 접음</span>{/if}
          </div>
        {/each}
      </div>
    </div>
    {#if total === 0}
      <p class="empty muted">{needle ? '찾는 글자가 든 줄이 없어요.' : '아직 출력이 없어요. 서버를 시작하면 여기에 로그가 보여요.'}</p>
    {/if}
  </div>

  {#if !follow}
    <button class="jump" onclick={jumpToEnd}>맨 아래로 ↓</button>
  {/if}

  {#if sendError}
    <div class="banner danger">{sendError}</div>
  {/if}

  <form class="input" onsubmit={(e) => { e.preventDefault(); send(); }}>
    <span class="prompt">&gt;</span>
    <input
      bind:value={input}
      onkeydown={onKey}
      placeholder={canSend ? '명령 입력 (예: list, / 없이)' : '서버가 실행 중일 때 명령을 보낼 수 있어요'}
      disabled={!canSend || sending}
      maxlength="1024"
      autocomplete="off"
      spellcheck="false"
    />
    <button class="primary" type="submit" disabled={!canSend || sending || !input.trim()}>보내기</button>
  </form>
</div>

<style>
  .console {
    position: relative;
    display: flex;
    flex-direction: column;
    gap: 8px;
    /* 화면 높이에 맞춘 고정 높이 (머리글·탭 제외) */
    height: max(300px, calc(100dvh - 118px));
  }

  @media (max-width: 720px) {
    .console {
      /* 상단 바·제목·탭·하단 고정 버튼 제외 */
      height: max(260px, calc(100dvh - 210px));
    }
  }

  .viewport {
    flex: 1;
    min-height: 0;
    overflow: auto;
    background: var(--console-bg);
    color: var(--console-text);
    border: 1px solid transparent;
    border-radius: var(--radius);
    font-family: var(--mono);
    font-size: 13px;
    position: relative;
  }

  .spacer {
    position: relative;
    min-width: max-content;
  }

  .rows {
    position: absolute;
    left: 0;
    right: 0;
    top: 0;
  }

  .row {
    line-height: 20px;
    padding: 0 10px;
    white-space: pre;
  }

  .row.engine {
    color: var(--console-engine);
  }
  .row.command {
    color: var(--console-command);
  }
  .row.stderr,
  .row.error {
    color: var(--console-error);
  }
  .row.warn {
    color: var(--console-warn);
  }
  .row.harmless {
    color: var(--console-text);
    opacity: 0.5;
  }
  .fold {
    font-style: italic;
  }

  .empty {
    position: absolute;
    inset: 0;
    display: grid;
    place-items: center;
    margin: 0;
    font-family: inherit;
  }

  .jump {
    position: absolute;
    right: 16px;
    bottom: 64px;
    font-size: 0.8rem;
    padding: 4px 10px;
  }

  .find {
    display: flex;
    align-items: center;
    gap: 10px;
  }

  .harmless-toggle {
    margin-left: auto;
  }

  .find input {
    flex: 1;
    max-width: 320px;
    min-width: 0;
    font: inherit;
    padding: 6px 10px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--field-border);
    background: var(--field);
    color: var(--text);
  }

  .input {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .prompt {
    font-family: var(--mono);
    color: var(--muted);
  }

  .input input {
    flex: 1;
    min-width: 0;
    font: inherit;
    padding: 8px 10px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--field-border);
    background: var(--field);
    color: var(--text);
  }
</style>
