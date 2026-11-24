<script lang="ts">
  import { askConfirm } from '../lib/confirm.svelte';
  import {
    api,
    ApiError,
    type InstanceSummary,
    type PlayerGameMode,
    type RuleState,
    type RuleValue,
    type TuningAction,
    type TuningState,
  } from '../lib/api';
  import { DIFFICULTY_LABEL, GAMEMODE_LABEL, friendlyError } from '../lib/labels';
  import { store } from '../lib/store.svelte';
  import {
    FEATURED_RULES,
    PLAYER_MODES,
    RULE_GROUPS,
    RULE_LABELS,
    TIME_PRESETS,
    WEATHER_DURATIONS,
    WEATHER_OPTIONS,
    formatGameTime,
    tuningError,
    withRo,
  } from '../lib/tuningLabels';

  let { instance }: { instance: InstanceSummary } = $props();

  const DIFFICULTIES = ['peaceful', 'easy', 'normal', 'hard'] as const;
  const DEFAULT_MODES = ['survival', 'creative', 'adventure'] as const;
  const CREATIVE_WARNING =
    '크리에이티브로 바꾸면 이 월드에서 업적을 더 이상 얻지 못할 수 있고 되돌릴 수 없어요.';

  let tuning = $state<TuningState | null>(null);
  let loading = $state(false);
  let busy = $state<string | null>(null);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);
  let requestNo = 0;

  let customTime = $state('');
  let weatherMinutes = $state<number | null>(null);
  let modeTarget = $state('');
  let maxPlayers = $state('');
  let spawn = $state({ x: '', y: '', z: '' });
  let message = $state('');

  let running = $derived(instance.status === 'running');
  let weatherLabel = $derived(WEATHER_OPTIONS.find((w) => w.kind === tuning?.weather)?.label ?? '-');
  let keepInventory = $derived(tuning?.rules.find((r) => r.key === 'keepInventory') ?? null);
  let dayCycle = $derived(tuning?.rules.find((r) => r.key === 'doDayLightCycle') ?? null);
  let weatherCycle = $derived(tuning?.rules.find((r) => r.key === 'doWeatherCycle') ?? null);

  // 서버 상태나 접속자가 바뀔 때만 다시 읽는다 (주기적으로 묻지 않음)
  $effect(() => {
    void store.playersTick[instance.id];
    if (running) load();
    else tuning = null;
  });

  function describe(e: unknown): string {
    if (!(e instanceof ApiError)) return '요청을 처리하지 못했어요.';
    return tuningError(e.message) ?? `${friendlyError(e.code)} (${e.message})`;
  }

  function adopt(next: TuningState) {
    tuning = next;
    maxPlayers = next.maxPlayers?.toString() ?? '';
    if (next.spawn) {
      spawn = {
        x: String(next.spawn.x),
        y: next.spawn.y === null ? '' : String(next.spawn.y),
        z: String(next.spawn.z),
      };
    }
    if (modeTarget && !next.onlinePlayers.includes(modeTarget)) modeTarget = '';
  }

  async function load() {
    const no = ++requestNo;
    loading = true;
    try {
      const next = await api.tuningState(instance.id);
      if (no === requestNo) {
        adopt(next);
        error = null;
      }
    } catch (e) {
      if (no === requestNo) error = describe(e);
    } finally {
      if (no === requestNo) loading = false;
    }
  }

  async function run(key: string, action: TuningAction, done: string): Promise<boolean> {
    busy = key;
    error = null;
    notice = null;
    requestNo++;
    loading = false;
    try {
      const result = await api.applyTuning(instance.id, action);
      adopt(result.state);
      notice = result.restartRequired ? `${done} 서버를 재시작하면 적용돼요.` : done;
      return true;
    } catch (e) {
      error = describe(e);
      return false;
    } finally {
      busy = null;
    }
  }

  const ruleLabel = (key: string) => RULE_LABELS[key]?.label ?? key;

  function setRule(rule: RuleState, value: RuleValue) {
    const shown = typeof value === 'boolean' ? (value ? '켜짐' : '꺼짐') : String(value);
    return run(`rule:${rule.key}`, { action: 'rule', key: rule.key, value }, `${ruleLabel(rule.key)}: ${shown}`);
  }

  function toggleRule(rule: RuleState, event: Event) {
    const box = event.currentTarget as HTMLInputElement;
    const wanted = box.checked;
    box.checked = rule.value === true; // 서버가 적용한 값으로 다시 그린다
    setRule(rule, wanted);
  }

  function commitNumber(rule: RuleState, event: Event) {
    const field = event.currentTarget as HTMLInputElement;
    const value = Number(field.value);
    if (
      field.value.trim() === '' ||
      !Number.isInteger(value) ||
      value < (rule.min ?? 0) ||
      value > (rule.max ?? value)
    ) {
      field.value = String(rule.value);
      error = `${ruleLabel(rule.key)}: ${rule.min}~${rule.max} 사이로 입력해 주세요.`;
      return;
    }
    if (value !== rule.value) setRule(rule, value);
  }

  function setCustomTime(event: SubmitEvent) {
    event.preventDefault();
    const ticks = Number(customTime);
    if (customTime.trim() === '' || !Number.isInteger(ticks) || ticks < 0 || ticks > 23999) {
      error = '시각은 0~23999 틱으로 입력해 주세요.';
      return;
    }
    run('time:custom', { action: 'time', ticks }, `시간을 바꿨어요: ${formatGameTime(ticks)}`);
  }

  async function setGameMode(mode: PlayerGameMode, label: string) {
    if (mode === 'creative' && !(await askConfirm({ title: '크리에이티브로 바꿀까요?', message: CREATIVE_WARNING, confirmLabel: '크리에이티브로 바꾸기', danger: true }))) return;
    const who = modeTarget || '접속자 전체';
    run(
      `mode:${mode}`,
      { action: 'gameMode', mode, player: modeTarget || null },
      `${who}의 게임 모드를 ${withRo(label)} 바꿨어요.`,
    );
  }

  async function setDefaultMode(event: Event) {
    const select = event.currentTarget as HTMLSelectElement;
    const mode = select.value as (typeof DEFAULT_MODES)[number];
    if (mode === 'creative' && !(await askConfirm({ title: '크리에이티브로 바꿀까요?', message: CREATIVE_WARNING, confirmLabel: '크리에이티브로 바꾸기', danger: true }))) {
      select.value = tuning?.defaultGameMode ?? 'survival';
      return;
    }
    run('defaultMode', { action: 'defaultGameMode', mode }, `기본 게임 모드를 ${withRo(GAMEMODE_LABEL[mode])} 저장했어요.`);
  }

  function setMaxPlayers(event: SubmitEvent) {
    event.preventDefault();
    const value = Number(maxPlayers);
    if (!Number.isInteger(value) || value < 1 || value > 40) {
      error = '최대 인원은 1~40명으로 입력해 주세요.';
      return;
    }
    run('maxPlayers', { action: 'maxPlayers', value }, `최대 인원을 ${value}명으로 바꿨어요.`);
  }

  function setSpawn(event: SubmitEvent) {
    event.preventDefault();
    const [x, y, z] = [Number(spawn.x), Number(spawn.y), Number(spawn.z)];
    if (
      [spawn.x, spawn.y, spawn.z].some((v) => v.trim() === '') ||
      ![x, y, z].every(Number.isInteger) ||
      y < -64 ||
      y > 320
    ) {
      error = 'X, Y, Z를 정수로 입력해 주세요. Y는 -64~320이에요.';
      return;
    }
    run('spawn', { action: 'spawn', x, y, z }, `월드 스폰을 바꿨어요: (${x}, ${y}, ${z})`);
  }

  async function announce(kind: 'announce' | 'title') {
    const text = message.trim();
    if (!text) return;
    const sent = await run(kind, { action: kind, text }, kind === 'announce' ? '전체 메시지를 보냈어요.' : '화면 제목을 보냈어요.');
    if (sent) message = '';
  }
