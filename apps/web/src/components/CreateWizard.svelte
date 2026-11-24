<script lang="ts">
  import { onDestroy } from 'svelte';
  import {
    api,
    ApiError,
    formatBytes,
    uploadBedrockArchive,
    type BedrockDefaults,
    type CreateBedrockRequest,
    type Difficulty,
    type ExternalAccess,
    type GameMode,
    type TaskInfo,
  } from '../lib/api';
  import { DIFFICULTY_LABEL, GAMEMODE_LABEL, TASK_STEPS, friendlyError } from '../lib/labels';
  import { store } from '../lib/store.svelte';
  import PixelIcon from './PixelIcon.svelte';

  let {
    onDone,
    onCancel,
  }: {
    onDone: (instanceId: string) => void;
    onCancel: (() => void) | null;
  } = $props();

  type Step = 'kind' | 'settings' | 'eula' | 'progress';

  let step = $state<Step>('kind');
  let defaults = $state<BedrockDefaults | null>(null);
  let loadError = $state<string | null>(null);

  // 입력값
  let name = $state('');
  let gamemode = $state<GameMode>('survival');
  let difficulty = $state<Difficulty>('normal');
  let maxPlayers = $state(10);
  let allowList = $state(false);
  let external = $state(false);
  let access = $state<ExternalAccess>('allowlist');
  let playersText = $state('');
  let showAdvanced = $state(false);
  let portV4 = $state<number | null>(null);
  let portV6 = $state<number | null>(null);
  let levelName = $state('');
  let acceptEula = $state(false);
  let startAfter = $state(true);

  // 진행
  let formError = $state<string | null>(null);
  let taskId = $state<string | null>(null);
  let polled = $state<TaskInfo | null>(null);
  let pinnedVersion = $state<string | null>(null);
  let upload = $state<{ sent: number; total: number } | null>(null);
  let finishing = $state(false);

  let playerNames = $derived(
    playersText
      .split(/[,\n]/)
      .map((n) => n.trim())
      .filter(Boolean),
  );

  /** 공개 여부에 맞는 범위의 빈 포트로 바꾼다 */
  function syncPorts() {
    portV4 = (external ? defaults?.externalPortV4 : defaults?.portV4) ?? null;
    portV6 = (external ? defaults?.externalPortV6 : defaults?.portV6) ?? null;
  }

  let task = $derived(taskId ? (store.tasks[taskId] ?? polled) : null);
  let stepIndex = $derived(task?.step ? TASK_STEPS.findIndex((s) => s.step === task.step) : -1);
  let percent = $derived(
    task?.progress?.total ? Math.floor((task.progress.done / task.progress.total) * 100) : null,
  );

  api
    .bedrockDefaults()
    .then((d) => {
      defaults = d;
      name = d.name;
      gamemode = d.gamemode;
      difficulty = d.difficulty;
      maxPlayers = d.maxPlayers;
      allowList = d.allowList;
      portV4 = d.portV4;
      portV6 = d.portV6;
      levelName = d.levelName;
    })
    .catch(() => (loadError = '엔진에서 기본값을 불러오지 못했어요.'));

  // 실시간 연결이 끊겼을 때를 대비한 진행 상황 조회 (연결돼 있으면 이벤트로 받음)
  const poll = setInterval(async () => {
    if (!taskId || store.live || task?.state !== 'running') return;
    try {
      polled = await api.task(taskId);
    } catch {
      /* 다음에 다시 */
    }
  }, 1000);
  onDestroy(() => clearInterval(poll));

  // 작업이 끝나면: 성공 → (선택) 시작 후 서버 화면으로
  $effect(() => {
    if (task?.state === 'succeeded' && task.instanceId && !finishing) {
      finishing = true;
      finish(task.instanceId);
    }
  });

  async function finish(instanceId: string) {
    await store.load();
    if (startAfter) {
      try {
        store.upsert(await api.start(instanceId));
      } catch {
        /* 서버 화면에서 다시 시작할 수 있음 */
      }
    }
    onDone(instanceId);
  }

  function request(): CreateBedrockRequest {
    const req: CreateBedrockRequest = {
      kind: 'bedrock',
      name: name.trim(),
      gamemode,
      difficulty,
      maxPlayers: Number(maxPlayers),
      allowList,
      external,
      acceptEula,
    };
    if (external) {
      req.access = access;
      if (access === 'allowlist') req.players = playerNames;
    }
    if (showAdvanced) {
      if (portV4) req.portV4 = Number(portV4);
      if (portV6) req.portV6 = Number(portV6);
      if (levelName.trim()) req.levelName = levelName.trim();
    }
    if (pinnedVersion) req.version = pinnedVersion;
    return req;
  }

  function validateSettings(): string | null {
    const n = name.trim();
    if (n.length === 0 || [...n].length > 32) return '서버 이름은 1~32자로 입력해 주세요.';
    if (n.includes(';')) return "서버 이름에는 ';'를 쓸 수 없어요.";
    if (!(maxPlayers >= 1 && maxPlayers <= 100)) return '최대 인원은 1~100명이에요.';
    if (external && access === 'allowlist' && playerNames.length === 0) {
      return '아는 사람만 접속하게 하려면 게이머태그를 한 명 이상 입력해 주세요.';
    }
    if (showAdvanced) {
      for (const p of [portV4, portV6]) {
        if (p !== null && !(p >= 1024 && p <= 65535)) return '포트는 1024~65535 사이여야 해요.';
      }
      if (portV4 !== null && portV4 === portV6) return 'IPv4와 IPv6 포트는 달라야 해요.';
    }
    return null;
  }

  function toEula() {
    formError = validateSettings();
    if (!formError) step = 'eula';
  }

  async function create() {
    formError = null;
    finishing = false;
    polled = null;
    try {
      const t = await api.create(request());
      store.tasks = { ...store.tasks, [t.id]: t };
      taskId = t.id;
      step = 'progress';
    } catch (e) {
      formError =
        e instanceof ApiError ? `${friendlyError(e.code)} (${e.message})` : '만들기를 시작하지 못했어요.';
      if (e instanceof ApiError && e.code === 'invalid_input') step = 'settings';
    }
  }

  async function onPickArchive(e: Event) {
    const file = (e.currentTarget as HTMLInputElement).files?.[0];
    if (!file) return;
    formError = null;
    upload = { sent: 0, total: file.size };
    try {
      const { version } = await uploadBedrockArchive(file, (sent, total) => (upload = { sent, total }));
      pinnedVersion = version;
      upload = null;
      await create();
    } catch (err) {
      upload = null;
      formError =
        err instanceof ApiError ? `${friendlyError(err.code)} (${err.message})` : '파일을 올리지 못했어요.';
    }
  }
