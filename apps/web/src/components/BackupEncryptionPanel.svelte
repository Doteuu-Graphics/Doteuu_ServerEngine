<script lang="ts">
  import { askConfirm } from '../lib/confirm.svelte';
  import { api, ApiError, type BackupEncryptionStatus } from '../lib/api';
  import { friendlyError } from '../lib/labels';

  let status = $state<BackupEncryptionStatus | null>(null);
  let mode = $state<'idle' | 'set' | 'verify'>('idle');
  let password = $state('');
  let confirm = $state('');
  let busy = $state(false);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);

  const when = new Intl.DateTimeFormat('ko-KR', { dateStyle: 'long', timeStyle: 'short' });

  let min = $derived(status?.minPasswordChars ?? 8);
  let problem = $derived(
    mode !== 'set'
      ? null
      : [...password].length < min
        ? `${min}자 이상으로 정해 주세요.`
        : password !== confirm
          ? '두 번 입력한 암호가 달라요.'
          : null,
  );

  $effect(() => {
    api
      .backupEncryption()
      .then((s) => (status = s))
      .catch((e) => (error = describe(e)));
  });

  function describe(e: unknown): string {
    return e instanceof ApiError ? `${friendlyError(e.code)} (${e.message})` : '요청을 처리하지 못했어요.';
  }

  function open(next: 'set' | 'verify') {
    mode = next;
    password = '';
    confirm = '';
    error = null;
    notice = null;
  }

  function close() {
    mode = 'idle';
    password = '';
    confirm = '';
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    error = null;
    notice = null;
    if (mode === 'set') {
      if (problem) return;
      if (
        status?.configured &&
        !(await askConfirm({
          title: '백업 암호를 바꿀까요?',
          message: '이미 암호화해 올린 백업은 이전 암호로만 풀 수 있어요. 이전 암호도 잊지 말고 보관해 주세요.',
          confirmLabel: '암호 바꾸기',
          danger: true,
        }))
      ) {
        return;
      }
      busy = true;
      try {
        status = await api.setBackupPassword(password);
        notice = '백업 암호를 정했어요. 이 암호는 저장되지 않으니 안전한 곳에 적어 두세요.';
        close();
      } catch (e) {
        error = describe(e);
      } finally {
        busy = false;
      }
    } else if (mode === 'verify') {
      busy = true;
      try {
        const { ok } = await api.verifyBackupPassword(password);
        notice = ok ? '맞는 암호예요.' : null;
        error = ok ? null : '지금 설정된 암호와 달라요.';
        if (ok) close();
      } catch (e) {
        error = describe(e);
      } finally {
        busy = false;
      }
    }
  }

  async function clear() {
    const ok = await askConfirm({
      title: '백업 암호를 지울까요?',
      message: '이 기기에 저장된 암호화 키를 지워요. 클라우드 백업을 올리려면 암호를 다시 정해야 하고, 이미 올린 백업은 그 암호로 계속 풀 수 있어요.',
      confirmLabel: '지우기',
      danger: true,
    });
    if (!ok) return;
    busy = true;
    error = null;
    notice = null;
    try {
      status = await api.clearBackupPassword();
      notice = '백업 암호를 지웠어요.';
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }
</script>

<section class="panel">
  <h2>백업 암호</h2>
  <p class="muted small">
    클라우드에 올리는 백업은 이 암호로 암호화해요. 백업에는 월드, 플레이어 XUID, 활동 로그가 들어 있어 기본으로 암호화해요.
  </p>
  <p class="warn small">
    암호는 어디에도 저장하지 않아요. <strong>잃어버리면 다른 기기에서 백업을 복원할 수 없어요.</strong>
    이 기기에는 자동 업로드를 위해 암호에서 만든 키만 운영체제 보호 저장소로 암호화해 둬요.
  </p>

  {#if status}
    <p class="small">
      {#if status.configured}
        <span class="ok">설정됨</span>{#if status.setAt}<span class="muted"> · {when.format(new Date(status.setAt))}</span>{/if}
      {:else}
        <span class="muted">아직 정하지 않았어요.</span>
      {/if}
    </p>
  {/if}

  {#if mode === 'idle'}
    <div class="actions">
      <button class="primary" onclick={() => open('set')} disabled={!status || busy}>
        {status?.configured ? '암호 바꾸기' : '암호 정하기'}
      </button>
      {#if status?.configured}
        <button onclick={() => open('verify')} disabled={busy}>암호 확인</button>
        <button class="danger-text" onclick={clear} disabled={busy}>지우기</button>
      {/if}
    </div>
  {:else}
    <form class="form" onsubmit={submit}>
      <label class="field">
        <span class="small">{mode === 'set' ? '새 암호' : '기억하는 암호'}</span>
        <input type="password" bind:value={password} autocomplete="new-password" disabled={busy} />
      </label>
      {#if mode === 'set'}
        <label class="field">
          <span class="small">한 번 더</span>
          <input type="password" bind:value={confirm} autocomplete="new-password" disabled={busy} />
        </label>
        {#if password && problem}<p class="problem small">{problem}</p>{/if}
      {/if}
      <div class="actions">
        <button class="primary" type="submit" disabled={busy || !password || (mode === 'set' && !!problem)}>
          {busy ? '처리하는 중…' : mode === 'set' ? '저장' : '확인'}
        </button>
        <button type="button" onclick={close} disabled={busy}>취소</button>
      </div>
    </form>
  {/if}

  {#if error}
    <p class="problem small" role="alert">{error}</p>
  {:else if notice}
    <p class="ok small" role="status">{notice}</p>
  {/if}
</section>

<style>
  .panel {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .panel h2 {
    margin: 0;
  }

  p {
    margin: 0;
  }

  .form {
    display: flex;
    flex-direction: column;
    gap: 8px;
    max-width: 360px;
  }

  .field {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  input {
    font: inherit;
    min-height: 36px;
    padding: 6px 10px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--field-border);
    background: var(--field);
    color: var(--text);
  }

  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 10px;
  }

  .ok {
    color: var(--ok);
  }

  .warn {
    color: var(--warn);
  }

  .problem {
    color: var(--danger);
  }

  @media (max-width: 720px) {
    input,
    .actions button {
      min-height: 44px;
    }

    .form {
      max-width: none;
    }
  }
</style>