</script>

{#snippet toggle(rule: RuleState, label: string, help?: string)}
  <label class="rule">
    <span class="rule-text">
      <span>{label}</span>
      {#if help}<span class="muted hint">{help}</span>{/if}
    </span>
    <input
      type="checkbox"
      role="switch"
      checked={rule.value === true}
      disabled={busy !== null}
      onchange={(e) => toggleRule(rule, e)}
    />
  </label>
{/snippet}

<div class="tuning">
  {#if !running}
    <section class="panel empty">
      <h2>서버가 실행 중일 때 조정할 수 있어요</h2>
      <p class="muted small">시간, 날씨, 게임 모드와 월드 규칙을 버튼으로 바로 바꿔요.</p>
    </section>
  {:else}
    {#if error}
      <div class="banner danger" role="alert">{error}</div>
    {/if}
    {#if notice}
      <p class="ok small" role="status">{notice}</p>
    {/if}

    {#if tuning}
      <section class="panel now" aria-label="현재 상태">
        <div><span class="muted small">게임 시각</span><strong>{formatGameTime(tuning.daytime)}</strong></div>
        <div><span class="muted small">일차</span><strong>{tuning.day + 1}일째</strong></div>
        <div><span class="muted small">날씨</span><strong>{weatherLabel}</strong></div>
        <div>
          <span class="muted small">난이도</span>
          <strong>{DIFFICULTY_LABEL[tuning.difficulty as keyof typeof DIFFICULTY_LABEL] ?? tuning.difficulty}</strong>
        </div>
        <button class="refresh" onclick={load} disabled={loading || busy !== null}>
          {loading ? '읽는 중…' : '새로고침'}
        </button>
      </section>

      <div class="cards">
        <section class="panel">
          <h2>시간</h2>
          <div class="choices six">
            {#each TIME_PRESETS as preset (preset.ticks)}
              <button
                disabled={busy !== null}
                onclick={() => run(`time:${preset.ticks}`, { action: 'time', ticks: preset.ticks }, `시간을 ${withRo(preset.label)} 바꿨어요.`)}
              >
                {preset.label}
              </button>
            {/each}
          </div>
          <form class="inline" onsubmit={setCustomTime}>
            <input aria-label="시각 (틱)" inputmode="numeric" placeholder="직접 입력 (0~23999틱)" bind:value={customTime} />
            <button type="submit" disabled={busy !== null || !customTime.trim()}>적용</button>
          </form>
          <p class="muted hint">시간은 앞으로만 넘어가서 월드의 날짜 수가 줄지 않아요.</p>
          {#if dayCycle}{@render toggle(dayCycle, '시간 흐름', '끄면 지금 시각에 멈춰요')}{/if}
        </section>

        <section class="panel">
          <h2>날씨</h2>
          <div class="choices three">
            {#each WEATHER_OPTIONS as option (option.kind)}
              <button
                class:on={tuning.weather === option.kind}
                aria-pressed={tuning.weather === option.kind}
                disabled={busy !== null}
                onclick={() => run(`weather:${option.kind}`, { action: 'weather', kind: option.kind, minutes: weatherMinutes }, `날씨를 ${withRo(option.label)} 바꿨어요.`)}
              >
                {option.label}
              </button>
            {/each}
          </div>
          <label class="row">
            <span class="small">지속 시간</span>
            <select bind:value={weatherMinutes}>
              {#each WEATHER_DURATIONS as duration (duration.label)}
                <option value={duration.minutes}>{duration.label}</option>
              {/each}
            </select>
          </label>
          {#if weatherCycle}{@render toggle(weatherCycle, '날씨 자동 변화', '끄면 지금 날씨가 유지돼요')}{/if}
        </section>

        <section class="panel">
          <h2>게임 모드</h2>
          <label class="row">
            <span class="small">대상</span>
            <select bind:value={modeTarget}>
              <option value="">접속자 전체 ({tuning.onlinePlayers.length}명)</option>
              {#each tuning.onlinePlayers as player (player)}
                <option value={player}>{player}</option>
              {/each}
            </select>
          </label>
          <div class="choices two">
            {#each PLAYER_MODES as option (option.mode)}
              <button
                disabled={busy !== null || tuning.onlinePlayers.length === 0}
                onclick={() => setGameMode(option.mode, option.label)}
              >
                {option.label}
              </button>
            {/each}
          </div>
          {#if tuning.onlinePlayers.length === 0}
            <p class="muted hint">플레이어가 접속하면 바꿀 수 있어요.</p>
          {/if}
          <label class="row">
            <span class="small">새 플레이어 기본 모드</span>
            <select value={tuning.defaultGameMode} disabled={busy !== null} onchange={setDefaultMode}>
              {#each DEFAULT_MODES as mode (mode)}
                <option value={mode}>{GAMEMODE_LABEL[mode]}</option>
              {/each}
            </select>
          </label>
        </section>

        <section class="panel">
          <h2>난이도와 인원</h2>
          <div class="choices four">
            {#each DIFFICULTIES as value (value)}
              <button
                class:on={tuning.difficulty === value}
                aria-pressed={tuning.difficulty === value}
                disabled={busy !== null}
                onclick={() => run(`difficulty:${value}`, { action: 'difficulty', value }, `난이도를 ${withRo(DIFFICULTY_LABEL[value])} 바꿨어요.`)}
              >
                {DIFFICULTY_LABEL[value]}
              </button>
            {/each}
          </div>
          <form class="inline" onsubmit={setMaxPlayers}>
            <label class="grow">
              <span class="small">최대 인원 (1~40)</span>
              <input inputmode="numeric" bind:value={maxPlayers} />
            </label>
            <button type="submit" disabled={busy !== null}>적용</button>
          </form>
          <p class="muted hint">난이도와 인원은 서버 설정에도 저장돼 재시작해도 유지돼요.</p>
        </section>

        <section class="panel">
          <h2>인벤 세이브</h2>
          {#if keepInventory}
            {@render toggle(keepInventory, '인벤 세이브', RULE_LABELS.keepInventory.help)}
          {:else}
            <p class="muted small">이 서버 버전에서는 사용할 수 없어요.</p>
          {/if}
        </section>

        <section class="panel">
          <h2>월드 스폰</h2>
          <form class="spawn" onsubmit={setSpawn}>
            <label><span class="small">X</span><input inputmode="numeric" bind:value={spawn.x} /></label>
            <label>
              <span class="small">Y</span>
              <input inputmode="numeric" placeholder={tuning.spawn && tuning.spawn.y === null ? '자동' : ''} bind:value={spawn.y} />
            </label>
            <label><span class="small">Z</span><input inputmode="numeric" bind:value={spawn.z} /></label>
            <button type="submit" disabled={busy !== null}>적용</button>
          </form>
        </section>

        <section class="panel wide">
          <h2>공지</h2>
          <input aria-label="공지 내용" maxlength="200" placeholder="접속자에게 보낼 내용" bind:value={message} />
          <div class="inline-buttons">
            <button disabled={busy !== null || !message.trim()} onclick={() => announce('announce')}>전체 메시지</button>
            <button
              disabled={busy !== null || !message.trim() || tuning.onlinePlayers.length === 0}
              onclick={() => announce('title')}
            >
              화면 제목
            </button>
          </div>
        </section>
      </div>

      {#each RULE_GROUPS as group (group.id)}
        {@const rules = tuning.rules.filter((r) => r.group === group.id && !FEATURED_RULES.has(r.key))}
        {#if rules.length}
          <details class="panel rules" open={group.id === 'survival'}>
            <summary>{group.label} <span class="muted small">{rules.length}개</span></summary>
            <div class="rule-grid">
              {#each rules as rule (rule.key)}
                {#if typeof rule.value === 'boolean'}
                  {@render toggle(rule, ruleLabel(rule.key), RULE_LABELS[rule.key]?.help)}
                {:else}
                  <label class="rule">
                    <span class="rule-text">
                      <span>{ruleLabel(rule.key)}</span>
                      {#if RULE_LABELS[rule.key]?.help}<span class="muted hint">{RULE_LABELS[rule.key].help}</span>{/if}
                    </span>
                    <input
                      class="number"
                      inputmode="numeric"
                      value={rule.value}
                      disabled={busy !== null}
                      onchange={(e) => commitNumber(rule, e)}
                    />
                  </label>
                {/if}
              {/each}
            </div>
          </details>
        {/if}
      {/each}
    {:else if !error}
      <p class="muted">현재 값을 읽는 중…</p>
    {:else}
      <button onclick={load}>다시 읽기</button>
    {/if}
  {/if}
</div>

<style>
  .tuning {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }

  .banner {
    margin: 0;
    overflow-wrap: anywhere;
  }

  .ok {
    margin: 0;
    padding: 8px 12px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
    color: var(--ok);
  }

  .panel {
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 12px 16px;
    background: var(--surface);
    border: 1px solid var(--card-border);
    border-radius: var(--radius);
  }

  .empty h2 {
    font-size: 1rem;
  }

  h2 {
    margin: 0;
    font-size: 0.95rem;
  }

  p {
    margin: 0;
  }

  .hint {
    font-size: 0.76rem;
    line-height: 1.35;
  }

  .now {
    flex-direction: row;
    flex-wrap: wrap;
    align-items: center;
    gap: 10px 28px;
  }

  .now div {
    display: flex;
    flex-direction: column;
  }

  .refresh {
    margin-left: auto;
  }

  .cards {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 12px;
  }

  .wide {
    grid-column: 1 / -1;
  }

  .choices {
    display: grid;
    gap: 6px;
  }

  .choices.two {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }

  .choices.three {
    grid-template-columns: repeat(3, minmax(0, 1fr));
  }

  .choices.four {
    grid-template-columns: repeat(4, minmax(0, 1fr));
  }

  .choices.six {
    grid-template-columns: repeat(3, minmax(0, 1fr));
  }

  .choices button {
    min-height: 36px;
    padding: 4px 6px;
    white-space: nowrap;
  }

  .choices button.on {
    border-color: transparent;
    background: var(--accent-soft);
    color: var(--accent-ink);
    font-weight: 650;
  }

  input:not([type='checkbox']),
  select {
    font: inherit;
    min-width: 0;
    min-height: 36px;
    padding: 6px 10px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--field-border);
    background: var(--field);
    color: var(--text);
  }

  .inline,
  .inline-buttons {
    display: flex;
    align-items: flex-end;
    gap: 8px;
  }

  .inline input {
    flex: 1;
    width: 100%;
  }

  .inline button {
    flex: none;
  }

  .grow {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 3px;
  }

  .row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
  }

  .row select {
    max-width: 62%;
  }

  .spawn {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr)) auto;
    align-items: end;
    gap: 8px;
  }

  .spawn label {
    display: flex;
    flex-direction: column;
    gap: 3px;
    min-width: 0;
  }

  .spawn input {
    width: 100%;
  }

  summary {
    cursor: pointer;
    font-weight: 600;
    font-size: 0.95rem;
  }

  .rule-grid {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 2px 24px;
    margin-top: 6px;
  }

  .rule {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    min-height: 40px;
    padding: 4px 0;
    cursor: pointer;
  }

  .rule-text {
    min-width: 0;
    display: flex;
    flex-direction: column;
  }

  .rule input[type='checkbox'] {
    appearance: none;
    flex: none;
    position: relative;
    width: 38px;
    height: 22px;
    margin: 0;
    border-radius: 999px;
    background: var(--border);
    cursor: pointer;
    transition: background 0.12s;
  }

  .rule input[type='checkbox']::after {
    content: '';
    position: absolute;
    top: 3px;
    left: 3px;
    width: 16px;
    height: 16px;
    border-radius: 50%;
    background: #fff;
    transition: transform 0.12s;
  }

  .rule input[type='checkbox']:checked {
    background: var(--accent);
  }

  .rule input[type='checkbox']:checked::after {
    transform: translateX(16px);
  }

  .rule input[type='checkbox']:disabled {
    opacity: 0.55;
    cursor: not-allowed;
  }

  .number {
    flex: none;
    width: 76px;
    text-align: right;
  }

  @media (max-width: 720px) {
    .cards,
    .rule-grid {
      grid-template-columns: minmax(0, 1fr);
    }

    .now {
      display: grid;
      grid-template-columns: repeat(2, minmax(0, 1fr));
    }

    .refresh {
      grid-column: 1 / -1;
      margin-left: 0;
      min-height: 44px;
    }

    .choices button,
    .inline button,
    .inline-buttons button,
    .spawn button,
    input:not([type='checkbox']),
    select {
      min-height: 44px;
    }

    .inline-buttons button {
      flex: 1;
    }

    .rule {
      min-height: 48px;
    }

    .spawn {
      grid-template-columns: repeat(3, minmax(0, 1fr));
    }

    .spawn button {
      grid-column: 1 / -1;
    }

    .choices.four {
      grid-template-columns: repeat(2, minmax(0, 1fr));
    }
  }
</style>
