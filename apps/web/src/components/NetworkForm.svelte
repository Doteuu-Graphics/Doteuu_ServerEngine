<script lang="ts">
  // 네트워크 만들기 입력 (M6-d): Velocity 프록시 + Paper(또는 Fabric·NeoForge·Forge 모드) 서버 여러 대
  import type { CreateNetworkRequest, Difficulty, GameMode, JavaRelease } from '../lib/api';
  import { DIFFICULTY_LABEL, GAMEMODE_LABEL } from '../lib/labels';

  let {
    latest,
    onBack,
    onNext,
  }: {
    latest: JavaRelease | null;
    onBack: () => void;
    onNext: (req: Omit<CreateNetworkRequest, 'acceptEula'>) => void;
  } = $props();

  let name = $state('도트 네트워크');
  let servers = $state([
    { name: '로비', key: 'lobby', memoryMb: 1024 },
    { name: '생활', key: 'life', memoryMb: 2048 },
    { name: '야생', key: 'wild', memoryMb: 2048 },
  ]);
  type Backend = NonNullable<CreateNetworkRequest['software']>;
  const BACKENDS: { value: Backend; label: string; forwarding: string }[] = [
    { value: 'paper', label: 'Paper (플러그인)', forwarding: '' },
    { value: 'fabric', label: 'Fabric (모드)', forwarding: 'FabricProxy-Lite' },
    { value: 'neoforge', label: 'NeoForge (모드)', forwarding: 'Proxy Compatible Forge' },
    { value: 'forge', label: 'Forge (모드)', forwarding: 'Proxy Compatible Forge' },
  ];
  let software = $state<Backend>('paper');
  let loader = $state('');
  const backend = $derived(BACKENDS.find((b) => b.value === software)!);
  const modded = $derived(software !== 'paper');
  let version = $state('');
  let external = $state(false);
  let geyser = $state(true);
  let gamemode = $state<GameMode>('survival');
  let difficulty = $state<Difficulty>('normal');
  let error = $state<string | null>(null);

  const KEY = /^[a-z0-9_-]{1,32}$/;

  function add() {
    if (servers.length >= 8) return;
    const n = servers.length + 1;
    servers = [...servers, { name: `서버 ${n}`, key: `s${n}`, memoryMb: 2048 }];
  }

  function remove(i: number) {
    if (servers.length > 1) servers = servers.filter((_, j) => j !== i);
  }

  function submit(e: SubmitEvent) {
    e.preventDefault();
    const n = name.trim();
    if (!n || [...n].length > 24) return void (error = '네트워크 이름은 1~24자로 정해 주세요.');
    for (const [i, s] of servers.entries()) {
      if (!s.name.trim()) return void (error = '서버 이름을 비워 둘 수 없어요.');
      if (!KEY.test(s.key) || s.key === 'try') return void (error = `"${s.key}": 접속 이름은 영문 소문자·숫자·-·_ 로 써 주세요.`);
      if (servers.slice(0, i).some((o) => o.key === s.key)) return void (error = `접속 이름 "${s.key}"이 겹쳐요.`);
      if (!(s.memoryMb >= 512)) return void (error = '메모리는 512MB 이상이어야 해요.');
    }
    if (version.trim() && !/^[A-Za-z0-9._+-]{1,64}$/.test(version.trim())) return void (error = '버전 형식이 올바르지 않아요.');
    if (modded && loader.trim() && !/^[A-Za-z0-9._+-]{1,64}$/.test(loader.trim())) return void (error = '로더 판 형식이 올바르지 않아요.');
    error = null;
    onNext({
      name: n,
      servers: servers.map((s) => ({ name: s.name.trim(), key: s.key, memoryMb: Number(s.memoryMb) })),
      software,
      version: version.trim() || undefined,
      loader: modded ? loader.trim() || undefined : undefined,
      external,
      geyser,
      gamemode,
      difficulty,
    });
  }
</script>

