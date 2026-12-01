<script lang="ts">
  import { eul } from '../lib/josa';
  // 설정 › 데이터베이스: 엔진이 관리하는 MariaDB (설치·켜기·끄기, 관리자 계정, 서버별 DB, 표·SQL·덤프)
  import { askConfirm } from '../lib/confirm.svelte';
  import { api, ApiError, formatBytes, type DatabaseStatus, type DbCredentials, type QueryResult } from '../lib/api';
  import { copyText } from '../lib/clipboard';
  import { friendlyError } from '../lib/labels';
  import { store } from '../lib/store.svelte';

  let status = $state<DatabaseStatus | null>(null);
  let busy = $state(false);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);
  let taskId = $state<string | null>(null);
  let shown = $state<DbCredentials | null>(null);
  let open = $state<string | null>(null);
  let tables = $state<QueryResult | null>(null);
  let sql = $state('');
  let result = $state<QueryResult | null>(null);
  let dumps = $state<[string, number][]>([]);

  let task = $derived(taskId ? (store.tasks[taskId] ?? null) : null);
  const STEP: Record<string, string> = {
    resolve: '최신 장기 지원판 확인 중',
    download: '공식 파일 받는 중',
    verify: '받은 파일 검사 중',
    install: '설치 중',
    configure: '처음 설정 중',
  };

  function describe(e: unknown): string {
    return e instanceof ApiError ? `${friendlyError(e.code)} (${e.message})` : '요청을 처리하지 못했어요.';
  }

  async function load() {
    try {
      status = await api.databaseStatus();
    } catch (e) {
      error = describe(e);
    }
  }
  $effect(() => {
    void load();
  });

  $effect(() => {
    const t = task;
    if (!t || t.state === 'running') return;
    if (t.state === 'failed') error = `설치하지 못했어요. ${t.error ? `${friendlyError(t.error.code)} (${t.error.message})` : ''}`;
    else notice = `${eul(t.detail ?? 'MariaDB')} 설치하고 켰어요.`;
    taskId = null;
    void load();
  });

  async function run(job: () => Promise<unknown>, done?: string) {
    busy = true;
    error = null;
    notice = null;
    try {
      await job();
      if (done) notice = done;
      await load();
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }

  async function install() {
    const ok = await askConfirm({
      title: 'MariaDB를 설치할까요?',
      message: 'MariaDB 공식 배포판(약 110MB)을 받아 SHA-512로 검사한 뒤 설치해요. 이 PC 안에서만 접속을 받고, 엔진이 켜질 때 함께 켜져요.',
      confirmLabel: '설치',
    });
    if (!ok) return;
    error = null;
    try {
      const t = await api.installDatabase();
      store.tasks = { ...store.tasks, [t.id]: store.tasks[t.id] ?? t };
      taskId = t.id;
    } catch (e) {
      error = describe(e);
    }
  }

  async function reveal(db?: string) {
    try {
      shown = await api.databaseCredentials(db);
    } catch (e) {
      error = describe(e);
    }
  }

  async function openDb(db: string) {
    open = open === db ? null : db;
    tables = null;
    result = null;
    sql = '';
    if (!open) return;
    try {
      [tables, dumps] = await Promise.all([api.databaseTables(db), api.databaseDumps(db)]);
    } catch (e) {
      error = describe(e);
    }
  }

  async function runSql(db: string) {
    error = null;
    try {
      result = await api.databaseQuery(db, sql);
      tables = await api.databaseTables(db);
    } catch (e) {
      error = describe(e);
    }
  }

  async function restore(db: string, file: string) {
    const ok = await askConfirm({ title: `${file}로 되돌릴까요?`, message: '지금 내용은 먼저 덤프로 남겨요. 이 데이터베이스를 쓰는 서버는 멈춘 뒤에 되돌리는 게 안전해요.', confirmLabel: '되돌리기', danger: true });
    if (ok) await run(() => api.restoreDatabase(db, file), '되돌렸어요.');
  }

  async function drop(db: string) {
    const ok = await askConfirm({ title: `${eul(db)} 지울까요?`, message: '먼저 덤프를 남긴 뒤 데이터베이스와 계정을 지워요. 연결한 플러그인은 접속하지 못하게 돼요.', confirmLabel: '지우기', danger: true });
    if (ok) await run(() => api.dropDatabase(db), '지웠어요. 덤프는 database/dumps에 남아 있어요.');
  }

  async function resetPassword(db: string) {
    const ok = await askConfirm({ title: '비밀번호를 새로 만들까요?', message: '연결한 플러그인 설정은 서버를 다음에 시작할 때 새 비밀번호로 바뀌어요. 다른 도구에 넣어 둔 비밀번호는 직접 바꿔야 해요.', confirmLabel: '새로 만들기' });
    if (ok) await run(() => api.resetDatabasePassword(db), '새 비밀번호를 만들었어요.');
  }
</script>

<section class="panel">
  <h2>데이터베이스 (MariaDB)</h2>
  <p class="desc">네트워크·서버마다 데이터베이스를 따로 만들어 권한·경제 같은 플러그인이 같은 데이터를 쓰게 해요</p>

  {#if !status}
    <p class="muted small">불러오는 중…</p>
  {:else if !status.supported}
    <p class="muted small">이 컴퓨터용 MariaDB 공식 배포판이 없어요 (Windows·Linux x86_64만).</p>
  {:else if !status.installed}
    <div class="actions">
      <button class="primary" onclick={install} disabled={!!task}>{task ? `${STEP[task.step ?? ''] ?? '설치 중'}…` : 'MariaDB 설치'}</button>
    </div>
    {#if task?.progress?.total}<progress max={task.progress.total} value={task.progress.done}></progress>{/if}
  {:else}
    <div class="row">
      <span class="badge" class:running={status.running}>{status.running ? '실행 중' : '꺼짐'}</span>
      <span class="small muted">MariaDB {status.version} · {status.host}:{status.port}</span>
      <span class="grow"></span>
      {#if status.running}
        <button disabled={busy} onclick={() => run(() => api.stopDatabase(), '껐어요.')}>끄기</button>
      {:else}
        <button class="primary" disabled={busy} onclick={() => run(() => api.startDatabase(), '켰어요.')}>켜기</button>
      {/if}
    </div>
    <label class="check small">
      <input type="checkbox" checked={status.autoStart} onchange={(e) => run(() => api.setDatabaseAutoStart(e.currentTarget.checked))} />
      엔진이 켜질 때 함께 켜기
    </label>

    <div class="box">
      <strong class="small">다른 도구로 접속 (HeidiSQL·DBeaver·MySQL Workbench 등, 이 PC에서)</strong>
      <p class="small muted">
        종류 MariaDB(또는 MySQL), 호스트 <code>127.0.0.1</code>, 포트 <code>{status.port}</code>. 전체 관리는 관리자 계정
        <code>{status.adminUser}</code>, 서버별로는 아래 각 데이터베이스의 계정을 쓰세요. 다른 기기에서는 접속할 수 없어요.
      </p>
      <div class="actions">
        <button class="small-btn" onclick={() => reveal()}>관리자 비밀번호 보기</button>
      </div>
    </div>

    {#if shown}
      <div class="box creds">
        <div class="row"><strong class="small grow">{shown.database ?? '관리자 계정'}</strong><button class="small-btn" onclick={() => (shown = null)}>닫기</button></div>
        <dl>
          <dt>호스트</dt><dd><code>{shown.host}</code></dd>
          <dt>포트</dt><dd><code>{shown.port}</code></dd>
          {#if shown.database}<dt>데이터베이스</dt><dd><code>{shown.database}</code></dd>{/if}
          <dt>사용자</dt><dd><code>{shown.user}</code></dd>
          <dt>비밀번호</dt><dd><code>{shown.password}</code> <button class="small-btn" onclick={() => copyText(shown!.password)}>복사</button></dd>
          <dt>JDBC</dt><dd><code>{shown.jdbcUrl}</code> <button class="small-btn" onclick={() => copyText(shown!.jdbcUrl)}>복사</button></dd>
        </dl>
        <p class="tiny muted">비밀번호는 이 PC의 엔진 비밀 저장소에만 있어요. 화면을 공유할 때 조심하세요.</p>
      </div>
    {/if}

    <h3>데이터베이스</h3>
    {#if status.databases.length === 0}
      <p class="muted small">아직 없어요. 서버의 관리 탭 › 데이터베이스에서 만들 수 있어요.</p>
    {/if}
    <ul class="dbs">
      {#each status.databases as d (d.name)}
        <li>
          <div class="row">
            <button class="link grow" onclick={() => openDb(d.name)}>
              <code>{d.name}</code>
              <span class="small muted">{d.ownerKind === 'network' ? '네트워크' : '서버'} {d.ownerName || '(없어진 서버)'} · 표 {d.tables} · {formatBytes(d.sizeBytes)}</span>
            </button>
            <button class="small-btn" onclick={() => reveal(d.name)}>접속 정보</button>
          </div>
          {#if open === d.name}
            <div class="detail">
              {#if tables}
                <table>
                  <thead><tr><th>표</th><th>줄(대략)</th><th>크기</th></tr></thead>
                  <tbody>
                    {#each tables.rows as r (r[0])}<tr><td><code>{r[0]}</code></td><td>{r[1]}</td><td>{formatBytes(Number(r[2]) || 0)}</td></tr>{/each}
                  </tbody>
                </table>
              {/if}
              <label class="small" for={`sql-${d.name}`}>SQL 실행 (이 데이터베이스 계정으로, 결과 500줄까지)</label>
              <textarea id={`sql-${d.name}`} bind:value={sql} rows="3" spellcheck="false" placeholder="SELECT * FROM luckperms_players LIMIT 20"></textarea>
              <div class="actions">
                <button class="primary small-btn" disabled={!sql.trim()} onclick={() => runSql(d.name)}>실행</button>
                <button class="small-btn" disabled={busy} onclick={() => run(async () => { await api.dumpDatabase(d.name); dumps = await api.databaseDumps(d.name); }, '덤프를 남겼어요.')}>덤프 만들기</button>
                <button class="small-btn" disabled={busy} onclick={() => resetPassword(d.name)}>비밀번호 새로 만들기</button>
                <button class="small-btn danger-text" disabled={busy} onclick={() => drop(d.name)}>지우기</button>
              </div>
              {#if result}
                {#if result.columns.length}
                  <div class="scroll">
                    <table>
                      <thead><tr>{#each result.columns as c, i (i)}<th>{c}</th>{/each}</tr></thead>
                      <tbody>{#each result.rows as r, i (i)}<tr>{#each r as v, j (j)}<td>{v}</td>{/each}</tr>{/each}</tbody>
                    </table>
                  </div>
                  {#if result.truncated}<p class="tiny muted">500줄까지만 보여요.</p>{/if}
                {:else}
                  <p class="small ok">실행했어요.</p>
                {/if}
              {/if}
              {#if dumps.length}
                <p class="small">덤프 (database/dumps, 최근 10개)</p>
                <ul class="dumps">
                  {#each dumps as [file, size] (file)}
                    <li><code>{file}</code> <span class="tiny muted">{formatBytes(size)}</span> <button class="small-btn" onclick={() => restore(d.name, file)}>되돌리기</button></li>
                  {/each}
                </ul>
              {/if}
            </div>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}

  {#if error}<p class="problem small" role="alert">{error}</p>{:else if notice}<p class="ok small" role="status">{notice}</p>{/if}
</section>

<style>
  .panel {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .panel h2,
  h3,
  p {
    margin: 0;
  }

  h3 {
    font-size: 0.95rem;
    margin-top: 6px;
  }

  .row {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }

  .grow {
    flex: 1;
    min-width: 0;
  }

  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }

  .check {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .box {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 10px 12px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
  }

  dl {
    display: grid;
    grid-template-columns: max-content minmax(0, 1fr);
    gap: 4px 12px;
    margin: 0;
    font-size: 0.86rem;
  }

  dt {
    color: var(--muted);
  }

  dd {
    margin: 0;
    overflow-wrap: anywhere;
  }

  .dbs,
  .dumps {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .dbs > li {
    padding: 8px 10px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--border);
  }

  .link {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 8px;
    min-height: 0;
    padding: 0;
    border: 0;
    background: none;
    text-align: left;
    font-weight: 400;
  }

  .detail {
    display: flex;
    flex-direction: column;
    gap: 8px;
    margin-top: 8px;
  }

  textarea {
    font-family: var(--mono);
    font-size: 0.82rem;
    padding: 8px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--field-border);
    background: var(--field);
    color: var(--text);
  }

  .scroll {
    max-height: 320px;
    overflow: auto;
  }

  table {
    border-collapse: collapse;
    font-size: 0.8rem;
    width: 100%;
  }

  th,
  td {
    padding: 3px 8px;
    border-bottom: 1px solid var(--separator);
    text-align: left;
    white-space: nowrap;
  }

  progress {
    width: 100%;
  }

  .tiny {
    font-size: 0.75rem;
  }

  .problem {
    color: var(--danger);
  }

  .ok {
    color: var(--ok);
  }
</style>
