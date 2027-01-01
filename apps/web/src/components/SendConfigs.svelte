<script lang="ts">
  // 서버에 생긴 설정 파일을 비공개 저장소로 보낸다. 퍼블리셔가 읽고 고친다 (Core HOSTING.md H-008)
  import { api, ApiError, type InstanceSummary, type SentConfigs } from '../lib/api';
  import { friendlyError } from '../lib/labels';
  import PrivateFilesPanel from './PrivateFilesPanel.svelte';

  let { instance }: { instance: InstanceSummary } = $props();

  let repo = $state<string | null>(null);
  let sentAt = $state<string | null>(null);
  let loaded = $state(false);
  let setup = $state(false);
  let sending = $state(false);
  let result = $state<SentConfigs | null>(null);
  let error = $state<string | null>(null);

  const WHY: Record<string, string> = {
    secret: '비밀번호·토큰 같은 비밀값이 들어 있어요',
    engine: '서버 엔진이 맞추는 값이 들어 있어요',
    encoding: 'UTF-8 글자가 아니에요',
    large: '1MB보다 커요',
  };

  const describe = (e: unknown) => (e instanceof ApiError ? `${friendlyError(e.code)} (${e.message})` : '요청을 처리하지 못했어요.');
  const at = (s: string) => new Date(s).toLocaleString('ko-KR', { dateStyle: 'medium', timeStyle: 'short' });

  async function load(id: string) {
    try {
      const s = await api.configsState(id);
      if (id !== instance.id) return;
      repo = s.repo;
      sentAt = s.sentAt;
      loaded = true;
    } catch (e) {
      error = describe(e);
    }
  }

  $effect(() => {
    const id = instance.id;
    loaded = false;
    setup = false;
    result = null;
    error = null;
    void load(id);
  });

  async function send() {
    const id = instance.id;
    sending = true;
    error = null;
    result = null;
    try {
      const r = await api.sendConfigs(id);
      if (id !== instance.id) return;
      result = r;
      sentAt = r.sentAt;
    } catch (e) {
      error = describe(e);
    } finally {
      sending = false;
    }
  }
</script>

<div class="send">
  <h3>설정 파일 보내기</h3>
  <p class="desc small">
    모드·플러그인이 서버에 만든 설정 파일을 비공개 저장소에 올려요. 퍼블리셔의 "서버 설정"에서 읽고 고쳐 게시하면, 여기서 새 배포로 적용해요.
  </p>
  {#if loaded && !repo && !setup}
    <button class="small-btn" onclick={() => (setup = true)}>보낼 저장소 정하기</button>
  {:else if loaded && !repo}
    <PrivateFilesPanel onsaved={() => load(instance.id)} />
  {:else if loaded}
    <div class="row">
      <button class="small-btn" onclick={send} disabled={sending}>{sending ? '보내는 중…' : '설정 보내기'}</button>
      <span class="muted small">{sentAt ? `마지막으로 보냄 ${at(sentAt)}` : '아직 보내지 않았어요'} · {repo}</span>
    </div>
  {/if}
  {#if result}
    <p class="ok small" role="status">
      {#if result.changed + result.removed === 0}
        지난번과 같아서 새로 올린 것이 없어요. 설정 파일 {result.files}개가 저장소에 있어요.
      {:else}
        설정 파일 {result.files}개 중 바뀐 {result.changed}개를 보냈어요{result.removed ? `. 서버에서 없어진 ${result.removed}개는 저장소에서도 지웠어요` : ''}.
      {/if}
    </p>
    {#if result.left.length > 0}
      <details>
        <summary class="small">보내지 않은 파일 {result.left.length}개</summary>
        <ul>
          {#each result.left as f (f.path)}
            <li class="small"><code>{f.path}</code> <span class="muted">{WHY[f.reason] ?? f.reason}</span></li>
          {/each}
        </ul>
        <p class="muted small">이 파일들은 이 서버의 설정 파일 편집기에서 고치세요.</p>
      </details>
    {/if}
  {/if}
  {#if error}<p class="danger-text small" role="alert">{error}</p>{/if}
</div>

<style>
  .send {
    margin-top: 14px;
    padding-top: 12px;
    border-top: 1px solid var(--border);
  }
  h3 {
    margin: 0 0 2px;
    font-size: 0.95rem;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-wrap: wrap;
  }
  .ok {
    color: var(--ok);
  }
  ul {
    margin: 4px 0;
    padding-left: 18px;
  }
  li code {
    overflow-wrap: anywhere;
  }
  summary {
    cursor: pointer;
  }
</style>
