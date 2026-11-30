<script lang="ts">
  import { api, ApiError, type ExternalStatus, type NetworkSettings } from '../lib/api';
  import { friendlyError } from '../lib/labels';
  import { href } from '../lib/router.svelte';
  import { store } from '../lib/store.svelte';

  /** 서버마다 지금 쓰는 포트 */
  let ports = $state<Record<string, ExternalStatus | null>>({});

  async function loadPorts() {
    const next: Record<string, ExternalStatus | null> = {};
    await Promise.all(
      store.instances.map(async (i) => {
        next[i.id] = await api.externalStatus(i.id).catch(() => null);
      }),
    );
    ports = next;
  }

  let settings = $state<NetworkSettings | null>(null);
  let start = $state(0);
  let end = $state(0);
  let forwarded = $state(false);
  let saving = $state(false);
  let saved = $state(false);
  let error = $state<string | null>(null);

  function message(e: unknown): string {
    return e instanceof ApiError ? `${friendlyError(e.code)} (${e.message})` : '요청을 처리하지 못했어요.';
  }

  function fill(n: NetworkSettings) {
    settings = n;
    start = n.portBlock.start;
    end = n.portBlock.end;
    forwarded = n.blockForwarded;
  }

  api.networkSettings().then(fill).catch((e) => (error = message(e)));
  $effect(() => {
    void store.instances.length;
    void loadPorts();
  });

  async function save() {
    saving = true;
    saved = false;
    error = null;
    try {
      fill(
        await api.updateNetworkSettings({
          portBlockStart: Number(start),
          portBlockEnd: Number(end),
          blockForwarded: forwarded,
        }),
      );
      // 묶음이 바뀌면 이전 진단 결과는 맞지 않는다
      store.diagnosis = null;
      saved = true;
      void loadPorts();
    } catch (e) {
      error = message(e);
    } finally {
      saving = false;
    }
  }
</script>

<section class="panel">
  <h2>포트 묶음</h2>
  {#if error}
    <div class="banner danger" role="alert">{error}</div>
  {/if}

  {#if settings}
    <p class="desc">서버마다 포트를 하나씩 자동으로 나눠 줘요. 공개 여부에 따라 쓰는 범위가 달라요.</p>
    <div class="blocks">
      <div class="block public">
        <strong>공개 서버</strong>
        <code>{settings.portBlock.start}–{settings.portBlock.end}</code>
        <span class="small muted">인터넷에서 친구가 접속하는 서버. 공유기에서 이 범위를 이 PC로 포워딩해요(TCP·UDP, 외부·내부 같은 번호).</span>
      </div>
      <div class="block private">
        <strong>비공개 서버</strong>
        <code>{settings.localBlock.start}–{settings.localBlock.end}</code>
        <span class="small muted">이 PC와 같은 와이파이에서만 접속. 이 범위는 포워딩하지 마세요.</span>
      </div>
    </div>
    <p class="small muted">비공개 서버를 공개로 바꾸면 공개 범위 안의 빈 포트로 옮겨요. 친구에게 알려 준 포트도 바뀌어요.</p>
    <form onsubmit={(e) => { e.preventDefault(); save(); }}>
      <div class="row">
        <label>
          <span class="small">시작 포트</span>
          <input type="number" min="1024" max="65535" bind:value={start} required />
        </label>
        <label>
          <span class="small">끝 포트</span>
          <input type="number" min="1024" max="65535" bind:value={end} required />
        </label>
      </div>
      <label class="check">
        <input type="checkbox" bind:checked={forwarded} />
        <span>공유기에 이 범위를 이 PC로 포워딩했어요</span>
      </label>
      <div class="actions">
        <button class="primary" type="submit" disabled={saving}>{saving ? '저장 중…' : '저장'}</button>
        {#if saved}<span class="small ok" role="status">저장했어요</span>{/if}
      </div>
    </form>
  {:else if !error}
    <p class="muted small">불러오는 중…</p>
  {/if}

  {#if settings && store.instances.length > 0}
    <h3>서버별 포트</h3>
    <ul class="ports">
      {#each store.instances as i (i.id)}
        {@const p = ports[i.id]}
        <li>
          <a href={href.server(i.id, 'overview')}>{i.name}</a>
          <span class="small muted">{i.kind === 'java' ? '자바' : '베드락'}</span>
          <code>{p?.port ?? '—'}</code>
          {#if p}
            <span class="badge" class:running={p.exposed}>{p.exposed ? '공개' : '비공개'}</span>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}
</section>

<style>
  form {
    display: flex;
    flex-direction: column;
    gap: 12px;
    margin-top: 12px;
  }

  .row {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 180px));
    gap: 10px;
  }

  label:not(.check) {
    display: flex;
    flex-direction: column;
    gap: 3px;
    min-width: 0;
  }

  input[type='number'] {
    font: inherit;
    width: 100%;
    padding: 6px 10px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--field-border);
    background: var(--field);
    color: var(--text);
  }

  .check {
    display: flex;
    align-items: baseline;
    gap: 8px;
    font-size: 0.9rem;
  }

  .actions {
    display: flex;
    align-items: center;
    gap: 10px;
  }

  .ok {
    color: var(--ok);
  }

  .blocks {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(220px, 1fr));
    gap: 10px;
    margin: 10px 0 6px;
  }

  .block {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 10px 12px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
    border-left: 3px solid var(--muted);
  }

  .block.public {
    border-left-color: var(--accent);
  }

  .block code {
    font-size: 1rem;
    font-weight: 600;
  }

  h3 {
    margin: 18px 0 6px;
    font-size: 0.95rem;
  }

  .ports {
    list-style: none;
    margin: 0;
    padding: 0;
  }

  .ports li {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto 70px 64px;
    align-items: center;
    gap: 10px;
    padding: 7px 0;
    border-top: 1px solid var(--separator);
  }

  .ports a {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--text);
  }

  .ports code {
    text-align: right;
  }

  @media (max-width: 720px) {
    .row {
      grid-template-columns: repeat(2, minmax(0, 1fr));
    }

    input[type='number'],
    button {
      min-height: 44px;
    }
  }
</style>
