<script lang="ts">
  // 관리 탭 › 데이터베이스: 이 서버(네트워크)의 DB 만들기, 플러그인 자동 연결
  import { api, ApiError, type DatabaseLinks, type DatabaseStatus, type InstanceSummary } from '../lib/api';
  import { eul, eulOf } from '../lib/josa';
  import { friendlyError } from '../lib/labels';
  import { href } from '../lib/router.svelte';

  let { instance }: { instance: InstanceSummary } = $props();

  let status = $state<DatabaseStatus | null>(null);
  let links = $state<DatabaseLinks | null>(null);
  let busy = $state(false);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);
  let instanceId = $derived(instance.id);
  let exists = $derived(!!status && !!links && status.databases.some((d) => d.name === links!.database));
  let active = $derived(['starting', 'running'].includes(instance.status));

  function describe(e: unknown): string {
    if (e instanceof ApiError && e.message.includes('start the server once')) return '플러그인을 넣은 뒤 서버를 한 번 켜야 설정 파일이 생겨요.';
    return e instanceof ApiError ? `${friendlyError(e.code)} (${e.message})` : '요청을 처리하지 못했어요.';
  }

  async function load() {
    try {
      [status, links] = await Promise.all([api.databaseStatus(), api.databaseLinks(instanceId)]);
    } catch (e) {
      error = describe(e);
    }
  }
  $effect(() => {
    void instanceId;
    void load();
  });

  async function run(job: () => Promise<unknown>, done: string) {
    busy = true;
    error = null;
    notice = null;
    try {
      await job();
      notice = done;
      await load();
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }
</script>

{#if instance.kind === 'java'}
  <section class="panel">
    <h2>데이터베이스</h2>
    <p class="desc">권한·경제 같은 플러그인이 {links?.ownerKind === 'network' ? '네트워크의 모든 서버에서' : '이 서버에서'} 같은 데이터를 쓰게 해요</p>

    {#if !status || !links}
      <p class="muted small">불러오는 중…</p>
    {:else if !status.installed}
      <p class="small">먼저 <a href={href.settings('database')}>설정 › 데이터베이스</a>에서 MariaDB를 설치하세요.</p>
    {:else if !status.running}
      <p class="small warn">데이터베이스가 꺼져 있어요. <a href={href.settings('database')}>설정 › 데이터베이스</a>에서 켜 주세요.</p>
    {:else if !exists}
      <p class="small">
        {links.ownerKind === 'network' ? `네트워크 "${links.ownerName}"` : '이 서버'}의 데이터베이스 <code>{links.database}</code>{eulOf(links.database)} 만들어요.
        계정과 비밀번호는 엔진이 만들어 보관해요.
      </p>
      <div><button class="primary" disabled={busy} onclick={() => run(() => api.createServerDatabase(instanceId), '데이터베이스를 만들었어요.')}>데이터베이스 만들기</button></div>
    {:else}
      <p class="small">
        <code>{links.database}</code> · 127.0.0.1:{status.port}
        <a class="small" href={href.settings('database')}>접속 정보·관리</a>
      </p>
      <h3>플러그인 자동 연결</h3>
      <p class="tiny muted">켜 두면 서버를 시작할 때마다 플러그인 설정의 DB 항목을 엔진이 맞춰요. 목록에 없는 플러그인은 접속 정보를 보고 직접 넣으세요.</p>
      <ul>
        {#each links.plugins as p (p.id)}
          {@const here = p.servers.filter((s) => s.present)}
          {@const linked = p.servers.some((s) => s.linked)}
          <li>
            <span class="grow">
              <strong>{p.name}</strong>
              <span class="small muted">
                {#if here.length === 0}설정 파일 없음 (플러그인을 넣고 서버를 한 번 켜 주세요){:else}{here.map((s) => s.name).join(', ')}{/if}
              </span>
            </span>
            <input
              type="checkbox"
              class="switch"
              aria-label="{p.name} 자동 연결"
              checked={linked}
              disabled={busy || (here.length === 0 && !linked)}
              onchange={(e) =>
                run(
                  () => api.setDatabaseLink(instanceId, p.id, e.currentTarget.checked),
                  e.currentTarget.checked ? `${eul(p.name)} 연결했어요.${active ? ' 서버를 다시 시작하면 적용돼요.' : ''}` : `${p.name} 자동 연결을 껐어요. 설정 파일은 그대로예요.`,
                )}
            />
          </li>
        {/each}
      </ul>
    {/if}
    {#if error}<p class="problem small" role="alert">{error}</p>{:else if notice}<p class="ok small" role="status">{notice}</p>{/if}
  </section>
{/if}

<style>
  .panel {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .panel h2,
  h3,
  p {
    margin: 0;
  }

  h3 {
    font-size: 0.92rem;
  }

  ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }

  li {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 0;
    border-top: 1px solid var(--separator);
  }

  .grow {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }

  .tiny {
    font-size: 0.75rem;
  }

  .warn {
    color: var(--warn);
  }

  .problem {
    color: var(--danger);
  }

  .ok {
    color: var(--ok);
  }
</style>
