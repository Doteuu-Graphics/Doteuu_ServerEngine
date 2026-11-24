<script lang="ts">
  import { onMount, type Component } from 'svelte';
  import {
    api,
    ApiError,
    type EffectKind,
    type InstanceSummary,
    type PermissionLevel,
    type PlayerAction,
    type PlayerEntry,
    type PlayerGameMode,
    type PlayerSession,
    type SkinModel,
  } from '../lib/api';
  import { askConfirm } from '../lib/confirm.svelte';
  import { PERMISSION_HELP, PERMISSION_LABEL, friendlyError } from '../lib/labels';
  import {
    COMMON_ITEMS,
    EFFECTS,
    formatDate,
    formatPlayTime,
    playerActionError,
    playerName,
  } from '../lib/playerLabels';
  import { href } from '../lib/router.svelte';
  import { inspectSkinFile, loadSkin, type LoadedSkin } from '../lib/skins';
  import { store } from '../lib/store.svelte';
  import { PLAYER_MODES, tuningError, withRo } from '../lib/tuningLabels';
  import BanForm from './BanForm.svelte';
  import Icon from './Icon.svelte';
  import PlayerFace from './PlayerFace.svelte';

  let {
    instance,
    player,
    others,
    busy,
    outerError,
    outerNotice,
    onClearOuter,
    banBusy,
    onBan,
    onUnban,
    onSkinChanged,
    onPermission,
    onAllowed,
    onClose,
  }: {
    instance: InstanceSummary;
    player: PlayerEntry;
    /** 이동할 수 있는 다른 접속자 */
    others: string[];
    busy: boolean;
    /** 권한·허용 변경 결과 (목록 화면이 처리한다) */
    outerError: string | null;
    outerNotice: string | null;
    onClearOuter: () => void;
    banBusy: boolean;
    onBan: (p: PlayerEntry, minutes: number | null, reason: string) => Promise<boolean>;
    onUnban: (p: PlayerEntry) => Promise<boolean>;
    onSkinChanged: () => void;
    onPermission: (p: PlayerEntry, level: PermissionLevel) => Promise<boolean>;
    onAllowed: (p: PlayerEntry) => Promise<boolean>;
    onClose: () => void;
  } = $props();

  const CREATIVE_WARNING =
    '크리에이티브로 바꾸면 이 월드에서 업적을 더 이상 얻지 못할 수 있고 되돌릴 수 없어요.';

  type ViewerProps = { skin: LoadedSkin; model: SkinModel; label: string; onUnavailable: () => void };

  let dialog: HTMLDialogElement;
  let skinInput = $state<HTMLInputElement | null>(null);
  let loadedSkin = $state<LoadedSkin | null>(null);
  let Viewer = $state<Component<ViewerProps> | null>(null);
  let viewerFailed = $state(false);
  let skinBusy = $state(false);
  let sessions = $state<PlayerSession[] | null>(null);
  let running = $state<string | null>(null);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);
  let danger = $state<'clear' | 'kill' | null>(null);

  let tpX = $state(0);
  let tpY = $state(80);
  let tpZ = $state(0);
  let tpTarget = $state('');
  let effectKind = $state<EffectKind>('speed');
  let effectSeconds = $state(30);
  let effectLevel = $state(1);
  let xpAmount = $state(5);
  let xpLevels = $state(true);
  let item = $state('');
  let itemCount = $state(1);

  let name = $derived(playerName(player));
  let canAct = $derived(player.online && instance.status === 'running' && !!player.name);
  let locked = $derived(!canAct || running !== null || busy);
  let changing = $derived(instance.status === 'starting' || instance.status === 'stopping');

  onMount(() => dialog.showModal());

  // 스킨이 있을 때만 3D 뷰어 코드를 불러온다
  $effect(() => {
    const { xuid, skin } = player;
    if (!xuid || !skin) {
      loadedSkin = null;
      return;
    }
    let current = true;
    loadSkin(instance.id, xuid, skin.version).then((loaded) => {
      if (current) loadedSkin = loaded;
    });
    if (!Viewer) {
      import('./SkinViewer.svelte')
        .then((module) => {
          if (current) Viewer = module.default as Component<ViewerProps>;
        })
        .catch(() => {
          if (current) viewerFailed = true;
        });
    }
    return () => {
      current = false;
    };
  });

  // 접속·퇴장이 있을 때만 다시 읽는다
  $effect(() => {
    void store.playersTick[instance.id];
    void player.sessionCount;
    loadSessions(player.xuid, player.name);
  });

  async function loadSessions(xuid: string | null, playerNameValue: string | null) {
    try {
      const next = await api.playerSessions(instance.id, { xuid, name: playerNameValue });
      if (xuid === player.xuid) sessions = next;
    } catch {
      sessions = [];
    }
  }

  function clearMessages() {
    error = null;
    notice = null;
    onClearOuter();
  }

  function describe(e: unknown): string {
    if (!(e instanceof ApiError)) return '요청을 처리하지 못했어요.';
    return playerActionError(e.message) ?? tuningError(e.message) ?? friendlyError(e.code);
  }

  async function act(key: string, action: PlayerAction, done: string, confirmName?: string) {
    if (!player.name) return;
    running = key;
    clearMessages();
    try {
      const result = await api.applyPlayerAction(instance.id, {
        player: player.name,
        ...(confirmName ? { confirmName } : {}),
        ...action,
      });
      notice = result.confirmed ? done : '명령을 보냈지만 서버의 확인 응답은 받지 못했어요. 게임에서 확인해 주세요.';
      danger = null;
    } catch (e) {
      error = describe(e);
    } finally {
      running = null;
    }
  }

  async function setMode(mode: PlayerGameMode, label: string) {
    if (!player.name || (mode === 'creative' && !(await askConfirm({ title: '크리에이티브로 바꿀까요?', message: CREATIVE_WARNING, confirmLabel: '크리에이티브로 바꾸기', danger: true })))) return;
    running = `mode:${mode}`;
    clearMessages();
    try {
      await api.applyTuning(instance.id, { action: 'gameMode', mode, player: player.name });
      notice = `게임 모드를 ${withRo(label)} 바꿨어요.`;
    } catch (e) {
      error = describe(e);
    } finally {
      running = null;
    }
  }

  const SKIN_PROBLEMS = {
    size: '스킨 파일은 64KB 이하여야 해요.',
    format: 'PNG 이미지를 읽지 못했어요.',
    dimensions: '스킨은 64×64 또는 64×32 크기여야 해요.',
  } as const;

  async function chooseSkin(event: Event) {
    const input = event.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    input.value = '';
    if (!file || !player.xuid) return;
    clearMessages();
    skinBusy = true;
    try {
      const checked = await inspectSkinFile(file);
      if ('problem' in checked) {
        error = SKIN_PROBLEMS[checked.problem];
        return;
      }
      await api.uploadSkin(instance.id, player.xuid, checked.model, file);
      viewerFailed = false;
      notice = checked.model === 'slim' ? '스킨을 저장했어요. 팔이 얇은 슬림 모델로 인식했어요.' : '스킨을 저장했어요.';
      onSkinChanged();
    } catch (e) {
      error = e instanceof ApiError && e.code === 'invalid_input' ? 'PNG 스킨 파일이 올바르지 않아요.' : describe(e);
    } finally {
      skinBusy = false;
    }
  }

  async function changeModel(model: SkinModel) {
    if (!player.xuid || player.skin?.model === model) return;
    clearMessages();
    skinBusy = true;
    try {
      await api.setSkinModel(instance.id, player.xuid, model);
      onSkinChanged();
    } catch (e) {
      error = describe(e);
    } finally {
      skinBusy = false;
    }
  }

  async function removeSkin() {
    if (
      !player.xuid ||
      !(await askConfirm({ title: `${name} 님에게 올린 스킨을 지울까요?`, confirmLabel: '지우기', danger: true }))
    ) {
      return;
    }
    clearMessages();
    skinBusy = true;
    try {
      await api.removeSkin(instance.id, player.xuid);
      notice = '올린 스킨을 지웠어요.';
      onSkinChanged();
    } catch (e) {
      error = describe(e);
    } finally {
      skinBusy = false;
    }
  }

  function teleportCoords(event: SubmitEvent) {
    event.preventDefault();
    act('tp', { action: 'teleport', x: tpX, y: tpY, z: tpZ }, `${tpX}, ${tpY}, ${tpZ} 위치로 이동시켰어요.`);
  }

  function teleportToPlayer() {
    if (tpTarget) act('tpTo', { action: 'teleportTo', target: tpTarget }, `${tpTarget} 님에게 이동시켰어요.`);
  }

  function applyEffect(event: SubmitEvent) {
    event.preventDefault();
    const label = EFFECTS.find((e) => e.id === effectKind)?.label ?? effectKind;
    act(
      'effect',
      { action: 'effect', effect: effectKind, seconds: effectSeconds, amplifier: effectLevel - 1 },
      `${label} ${effectLevel}단계를 ${effectSeconds}초 동안 적용했어요.`,
    );
  }

  function giveXp(event: SubmitEvent) {
    event.preventDefault();
    const unit = xpLevels ? '레벨' : '경험치';
    act(
      'xp',
      { action: 'experience', amount: xpAmount, levels: xpLevels },
      xpAmount < 0 ? `${unit} ${-xpAmount}만큼 줄였어요.` : `${unit} ${xpAmount}만큼 줬어요.`,
    );
  }

  function giveItem(event: SubmitEvent) {
    event.preventDefault();
    const id = item.trim();
    if (id) act('give', { action: 'give', item: id, count: itemCount }, `${id} ${itemCount}개를 지급했어요.`);
  }

  function toggleAllowed() {
    error = null;
    notice = null;
    onAllowed(player);
  }

  function submitBan(minutes: number | null, reason: string): Promise<boolean> {
    error = null;
    notice = null;
    return onBan(player, minutes, reason);
  }

  function liftBan() {
    error = null;
    notice = null;
    onUnban(player);
  }

  function setLevel(level: PermissionLevel) {
    error = null;
    notice = null;
    onPermission(player, level);
  }