<form class="form" onsubmit={submit}>
  <label>
    <span>네트워크 이름</span>
    <input bind:value={name} maxlength="24" required />
  </label>
  <label>
    <span>서버 종류</span>
    <select bind:value={software}>
      {#each BACKENDS as b (b.value)}
        <option value={b.value}>{b.label}</option>
      {/each}
    </select>
  </label>
  {#if modded}
    <p class="muted small">
      모든 서버가 같은 게임·{backend.label.split(' ')[0]} 판으로 만들어지고, 프록시와 잇는 모드 <b>{backend.forwarding}</b>를 Modrinth에서 받아
      해시를 확인한 뒤 넣어요{software === 'fabric' ? '(Fabric API 포함)' : ''}. 그 모드가 아직 없는 게임 버전이면 만들기 전에 알려 줘요.{software === 'forge' ? ' Forge 네트워크는 1.20.2 이상만 만들 수 있어요.' : ''}
      플레이어는 서버와 같은 모드를 깔아야 접속할 수 있어요(도트 런처는 배포로 맞춰 줘요).
    </p>
  {/if}
  <p class="muted small">
    Velocity 프록시 하나와 아래 {modded ? '모드' : 'Paper'} 서버들을 만들고 서로 이어요. 플레이어는 프록시 주소 하나로 들어와 첫 서버에서 시작해요.
    서버들은 이 PC 안에서만 접속을 받아요.
  </p>

  <div class="servers">
    <div class="head muted small"><span>서버 이름</span><span>접속 이름</span><span>메모리(MB)</span><span></span></div>
    {#each servers as s, i (i)}
      <div class="row">
        <input bind:value={s.name} maxlength="16" aria-label="서버 이름" />
        <input bind:value={s.key} maxlength="32" aria-label="접속 이름" />
        <input type="number" min="512" step="256" bind:value={s.memoryMb} aria-label="메모리" />
        <button type="button" class="ghost" disabled={servers.length <= 1} onclick={() => remove(i)}>빼기</button>
      </div>
    {/each}
    <button type="button" class="ghost" disabled={servers.length >= 8} onclick={add}>+ 서버 추가</button>
    <p class="muted small">첫 서버({servers[0]?.name})가 처음 접속하는 곳이에요. 접속 이름은 게임 안의 <code>/server 이름</code>에 쓰여요.</p>
  </div>

  <div class="row2">
    <label>
      <span>{modded ? '게임 버전' : 'Paper 버전'}</span>
      <input
        bind:value={version}
        maxlength="64"
        placeholder={modded ? '비우면 프록시 모드가 있는 최신' : latest ? `최신 ${latest.version}` : '비우면 최신 정식 버전'}
      />
    </label>
    {#if modded}
      <label>
        <span>로더 판</span>
        <input bind:value={loader} maxlength="64" placeholder="비우면 권하는 판" />
      </label>
    {/if}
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
  </div>

  <label class="check">
    <input type="checkbox" bind:checked={geyser} />
    <span>
      베드락 플레이어도 접속 (Geyser·Floodgate)
      <span class="muted small block">GeyserMC 공식 배포처에서 받아 프록시에 넣어요. 베드락은 프록시 포트의 다음 번호로 접속해요.</span>
    </span>
  </label>
  <label class="check">
    <input type="checkbox" bind:checked={external} />
    <span>
      친구들이 인터넷으로 접속 (프록시만 공개)
      <span class="muted small block">공유기에 포트 묶음을 이 PC로 포워딩해야 해요. 끄면 같은 네트워크에서만 접속해요.</span>
    </span>
  </label>

  {#if error}
    <div class="banner danger">{error}</div>
  {/if}
  <div class="nav">
    <button type="button" class="ghost" onclick={onBack}>이전</button>
    <button type="submit" class="primary">다음</button>
  </div>
</form>

<style>
  /* 마법사(CreateWizard)의 입력 모양과 같게 */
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

  input:not([type='checkbox']),
  select {
    font: inherit;
    padding: 8px 10px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--field-border);
    background: var(--field);
    color: var(--text);
    min-width: 0;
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

  .ghost {
    background: transparent;
  }

  .nav {
    display: flex;
    justify-content: space-between;
  }

  .servers {
    display: flex;
    flex-direction: column;
    gap: 6px;
    align-items: flex-start;
  }

  .head,
  .row {
    display: grid;
    grid-template-columns: minmax(0, 1.2fr) minmax(0, 1fr) 110px auto;
    gap: 8px;
    width: 100%;
    align-items: center;
  }

  .block {
    display: block;
  }
</style>
