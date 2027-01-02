<script lang="ts">
  import { eul } from '../lib/josa';
  // 배포 연결 (M7): 도트 퍼블리셔(또는 아무) 배포의 서버 명세로 플러그인·설정 파일을 맞춘다.
  // 명세: docs/specs/M7_MANIFEST.md
  import PrivateFilesPanel from './PrivateFilesPanel.svelte';
  import SendConfigs from './SendConfigs.svelte';
  import { askConfirm } from '../lib/confirm.svelte';
  import { api, ApiError, formatBytes, type DistServer, type InstanceSummary, type ManifestCheck } from '../lib/api';
  import { friendlyError } from '../lib/labels';
  import { formatDate } from '../lib/playerLabels';
  import { store } from '../lib/store.svelte';

  let { instance }: { instance: InstanceSummary } = $props();

  let link = $derived(instance.publisher ?? null);
  let editing = $state(false);
  let url = $state('');
  let servers = $state<DistServer[]>([]);
  let server = $state('');
  let channel = $state('');
  let target = $state('');
  let check = $state<ManifestCheck | null>(null);
  let allow = $state<Record<string, boolean>>({});
  let busy = $state(false);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);
  let taskId = $state<string | null>(null);
  let settled = new Set<string>();

  let task = $derived(taskId ? (store.tasks[taskId] ?? null) : null);
  let running = $derived(task?.state === 'running');
  let stopped = $derived(instance.status === 'stopped' || instance.status === 'crashed');
  let percent = $derived(
    task?.progress?.total ? Math.min(100, Math.floor((task.progress.done / task.progress.total) * 100)) : null,
  );
  const STEP: Record<string, string> = {
    resolve: '배포를 다시 확인하는 중',
    safetyBackup: '지금 상태를 먼저 백업하는 중',
    download: '파일을 받는 중',
    install: '서버 폴더에 넣는 중',
    register: '기록하는 중',
  };

  $effect(() => {
    void instance.id;
    editing = false;
    check = null;
    error = null;
    notice = null;
    taskId = null;
  });

  $effect(() => {
    const t = task;
    if (!t || t.state === 'running' || settled.has(t.id)) return;
    settled.add(t.id);
    if (t.state === 'succeeded') {
      notice = `${t.detail ? `배포 ${eul(t.detail)}` : '배포를'} 적용했어요. 적용 전 상태는 백업 메뉴에 "업데이트 전 자동 백업"으로, 바꾼 파일은 서버 옆 manifest-removed 폴더에 남겼어요(최근 5번 적용분).`;
      check = null;
    } else {
      error = `적용하지 못했어요. ${t.error ? `${friendlyError(t.error.code)} (${t.error.message})` : ''}`;
    }
  });

  function describe(e: unknown): string {
    return e instanceof ApiError ? `${friendlyError(e.code)} (${e.message})` : '요청을 처리하지 못했어요.';
  }

  async function run<T>(f: () => Promise<T>): Promise<T | undefined> {
    busy = true;
    error = null;
    try {
      return await f();
    } catch (e) {
      error = describe(e);
      return undefined;
    } finally {
      busy = false;
    }
  }

  // 네트워크 구성원이면 같은 이름의 대상을 먼저 고른다
  function suggestTarget(s: DistServer | undefined, c: string) {
    const ch = s?.channels.find((x) => x.id === c) ?? s?.channels[0];
    if (!ch || ch.targets.length === 0) return '';
    const want = instance.network?.role === 'proxy' ? 'proxy' : (instance.network?.key ?? '');
    return ch.targets.find((t) => t.id === want)?.id ?? ch.targets[0].id;
  }

  async function load() {
    const r = await run(() => api.inspectDistribution(url.trim()));
    if (!r) return;
    servers = r;
    server = r[0]?.id ?? '';
    channel = r[0]?.defaultChannel ?? r[0]?.channels[0]?.id ?? '';
    target = suggestTarget(r[0], channel);
  }

  let chosen = $derived(servers.find((s) => s.id === server));
  let chosenChannel = $derived(chosen?.channels.find((c) => c.id === channel));

  async function save() {
    const ok = await run(() =>
      api.setPublisher(instance.id, {
        distribution: url.trim(),
        server,
        channel: channel || undefined,
        target: target || undefined,
      }),
    );
    if (ok !== undefined || !error) {
      editing = false;
      await store.load();
    }
  }

  async function unlink() {
    if (!(await askConfirm({ title: '배포 연결을 끊을까요?', message: '서버 폴더의 파일은 그대로 둬요.', confirmLabel: '끊기' }))) return;
    await run(() => api.setPublisher(instance.id, null));
    check = null;
    await store.load();
  }

  async function runCheck() {
    notice = null;
    const r = await run(() => api.checkPublisher(instance.id));
    if (!r) return;
    check = r;
    allow = Object.fromEntries(r.unknownHosts.map((h) => [h, false]));
  }

  async function apply() {
    if (!check) return;
    const hosts = Object.entries(allow).filter(([, v]) => v).map(([h]) => h);
    if (
      !(await askConfirm({
        title: '배포를 적용할까요?',
        message: `파일 ${check.fetch.length}개를 받아 넣고 ${check.remove.length}개를 치워요. 적용 전에 자동으로 백업해요.`,
        confirmLabel: '적용',
      }))
    )
      return;
    const t = await run(() => api.applyPublisher(instance.id, hosts));
    if (t) taskId = t.id;
  }

  function startEdit() {
    url = link?.distribution ?? '';
    servers = [];
    editing = true;
  }
