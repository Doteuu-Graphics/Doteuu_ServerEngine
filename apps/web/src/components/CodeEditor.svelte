<script lang="ts" module>
  export type CodeLang = 'yaml' | 'toml' | 'json' | 'properties' | 'ini' | 'plain';

  export function langOf(path: string): CodeLang {
    const ext = path.split('.').pop()?.toLowerCase() ?? '';
    if (ext === 'yml' || ext === 'yaml') return 'yaml';
    if (ext === 'toml') return 'toml';
    if (ext === 'json' || ext === 'json5' || ext === 'mcmeta') return 'json';
    if (ext === 'properties' || ext === 'lang') return 'properties';
    if (ext === 'ini' || ext === 'cfg' || ext === 'conf' || ext === 'hocon') return 'ini';
    return 'plain';
  }
</script>

<script lang="ts">
  // 설정 파일 편집기: 줄 번호, 문법 색, 찾기, 문제 줄 표시.
  // 글자는 투명한 textarea에 그대로 두고(입력·실행 취소는 브라우저가), 뒤에 같은 글자를 색칠해 그린다.
  let {
    value = $bindable(''),
    lang = 'plain',
    problemLine = null,
    label = '',
    onsave,
  }: { value?: string; lang?: CodeLang; problemLine?: number | null; label?: string; onsave?: () => void } = $props();

  let ta = $state<HTMLTextAreaElement | null>(null);
  let paint = $state<HTMLElement | null>(null);
  let gutter = $state<HTMLElement | null>(null);
  let findInput = $state<HTMLInputElement | null>(null);
  let finding = $state(false);
  let needle = $state('');
  let current = $state(-1);

  let lines = $derived(value.split('\n'));
  let matches = $derived.by(() => {
    const q = needle.toLowerCase();
    if (!finding || !q) return [] as number[];
    const hay = value.toLowerCase();
    const out: number[] = [];
    for (let i = hay.indexOf(q); i >= 0 && out.length < 5000; i = hay.indexOf(q, i + q.length)) out.push(i);
    return out;
  });

  // 문자 하나하나의 색 이름
  type Cls = '' | 'c' | 'k' | 's' | 'n' | 'b' | 'h';

  /** 주석이 시작하는 자리 (따옴표 안은 무시) */
  function commentAt(line: string, marks: string): number {
    let quote = '';
    for (let i = 0; i < line.length; i++) {
      const ch = line[i];
      if (quote) {
        if (ch === '\\' && quote === '"') i++;
        else if (ch === quote) quote = '';
      } else if (ch === '"' || ch === "'") quote = ch;
      else if (marks.includes(ch) && (i === 0 || /\s/.test(line[i - 1]))) return i;
    }
    return -1;
  }

  function fill(cls: Cls[], from: number, to: number, c: Cls) {
    for (let i = from; i < to; i++) cls[i] = c;
  }

  /** 값 부분: 따옴표 글자·숫자·참거짓 */
  function paintValues(line: string, cls: Cls[], from: number, to: number) {
    const re = /"(?:\\.|[^"\\])*"?|'[^']*'?|(?<![\w.-])-?\d+(?:\.\d+)?(?![\w.-])|(?<![\w-])(?:true|false|null|yes|no|on|off)(?![\w-])/gi;
    const part = line.slice(from, to);
    for (const m of part.matchAll(re)) {
      const s = from + (m.index ?? 0);
      const t = m[0][0];
      fill(cls, s, s + m[0].length, t === '"' || t === "'" ? 's' : /[\d-]/.test(t) ? 'n' : 'b');
    }
  }

  function classes(line: string): Cls[] {
    const cls: Cls[] = new Array(line.length).fill('');
    if (lang === 'plain') return cls;
    if (lang === 'json') {
      const re = /"(?:\\.|[^"\\])*"(\s*:)?|-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?|\b(?:true|false|null)\b|\/\/.*$/g;
      for (const m of line.matchAll(re)) {
        const s = m.index ?? 0;
        const t = m[0];
        if (t.startsWith('//')) fill(cls, s, s + t.length, 'c');
        else if (t.startsWith('"')) fill(cls, s, s + (m[1] ? t.length - m[1].length : t.length), m[1] ? 'k' : 's');
        else fill(cls, s, s + t.length, /[\d-]/.test(t[0]) ? 'n' : 'b');
      }
      return cls;
    }
    const c = commentAt(line, lang === 'ini' ? '#;' : lang === 'properties' ? '#!' : '#');
    const end = c >= 0 ? c : line.length;
    if (c >= 0) fill(cls, c, line.length, 'c');
    const code = line.slice(0, end);
    if ((lang === 'toml' || lang === 'ini') && /^\s*\[.*\]\s*$/.test(code)) {
      fill(cls, 0, end, 'h');
      return cls;
    }
    let key: RegExpMatchArray | null = null;
    if (lang === 'yaml') key = code.match(/^(\s*(?:-\s+)?)("[^"]*"|'[^']*'|[^\s#'"\-][^:#]*?|-[^\s:][^:#]*?)(:)(?=\s|$)/);
    else if (lang === 'toml') key = code.match(/^(\s*)([A-Za-z0-9_.\-"' ]+?)(\s*=)/);
    else key = code.match(/^(\s*)([^=:\s][^=:]*?)(\s*[=:])/);
    let valueFrom = 0;
    if (key) {
      const s = key[1].length;
      fill(cls, s, s + key[2].length, 'k');
      valueFrom = s + key[2].length + key[3].length;
    }
    if (lang !== 'properties') paintValues(line, cls, valueFrom, end);
    return cls;
  }

  const esc = (s: string) => s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');

  let html = $derived.by(() => {
    const q = needle.length;
    let offset = 0;
    let mi = 0;
    const out: string[] = [];
    lines.forEach((line, no) => {
      const cls = classes(line);
      // 찾은 자리: 1(다른 것), 2(지금 것)
      const mark = new Uint8Array(line.length);
      while (mi < matches.length && matches[mi] < offset + line.length) {
        const s = matches[mi] - offset;
        for (let k = Math.max(0, s); k < Math.min(line.length, s + q); k++) mark[k] = mi === current ? 2 : 1;
        if (matches[mi] + q > offset + line.length) break;
        mi++;
      }
      let body = '';
      let i = 0;
      while (i < line.length) {
        let j = i + 1;
        while (j < line.length && cls[j] === cls[i] && mark[j] === mark[i]) j++;
        let piece = esc(line.slice(i, j));
        if (cls[i]) piece = `<span class="t${cls[i]}">${piece}</span>`;
        if (mark[i]) piece = `<mark class="${mark[i] === 2 ? 'now' : ''}">${piece}</mark>`;
        body += piece;
        i = j;
      }
      out.push(`<div class="l${no + 1 === problemLine ? ' bad' : ''}">${body || ' '}</div>`);
      offset += line.length + 1;
    });
    return out.join('');
  });

  function sync() {
    if (!ta) return;
    if (paint) {
      paint.style.transform = `translate(${-ta.scrollLeft}px, ${-ta.scrollTop}px)`;
    }
    if (gutter) gutter.scrollTop = ta.scrollTop;
  }

  function lineHeight(): number {
    return ta ? parseFloat(getComputedStyle(ta).lineHeight) || 20 : 20;
  }

  function reveal(index: number, length: number) {
    if (!ta) return;
    const line = value.slice(0, index).split('\n').length - 1;
    ta.scrollTop = Math.max(0, (line - 4) * lineHeight());
    ta.setSelectionRange(index, index + length);
    sync();
  }

  /** 그 줄로 간다 (문제 줄 누를 때) */
  export function goToLine(line: number) {
    if (!ta) return;
    const at = lines.slice(0, Math.max(0, line - 1)).reduce((n, l) => n + l.length + 1, 0);
    ta.focus();
    reveal(at, 0);
  }

  function step(dir: 1 | -1) {
    if (!matches.length) return;
    if (current < 0) {
      const from = ta?.selectionEnd ?? 0;
      const next = matches.findIndex((m) => m >= from);
      current = dir === 1 ? (next < 0 ? 0 : next) : (next <= 0 ? matches.length : next) - 1;
    } else current = (current + dir + matches.length) % matches.length;
    reveal(matches[current], needle.length);
  }

  function openFind() {
    finding = true;
    const sel = ta ? value.slice(ta.selectionStart, ta.selectionEnd) : '';
    if (sel && !sel.includes('\n')) needle = sel;
    current = -1;
    queueMicrotask(() => findInput?.select());
  }

  function closeFind() {
    finding = false;
    current = -1;
    ta?.focus();
  }

  function onKey(e: KeyboardEvent) {
    const mod = e.ctrlKey || e.metaKey;
    if (mod && e.key.toLowerCase() === 's') {
      e.preventDefault();
      onsave?.();
    } else if (mod && e.key.toLowerCase() === 'f') {
      e.preventDefault();
      openFind();
    } else if (e.key === 'Tab' && !mod && !e.altKey && ta) {
      // yml은 탭 들여쓰기를 받지 않으므로 공백 두 칸
      e.preventDefault();
      if (e.shiftKey) return;
      ta.setRangeText('  ', ta.selectionStart, ta.selectionEnd, 'end');
      value = ta.value;
    } else if (e.key === 'Escape' && finding) closeFind();
  }

  function onFindKey(e: KeyboardEvent) {
    if (e.key === 'Enter') {
      e.preventDefault();
      step(e.shiftKey ? -1 : 1);
    } else if (e.key === 'Escape') {
      e.preventDefault();
      closeFind();
    } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 's') {
      e.preventDefault();
      onsave?.();
    }
  }

  $effect(() => {
    void html;
    queueMicrotask(sync);
  });
</script>

<div class="code">
  <div class="gutter" bind:this={gutter} aria-hidden="true">
    {#each lines as _, i (i)}
      <div class:bad={i + 1 === problemLine}>{i + 1}</div>
    {/each}
    <div class="pad"></div>
  </div>
  <div class="area">
    <pre class="paint" bind:this={paint} aria-hidden="true">{@html html}</pre>
    <textarea
      bind:this={ta}
      bind:value
      onscroll={sync}
      onkeydown={onKey}
      oninput={() => (current = -1)}
      spellcheck="false"
      autocapitalize="off"
      autocomplete="off"
      wrap="off"
      aria-label={label}
    ></textarea>
  </div>
  {#if finding}
    <div class="find" role="search">
      <input bind:this={findInput} bind:value={needle} oninput={() => (current = -1)} onkeydown={onFindKey} placeholder="찾기" aria-label="파일 안에서 찾기" />
      <span class="count">{needle ? (matches.length ? `${current < 0 ? '–' : current + 1}/${matches.length}` : '없음') : ''}</span>
      <button class="icon" title="이전 (Shift+Enter)" aria-label="이전" onclick={() => step(-1)}>↑</button>
      <button class="icon" title="다음 (Enter)" aria-label="다음" onclick={() => step(1)}>↓</button>
      <button class="icon" title="닫기 (Esc)" aria-label="찾기 닫기" onclick={closeFind}>✕</button>
    </div>
  {/if}
</div>

<style>
  .code {
    --lh: 1.55;
    position: relative;
    display: flex;
    min-height: calc(100dvh - 340px);
    height: calc(100dvh - 340px);
    border: 1px solid var(--field-border);
    border-radius: var(--radius-sm);
    background: var(--console-bg);
    color: var(--console-text);
    font-family: var(--mono);
    font-size: 0.82rem;
    overflow: hidden;
  }

  .gutter {
    flex: none;
    min-width: 3.2em;
    padding: 10px 8px 10px 6px;
    overflow: hidden;
    text-align: right;
    line-height: var(--lh);
    color: var(--muted);
    opacity: 0.7;
    user-select: none;
    border-right: 1px solid color-mix(in srgb, var(--console-text) 10%, transparent);
  }

  .gutter .bad {
    color: var(--danger);
    font-weight: 700;
    opacity: 1;
  }

  .gutter .pad {
    height: 40px;
  }

  .area {
    position: relative;
    flex: 1;
    min-width: 0;
    overflow: hidden;
  }

  .paint,
  textarea {
    margin: 0;
    padding: 10px;
    font: inherit;
    line-height: var(--lh);
    tab-size: 2;
    white-space: pre;
    letter-spacing: normal;
  }

  .paint {
    position: absolute;
    inset: 0 auto auto 0;
    min-width: 100%;
    width: max-content;
    pointer-events: none;
    will-change: transform;
  }

  .paint :global(.l) {
    min-height: calc(1em * var(--lh));
  }

  .paint :global(.l.bad) {
    background: color-mix(in srgb, var(--danger) 18%, transparent);
  }

  .paint :global(.tc) {
    color: color-mix(in srgb, var(--console-text) 45%, transparent);
    font-style: italic;
  }

  .paint :global(.tk) {
    color: #7cc4ff;
  }

  .paint :global(.ts) {
    color: #b5e48c;
  }

  .paint :global(.tn),
  .paint :global(.tb) {
    color: #f6c177;
  }

  .paint :global(.th) {
    color: #e0a3ff;
    font-weight: 700;
  }

  .paint :global(mark) {
    background: color-mix(in srgb, #f6c177 35%, transparent);
    color: inherit;
    border-radius: 2px;
  }

  .paint :global(mark.now) {
    background: #f6c177;
    color: #1a1a1a;
  }

  textarea {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    border: 0;
    resize: none;
    background: transparent;
    color: transparent;
    caret-color: var(--console-text);
    overflow: auto;
    outline: none;
  }

  textarea::selection {
    background: color-mix(in srgb, #7cc4ff 35%, transparent);
    color: transparent;
  }

  .find {
    position: absolute;
    top: 6px;
    right: 18px;
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 4px;
    border-radius: var(--radius-sm);
    background: var(--surface);
    border: 1px solid var(--field-border);
    box-shadow: 0 4px 14px rgb(0 0 0 / 25%);
    font-family: inherit;
  }

  .find input {
    width: 180px;
    min-height: 28px;
    padding: 2px 8px;
    border-radius: 6px;
    border: 1px solid var(--field-border);
    background: var(--field);
    color: var(--text);
    font: inherit;
  }

  .count {
    min-width: 3.5em;
    color: var(--muted);
    font-size: 0.75rem;
    text-align: center;
  }

  .icon {
    min-width: 28px;
    min-height: 28px;
    padding: 0 6px;
  }

  @media (max-width: 720px) {
    .code {
      height: 60dvh;
      min-height: 320px;
    }
  }
</style>
