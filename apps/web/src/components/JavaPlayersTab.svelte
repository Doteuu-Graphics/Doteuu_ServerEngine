<script lang="ts">
  // 자바 서버의 플레이어 화면 (M6-b): 접속자·접속 기록·화이트리스트·운영자.
  import { api, ApiError, type InstanceSummary, type JavaPlayerEntry, type JavaPlayersView } from '../lib/api';
  import { askConfirm } from '../lib/confirm.svelte';
  import { friendlyError } from '../lib/labels';
  import { formatAgo, formatDate, formatPlayTime } from '../lib/playerLabels';
  import { href } from '../lib/router.svelte';
  import { store } from '../lib/store.svelte';

  let { instance }: { instance: InstanceSummary } = $props();

  let view = $state<JavaPlayersView | null>(null);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);
  let newName = $state('');
  let busy = $state<string | null>(null);
  let viewId: string | null = null;
  let requestNo = 0;

  const NAME_RULE = /^[A-Za-z0-9_]{3,16}$/;

  async function refresh(id: string) {
    const no = ++requestNo;
    try {
      const v = await api.javaPlayers(id);
      if (no === requestNo) {
        view = v;
        error = null;
      }
    } catch (e) {
      if (no === requestNo) error = message(e, '플레이어 목록을 불러오지 못했어요.');
    }
  }

  // 접속·퇴장 이벤트와 서버 상태가 바뀔 때만 다시 읽는다 (주기적으로 묻지 않음)
  $effect(() => {
    const id = instance.id;
    void instance.status;
    void store.playersTick[id];
    if (viewId !== id) {
      viewId = id;
      view = null;
    }
    refresh(id);
  });

  function message(e: unknown, fallback: string): string {
    if (!(e instanceof ApiError)) return fallback;
    if (e.message.includes('no Minecraft Java account')) return '그 이름의 마인크래프트 자바 계정이 없어요.';
    if (e.message.includes('did not apply')) return '서버가 변경을 적용하지 않았어요. 이름을 확인하고 콘솔을 봐 주세요.';
    if (e.message.includes('Java player name')) return '자바 계정 이름은 영문·숫자·_ 3~16자예요.';
    return `${friendlyError(e.code)} (${e.message})`;
  }

  async function run(key: string, job: () => Promise<JavaPlayersView>, done: string) {
    busy = key;
    error = null;
    notice = null;
    try {
      view = await job();
      notice = done;
    } catch (e) {
      error = message(e, '요청을 처리하지 못했어요.');
    } finally {
      busy = null;
    }
  }

  function addToWhitelist(e: SubmitEvent) {
    e.preventDefault();
    const name = newName.trim();
    if (!NAME_RULE.test(name)) {
      error = '자바 계정 이름은 영문·숫자·_ 3~16자예요.';
      return;
    }
    run('add', () => api.setJavaWhitelisted(instance.id, name, true), `${name}님을 화이트리스트에 넣었어요.`).then(
      () => {
        if (!error) newName = '';
      },
    );
  }

  function toggleWhitelist(p: JavaPlayerEntry) {
    const allowed = !p.whitelisted;
    run(
      `wl:${p.name}`,
      () => api.setJavaWhitelisted(instance.id, p.name, allowed),
      allowed ? `${p.name}님을 화이트리스트에 넣었어요.` : `${p.name}님을 화이트리스트에서 뺐어요.`,
    );
  }

  async function toggleOp(p: JavaPlayerEntry) {
    const op = p.opLevel === null;
    if (
      op &&
      !(await askConfirm({
        title: `${p.name}님을 운영자로 만들까요?`,
        message: '운영자는 서버의 모든 명령(정지, 다른 사람 운영자 지정 등)을 쓸 수 있어요.',
        confirmLabel: '운영자로 지정',
        danger: true,
      }))
    ) {
      return;
    }
    run(
      `op:${p.name}`,
      () => api.setJavaOp(instance.id, p.name, op),
      op ? `${p.name}님을 운영자로 지정했어요.` : `${p.name}님의 운영자 권한을 거뒀어요.`,
    );
  }
</script>