</script>

<section class="panel">
  <h2>배포 연결</h2>
  <p class="desc" title="받는 파일은 크기와 해시를 모두 확인하고, 처음 보는 주소는 허락을 받아요.">
    {instance.kind === 'java' ? '퍼블리셔가 게시한 배포대로 플러그인·설정 파일을 맞춰요' : '배포의 서버 명세대로 행동 팩·리소스 팩을 놓고 지금 월드에서 켜요'}
  </p>

  {#if link && !editing}
    <dl>
      <dt>배포</dt>
      <dd><code>{link.distribution}</code></dd>
      <dt>서버</dt>
      <dd>{link.server}{link.target ? ` · ${link.target}` : ''}{link.channel ? ` · 채널 ${link.channel}` : ''}</dd>
      <dt>적용한 버전</dt>
      <dd>{link.applied ? `${link.applied.version} (${formatDate(link.applied.at)})` : '아직 없음'}</dd>
    </dl>
    <div class="row">
      <button class="primary small-btn" onclick={runCheck} disabled={busy || running}>{busy ? '확인하는 중…' : '새 배포 확인'}</button>
      <button class="small-btn" onclick={startEdit} disabled={busy || running}>바꾸기</button>
      <button class="small-btn" onclick={unlink} disabled={busy || running}>연결 끊기</button>
    </div>
    {#if instance.kind === 'java'}<SendConfigs {instance} />{/if}
  {:else if !editing}
    <button class="small-btn" onclick={startEdit}>배포 연결하기</button>
  {/if}

  {#if editing}
    <div class="form">
      <label>
        <span class="small">배포 주소</span>
        <input type="url" bind:value={url} placeholder="https://example.github.io/dot-dist/distribution.json" />
      </label>
      <button class="small-btn" onclick={load} disabled={busy || !url.trim().startsWith('https://')}>불러오기</button>
      {#if servers.length > 0}
        <label>
          <span class="small">서버</span>
          <select bind:value={server} onchange={() => ((channel = chosen?.defaultChannel ?? chosen?.channels[0]?.id ?? ''), (target = suggestTarget(chosen, channel)))}>
            {#each servers as s}<option value={s.id}>{s.name} ({s.id})</option>{/each}
          </select>
        </label>
        {#if (chosen?.channels.length ?? 0) > 1}
          <label>
            <span class="small">채널</span>
            <select bind:value={channel} onchange={() => (target = suggestTarget(chosen, channel))}>
              {#each chosen?.channels ?? [] as c}<option value={c.id}>{c.name}</option>{/each}
            </select>
          </label>
        {/if}
        {#if (chosenChannel?.targets.length ?? 0) > 0}
          <label>
            <span class="small">이 서버는 네트워크의</span>
            <select bind:value={target}>
              {#each chosenChannel?.targets ?? [] as t}<option value={t.id}>{t.name} ({t.id}{t.role === 'proxy' ? ', 프록시' : ''})</option>{/each}
            </select>
          </label>
        {/if}
      {/if}
      <div class="row">
        <button class="primary small-btn" onclick={save} disabled={busy || !server}>연결</button>
        <button class="small-btn" onclick={() => (editing = false)}>취소</button>
      </div>
    </div>
  {/if}

  {#if check}
    <div class="check">
      <p class="small">
        <strong>배포 {check.manifestVersion || check.manifestId}</strong>
        {#if check.upToDate}— 이미 적용돼 있어요.{/if}
      </p>
      {#each check.warnings as w}<p class="warn small">{w}</p>{/each}
      {#if check.packs?.length}
        <p class="small">
          지금 월드에서 켤 팩 {check.packs.length}개:
          {#each check.packs as p, i}{i > 0 ? ', ' : ''}<code>{p.path}</code> ({p.kind === 'behavior' ? '행동' : '리소스'}){/each}
        </p>
      {/if}
      {#if check.requireClientPacks !== undefined}
        <p class="small muted">접속하는 플레이어의 리소스 팩 받기: {check.requireClientPacks ? '반드시 받아야 접속' : '고를 수 있음'}</p>
      {/if}
      {#each [['updated', '업데이트'], ['added', '새로 넣음'], ['repaired', '원래대로 맞춤'], ['removed', '치움']] as [kind, title]}
        {@const list = check.changes.filter((c) => c.kind === kind)}
        {#if list.length > 0}
          <p class="small change-head"><span class="chip-{kind}">{title}</span> {list.length}개</p>
          <ul>
            {#each list as c}
              <li class="small" title={c.path}>
                {c.name}
                {#if kind === 'updated'}<code>{c.from ?? '?'} → {c.to ?? '?'}</code>{:else if c.to || c.from}<code>{c.to ?? c.from}</code>{/if}
              </li>
            {/each}
          </ul>
        {/if}
      {/each}
      {#if check.changedAfterSending.length > 0}
        <div class="warn small" role="alert">
          퍼블리셔로 보낸 뒤 서버에서 바뀐 설정 파일이 있어요. 적용하면 배포의 내용으로 덮어써요. 서버의 내용을 살리려면 적용하지 말고 설정을 다시 보낸 뒤 퍼블리셔에서 맞추세요.
          <ul>{#each check.changedAfterSending as p (p)}<li><code>{p}</code></li>{/each}</ul>
        </div>
      {/if}
      {#if check.fetch.length > 0}
        <p class="muted small">받을 크기 {formatBytes(check.fetch.reduce((n, f) => n + f.size, 0))}</p>
      {/if}
      {#if check.remove.length > 0}
        <p class="muted small">
          바뀌거나 빠진 파일은 지우지 않고 서버 옆 manifest-removed 폴더로 옮겨요. 최근 {check.keptApplies}번 적용분만 남기고, 그보다 오래된 것은 지워요(적용 전 자동 백업은 백업 메뉴에 따로 있어요).
        </p>
      {/if}
      {#if check.leftChanged.length > 0}
        <p class="muted small">배포에서 빠졌지만 직접 고친 파일이라 그대로 둘 것: {check.leftChanged.join(', ')}</p>
      {/if}
      <p class="muted small">그대로인 파일 {check.keep}개</p>
      {#if check.privateRepos.length > 0}
        <div class="hosts">
          <p class="warn small">비공개 저장소에 있는 파일이 있어요. 그 저장소를 읽을 수 있는 토큰을 넣으면 적용할 수 있어요.</p>
          <PrivateFilesPanel want={check.privateRepos[0]} onsaved={runCheck} />
        </div>
      {/if}
      {#if check.unknownHosts.length > 0}
        <div class="hosts">
          <p class="small">처음 보는 곳에서 파일을 받아요. 믿을 수 있는 곳만 허락하세요.</p>
          {#each check.unknownHosts as h}
            <label class="small"><input type="checkbox" bind:checked={allow[h]} /> <code>{h}</code></label>
          {/each}
        </div>
      {/if}
      {#if !check.upToDate}
        {#if !stopped}<p class="warn small">서버를 멈춘 뒤에 적용할 수 있어요.</p>{/if}
        <button
          class="primary small-btn"
          onclick={apply}
          disabled={busy || running || !stopped || check.privateRepos.length > 0 || check.unknownHosts.some((h) => !allow[h])}
        >적용</button>
      {/if}
    </div>
  {/if}

  {#if running && task}
    <p class="small">{STEP[task.step ?? ''] ?? '적용하는 중'}{percent !== null ? ` ${percent}%` : ''}</p>
  {/if}
  {#if notice}<p class="ok small" role="status">{notice}</p>{/if}
  {#if error}<p class="danger-text small" role="alert">{error}</p>{/if}
</section>

<style>
  dl {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: 4px 14px;
    margin: 0 0 10px;
    font-size: 0.88rem;
  }
  dt {
    color: var(--muted);
  }
  dd {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .row {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
  }
  .form {
    display: flex;
    flex-direction: column;
    gap: 10px;
    max-width: 560px;
  }
  .form label {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .form input,
  .form select {
    padding: 8px 10px;
    border-radius: var(--radius-sm);
  }
  .check {
    margin-top: 12px;
    padding: 12px 14px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
  }
  .check p {
    margin: 4px 0;
  }
  ul {
    margin: 2px 0 8px;
    padding-left: 18px;
  }
  ul code {
    margin-left: 6px;
  }
  .change-head {
    font-weight: 600;
  }
  .change-head span {
    padding: 1px 8px;
    border-radius: 99px;
    background: var(--surface-3, var(--surface-2));
  }
  .chip-updated {
    color: var(--accent);
  }
  .chip-removed {
    color: var(--warn);
  }
  .hosts {
    margin: 8px 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .warn {
    color: var(--warn);
  }
  .ok {
    color: var(--ok);
  }
</style>
