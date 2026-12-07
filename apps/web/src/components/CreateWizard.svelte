<script lang="ts">
  import { onDestroy } from 'svelte';
  import {
    api,
    ApiError,
    formatBytes,
    uploadBedrockArchive,
    type BedrockDefaults,
    type CreateBedrockRequest,
    type CreateJavaRequest,
    type CreateNetworkRequest,
    type Difficulty,
    type JavaDefaults,
    type JavaRelease,
    type JavaSoftware,
    type ExternalAccess,
    type GameMode,
    type LoaderVersion,
    type ModLoader,
    type TaskInfo,
    isModLoader,
  } from '../lib/api';
  import { DIFFICULTY_LABEL, GAMEMODE_LABEL, SOFTWARE_LABEL, TASK_STEPS, friendlyError } from '../lib/labels';
  import { store } from '../lib/store.svelte';
  import MemoryField from './MemoryField.svelte';
  import NetworkForm from './NetworkForm.svelte';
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
  let javaDefaults = $state<JavaDefaults | null>(null);
  /** 베드락 또는 자바 (자바는 software로 종류를 고른다) */
  let edition = $state<'bedrock' | 'java' | 'network'>('bedrock');
  /** 네트워크 입력 (동의 전) */
  let networkReq = $state<Omit<CreateNetworkRequest, 'acceptEula'> | null>(null);
  let software = $state<JavaSoftware>('paper');
  let isProxy = $derived(edition === 'java' && software === 'velocity');
  let isMod = $derived(edition === 'java' && isModLoader(software));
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
  // 자바
  let javaVersion = $state('');
  let memoryMb = $state(2048);
  /** 고를 수 있는 정식 버전 (최신부터). 받지 못하면 직접 입력 */
  let versions = $state<string[]>([]);
  let whiteList = $state(false);
  let javaPort = $state<number | null>(null);
  let latest = $state<JavaRelease | null>(null);
  let latestError = $state(false);
  // 모드 서버: 고른 게임 버전의 로더 판 ('' = 권하는 판)
  let loaderVersion = $state('');
  let loaders = $state<LoaderVersion[] | null>(null);
  let loadersError = $state<string | null>(null);
  /** Fabric: Fabric API를 함께 넣기 */
  let withFabricApi = $state(true);
  /** 로더 판 목록을 받을 게임 버전 (비우면 최신) */
  let modGame = $derived(isMod ? javaVersion.trim() || latest?.version || '' : '');
  let recommendedLoader = $derived(loaders?.find((l) => l.recommended) ?? null);

  // 게임 버전이 정해지면 그 버전의 로더 판을 받는다
  $effect(() => {
    const sw = software;
    const game = modGame;
    if (!isModLoader(sw) || !game) return;
    loaders = null;
    loadersError = null;
    loaderVersion = '';
    api
      .javaLoaders(sw, game)
      .then((l) => {
        if (software === sw && modGame === game) loaders = l;
      })
      .catch((e) => {
        if (software === sw && modGame === game) {
          loadersError = e instanceof ApiError ? e.message : '로더 판을 불러오지 못했어요.';
        }
      });
  });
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
    if (edition === 'java') {
      javaPort = (external ? javaDefaults?.externalPort : javaDefaults?.port) ?? null;
      return;
    }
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
  api
    .javaDefaults()
    .then((d) => (javaDefaults = d))
    .catch(() => (javaDefaults = null));

  function pickBedrock() {
    edition = 'bedrock';
    if (defaults) {
      name = defaults.name;
      maxPlayers = defaults.maxPlayers;
    }
    external = false;
    syncPorts();
    step = 'settings';
  }

  const MOD_LOADERS: { id: ModLoader; label: string; title: string; source: string }[] = [
    { id: 'fabric', label: 'Fabric', title: '가볍고 업데이트가 빠른 모드 로더', source: 'FabricMC' },
    { id: 'neoforge', label: 'NeoForge', title: '큰 모드팩이 많이 쓰는 모드 로더', source: 'NeoForged' },
    { id: 'forge', label: 'Forge', title: '오래된 모드가 많은 원조 모드 로더', source: 'MinecraftForge' },
  ];

  /** 서버 종류를 고른다. `keepForm`이면 (모드 로더만 바꿀 때) 입력한 이름·메모리 등은 그대로 둔다. */
  function pickJava(sw: JavaSoftware, keepForm = false) {
    if (!javaDefaults) return;
    if (keepForm && sw === software) return;
    edition = 'java';
    software = sw;
    if (!keepForm) {
      name = sw === 'velocity' ? javaDefaults.proxyName : javaDefaults.name;
      // 모드 서버는 메모리를 더 쓴다 (이 PC의 한도 안에서)
      memoryMb =
        sw === 'velocity'
          ? javaDefaults.proxyMemoryMb
          : isModLoader(sw)
            ? Math.min(Math.max(javaDefaults.memoryMb, 4096), javaDefaults.maxMemoryMb)
            : javaDefaults.memoryMb;
      maxPlayers = javaDefaults.maxPlayers;
      gamemode = javaDefaults.gamemode;
      difficulty = javaDefaults.difficulty;
      whiteList = false;
      external = false;
      syncPorts();
    }
    javaVersion = '';
    loaderVersion = '';
    loaders = null;
    loadersError = null;
    latest = null;
    latestError = false;
    api
      .javaLatest(sw)
      .then((r) => (latest = r))
      .catch(() => (latestError = true));
    versions = [];
    api
      .javaVersions(sw)
      .then((v) => (versions = v))
      .catch(() => (versions = []));
    step = 'settings';
  }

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
    if (task?.state === 'succeeded' && edition === 'network' && !finishing) {
      finishing = true;
      finishNetwork();
      return;
    }
    if (task?.state === 'succeeded' && task.instanceId && !finishing) {
      finishing = true;
      finish(task.instanceId);
    }
  });

  function pickNetwork() {
    if (!javaDefaults) return;
    edition = 'network';
    software = 'paper';
    latest = null;
    api
      .javaLatest('paper')
      .then((r) => (latest = r))
      .catch(() => (latestError = true));
    step = 'settings';
  }

  async function finishNetwork() {
    await store.load();
    try {
      const nets = await api.networks();
      const net = nets.filter((n) => n.name === networkReq?.name).at(-1);
      if (net) {
        if (startAfter) await api.startNetwork(net.id);
        await store.load();
        if (net.proxy) return onDone(net.proxy);
      }
    } catch {
      /* 서버 화면에서 다시 시작할 수 있음 */
    }
    onDone(store.instances.at(-1)?.id ?? '');
  }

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

  function javaRequest(): CreateJavaRequest {
    const req: CreateJavaRequest = {
      kind: 'java',
      software,
      name: name.trim(),
      memoryMb: Number(memoryMb),
      external,
      gamemode,
      difficulty,
      maxPlayers: Number(maxPlayers),
      whiteList,
      acceptEula: isProxy ? false : acceptEula,
    };
    if (javaVersion.trim()) req.version = javaVersion.trim();
    if (isMod && loaderVersion) req.loader = loaderVersion;
    if (software === 'fabric') req.withFabricApi = withFabricApi;
    if (showAdvanced && javaPort) req.port = Number(javaPort);
    return req;
  }

  function request(): CreateBedrockRequest | CreateJavaRequest {
    if (edition === 'java') return javaRequest();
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
    if (edition === 'java') {
      if (n.length === 0 || [...n].length > 32) return '서버 이름은 1~32자로 입력해 주세요.';
      if (javaVersion.trim() && !/^[A-Za-z0-9._+-]{1,64}$/.test(javaVersion.trim())) return '버전 형식이 올바르지 않아요.';
      const max = javaDefaults?.maxMemoryMb ?? 65536;
      const min = javaDefaults?.minMemoryMb ?? 512;
      if (!(memoryMb >= min && memoryMb <= max)) return `메모리는 ${min}~${max}MB 사이로 정해 주세요.`;
      if (!isProxy && !(maxPlayers >= 1 && maxPlayers <= 500)) return '최대 인원은 1~500명이에요.';
      if (showAdvanced && javaPort !== null && !(javaPort >= 1024 && javaPort <= 65535)) {
        return '포트는 1024~65535 사이여야 해요.';
      }
      return null;
    }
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
    if (formError) return;
    // 프록시(Velocity)는 Minecraft EULA 대상이 아니다
    if (isProxy) create();
    else step = 'eula';
  }

  async function create() {
    formError = null;
    finishing = false;
    polled = null;
    try {
      const t =
        edition === 'network' && networkReq
          ? await api.createNetwork({ ...networkReq, acceptEula })
          : await api.create(request());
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
      <button class="kind" disabled={!javaDefaults?.supported} onclick={() => pickJava('paper')}>
        <PixelIcon name="pickaxe" size={32} />
        <strong>자바 · Paper (추천)</strong>
        <span class="muted small">플러그인을 쓸 수 있는 자바 에디션 서버. 바닐라보다 가볍고 빨라요.</span>
      </button>
      <button class="kind" disabled={!javaDefaults?.supported} onclick={pickNetwork}>
        <PixelIcon name="block" size={32} />
        <strong>자바 · 네트워크</strong>
        <span class="muted small">Velocity 프록시 + Paper(또는 Fabric·NeoForge·Forge 모드) 서버 여러 대(로비·생활·야생)를 한 번에 만들고 이어요. 베드락 접속(Geyser)도 넣을 수 있어요.</span>
      </button>
      <button class="kind" disabled={!javaDefaults?.supported} onclick={() => pickJava('fabric')}>
        <PixelIcon name="pickaxe" size={32} />
        <strong>자바 · 모드 서버</strong>
        <span class="muted small">Fabric·NeoForge·Forge 모드를 쓰는 서버. 공식 설치 파일로 로더를 설치해요.</span>
      </button>
      <button class="kind" disabled={!javaDefaults?.supported} onclick={() => pickJava('vanilla')}>
        <PixelIcon name="pickaxe" size={32} />
        <strong>자바 · 바닐라</strong>
        <span class="muted small">Mojang 공식 자바 서버 그대로.</span>
      </button>
      <button class="kind" disabled={!javaDefaults?.supported} onclick={() => pickJava('velocity')}>
        <PixelIcon name="block" size={32} />
        <strong>자바 · Velocity 프록시</strong>
        <span class="muted small">여러 Paper 서버(로비·생활·야생)를 주소 하나로 묶어요. 월드는 없어요.</span>
      </button>
      <button class="kind" disabled={!defaults?.supported} onclick={pickBedrock}>
        <PixelIcon name="block" size={32} />
        <strong>베드락 (바닐라)</strong>
        <span class="muted small">공식 최신 버전을 자동으로 받아 바로 띄워요. 휴대폰·콘솔·PC 베드락 에디션용.</span>
        {#if defaults && !defaults.supported}
          <span class="small warn">이 기기에서는 베드락 서버를 실행할 수 없어요 (Windows·Linux x64 전용).</span>
        {/if}
      </button>
      {#if javaDefaults && !javaDefaults.supported}
        <p class="small warn">이 기기에서는 자바 런타임을 자동으로 설치할 수 없어요.</p>
      {/if}
    </div>
  {:else if step === 'settings' && edition === 'network'}
    <NetworkForm
      {latest}
      onBack={() => (step = 'kind')}
      onNext={(r) => {
        networkReq = r;
        step = 'eula';
      }}
    />
  {:else if step === 'settings'}
    <form class="form" onsubmit={(e) => { e.preventDefault(); toEula(); }}>
      <label>
        <span>서버 이름</span>
        <input bind:value={name} maxlength="32" required />
      </label>
      {#if isMod}
        <div class="field">
          <span>모드 로더</span>
          <div class="seg" role="radiogroup" aria-label="모드 로더">
            {#each MOD_LOADERS as l (l.id)}
              <button type="button" role="radio" aria-checked={software === l.id} class:on={software === l.id} title={l.title} onclick={() => pickJava(l.id, true)}>
                {l.label}
              </button>
            {/each}
          </div>
        </div>
      {/if}
      {#if edition === 'java'}
        <div class="row2">
          <label>
            <span>{isMod ? '게임 버전' : '버전'}</span>
            {#if versions.length > 0}
              <select bind:value={javaVersion}>
                <option value="">최신 정식 버전{latest ? ` (${latest.version})` : ''}</option>
                {#each versions as v}<option value={v}>{v}</option>{/each}
              </select>
            {:else}
              <input bind:value={javaVersion} maxlength="64" placeholder={latest ? `최신 ${latest.version}` : '비우면 최신 정식 버전'} />
            {/if}
          </label>
          <div class="mem">
            <span>메모리</span>
            <MemoryField
              bind:value={memoryMb}
              min={javaDefaults?.minMemoryMb ?? 512}
              max={javaDefaults?.maxMemoryMb ?? 16384}
              proxy={isProxy}
            />
          </div>
        </div>
        {#if isMod}
          <label>
            <span>{SOFTWARE_LABEL[software]} 판</span>
            <select bind:value={loaderVersion} disabled={!loaders}>
              <option value="">
                {#if loaders}권하는 판{recommendedLoader ? ` (${recommendedLoader.version})` : ''}{:else if loadersError}권하는 판{:else}불러오는 중…{/if}
              </option>
              {#each loaders ?? [] as l (l.version)}
                <option value={l.version}>{l.version}{l.stable ? '' : ' (베타)'}</option>
              {/each}
            </select>
          </label>
          {#if loadersError}<p class="small warn">{loadersError}</p>{/if}
          {#if software === 'fabric'}
            <label class="check">
              <input type="checkbox" bind:checked={withFabricApi} />
              <span>
                Fabric API 함께 넣기
                <span class="muted small block">거의 모든 Fabric 모드가 필요로 하는 모드예요. Modrinth에서 이 게임 버전에 맞는 판을 받아 해시를 확인해 넣어요.</span>
              </span>
            </label>
          {/if}
        {/if}
        <p class="muted small">
          {#if latest && isMod}
            {SOFTWARE_LABEL[software]} 공식 설치 파일을 받아 해시를 확인한 뒤 설치해요. 모드는 서버를 만든 뒤 모드 탭에서 넣어요. 자바 {latest.javaMajor} 런타임(Eclipse Temurin)이 없으면 함께 설치해요.
          {:else if latest}
            비워 두면 {latest.software} {latest.version}{#if latest.build} (빌드 {latest.build}){/if} 버전을 받고, 자바 {latest.javaMajor} 런타임(Eclipse Temurin)이 없으면 함께 설치해요.
          {:else if latestError}
            최신 버전을 확인하지 못했어요. 만들 때 다시 확인해요.
          {:else}
            최신 버전을 확인하는 중…
          {/if}
        </p>
      {/if}
      {#if !isProxy}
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
          <input type="number" min="1" max={edition === 'java' ? 500 : 100} bind:value={maxPlayers} />
        </label>
      </div>
      {/if}
      <label class="check">
        <input type="checkbox" bind:checked={external} onchange={syncPorts} />
        <span>
          친구들이 인터넷으로 접속
          <span class="muted small block">끄면 같은 네트워크에서만 접속할 수 있어요. 나중에 서버 화면에서도 바꿀 수 있어요.</span>
        </span>
      </label>
      {#if edition === 'java'}
        {#if external && javaDefaults && !javaDefaults.blockForwarded}
          <p class="small warn">
            공유기에 포트 묶음 {javaDefaults.portBlock.start}–{javaDefaults.portBlock.end}번을 이 PC로 포워딩해야 해요 (자바는 TCP).
          </p>
        {/if}
        {#if !isProxy}
          <label class="check">
            <input type="checkbox" bind:checked={whiteList} />
            <span>
              화이트리스트 사용
              <span class="muted small block">켜면 콘솔에서 <code>whitelist add 이름</code>으로 추가한 사람만 들어올 수 있어요.</span>
            </span>
          </label>
        {/if}
        {#if software === 'paper' && !external}
          <p class="muted small">프록시(Velocity) 뒤에 둘 서버라면 인터넷 공개를 끈 채로 만들어요.</p>
        {/if}
      {:else if external}
        <div class="sub">
          {#if defaults && !defaults.blockForwarded}
            <p class="small warn">
              공유기에 포트 묶음 {defaults.portBlock.start}–{defaults.portBlock.end}번을 이 PC로 포워딩해야 해요. 만든 뒤 서버 화면의 외부 접속에서 범위를 맞출 수 있어요.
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
        {showAdvanced ? '▾' : '▸'} 고급 설정 ({edition === 'java' ? '포트' : '포트·월드 이름'})
      </button>
      {#if showAdvanced && edition === 'java'}
        <div class="row2">
          <label>
            <span>포트 (TCP)</span>
            <input type="number" min="1024" max="65535" bind:value={javaPort} />
          </label>
        </div>
        <p class="muted small">
          {external
            ? `공개용 포트 묶음(${javaDefaults?.portBlock.start}–${javaDefaults?.portBlock.end})에서 빈 포트를 골라 두었어요.`
            : `인터넷에 공개되지 않는 범위(${javaDefaults?.localBlock.start}–${javaDefaults?.localBlock.end})에서 빈 포트를 골라 두었어요.`}
        </p>
      {:else if showAdvanced}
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
        <button type="submit" class="primary">{isProxy ? '서버 만들기' : '다음'}</button>
      </div>
    </form>
  {:else if step === 'eula'}
    <div class="form">
      <p>
        {#if edition === 'network'}
          {#if networkReq?.software && networkReq.software !== 'paper'}
            Velocity 프록시는 PaperMC 공식 배포처에서, {SOFTWARE_LABEL[networkReq.software]} 설치 파일은
            {MOD_LOADERS.find((l) => l.id === networkReq?.software)?.source} 공식 배포처에서, 마인크래프트 서버는 Mojang 공식 서버에서,
            프록시와 잇는 모드{networkReq.software === 'fabric' ? '(FabricProxy-Lite·Fabric API)' : '(Proxy Compatible Forge)'}는 Modrinth에서(해시 확인){networkReq?.geyser ? ', Geyser·Floodgate는 GeyserMC 공식 배포처에서' : ''},
          {:else}
            Velocity 프록시와 Paper 서버는 PaperMC 공식 배포처에서{networkReq?.geyser ? ', Geyser·Floodgate는 GeyserMC 공식 배포처에서' : ''},
          {/if}
          자바 런타임은 Eclipse Adoptium에서 이 기기로 직접 받아요. 마인크래프트 서버를 실행하려면 아래 약관에 동의해야 해요.
        {:else if edition !== 'bedrock' && software === 'paper'}
          Paper 서버는 PaperMC 공식 배포처에서, 자바 런타임은 Eclipse Adoptium에서 이 기기로 직접 받아요.
          마인크래프트 서버를 실행하려면 아래 약관에 동의해야 해요.
        {:else if isMod}
          {SOFTWARE_LABEL[software]} 설치 파일은 {MOD_LOADERS.find((l) => l.id === software)?.source} 공식 배포처에서, 마인크래프트 서버는 Mojang 공식 서버에서,
          자바 런타임은 Eclipse Adoptium에서 이 기기로 직접 받아요. 마인크래프트 서버를 실행하려면 아래 약관에 동의해야 해요.
        {:else}
          마인크래프트 서버 소프트웨어는 Mojang/Microsoft의 공식 서버에서 이 기기로 직접 받아요.
          사용하려면 아래 약관에 동의해야 해요.
        {/if}
      </p>
      <ul class="links">
        <li><a href={defaults?.eulaUrl ?? javaDefaults?.eulaUrl} target="_blank" rel="noopener noreferrer">Minecraft 최종 사용자 사용권 계약 (EULA)</a></li>
        {#if edition === 'bedrock'}
          <li><a href={defaults?.privacyUrl} target="_blank" rel="noopener noreferrer">Microsoft 개인정보 처리방침</a></li>
        {/if}
      </ul>
      <label class="check">
        <input type="checkbox" bind:checked={acceptEula} />
        <span>{edition === 'bedrock' ? '위 EULA와 개인정보 처리방침을 읽었고 동의합니다.' : '위 EULA를 읽었고 동의합니다.'}</span>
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

      {#if edition === 'network' && task?.detail && task.state === 'running'}
        <p class="small" role="status">{task.detail}</p>
      {/if}
      {#if task?.state === 'failed'}
        <div class="banner danger">
          {friendlyError(task.error?.code ?? null)}
          <span class="small block">{task.error?.message}</span>
        </div>
        <div class="fallback">
          <button class="primary" onclick={create}>다시 시도</button>
          {#if edition === 'bedrock'}
            <label class="file">
              <input type="file" accept=".zip" onchange={onPickArchive} />
              <span>직접 받은 서버 파일(zip)로 만들기</span>
            </label>
          {/if}
        </div>
        {#if edition === 'bedrock'}
          <p class="muted small">
            minecraft.net의 "Bedrock Dedicated Server" 페이지에서 받은 <code>bedrock-server-버전.zip</code> 파일을 이름 그대로 선택하세요.
          </p>
        {/if}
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
  .mem {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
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

  .field {
    display: grid;
    gap: 6px;
  }

  .seg {
    display: inline-flex;
    justify-self: start;
    padding: 2px;
    gap: 2px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
  }

  .seg button {
    min-height: 30px;
    padding: 2px 14px;
    border: 0;
    background: transparent;
    color: var(--muted);
  }

  .seg button.on {
    background: var(--surface);
    color: var(--text);
    box-shadow: var(--shadow-sm, none);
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
