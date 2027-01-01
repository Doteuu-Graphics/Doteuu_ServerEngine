<script lang="ts">
  // 비공개 배포 파일: 퍼블리셔가 비공개 GitHub 저장소에 올린 서버 파일을 토큰으로 받고, 설정 파일을 보낸다
  import { onMount } from 'svelte';
  import { api, ApiError } from '../lib/api';
  import { askConfirm } from '../lib/confirm.svelte';
  import { friendlyError } from '../lib/labels';

  let { want = '', onsaved }: { want?: string; onsaved?: () => void } = $props();

  let saved = $state<string | null>(null);
  let loaded = $state(false);
  let repo = $state('');
  let token = $state('');
  let busy = $state(false);
  let error = $state<string | null>(null);

  onMount(async () => {
    await run(async () => {
      saved = (await api.privateFiles()).repo;
      repo = want || saved || '';
      loaded = true;
    });
  });

  async function run(f: () => Promise<void>) {
    busy = true;
    error = null;
    try {
      await f();
    } catch (e) {
      error = e instanceof ApiError ? `${friendlyError(e.code)} (${e.message})` : '요청을 처리하지 못했어요.';
    } finally {
      busy = false;
    }
  }

  const save = () =>
    run(async () => {
      saved = (await api.setPrivateFiles(repo.trim(), token.trim())).repo;
      token = '';
      onsaved?.();
    });

  async function clear() {
    const ok = await askConfirm({
      title: '토큰을 지울까요?',
      message: '이미 받은 파일은 그대로예요. 비공개 파일이 바뀐 새 배포는 토큰을 다시 넣을 때까지 적용할 수 없어요.',
      confirmLabel: '지우기',
    });
    if (ok) await run(async () => void (saved = (await api.setPrivateFiles('')).repo));
  }
</script>

<div class="private">
  {#if saved}
    <p class="small"><strong>{saved}</strong>에서 비공개 파일을 받을 수 있어요.</p>
  {/if}
  <details open={!saved || (want !== '' && want !== saved)}>
    <summary class="small">{saved ? '저장소나 토큰 바꾸기' : '토큰 넣기'}</summary>
    <form
      onsubmit={(e) => {
        e.preventDefault();
        void save();
      }}
    >
      <label>
        <span class="small">비공개 저장소</span>
        <input bind:value={repo} placeholder="계정/저장소" autocomplete="off" disabled={busy} />
      </label>
      <label>
        <span class="small">토큰</span>
        <input type="password" bind:value={token} placeholder="github_pat_…" autocomplete="off" disabled={busy} />
      </label>
      <p class="muted small">
        GitHub의 Settings › Developer settings › Fine-grained tokens에서 만들어요. Repository access는 이 저장소 하나만, 권한은 Contents를 Read-only로
        고르세요. 서버의 설정 파일을 퍼블리셔로 보내려면 Read and write로 고르세요. 토큰은 이 PC에 암호화해 두고 GitHub로만 보내요.
      </p>
      <div class="row">
        <button class="primary small-btn" disabled={busy || !loaded || !repo.trim() || !token.trim()}>{busy ? '확인하는 중…' : '확인하고 저장'}</button>
        {#if saved}<button type="button" class="small-btn" onclick={clear} disabled={busy}>토큰 지우기</button>{/if}
      </div>
    </form>
  </details>
  {#if error}<p class="danger-text small" role="alert">{error}</p>{/if}
</div>

<style>
  form {
    display: flex;
    flex-direction: column;
    gap: 10px;
    max-width: 560px;
    margin-top: 8px;
  }
  label {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  input {
    padding: 8px 10px;
    border-radius: var(--radius-sm);
  }
  p {
    margin: 4px 0;
  }
  summary {
    cursor: pointer;
  }
  .row {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
  }
</style>
