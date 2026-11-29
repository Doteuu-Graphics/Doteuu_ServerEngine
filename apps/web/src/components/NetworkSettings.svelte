<script lang="ts">
  import { api, ApiError, type NetworkSettings } from '../lib/api';
  import { friendlyError } from '../lib/labels';
  import { store } from '../lib/store.svelte';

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
    <p
      class="desc"
      title={`TCP/UDP, 외부·내부 같은 번호. 비공개 서버는 ${settings.localBlock.start}–${settings.localBlock.end}를 쓰므로 그 범위는 포워딩하지 마세요.`}
    >
      공유기에서 이 PC로 포워딩한 범위예요
    </p>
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