<div class="players">
  {#if view}
    <section class="panel summary">
      <div>
        <strong>{view.online}명</strong>
        <span class="muted small">{view.proxy ? '프록시에 접속 중' : '접속 중'}</span>
      </div>
      {#if !view.proxy}
        <label class="wl-switch" title="켜면 아래 목록에 있는 사람만 들어올 수 있어요">
          <input
            type="checkbox"
            class="switch"
            checked={view.whitelistEnabled}
            disabled={busy !== null}
            onchange={(e) => {
              const on = e.currentTarget.checked;
              run(
                'wl-enabled',
                () => api.setJavaWhitelistEnabled(instance.id, on),
                on ? '화이트리스트를 켰어요. 목록에 있는 사람만 들어올 수 있어요.' : '화이트리스트를 껐어요. 누구나 들어올 수 있어요.',
              );
            }}
          />
          <span>
            <strong>화이트리스트</strong>
            <span class="muted small">{view.whitelistEnabled ? '목록에 있는 사람만' : '누구나 들어올 수 있음'}</span>
          </span>
        </label>
        <p class="muted small hint">
          {#if view.whitelistEnabled}
            목록에 있는 사람만 들어올 수 있어요. 접속 중인 사람을 바로 내보내려면
            <a href={href.server(instance.id, 'properties')}>서버 설정</a>의 "화이트리스트 즉시 적용"을 켜세요.
          {:else}
            누구나 들어올 수 있어요. 스위치를 켜면 재시작 없이 바로 적용돼요.
          {/if}
          {#if !view.running}서버가 꺼져 있어 바꾸면 파일에 바로 적고, 계정 확인에 Mojang을 써요.{/if}
        </p>
      {:else}
        <p class="muted small hint">프록시는 접속한 사람만 보여 줘요. 화이트리스트·운영자는 각 Paper 서버에서 관리해요.</p>
      {/if}
    </section>

    {#if !view.proxy}
      <form class="panel add" onsubmit={addToWhitelist}>
        <label for="wl-name">화이트리스트에 추가</label>
        <div class="add-row">
          <input id="wl-name" bind:value={newName} placeholder="자바 계정 이름 (예: Steve)" maxlength="16" />
          <button class="primary" type="submit" disabled={busy !== null || !newName.trim()}>추가</button>
        </div>
      </form>
    {/if}

    {#if error}
      <div class="banner danger" role="alert">{error}</div>
    {:else if notice}
      <p class="notice small" role="status">{notice}</p>
    {/if}

    <section class="panel list">
      {#if view.players.length === 0}
        <p class="muted">아직 접속한 사람도, 목록에 있는 사람도 없어요.</p>
      {:else}
        <table>
          <thead>
            <tr>
              <th>플레이어</th>
              <th>상태</th>
              {#if !view.proxy}
                <th>화이트리스트</th>
                <th>운영자</th>
              {/if}
              <th>마지막 접속</th>
              <th>접속 시간</th>
            </tr>
          </thead>
          <tbody>
            {#each view.players as p (p.name.toLowerCase())}
              <tr>
                <td>
                  <span class="name">{p.name}</span>
                  {#if p.uuid}<span class="muted tiny block" title={p.uuid}>{p.uuid.slice(0, 8)}…</span>{/if}
                </td>
                <td>
                  {#if p.online}<span class="dot on"></span>접속 중{:else}<span class="muted">오프라인</span>{/if}
                </td>
                {#if !view.proxy}
                  <td>
                    <button
                      class="chip"
                      class:on={p.whitelisted}
                      disabled={busy !== null}
                      onclick={() => toggleWhitelist(p)}
                    >
                      {p.whitelisted ? '허용됨' : '추가'}
                    </button>
                  </td>
                  <td>
                    <button class="chip" class:on={p.opLevel !== null} disabled={busy !== null} onclick={() => toggleOp(p)}>
                      {p.opLevel !== null ? `운영자 (${p.opLevel})` : '지정'}
                    </button>
                  </td>
                {/if}
                <td title={formatDate(p.lastSeen)}>{p.online ? '지금' : formatAgo(p.lastSeen)}</td>
                <td>{formatPlayTime(p.playSeconds)}{#if p.sessionCount} · {p.sessionCount}회{/if}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      {/if}
    </section>
  {:else if error}
    <div class="banner danger" role="alert">{error}</div>
  {:else}
    <p class="muted">불러오는 중…</p>
  {/if}
</div>

<style>
  .wl-switch {
    display: flex;
    align-items: center;
    gap: 10px;
    cursor: pointer;
  }
  .wl-switch span {
    display: flex;
    flex-direction: column;
  }
  .players {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }

  .panel {
    margin: 0;
    background: var(--surface);
    border: 1px solid var(--card-border);
    border-radius: var(--radius);
    padding: 12px 16px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .summary {
    flex-direction: row;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 8px 24px;
  }

  .summary > div {
    display: flex;
    flex-direction: column;
  }

  .summary strong {
    font-size: 1.3rem;
  }

  .hint {
    flex-basis: 100%;
    margin: 0;
  }

  .add label {
    font-size: 0.85rem;
    font-weight: 600;
  }

  .add-row {
    display: flex;
    gap: 8px;
  }

  input {
    flex: 1;
    min-width: 0;
    font: inherit;
    border-radius: var(--radius-sm);
    border: 1px solid var(--field-border);
    background: var(--field);
    color: var(--text);
    padding: 6px 10px;
    min-height: 36px;
  }

  .list {
    container-type: inline-size;
  }

  table {
    width: 100%;
    border-collapse: collapse;
    font-size: 0.9rem;
  }

  th,
  td:nth-child(2) {
    white-space: nowrap;
  }

  th {
    text-align: left;
    font-weight: 600;
    color: var(--muted);
    font-size: 0.8rem;
    padding: 6px 8px;
    border-bottom: 1px solid var(--card-border);
  }

  td {
    padding: 8px;
    border-bottom: 1px solid var(--card-border);
    vertical-align: middle;
  }

  tr:last-child td {
    border-bottom: none;
  }

  .name {
    font-weight: 600;
  }

  .notice {
    margin: 0;
    color: var(--accent-ink);
  }

  .tiny {
    font-size: 0.72rem;
  }

  .block {
    display: block;
  }

  .dot {
    display: inline-block;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    margin-right: 6px;
    background: var(--muted);
  }

  .dot.on {
    background: var(--ok, #3fb37f);
  }

  .chip {
    min-height: 28px;
    padding: 2px 10px;
    border-radius: 999px;
    font-size: 0.8rem;
    white-space: nowrap;
  }

  .chip.on {
    color: var(--accent-ink);
    background: var(--accent-soft);
    border-color: transparent;
  }

  /* 좁으면 뒤쪽 칸부터 뺀다: 접속 시간, 마지막 접속 */
  @container (max-width: 540px) {
    th:nth-child(6),
    td:nth-child(6) {
      display: none;
    }
  }

  @container (max-width: 440px) {
    table {
      font-size: 0.82rem;
    }

    th,
    td {
      padding-inline: 4px;
    }

    th:nth-child(5),
    td:nth-child(5) {
      display: none;
    }
  }
</style>
