<script lang="ts">
  import { onDestroy, untrack } from 'svelte';
  import { askConfirm } from '../lib/confirm.svelte';
  import {
    api,
    ApiError,
    type FileSibling,
    type FileVersion,
    type InstanceSummary,
    type ServerFile,
    type ServerFileEntry,
    type SiblingSave,
    type SyntaxProblem,
  } from '../lib/api';
  import { eul } from '../lib/josa';
  import { friendlyError } from '../lib/labels';
  import { changedCount, diffLines, foldSame } from '../lib/linediff';
  import { router } from '../lib/router.svelte';
  import CodeEditor, { langOf } from './CodeEditor.svelte';

  let { instance }: { instance: InstanceSummary } = $props();

  let files = $state<ServerFileEntry[] | null>(null);
  let query = $state('');
  let open = $state<ServerFile | null>(null);
  let draft = $state('');
  let saving = $state(false);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);
  let problem = $state<SyntaxProblem | null>(null);
  let siblings = $state<FileSibling[]>([]);
  let alsoTo = $state<string[]>([]);
  let results = $state<SiblingSave[]>([]);
  let appliedHere = $state(false);
  let creating = $state(false);
  let newPath = $state('');
  let expanded = $state<Record<string, boolean>>({});
  let showNoise = $state<Record<string, boolean>>({});
  let history = $state<FileVersion[] | null>(null);
  let picked = $state<{ version: string; at: string; text: string } | null>(null);
  let editor = $state<ReturnType<typeof CodeEditor> | null>(null);

  let instanceId = $derived(instance.id);
  let dirty = $derived(open !== null && draft !== open.text);
  let running = $derived(['starting', 'running'].includes(instance.status));

  function describe(e: unknown): string {
    return e instanceof ApiError ? `${friendlyError(e.code)} (${e.message})` : '요청을 처리하지 못했어요.';
  }

  // ---------- 목록: 묶음과 접기 ----------

  /** 번역·언어 파일처럼 많고 잘 안 고치는 폴더 */
  const NOISE = /^(translations?|lang|languages|locales?|i18n|messages_[a-z]+)$/i;

  type Item = { entry: ServerFileEntry; rest: string; noise: boolean };
  type Group = { key: string; title: string; items: Item[] };

  function groupKey(path: string): string {
    const parts = path.split('/');
    if (parts.length === 1) return '';
    if (parts[0] === 'plugins' && parts.length > 2) return `plugins/${parts[1]}`;
    if (parts[0] === 'config' && parts.length > 2) return `config/${parts[1]}`;
    if (parts[1] === 'serverconfig') return `${parts[0]}/serverconfig`;
    return parts[0];
  }

  /** 묶음 제목 (Forge·NeoForge 설정 폴더는 무엇인지 알려 준다) */
  function groupTitle(key: string): string {
    if (key === '') return '서버 폴더';
    if (key.startsWith('plugins/')) return key.slice(8);
    if (key === 'defaultconfigs') return '새 월드 기본 모드 설정 (defaultconfigs)';
    if (key.endsWith('/serverconfig')) return `지금 월드의 모드 설정 (${key})`;
    return key;
  }

  let groups = $derived.by(() => {
    const q = query.trim().toLowerCase();
    const map = new Map<string, Group>();
    for (const entry of files ?? []) {
      if (q && !entry.path.toLowerCase().includes(q)) continue;
      const key = groupKey(entry.path);
      const rest = key ? entry.path.slice(key.length + 1) : entry.path;
      const noise = rest.split('/').slice(0, -1).some((d) => NOISE.test(d));
      let g = map.get(key);
      if (!g) {
        g = { key, title: groupTitle(key), items: [] };
        map.set(key, g);
      }
      g.items.push({ entry, rest, noise });
    }
    return [...map.values()].sort((a, b) => (a.key === '' ? -1 : b.key === '' ? 1 : a.key.localeCompare(b.key)));
  });

  function isOpen(g: Group): boolean {
    if (query.trim()) return true;
    return expanded[g.key] ?? (g.key === '' || (open !== null && groupKey(open.path) === g.key));
  }

  // ---------- 불러오기 ----------

  async function load() {
    try {
      files = await api.serverFiles(instanceId);
    } catch (e) {
      error = describe(e);
    }
  }

  $effect(() => {
    void instanceId;
    untrack(() => {
      files = null;
      open = null;
      error = null;
      void load();
    });
  });

  async function loadSiblings(path: string) {
    siblings = [];
    alsoTo = [];
    if (!instance.network) return;
    try {
      siblings = (await api.serverFileSiblings(instanceId, path)).filter((s) => s.present);
      // 내용이 똑같은 서버는 함께 고치는 것이 기본
      alsoTo = siblings.filter((s) => s.same).map((s) => s.instanceId);
    } catch {
      siblings = [];
    }
  }

  async function pick(path: string) {
    if (dirty && !(await askConfirm({ title: '저장하지 않은 변경이 있어요', message: '다른 파일을 열면 변경이 사라져요.', confirmLabel: '버리고 열기', danger: true })))
      return;
    error = null;
    notice = null;
    results = [];
    appliedHere = false;
    history = null;
    picked = null;
    try {
      open = await api.serverFile(instanceId, path);
      draft = open.text;
      problem = open.problem ?? null;
      void loadSiblings(path);
    } catch (e) {
      error = describe(e);
    }
  }

  // ---------- 고치는 동안 문법 검사 ----------

  let checkTimer: ReturnType<typeof setTimeout> | undefined;
  $effect(() => {
    const text = draft;
    const file = untrack(() => open);
    if (!file) return;
    clearTimeout(checkTimer);
    if (text === file.text) {
      problem = file.problem ?? null;
      return;
    }
    checkTimer = setTimeout(async () => {
      try {
        problem = await api.checkServerFile(instanceId, file.path, text);
      } catch {
        // 검사 실패는 저장 때 다시 본다
      }
    }, 450);
  });
  onDestroy(() => clearTimeout(checkTimer));

  // ---------- 저장·적용 ----------

  async function save() {
    if (!open || !dirty || saving) return;
    let force = false;
    if (problem) {
      const ok = await askConfirm({
        title: '문법 문제가 있어요',
        message: `${problem.line}번째 줄: ${problem.message}\n이대로 저장하면 플러그인이 설정을 못 읽을 수 있어요.`,
        confirmLabel: '그래도 저장',
        danger: true,
      });
      if (!ok) {
        editor?.goToLine(problem.line);
        return;
      }
      force = true;
    }
    saving = true;
    error = null;
    notice = null;
    results = [];
    try {
      open = await api.saveServerFile(instanceId, { path: open.path, text: draft, revision: open.revision, force, alsoTo });
      draft = open.text;
      problem = open.problem ?? null;
      results = open.others ?? [];
      appliedHere = true;
      notice = running || results.some((r) => r.result === 'applied' && siblingRunning(r.instanceId)) ? '저장했어요. 아래에서 바로 적용할 수 있어요.' : '저장했어요. 다음 시작 때 적용돼요.';
      void loadSiblings(open.path);
      if (history) void openHistory();
    } catch (e) {
      error = describe(e);
    } finally {
      saving = false;
    }
  }

  function siblingRunning(id: string): boolean {
    return siblings.find((s) => s.instanceId === id)?.running ?? false;
  }

  /** 플러그인 설정을 서버를 끄지 않고 다시 읽는 명령 (알려진 것만) */
  const RELOAD: Record<string, { paper?: string; velocity?: string }> = {
    luckperms: { paper: 'lp reloadconfig', velocity: 'lpv reloadconfig' },
    essentials: { paper: 'essentials reload' },
    coreprotect: { paper: 'co reload' },
    worldguard: { paper: 'wg reload' },
    griefprevention: { paper: 'gpreload' },
    'geyser-spigot': { paper: 'geyser reload' },
    'geyser-velocity': { velocity: 'geyser reload' },
  };

  function reloadCommand(path: string, software: string | undefined): string | null {
    const parts = path.split('/');
    if (parts[0] !== 'plugins' || parts.length < 3) return null;
    const known = RELOAD[parts[1].toLowerCase()];
    return (software === 'velocity' ? known?.velocity : known?.paper) ?? null;
  }

  /** 적용 대상: 이 서버 + 함께 고친 서버 가운데 켜져 있는 것 */
  let targets = $derived.by(() => {
    if (!open || !appliedHere) return [];
    const list: { id: string; name: string; software?: string; running: boolean }[] = [
      { id: instanceId, name: instance.name, software: instance.software, running },
    ];
    for (const r of results)
      if (r.result === 'applied') {
        const s = siblings.find((x) => x.instanceId === r.instanceId);
        list.push({ id: r.instanceId, name: r.name, software: s?.software, running: s?.running ?? false });
      }
    return list.filter((t) => t.running);
  });
  let reloadable = $derived(open ? targets.filter((t) => reloadCommand(open!.path, t.software)) : []);

  async function reloadAll() {
    if (!open) return;
    error = null;
    try {
      for (const t of reloadable) await api.command(t.id, reloadCommand(open.path, t.software)!);
      notice = `${reloadable.map((t) => t.name).join(', ')}에 다시 불러오기 명령을 보냈어요. 결과는 콘솔에서 볼 수 있어요.`;
    } catch (e) {
      error = describe(e);
    }
  }

  async function restartAll() {
    const names = targets.map((t) => t.name).join(', ');
    if (!(await askConfirm({ title: '다시 시작할까요?', message: `${eul(names)} 다시 시작해요. 접속한 플레이어는 잠시 끊겨요.`, confirmLabel: '다시 시작' }))) return;
    error = null;
    try {
      for (const t of targets) await api.restart(t.id);
      notice = `${eul(names)} 다시 시작하고 있어요.`;
      appliedHere = false;
    } catch (e) {
      error = describe(e);
    }
  }

  const RESULT: Record<SiblingSave['result'], string> = {
    applied: '적용함',
    unchanged: '이미 같음',
    conflict: '바뀐 자리를 못 찾아 건너뜀 — 직접 고쳐 주세요',
    invalid: '적용하면 문법이 깨져 건너뜀',
    missing: '파일 없음',
  };

  // ---------- 새 파일 ----------

  async function createFile() {
    const path = newPath.trim();
    if (!path) return;
    error = null;
    try {
      const made = await api.createServerFile(instanceId, path);
      creating = false;
      newPath = '';
      await load();
      expanded = { ...expanded, [groupKey(made.path)]: true };
      await pick(made.path);
      notice = '빈 파일을 만들었어요.';
    } catch (e) {
      error = describe(e);
    }
  }

  // ---------- 이전 내용 ----------

  async function openHistory() {
    if (!open) return;
    try {
      history = await api.serverFileHistory(instanceId, open.path);
    } catch (e) {
      error = describe(e);
    }
  }

  async function pickVersion(v: FileVersion) {
    if (!open) return;
    try {
      const got = await api.serverFileVersion(instanceId, open.path, v.version);
      picked = { version: v.version, at: v.at, text: got.text };
    } catch (e) {
      error = describe(e);
    }
  }

  let diff = $derived(picked ? diffLines(picked.text, draft) : []);
  let folded = $derived(foldSame(diff));

  function useVersion() {
    if (!picked) return;
    draft = picked.text.replace(/\r\n/g, '\n');
    picked = null;
    history = null;
    notice = '예전 내용을 편집기에 넣었어요. 저장해야 바뀌어요.';
  }

  const when = (at: string) => {
    const d = new Date(at);
    return Number.isNaN(d.getTime()) ? at : d.toLocaleString();
  };

  const releaseGuard = router.setGuard(
    () => !dirty || askConfirm({ title: '저장하지 않은 변경이 있어요', message: '이 화면을 나가면 변경이 사라져요.', confirmLabel: '나가기', danger: true }),
  );
  onDestroy(releaseGuard);

  const size = (n: number) => (n >= 1024 ? `${Math.ceil(n / 1024)}KB` : `${n}B`);