</script>

<section class="wizard">
  <header>
    <h1>새 서버 만들기</h1>
    {#if onCancel && step !== 'progress'}
      <button class="ghost" onclick={onCancel}>취소</button>
    {/if}
  </header>

  <ol class="steps">
    <li class:on={step === 'kind'}>종류</li>
    <li class:on={step === 'settings'}>기본 설정</li>
    <li class:on={step === 'eula'}>동의</li>
    <li class:on={step === 'progress'}>설치</li>
  </ol>

  {#if loadError}
    <div class="banner danger">{loadError}</div>
  {/if}

  {#if step === 'kind'}
    <div class="kinds">
      <button class="kind" disabled={!defaults?.supported} onclick={() => (step = 'settings')}>
        <PixelIcon name="block" size={32} />
        <strong>베드락 (바닐라)</strong>
        <span class="muted small">공식 최신 버전을 자동으로 받아 바로 띄워요. 휴대폰·콘솔·PC 베드락 에디션용.</span>
        {#if defaults && !defaults.supported}
          <span class="small warn">이 기기에서는 베드락 서버를 실행할 수 없어요 (Windows·Linux x64 전용).</span>
        {/if}
      </button>
      <button class="kind" disabled>
        <PixelIcon name="pickaxe" size={32} />
        <strong>자바 (바닐라)</strong>
        <span class="muted small">곧 지원할 예정이에요.</span>
      </button>
    </div>
  {:else if step === 'settings'}
    <form class="form" onsubmit={(e) => { e.preventDefault(); toEula(); }}>
      <label>
        <span>서버 이름</span>
        <input bind:value={name} maxlength="32" required />
      </label>
      <div class="row2">
        <label>
          <span>게임 모드</span>
          <select bind:value={gamemode}>
            {#each Object.entries(GAMEMODE_LABEL) as [value, label] (value)}
              <option {value}>{label}</option>
            {/each}
          </select>
        </label>
        <label>
          <span>난이도</span>
          <select bind:value={difficulty}>
            {#each Object.entries(DIFFICULTY_LABEL) as [value, label] (value)}
              <option {value}>{label}</option>
            {/each}
          </select>
        </label>
        <label>
          <span>최대 인원</span>
          <input type="number" min="1" max="100" bind:value={maxPlayers} />
        </label>
      </div>
      <label class="check">
        <input type="checkbox" bind:checked={external} onchange={syncPorts} />
        <span>
          친구들이 인터넷으로 접속
          <span class="muted small block">끄면 같은 네트워크에서만 접속할 수 있어요. 나중에 서버 화면에서도 바꿀 수 있어요.</span>
        </span>
      </label>
      {#if external}
        <div class="sub">
          {#if defaults && !defaults.blockForwarded}
            <p class="small warn">
              공유기에 포트 묶음 {defaults.portBlock.start}–{defaults.portBlock.end}을 이 PC로 포워딩해야 해요. 만든 뒤 서버 화면의 외부 접속에서 범위를 맞출 수 있어요.
            </p>
          {/if}
          <label class="check">
            <input type="radio" bind:group={access} value="allowlist" />
            <span>아는 사람만 <span class="muted small">입력한 게이머태그만 접속</span></span>
          </label>
          <label class="check">
            <input type="radio" bind:group={access} value="anyone" />
            <span>누구나 <span class="muted small">주소를 아는 Xbox 계정 사용자 모두 접속</span></span>
          </label>
          {#if access === 'allowlist'}
            <label>
              <span>게이머태그 (쉼표로 구분)</span>
              <input bind:value={playersText} placeholder="예: Steve, 도트친구" maxlength="400" />
            </label>
          {/if}
        </div>
      {:else}
        <label class="check">
          <input type="checkbox" bind:checked={allowList} />
          <span>
            허용 목록(allowlist) 사용
            <span class="muted small block">켜면 콘솔에서 <code>allowlist add 게이머태그</code>로 추가한 사람만 들어올 수 있어요.</span>
          </span>
        </label>
      {/if}

      <button type="button" class="ghost toggle" onclick={() => (showAdvanced = !showAdvanced)}>
        {showAdvanced ? '▾' : '▸'} 고급 설정 (포트·월드 이름)
      </button>
      {#if showAdvanced}
        <div class="row2">
          <label>
            <span>IPv4 포트</span>
            <input type="number" min="1024" max="65535" bind:value={portV4} />
          </label>
          <label>
            <span>IPv6 포트</span>
            <input type="number" min="1024" max="65535" bind:value={portV6} />
          </label>
          <label>
            <span>월드 이름</span>
            <input bind:value={levelName} maxlength="64" />
          </label>
        </div>
        <p class="muted small">
          {external
            ? `공개용 포트 묶음(${defaults?.portBlock.start}–${defaults?.portBlock.end})에서 빈 포트를 골라 두었어요.`
            : `인터넷에 공개되지 않는 범위(${defaults?.localBlock.start}–${defaults?.localBlock.end})에서 빈 포트를 골라 두었어요.`}
        </p>
      {/if}

      {#if formError}
        <div class="banner danger">{formError}</div>
      {/if}
      <div class="nav">
        <button type="button" class="ghost" onclick={() => (step = 'kind')}>이전</button>
        <button type="submit" class="primary">다음</button>
      </div>
    </form>
  {:else if step === 'eula'}
    <div class="form">
      <p>
        마인크래프트 서버 소프트웨어는 Mojang/Microsoft의 공식 서버에서 이 기기로 직접 받아요.
        사용하려면 아래 약관에 동의해야 해요.
      </p>
      <ul class="links">
        <li><a href={defaults?.eulaUrl} target="_blank" rel="noopener noreferrer">Minecraft 최종 사용자 사용권 계약 (EULA)</a></li>
        <li><a href={defaults?.privacyUrl} target="_blank" rel="noopener noreferrer">Microsoft 개인정보 처리방침</a></li>
      </ul>
      <label class="check">
        <input type="checkbox" bind:checked={acceptEula} />
        <span>위 EULA와 개인정보 처리방침을 읽었고 동의합니다.</span>
      </label>
      <label class="check">
        <input type="checkbox" bind:checked={startAfter} />
        <span>만든 뒤 바로 서버 시작</span>
      </label>
      {#if formError}
        <div class="banner danger">{formError}</div>
      {/if}
      <div class="nav">
        <button class="ghost" onclick={() => (step = 'settings')}>이전</button>
        <button class="primary" disabled={!acceptEula} onclick={create}>서버 만들기</button>
      </div>
    </div>
  {:else}
    <div class="form">
      <ul class="progress">
        {#each TASK_STEPS as s, i (s.step)}
          {@const done = task?.state === 'succeeded' || i < stepIndex}
          {@const current = task?.state === 'running' && i === stepIndex}
          {@const failed = task?.state === 'failed' && i === stepIndex}
          <li class:done class:current class:failed>
            <span class="mark">{done ? '✓' : failed ? '✕' : current ? '…' : '·'}</span>
            <span>{s.label}{#if s.step === 'resolve' && task?.detail} — {task.detail}{/if}</span>
            {#if current && s.step === 'download' && task?.progress}
              <span class="muted small">
                {formatBytes(task.progress.done)}{#if task.progress.total} / {formatBytes(task.progress.total)}{/if}
              </span>
            {/if}
          </li>
          {#if current && s.step === 'download' && percent !== null}
            <div class="bar"><div style:width="{percent}%"></div></div>
          {/if}
        {/each}
        {#if startAfter}
          <li class:done={finishing}>
            <span class="mark">{finishing ? '…' : '·'}</span><span>서버 시작</span>
          </li>
        {/if}
      </ul>

      {#if task?.state === 'failed'}
        <div class="banner danger">
          {friendlyError(task.error?.code ?? null)}
          <span class="small block">{task.error?.message}</span>
        </div>
        <div class="fallback">
          <button class="primary" onclick={create}>다시 시도</button>
          <label class="file">
            <input type="file" accept=".zip" onchange={onPickArchive} />
            <span>직접 받은 서버 파일(zip)로 만들기</span>
          </label>
        </div>
        <p class="muted small">
          minecraft.net의 "Bedrock Dedicated Server" 페이지에서 받은 <code>bedrock-server-버전.zip</code> 파일을 이름 그대로 선택하세요.
        </p>
        <button class="ghost" onclick={() => (step = 'settings')}>설정으로 돌아가기</button>
      {/if}
      {#if upload}
        <p class="small">파일 올리는 중… {formatBytes(upload.sent)} / {formatBytes(upload.total)}</p>
        <div class="bar"><div style:width="{Math.floor((upload.sent / Math.max(1, upload.total)) * 100)}%"></div></div>
      {/if}
      {#if formError}
        <div class="banner danger">{formError}</div>
      {/if}
    </div>
  {/if}
</section>

<style>
  .wizard {
    max-width: 720px;
    width: 100%;
  }

  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }

  h1 {
    margin: 0;
    font-size: 1.75rem;
  }

  .steps {
    display: flex;
    gap: 6px;
    list-style: none;
    padding: 0;
    margin: 16px 0 20px;
    font-size: 0.85rem;
    color: var(--muted);
  }

  .steps li {
    padding: 4px 10px;
    border-radius: 999px;
    border: 1px solid transparent;
    background: var(--surface);
  }

  .steps li.on {
    color: var(--accent-ink);
    background: var(--accent-soft);
    font-weight: 600;
  }

  .kinds {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 12px;
  }

  .kind {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 6px;
    text-align: left;
    padding: 18px;
    border-radius: var(--radius);
    background: var(--surface);
    border: 1px solid var(--card-border);
    box-shadow: var(--shadow-card);
    font-weight: 400;
  }

  .kind strong {
    margin-top: 6px;
    font-size: 1.02rem;
  }

  .kind:not(:disabled):hover {
    background: color-mix(in srgb, var(--accent) 6%, var(--surface));
  }

  .form {
    display: flex;
    flex-direction: column;
    gap: 14px;
  }

  label {
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: 0.9rem;
  }

  input:not([type='checkbox']):not([type='file']),
  select {
    font: inherit;
    padding: 8px 10px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--field-border);
    background: var(--field);
    color: var(--text);
  }

  .row2 {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 12px;
  }

  .check {
    flex-direction: row;
    align-items: flex-start;
    gap: 8px;
  }

  .check input {
    margin-top: 3px;
  }

  .sub {
    display: flex;
    flex-direction: column;
    gap: 10px;
    margin-left: 24px;
    padding: 10px 12px;
    border: 1px solid transparent;
    background: var(--surface-2);
    border-radius: var(--radius-sm);
  }

  .block {
    display: block;
    margin-top: 2px;
  }

  .ghost {
    background: transparent;
  }

  .toggle {
    align-self: flex-start;
    border: none;
    padding: 0;
    color: var(--muted);
  }

  .nav {
    display: flex;
    justify-content: space-between;
  }

  .links {
    margin: 0;
    padding-left: 20px;
  }

  .links a {
    color: var(--accent);
  }

  .progress {
    list-style: none;
    padding: 0;
    margin: 0;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .progress li {
    display: flex;
    gap: 10px;
    align-items: baseline;
    color: var(--muted);
  }

  .progress li.done,
  .progress li.current {
    color: var(--text);
  }

  .progress li.failed {
    color: var(--danger);
  }

  .mark {
    width: 16px;
    text-align: center;
  }

  .progress li.done .mark {
    color: var(--ok);
  }

  .bar {
    height: 6px;
    border-radius: 999px;
    background: var(--border);
    overflow: hidden;
    margin-left: 26px;
  }

  .bar div {
    height: 100%;
    background: var(--accent);
    transition: width 0.2s;
  }

  .fallback {
    display: flex;
    gap: 12px;
    align-items: center;
    flex-wrap: wrap;
  }

  .file {
    flex-direction: row;
    align-items: center;
    cursor: pointer;
    border: 1px dashed var(--border);
    border-radius: var(--radius-sm);
    padding: 8px 12px;
  }

  .file input {
    display: none;
  }

  .warn {
    color: var(--warn);
  }

  code {
    font-family: ui-monospace, Consolas, monospace;
  }

  @media (max-width: 720px) {
    .kinds,
    .row2 {
      grid-template-columns: 1fr;
    }
  }
</style>
