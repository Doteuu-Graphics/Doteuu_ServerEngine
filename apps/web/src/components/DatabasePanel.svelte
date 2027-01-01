<script lang="ts">
  // 관리 탭 › 데이터베이스: 이 서버(네트워크)의 DB 만들기, 설치된 모드·플러그인에서 연결할 수 있는 것 찾아 잇기
  import { api, ApiError, isModLoader, type DatabaseLinkServer, type DatabaseLinks, type DatabaseStatus, type FoundDatabaseLink, type InstanceSummary } from '../lib/api';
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
  let word = $derived(isModLoader(instance.software) ? '모드' : '플러그인');
  /** 바뀔 값을 펼쳐 본 것 */
  let looking = $state<string | null>(null);

  type Row = { id: string; name: string; servers: DatabaseLinkServer[]; found: FoundDatabaseLink | null };
  const on = (r: Row) => r.servers.some((s) => s.linked);
  // 잘 아는 것 가운데 이 서버에 있는 것과, 설정 파일에서 찾은 것
  let rows = $derived<Row[]>(
    links
      ? [
          ...links.plugins.filter((p) => p.servers.some((s) => s.present || s.installed || s.linked)).map((p) => ({ ...p, found: null })),
          ...links.found.map((f) => ({ id: f.id, name: f.name, servers: f.servers, found: f })),
        ]
      : [],
  );

  let active = $derived(['starting', 'running'].includes(instance.status));

  function describe(e: unknown): string {
    if (e instanceof ApiError && e.message.includes('start the server once')) return `${word}${word === '모드' ? '를' : '을'} 넣은 뒤 서버를 한 번 켜야 설정 파일이 생겨요.`;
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

  function toggle(r: Row, enabled: boolean) {
    looking = null;
    return run(
      () => api.setDatabaseLink(instanceId, r.id, enabled),
      enabled ? `${eul(r.name)} 연결했어요.${active ? ' 서버를 다시 시작하면 적용돼요.' : ''}` : `${r.name} 자동 연결을 껐어요. 설정 파일은 그대로예요.`,
    );
  }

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
    <p class="desc">권한·경제 같은 {word}{word === '모드' ? '가' : '이'} {links?.ownerKind === 'network' ? '네트워크의 모든 서버에서' : '이 서버에서'} 같은 데이터를 쓰게 해요</p>

    {#if !status || !links}
      <p class="muted small">불러오는 중…</p>
    {:else}
      {#if !status.installed}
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
      {/if}
      <h3>연결할 수 있는 {word}</h3>
      <p class="tiny muted">
        설치된 {word}{word === '모드' ? '와' : '과'} 설정 파일을 훑어 찾았어요. 켜 두면 서버를 시작할 때마다 접속 정보를 엔진이 맞춰요.
        지금까지 쌓인 데이터는 새 데이터베이스로 옮겨지지 않아요.
      </p>
      {#if !rows.length}
        <p class="small muted">데이터베이스에 연결할 수 있는 {word}{word === '모드' ? '를' : '을'} 찾지 못했어요. 새로 넣었다면 서버를 한 번 켠 뒤 다시 열어 주세요.</p>
      {/if}
      <ul>
        {#each rows as r (r.id)}
          {@const here = r.servers.filter((s) => s.present)}
          <li>
            <span class="grow">
              <strong>{r.name}</strong>
              <span class="small muted">
                {#if here.length === 0}설정 파일이 아직 없어요. 서버를 한 번 켜 주세요{:else}{here.map((s) => s.name).join(', ')}{#if r.found}{' · '}{r.found.file}{/if}{/if}
              </span>
            </span>
            {#if r.found && !on(r)}
              <button class="small" aria-expanded={looking === r.id} disabled={busy} onclick={() => (looking = looking === r.id ? null : r.id)}>
                {looking === r.id ? '닫기' : '연결…'}
              </button>
            {:else}
              <input
                type="checkbox"
                class="switch"
                aria-label="{r.name} 자동 연결"
                checked={on(r)}
                disabled={busy || !exists || (here.length === 0 && !on(r))}
                onchange={(e) => toggle(r, e.currentTarget.checked)}
              />
            {/if}
            {#if r.found && looking === r.id}
              <div class="look">
                <p class="small">{r.found.file}에서 이렇게 바꿔요.</p>
                <dl>
                  {#each r.found.changes as c (c.key)}
                    <dt>{c.key}</dt>
                    <dd>{#if c.to === null}엔진이 만든 비밀번호{:else}<s>{c.from || '비어 있음'}</s> → <b>{c.to}</b>{/if}</dd>
                  {/each}
                </dl>
                {#if !r.found.complete}
                  <p class="small warn">접속 정보 자리는 찾았지만, 데이터베이스를 쓰도록 켜는 항목은 알아보지 못했어요. 연결한 뒤 설정 파일에서 저장 방식을 직접 확인해 주세요.</p>
                {/if}
                <div><button class="primary" disabled={busy || !exists} onclick={() => toggle(r, true)}>이대로 연결</button>{#if !exists}<span class="small muted after">데이터베이스를 먼저 만들어 주세요</span>{/if}</div>
              </div>
            {/if}
          </li>
        {/each}
      </ul>
      {#if links.hints.length}
        <p class="tiny muted">
          데이터베이스를 지원하는 것 같지만 연결할 자리를 찾지 못했어요: {[...new Set(links.hints.map((h) => h.name))].join(', ')}.
          서버를 한 번 켜서 설정 파일이 생겼는지 보고, 없으면 접속 정보를 보고 직접 넣어 주세요.
        </p>
      {/if}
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
    flex-wrap: wrap;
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

  .grow span {
    overflow-wrap: anywhere;
  }

  .after {
    margin-left: 8px;
  }

  .look {
    flex-basis: 100%;
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 10px 12px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--separator);
  }

  dl {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: 4px 14px;
    margin: 0;
    font-size: 0.84rem;
  }

  dt {
    color: var(--muted);
  }

  dd {
    margin: 0;
  }

  dt,
  dd {
    overflow-wrap: anywhere;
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