</script>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
<dialog
  bind:this={dialog}
  aria-labelledby="player-detail-name"
  onclose={onClose}
  onclick={(e) => e.target === dialog && dialog.close()}
>
  <div class="sheet">
    <header>
      <PlayerFace instanceId={instance.id} {player} size={52} />
      <div class="title">
        <h2 id="player-detail-name" title={name}>{name}</h2>
        <span class="state" class:on={player.online}>
          <span class="dot" aria-hidden="true"></span>{player.online ? '접속 중' : '오프라인'}
        </span>
      </div>
      <button class="icon-btn" aria-label="닫기" onclick={() => dialog.close()}><Icon name="close" size={18} /></button>
    </header>

    {#if error ?? outerError}<div class="banner danger" role="alert">{error ?? outerError}</div>{/if}
    {#if notice ?? outerNotice}<p class="ok small" role="status">{notice ?? outerNotice}</p>{/if}

    <section>
      <h3>스킨</h3>
      <div class="skin">
        <div class="stage">
          {#if player.skin && loadedSkin && Viewer && !viewerFailed}
            <Viewer skin={loadedSkin} model={player.skin.model} label={name} onUnavailable={() => (viewerFailed = true)} />
          {:else}
            <PlayerFace instanceId={instance.id} {player} size={112} />
          {/if}
        </div>
        <div class="skin-side">
          <p class="small">
            {#if player.skin?.source === 'upload'}
              직접 올린 스킨
            {:else if player.skin?.source === 'geyser'}
              GeyserMC에서 받은 스킨
            {:else if player.skin?.source === 'mcApi'}
              mc-api.io에서 받은 스킨
            {:else}
              이름으로 만든 얼굴
            {/if}
          </p>
          {#if viewerFailed && player.skin}
            <p class="muted small">이 기기에서는 3D로 표시할 수 없어 얼굴만 보여 드려요.</p>
          {:else if player.skin}
            <p class="muted small">드래그하거나 화살표 키로 돌려 볼 수 있어요.</p>
          {/if}

          {#if player.xuid}
            <input bind:this={skinInput} hidden type="file" accept="image/png" aria-label="스킨 PNG 파일" onchange={chooseSkin} />
            <button disabled={skinBusy} onclick={() => skinInput?.click()}>
              {skinBusy ? '처리 중…' : player.skin?.source === 'upload' ? '스킨 바꾸기' : '스킨 올리기'}
            </button>
            {#if player.skin?.source === 'upload'}
              <div class="segments" role="radiogroup" aria-label="팔 모양">
                <button role="radio" aria-checked={player.skin.model === 'classic'} class:on={player.skin.model === 'classic'} disabled={skinBusy} onclick={() => changeModel('classic')}>기본 팔</button>
                <button role="radio" aria-checked={player.skin.model === 'slim'} class:on={player.skin.model === 'slim'} disabled={skinBusy} onclick={() => changeModel('slim')}>슬림 팔</button>
              </div>
              <button class="danger-outline" disabled={skinBusy} onclick={removeSkin}>올린 스킨 지우기</button>
            {/if}
            <p class="muted tiny">64×64 또는 64×32 PNG, 64KB 이하</p>
          {:else}
            <p class="muted small">첫 접속 후 스킨을 지정할 수 있어요.</p>
          {/if}
          {#if !player.skin}
            <a class="small" href={href.settings('services')} onclick={() => dialog.close()}>외부 스킨 조회 설정</a>
          {/if}
        </div>
      </div>
    </section>

    <section>
      <h3>접속 기록</h3>
      <dl class="stats">
        <div><dt>첫 접속</dt><dd>{formatDate(player.firstSeen)}</dd></div>
        <div><dt>마지막 접속</dt><dd>{player.online ? '지금 접속 중' : formatDate(player.lastSeen)}</dd></div>
        <div><dt>총 접속 시간</dt><dd>{formatPlayTime(player.playSeconds)}</dd></div>
        <div><dt>접속 횟수</dt><dd>{player.sessionCount.toLocaleString('ko-KR')}회</dd></div>
      </dl>
      {#if player.xuid}<p class="muted small xuid">XUID <code>{player.xuid}</code></p>{/if}
    </section>

    <section>
      <h3>권한</h3>
      <div class="row">
        {#if player.xuid}
          <p class="grow level">
            <strong>{PERMISSION_LABEL[player.permission]}</strong>{player.customPermission ? '' : ' (기본 권한)'}
            <span class="muted tiny">{PERMISSION_HELP[player.permission]}</span>
          </p>
          {#if player.permission === 'operator'}
            <button disabled={busy || changing} onclick={() => setLevel('member')}>운영자 해제</button>
          {:else}
            <button class="primary" disabled={busy || changing} onclick={() => setLevel('operator')}>운영자로 지정</button>
          {/if}
        {:else}
          <p class="muted small grow">첫 접속 후 권한을 정할 수 있어요.</p>
        {/if}
        {#if player.name && !player.ban}
          <button disabled={busy || changing} onclick={toggleAllowed}>
            {player.allowlisted ? '허용 해제' : '허용 추가'}
          </button>
        {/if}
      </div>
      {#if player.xuid && player.permission !== 'operator'}
        <p class="muted tiny level-extra">
          게임 안의 /op 명령과 같아요.
          {#if player.permission === 'visitor'}
            <button class="link" disabled={busy || changing} onclick={() => setLevel('member')}>방문자 제한 풀기</button>
          {:else}
            <button class="link" disabled={busy || changing} onclick={() => setLevel('visitor')}>방문자로 제한하기</button>
          {/if}
        </p>
      {/if}
    </section>

    <section class:banned-card={!!player.ban}>
      <h3>밴</h3>
      {#if player.ban}
        <dl class="stats">
          <div><dt>상태</dt><dd class="danger-text">{player.online ? '내보내는 중' : '밴됨'}</dd></div>
          <div><dt>기간</dt><dd>{player.ban.expiresAt ? `${formatDate(player.ban.expiresAt)}까지` : '영구'}</dd></div>
          <div><dt>밴한 시각</dt><dd>{formatDate(player.ban.bannedAt)}</dd></div>
          <div><dt>사유</dt><dd class="reason">{player.ban.reason ?? '없음'}</dd></div>
        </dl>
        <button disabled={busy || changing} onclick={liftBan}>밴 해제</button>
      {:else}
        <BanForm target={name} busy={banBusy} disabled={busy || changing} onSubmit={submitBan} />
      {/if}
      <p class="muted tiny">도트 서버 엔진으로 실행할 때만 적용돼요. 접속 순간 아주 잠깐 입장 처리될 수 있어요.</p>
    </section>

    <section>
      <h3>플레이어 조작</h3>
      {#if !canAct}
        <p class="muted small">서버 실행 중에 이 플레이어가 접속해 있으면 조작할 수 있어요.</p>
      {:else}
        <div class="group">
          <span class="label">게임 모드</span>
          <div class="modes">
            {#each PLAYER_MODES as mode (mode.mode)}
              <button disabled={locked} onclick={() => setMode(mode.mode, mode.label)}>{mode.label}</button>
            {/each}
          </div>
        </div>

        <form class="group" onsubmit={teleportCoords}>
          <span class="label">좌표로 이동</span>
          <div class="row">
            <label class="field"><span>X</span><input type="number" bind:value={tpX} required min="-30000000" max="30000000" /></label>
            <label class="field"><span>Y</span><input type="number" bind:value={tpY} required min="-64" max="320" /></label>
            <label class="field"><span>Z</span><input type="number" bind:value={tpZ} required min="-30000000" max="30000000" /></label>
            <button type="submit" disabled={locked}>{running === 'tp' ? '이동 중…' : '이동'}</button>
          </div>
        </form>

        {#if others.length}
          <div class="group">
            <span class="label">다른 플레이어에게 이동</span>
            <div class="row">
              <label class="field grow">
                <span class="sr-only">대상 플레이어</span>
                <select bind:value={tpTarget}>
                  <option value="">플레이어 선택</option>
                  {#each others as other (other)}<option value={other}>{other}</option>{/each}
                </select>
              </label>
              <button disabled={locked || !tpTarget} onclick={teleportToPlayer}>이동</button>
            </div>
          </div>
        {/if}

        <form class="group" onsubmit={applyEffect}>
          <span class="label">상태 효과</span>
          <div class="row">
            <label class="field grow">
              <span>효과</span>
              <select bind:value={effectKind}>
                {#each EFFECTS as option (option.id)}<option value={option.id}>{option.label}</option>{/each}
              </select>
            </label>
            <label class="field"><span>초</span><input type="number" bind:value={effectSeconds} required min="1" max="3600" /></label>
            <label class="field"><span>단계</span><input type="number" bind:value={effectLevel} required min="1" max="5" /></label>
          </div>
          <div class="row end">
            <button type="button" disabled={locked} onclick={() => act('clearFx', { action: 'clearEffects' }, '상태 효과를 모두 지웠어요.')}>효과 모두 지우기</button>
            <button type="submit" disabled={locked}>{running === 'effect' ? '적용 중…' : '효과 적용'}</button>
          </div>
        </form>

        <form class="group" onsubmit={giveXp}>
          <span class="label">경험치</span>
          <div class="row">
            <label class="field"><span>양</span><input type="number" bind:value={xpAmount} required min={xpLevels ? -1000 : 1} max={xpLevels ? 1000 : 100000} /></label>
            <label class="field grow">
              <span>단위</span>
              <select bind:value={xpLevels}>
                <option value={true}>레벨</option>
                <option value={false}>경험치 포인트</option>
              </select>
            </label>
            <button type="submit" disabled={locked || xpAmount === 0}>적용</button>
          </div>
        </form>

        <form class="group" onsubmit={giveItem}>
          <span class="label">아이템 지급</span>
          <div class="row">
            <label class="field grow">
              <span>아이템 ID</span>
              <input bind:value={item} list="player-items" placeholder="diamond" maxlength="129" autocomplete="off" spellcheck="false" />
            </label>
            <label class="field"><span>개수</span><input type="number" bind:value={itemCount} required min="1" max="64" /></label>
            <button type="submit" disabled={locked || !item.trim()}>지급</button>
          </div>
          <datalist id="player-items">
            {#each COMMON_ITEMS as option (option.id)}<option value={option.id}>{option.label}</option>{/each}
          </datalist>
        </form>

        <div class="group risky">
          <span class="label">되돌릴 수 없는 작업</span>
          {#if danger}
            <p class="small" role="alert">
              <strong>{player.name}</strong> 님을 {danger === 'kill' ? '처치할까요? 아이템을 떨어뜨릴 수 있어요.' : '대상으로 인벤토리를 모두 비울까요? 아이템은 복구되지 않아요.'}
            </p>
            <div class="row end">
              <button onclick={() => (danger = null)}>취소</button>
              <button
                class="danger-btn"
                disabled={locked}
                onclick={() =>
                  danger === 'kill'
                    ? act('kill', { action: 'kill' }, '플레이어를 처치했어요.', player.name ?? undefined)
                    : act('clear', { action: 'clearInventory' }, '인벤토리를 비웠어요.', player.name ?? undefined)}
              >
                {danger === 'kill' ? '처치' : '비우기'}
              </button>
            </div>
          {:else}
            <div class="row">
              <button class="danger-outline" disabled={locked} onclick={() => (danger = 'clear')}>인벤 비우기</button>
              <button class="danger-outline" disabled={locked} onclick={() => (danger = 'kill')}>처치</button>
            </div>
          {/if}
        </div>
      {/if}
    </section>

    <section>
      <h3>최근 접속</h3>
      {#if sessions === null}
        <p class="muted small">불러오는 중…</p>
      {:else if sessions.length === 0}
        <p class="muted small">아직 접속 기록이 없어요.</p>
      {:else}
        <ol class="sessions">
          {#each sessions as session, index (index)}
            <li>
              <span>{formatDate(session.joinedAt)}</span>
              <span class="muted">
                {#if session.interrupted}
                  서버가 갑자기 꺼져 종료 시각 없음
                {:else if !session.leftAt}
                  접속 중 · {formatPlayTime(session.seconds ?? 0)}
                {:else}
                  {formatPlayTime(session.seconds ?? 0)}
                {/if}
              </span>
            </li>
          {/each}
        </ol>
      {/if}
    </section>
  </div>
</dialog>

<style>
  dialog {
    margin: 0 0 0 auto;
    padding: 0;
    border: none;
    border-left: 1px solid var(--border);
    width: min(520px, 100vw);
    max-width: 100vw;
    height: 100dvh;
    max-height: 100dvh;
    background: var(--bg);
    color: var(--text);
  }

  dialog::backdrop {
    background: rgb(0 0 0 / 0.45);
  }

  .sheet {
    display: flex;
    flex-direction: column;
    gap: 12px;
    padding: 16px;
    min-height: 100%;
  }

  header {
    display: flex;
    align-items: center;
    gap: 12px;
  }

  .title {
    flex: 1;
    min-width: 0;
  }

  h2 {
    margin: 0;
    font-size: 1.15rem;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .state {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: 0.82rem;
    color: var(--muted);
  }

  .state.on {
    color: var(--ok);
  }

  .dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: currentColor;
  }

  .icon-btn {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 44px;
    height: 44px;
    padding: 0;
    flex: none;
  }

  .banner {
    margin: 0;
  }

  .ok {
    padding: 8px 12px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
    color: var(--ok);
  }

  section {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 12px 14px;
    background: var(--surface);
    border: 1px solid var(--card-border);
    border-radius: var(--radius);
  }

  h3 {
    margin: 0;
    font-size: 0.92rem;
  }

  .skin {
    display: flex;
    gap: 14px;
    align-items: stretch;
  }

  .stage {
    flex: none;
    width: 170px;
    min-height: 250px;
    display: flex;
    align-items: center;
    justify-content: center;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
  }

  .skin-side {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    align-items: stretch;
    gap: 8px;
  }

  .skin-side > p:first-child {
    font-weight: 600;
  }

  .skin-side a {
    color: var(--accent);
  }

  .skin-side button {
    min-height: 38px;
    padding: 6px 8px;
  }

  .skin-side .danger-outline {
    flex: none !important;
  }

  .tiny {
    margin: 0;
    font-size: 0.75rem;
  }

  .segments {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 3px;
    padding: 3px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
  }

  .segments button {
    border-color: transparent;
    background: transparent;
    color: var(--muted);
    font-size: 0.82rem;
  }

  .segments button.on {
    background: var(--surface);
    border-color: var(--border);
    color: var(--text);
    font-weight: 600;
  }

  .stats {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 10px;
    margin: 0;
  }

  dt {
    font-size: 0.78rem;
    color: var(--muted);
  }

  dd {
    margin: 0;
    font-weight: 600;
    font-size: 0.9rem;
    font-variant-numeric: tabular-nums;
  }

  .banned-card {
    border-color: var(--danger);
  }

  .danger-text {
    color: var(--danger);
  }

  .reason {
    overflow-wrap: anywhere;
    font-weight: 400;
  }

  .xuid code {
    overflow-wrap: anywhere;
  }

  .group {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .group + .group {
    padding-top: 10px;
    border-top: 1px solid var(--separator);
  }

  .label {
    font-size: 0.82rem;
    font-weight: 600;
  }

  .modes {
    display: grid;
    grid-template-columns: repeat(4, minmax(0, 1fr));
    gap: 6px;
  }

  .modes button {
    padding: 8px 4px;
    font-size: 0.85rem;
    min-height: 40px;
  }

  .row {
    display: flex;
    align-items: flex-end;
    gap: 8px;
  }

  .row.end {
    justify-content: flex-end;
  }

  .row > button {
    min-height: 38px;
    white-space: nowrap;
    flex: none;
  }

  .field {
    display: flex;
    flex-direction: column;
    gap: 2px;
    flex: 1 1 64px;
    min-width: 0;
    font-size: 0.78rem;
    color: var(--muted);
  }

  .field.grow,
  .grow {
    flex: 2 1 120px;
  }

  .level {
    display: flex;
    flex-direction: column;
    gap: 2px;
    margin: 0;
    align-self: center;
  }

  .level-extra {
    margin-top: 8px;
  }

  button.link {
    min-height: 0;
    padding: 0 2px;
    background: none;
    color: var(--accent);
    font-weight: 600;
    font-size: inherit;
  }

  button.link:hover:not(:disabled) {
    background: none;
    text-decoration: underline;
  }

  input,
  select {
    font: inherit;
    font-size: 0.9rem;
    width: 100%;
    min-width: 0;
    min-height: 38px;
    padding: 6px 8px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--field-border);
    background: var(--field);
    color: var(--text);
  }

  .risky .label {
    color: var(--danger);
  }

  .danger-outline {
    flex: 1 !important;
    color: var(--danger);
    border-color: var(--danger);
  }

  .danger-btn {
    background: var(--danger);
    border-color: var(--danger);
    color: var(--surface);
    font-weight: 600;
  }

  .danger-btn:hover:not(:disabled) {
    background: var(--danger);
    filter: brightness(1.08);
  }

  .sessions {
    list-style: none;
    margin: 0;
    padding: 0;
  }

  .sessions li {
    display: flex;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: 2px 12px;
    padding: 6px 0;
    border-top: 1px solid var(--separator);
    font-size: 0.85rem;
    font-variant-numeric: tabular-nums;
  }

  .sessions li:first-child {
    border-top: none;
  }

  @media (max-width: 720px) {
    dialog {
      width: 100vw;
      border-left: none;
    }

    .modes {
      grid-template-columns: repeat(2, minmax(0, 1fr));
    }

    .modes button,
    .row > button,
    .skin-side button,
    input,
    select {
      min-height: 44px;
    }

    .skin-side .danger-outline {
      flex: none !important;
    }

    .skin {
      flex-direction: column;
    }

    .stage {
      width: 100%;
    }

    .row {
      flex-wrap: wrap;
    }

    .row > button {
      flex: 1 1 100%;
    }

    .row.end > button {
      flex: 1 1 0;
    }

    .danger-outline {
      flex: 1 1 0 !important;
    }
  }
</style>