</script>

<div class="files">
  <section class="panel list">
    <div class="tools">
      <input type="search" placeholder="파일 찾기" bind:value={query} aria-label="파일 찾기" />
      <button title="새 설정 파일 만들기" onclick={() => (creating = !creating)}>새 파일</button>
    </div>
    {#if creating}
      <form
        class="new"
        onsubmit={(e) => {
          e.preventDefault();
          void createFile();
        }}
      >
        <input bind:value={newPath} placeholder="plugins/플러그인/config.yml" aria-label="새 파일 경로" />
        <button class="primary" disabled={!newPath.trim()}>만들기</button>
        <p class="tiny muted">서버 폴더 바로 아래나 <code>plugins/</code>·<code>config/</code> 안에 글자 설정 파일(yml·toml·json 등)만 만들 수 있어요.</p>
      </form>
    {/if}
    {#if files === null}
      <p class="muted small">불러오는 중…</p>
    {:else if files.length === 0}
      <p class="muted small">고칠 수 있는 설정 파일이 없어요. 서버를 한 번 시작하면 플러그인 설정 파일이 생겨요.</p>
    {:else}
      <div class="tree">
        {#each groups as g (g.key)}
          {@const on = isOpen(g)}
          {@const plain = g.items.filter((i) => !i.noise)}
          {@const noise = g.items.filter((i) => i.noise)}
          <div class="group">
            <button class="ghead" aria-expanded={on} onclick={() => (expanded = { ...expanded, [g.key]: !on })}>
              <span class="caret">{on ? '▾' : '▸'}</span>
              <span class="gname">{g.title}</span>
              <span class="meta">{g.items.length}</span>
            </button>
            {#if on}
              <ul>
                {#each plain as it (it.entry.path)}
                  {@render row(it)}
                {/each}
                {#if noise.length}
                  {#if showNoise[g.key] || query.trim()}
                    {#each noise as it (it.entry.path)}
                      {@render row(it)}
                    {/each}
                  {:else}
                    <li><button class="more" onclick={() => (showNoise = { ...showNoise, [g.key]: true })}>번역·언어 파일 {noise.length}개 보기</button></li>
                  {/if}
                {/if}
              </ul>
            {/if}
          </div>
        {/each}
      </div>
    {/if}
  </section>

  <section class="panel editor">
    {#if open}
      <div class="head">
        <code class="grow" title={open.path}>{open.path}</code>
        <button onclick={() => (history ? ((history = null), (picked = null)) : openHistory())}>{history ? '이전 내용 닫기' : '이전 내용'}</button>
        {#if dirty}<button disabled={saving} onclick={() => open && (draft = open.text)}>되돌리기</button>{/if}
        <button class="primary" disabled={!dirty || saving} onclick={save}>{saving ? '저장 중…' : '저장'}</button>
      </div>
      {#if open.managed}
        <p class="warn small">연결한 배포가 놓은 파일이에요. 다음 배포 적용 때 배포의 내용으로 다시 바뀔 수 있어요.</p>
      {/if}
      {#if open.guarded?.length}
        <div class="guarded small">
          {#each [...new Set(open.guarded.map((g) => g.why))] as why (why)}
            <p>
              <strong>{why}</strong>:
              {#each open.guarded.filter((g) => g.why === why) as g, i (g.key)}{i ? ', ' : ''}<code>{g.key}</code>{g.secret ? '(가림)' : ''}{/each}
            </p>
          {/each}
          <p class="muted">
            {open.guarded.some((g) => g.locked) ? '이 값들은 여기서 바꿀 수 없어요. ' : ''}{open.guarded.some((g) => g.secret)
              ? '가린 비밀값은 그대로 두면 저장할 때 원래 값이 들어가요.'
              : ''}
          </p>
        </div>
      {/if}

      {#if history}
        <div class="history">
          {#if history.length === 0}
            <p class="muted small">이 파일을 저장한 기록이 아직 없어요. 저장할 때마다 바뀌기 전 내용이 남아요(최근 30번).</p>
          {:else}
            <div class="versions">
              {#each history as v (v.version)}
                <button class:on={picked?.version === v.version} onclick={() => pickVersion(v)}>{when(v.at)} <span class="meta">{size(v.size)}</span></button>
              {/each}
            </div>
          {/if}
          {#if picked}
            <div class="diffhead">
              <span class="small"><strong>{when(picked.at)}</strong>에 저장하기 전 내용 → 지금 편집기 내용 · 바뀐 줄 {changedCount(diff)}개</span>
              <button class="primary" onclick={useVersion}>이 내용으로 되돌리기</button>
            </div>
            <div class="diff" role="table" aria-label="예전 내용과 비교">
              {#each folded as r, i (i)}
                {#if r.kind === 'gap'}
                  <div class="row gap">… 같은 줄 {r.count}개</div>
                {:else}
                  <div class="row {r.kind}"><span class="no">{r.kind === 'add' ? '' : r.oldNo}</span><span class="no">{r.kind === 'del' ? '' : r.newNo}</span><span class="sign">{r.kind === 'add' ? '+' : r.kind === 'del' ? '−' : ''}</span><span class="txt">{r.text || ' '}</span></div>
                {/if}
              {:else}
                <div class="row gap">지금 내용과 같아요.</div>
              {/each}
            </div>
          {/if}
        </div>
      {/if}

      {#if problem}
        <button class="problem-bar" onclick={() => problem && editor?.goToLine(problem.line)}>
          ⚠ {problem.line}번째 줄: {problem.message}
        </button>
      {/if}

      <CodeEditor bind:this={editor} bind:value={draft} lang={langOf(open.path)} problemLine={problem?.line ?? null} label={open.path} onsave={save} />
      <p class="muted tiny">Ctrl+S 저장 · Ctrl+F 찾기 · Tab은 공백 두 칸 · yml·toml·json은 고치는 동안 문법을 검사해요.</p>

      {#if siblings.length}
        <div class="siblings">
          <strong class="small">같은 네트워크의 다른 서버에도 적용</strong>
          <p class="tiny muted">파일을 통째로 복사하지 않고 <b>바뀐 줄만</b> 옮겨요. 서버마다 다른 줄(예: 서버 이름)은 그대로예요.</p>
          {#each siblings as s (s.instanceId)}
            <label class="check">
              <input type="checkbox" checked={alsoTo.includes(s.instanceId)} onchange={(e) => (alsoTo = e.currentTarget.checked ? [...alsoTo, s.instanceId] : alsoTo.filter((x) => x !== s.instanceId))} />
              {s.name}
              <span class="tag" class:same={s.same}>{s.same ? '내용 같음' : '내용 다름'}</span>
            </label>
          {/each}
        </div>
      {/if}

      {#if results.length}
        <ul class="results small">
          {#each results as r (r.instanceId)}
            <li class={r.result}><strong>{r.name}</strong> — {RESULT[r.result]}</li>
          {/each}
        </ul>
      {/if}

      {#if targets.length}
        <div class="apply">
          <span class="small">켜져 있는 서버({targets.map((t) => t.name).join(', ')})에 적용:</span>
          {#if reloadable.length}
            <button onclick={reloadAll} title={reloadable.map((t) => `${t.name}: ${reloadCommand(open!.path, t.software)}`).join('\n')}>설정 다시 불러오기</button>
          {/if}
          <button class="primary" onclick={restartAll}>다시 시작</button>
        </div>
        {#if reloadable.length}
          <p class="tiny muted">다시 불러오기는 일부 설정만 바로 바꿔요(예: LuckPerms의 저장소 설정은 다시 시작해야 바뀌어요). 확실한 것은 다시 시작이에요.</p>
        {/if}
      {/if}
    {:else}
      <p class="muted">왼쪽에서 파일을 고르세요. 플러그인·서버 설정의 글자 파일만 보여요(비밀 파일과 서버 설정 화면이 다루는 파일은 빠져요).</p>
    {/if}
    {#if error}<p class="problem small" role="alert">{error}</p>{:else if notice}<p class="ok small" role="status">{notice}</p>{/if}
  </section>
</div>

{#snippet row(it: Item)}
  <li>
    <button class="file" class:on={open?.path === it.entry.path} onclick={() => pick(it.entry.path)} title={it.entry.path}>
      <span class="path">{query.trim() ? it.entry.path : it.rest}</span>
      <span class="meta">{#if it.entry.managed}<span class="tag">배포</span>{/if}{size(it.entry.size)}</span>
    </button>
  </li>
{/snippet}

<style>
  .guarded {
    border-left: 3px solid var(--accent);
    padding: 4px 10px;
    margin: 0;
  }
  .guarded p {
    margin: 2px 0;
  }

  .files {
    display: grid;
    grid-template-columns: minmax(220px, 300px) minmax(0, 1fr);
    gap: 12px;
    align-items: start;
  }

  .panel {
    display: flex;
    flex-direction: column;
    gap: 8px;
    margin: 0;
    min-width: 0;
  }

  .tools {
    display: flex;
    gap: 6px;
  }

  input[type='search'],
  .new input {
    flex: 1;
    min-width: 0;
    font: inherit;
    min-height: 36px;
    padding: 6px 10px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--field-border);
    background: var(--field);
    color: var(--text);
  }

  .new {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }

  .new p {
    flex-basis: 100%;
  }

  .tree {
    max-height: calc(100dvh - 260px);
    overflow: auto;
  }

  ul {
    list-style: none;
    margin: 0 0 4px;
    padding: 0 0 0 14px;
  }

  .ghead,
  .file,
  .more {
    display: flex;
    align-items: center;
    gap: 6px;
    width: 100%;
    min-height: 30px;
    padding: 3px 8px;
    border: 0;
    border-radius: var(--radius-sm);
    background: transparent;
    text-align: left;
    font-size: 0.82rem;
    font-weight: 400;
  }

  .ghead {
    font-weight: 600;
  }

  .ghead:hover,
  .file:hover,
  .more:hover {
    background: var(--surface-2);
  }

  .file {
    justify-content: space-between;
  }

  .file.on {
    background: var(--accent-soft);
    color: var(--accent-ink);
  }

  .more {
    color: var(--muted);
    font-size: 0.78rem;
  }

  .caret {
    width: 1em;
    color: var(--muted);
  }

  .gname {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .path {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-family: var(--mono);
  }

  .meta {
    flex: none;
    color: var(--muted);
    font-size: 0.75rem;
    font-weight: 400;
  }

  .tag {
    margin-right: 6px;
    padding: 0 6px;
    border-radius: 6px;
    background: var(--warn-soft);
    color: var(--warn);
    font-size: 0.75rem;
  }

  .tag.same {
    background: var(--accent-soft);
    color: var(--accent-ink);
  }

  .head {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .grow {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .problem-bar {
    justify-content: flex-start;
    text-align: left;
    border: 1px solid color-mix(in srgb, var(--danger) 45%, transparent);
    background: color-mix(in srgb, var(--danger) 12%, transparent);
    color: var(--danger);
    font-size: 0.82rem;
    font-weight: 500;
  }

  .history {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 10px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
  }

  .versions {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    max-height: 96px;
    overflow: auto;
  }

  .versions button {
    font-size: 0.78rem;
    min-height: 28px;
    padding: 2px 10px;
  }

  .versions button.on {
    background: var(--accent-soft);
    color: var(--accent-ink);
  }

  .diffhead {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    flex-wrap: wrap;
  }

  .diff {
    max-height: 300px;
    overflow: auto;
    border-radius: var(--radius-sm);
    background: var(--console-bg);
    color: var(--console-text);
    font-family: var(--mono);
    font-size: 0.78rem;
    line-height: 1.5;
  }

  .row {
    display: flex;
    white-space: pre;
  }

  .row .no {
    flex: none;
    width: 3.2em;
    padding-right: 6px;
    text-align: right;
    opacity: 0.5;
    user-select: none;
  }

  .row .sign {
    flex: none;
    width: 1.2em;
    user-select: none;
  }

  .row.add {
    background: color-mix(in srgb, var(--ok) 18%, transparent);
  }

  .row.del {
    background: color-mix(in srgb, var(--danger) 18%, transparent);
  }

  .row.gap {
    padding: 2px 10px;
    opacity: 0.55;
    font-style: italic;
  }

  .siblings {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 10px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
  }

  .check {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: 0.85rem;
  }

  .results {
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .results .conflict,
  .results .invalid {
    color: var(--warn);
  }

  .apply {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }

  p {
    margin: 0;
  }

  .tiny {
    font-size: 0.75rem;
  }

  .warn {
    color: var(--warn);
  }

  .problem {
    color: var(--danger);
  }

  .ok {
    color: var(--ok);
  }

  @media (max-width: 720px) {
    .files {
      grid-template-columns: 1fr;
    }

    .tree {
      max-height: 260px;
    }
  }
</style>
