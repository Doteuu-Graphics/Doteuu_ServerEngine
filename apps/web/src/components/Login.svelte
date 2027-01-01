<script lang="ts">
  // 다른 기기의 브라우저로 들어왔을 때의 로그인 화면
  import { onDestroy } from 'svelte';
  import { ApiError, login } from '../lib/api';
  import Wordmark from './Wordmark.svelte';

  let password = $state('');
  let remember = $state(true);
  let busy = $state(false);
  let error = $state<string | null>(null);
  let wait = $state(0);

  const timer = setInterval(() => {
    if (wait > 0) wait -= 1;
  }, 1000);
  onDestroy(() => clearInterval(timer));

  let waitText = $derived(wait >= 60 ? `${Math.ceil(wait / 60)}분` : `${wait}초`);
  /** Tailscale(100.64/10)은 그 자체로 암호화한다 */
  let plain = location.protocol === 'http:' && !/^100\.(6[4-9]|[7-9]\d|1[01]\d|12[0-7])\./.test(location.hostname);

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (busy || wait > 0 || !password) return;
    busy = true;
    error = null;
    try {
      await login(password, remember);
    } catch (e) {
      if (e instanceof ApiError && e.code === 'too_many_attempts') wait = e.retryAfterSecs ?? 60;
      else if (e instanceof ApiError && e.code === 'wrong_password') error = '비밀번호가 맞지 않아요.';
      else error = '엔진에 연결하지 못했어요. 같은 네트워크인지 확인해 주세요.';
      password = '';
    } finally {
      busy = false;
    }
  }
</script>

<main>
  <form class="card glass" onsubmit={submit}>
    <div class="logo"><Wordmark height={30} /></div>
    <h1>관리자 로그인</h1>
    <p class="muted small">서버 PC의 설정 → 원격 접속에서 정한 비밀번호를 넣어 주세요.</p>
    <!-- 비밀번호 관리자가 알아보도록 이름 칸을 둔다 -->
    <input class="hidden" type="text" name="username" value="admin" autocomplete="username" readonly tabindex="-1" aria-hidden="true" />
    <label>
      <span class="small">비밀번호</span>
      <!-- svelte-ignore a11y_autofocus -->
      <input type="password" name="password" autocomplete="current-password" bind:value={password} disabled={busy || wait > 0} autofocus required />
    </label>
    <label class="check">
      <input type="checkbox" bind:checked={remember} />
      <span>이 기기에서 로그인 유지 <span class="muted small">(30일)</span></span>
    </label>
    {#if wait > 0}
      <p class="danger-text small" role="alert">여러 번 틀려서 잠깐 막았어요. {waitText} 뒤에 다시 해 주세요.</p>
    {:else if error}
      <p class="danger-text small" role="alert">{error}</p>
    {/if}
    <button class="primary" type="submit" disabled={busy || wait > 0 || !password}>{busy ? '확인 중…' : '로그인'}</button>
    {#if plain}
      <p class="muted small">이 연결은 암호화되지 않아요. 집 와이파이나 Tailscale처럼 믿을 수 있는 네트워크에서만 로그인하세요.</p>
    {/if}
  </form>
</main>

<style>
  main {
    min-height: 100%;
    display: grid;
    place-items: center;
    padding: 20px;
  }
  .card {
    width: min(380px, 100%);
    display: flex;
    flex-direction: column;
    gap: 14px;
    padding: 28px 24px;
    border-radius: var(--radius);
  }
  .logo {
    color: var(--text);
  }
  h1 {
    margin: 4px 0 0;
    font-size: 1.3rem;
  }
  p {
    margin: 0;
  }
  label:not(.check) {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  /* 휴대폰에서 글자 칸을 누를 때 화면이 확대되지 않게 */
  input[type='password'] {
    font: inherit;
    padding: 6px 10px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--field-border);
    background: var(--field);
    color: var(--text);
    font-size: 16px;
    min-height: 44px;
  }
  .check {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  button {
    min-height: 44px;
  }
  .hidden {
    position: absolute;
    width: 1px;
    height: 1px;
    opacity: 0;
    pointer-events: none;
  }
</style>
