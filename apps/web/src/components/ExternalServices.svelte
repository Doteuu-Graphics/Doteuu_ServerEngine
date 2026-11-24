<script lang="ts">
  import { askConfirm } from '../lib/confirm.svelte';
  import { api, ApiError, type SkinProvider } from '../lib/api';
  import { friendlyError } from '../lib/labels';

  const PROVIDERS: { id: SkinProvider; label: string; destination?: string; help: string }[] = [
    { id: 'none', label: '사용 안 함', help: '외부로 아무것도 보내지 않아요. 직접 올린 스킨과 이름으로 만든 얼굴만 보여 줘요.' },
    {
      id: 'geyser',
      label: 'GeyserMC',
      destination: 'GeyserMC(api.geysermc.org)',
      help: 'Geyser로 자바 서버에 접속한 적 있는 플레이어의 스킨을 찾아요.',
    },
    {
      id: 'mcApi',
      label: 'mc-api.io',
      destination: 'mc-api.io',
      help: 'Interwebmedia GmbH가 운영하는 비공식 서비스예요. 개인정보 처리 방침을 찾지 못해 요청한 XUID의 보관 여부를 확인할 수 없어요.',
    },
  ];

  let provider = $state<SkinProvider | null>(null);
  let saving = $state(false);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);

  $effect(() => {
    api
      .skinSettings()
      .then((s) => (provider = s.provider))
      .catch((e) => (error = describe(e)));
  });

  function describe(e: unknown): string {
    return e instanceof ApiError ? friendlyError(e.code) : '설정을 처리하지 못했어요.';
  }

  async function choose(next: SkinProvider, event: Event) {
    const previous = provider;
    if (next === previous || saving) return;
    const target = PROVIDERS.find((p) => p.id === next);
    if (
      target?.destination &&
      !(await askConfirm({
        title: `${target.destination}에서 스킨을 조회할까요?`,
        message: `플레이어 화면을 열 때 이 서버에 접속했던 플레이어의 XUID가 ${target.destination}로 전송돼요.`,
        confirmLabel: '조회 켜기',
      }))
    ) {
      // 값이 그대로라 화면이 다시 그려지지 않으므로 브라우저가 옮긴 선택을 되돌린다
      const group = (event.currentTarget as HTMLInputElement).closest('[role="radiogroup"]');
      const before = group?.querySelector<HTMLInputElement>(`input[value="${previous}"]`);
      if (before) before.checked = true;
      return;
    }
    saving = true;
    error = null;
    notice = null;
    provider = next;
    try {
      provider = (await api.updateSkinSettings({ provider: next })).provider;
      notice =
        next === 'none'
          ? '외부 스킨 조회를 끄고 받아 둔 스킨을 지웠어요.'
          : `${target?.label}에서 스킨을 불러와요. 이전에 받은 외부 스킨은 지웠어요.`;
    } catch (e) {
      provider = previous;
      error = describe(e);
    } finally {
      saving = false;
    }
  }
</script>

<section class="panel">
  <h2>플레이어 스킨 자동 조회</h2>
  {#if error}<div class="banner danger" role="alert">{error}</div>{/if}
  {#if notice}<p class="ok small" role="status">{notice}</p>{/if}

  <div class="options" role="radiogroup" aria-label="스킨 조회 서비스">
    {#each PROVIDERS as option (option.id)}
      <label class:on={provider === option.id}>
        <input
          type="radio"
          name="skin-provider"
          value={option.id}
          checked={provider === option.id}
          disabled={provider === null || saving}
          onchange={(e) => choose(option.id, e)}
        />
        <span>
          <strong>{option.label}</strong>
          <span class="muted small">{option.help}</span>
        </span>
      </label>
    {/each}
  </div>

  <ul class="muted small">
    <li>서비스를 켜면 플레이어의 <strong>XUID</strong>가 선택한 제3자 서비스로 전송되고, 스킨 이미지는 textures.minecraft.net에서 받아요.</li>
    <li>서비스가 모르는 플레이어는 이름으로 만든 얼굴을 보여 줘요.</li>
    <li>끄거나 바꾸면 받아 둔 외부 스킨을 지워요. 직접 올린 스킨은 그대로 남아요.</li>
  </ul>
</section>

<style>
  .banner {
    margin: 0 0 8px;
  }

  .ok {
    margin-bottom: 8px;
    padding: 8px 12px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
    color: var(--ok);
  }

  .options {
    display: grid;
    gap: 6px;
  }

  label {
    display: flex;
    align-items: flex-start;
    gap: 10px;
    min-height: 44px;
    padding: 10px 12px;
    border: 1px solid transparent;
    background: var(--surface-2);
    border-radius: var(--radius-sm);
    cursor: pointer;
  }

  label.on {
    background: var(--accent-soft);
  }

  label > span {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }

  input {
    width: 18px;
    height: 18px;
    margin: 2px 0 0;
    flex: none;
    accent-color: var(--accent);
  }

  ul {
    display: grid;
    gap: 4px;
    margin: 10px 0 0;
    padding-left: 18px;
  }
</style>
