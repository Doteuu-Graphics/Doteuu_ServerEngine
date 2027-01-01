<script lang="ts">
  import { formatBytes, type InstanceStatus } from '../lib/api';
  import { KIND_LABEL, statusText } from '../lib/labels';
  import { href } from '../lib/router.svelte';
  import { store } from '../lib/store.svelte';
  import Icon from './Icon.svelte';
  import PixelIcon from './PixelIcon.svelte';
  import QuickAction from './QuickAction.svelte';

  const MAX_ROWS = 6;
  const ORDER: Record<InstanceStatus, number> = {
    crashed: 0,
    starting: 1,
    running: 1,
    stopping: 1,
    stopped: 2,
  };

  let error = $state<string | null>(null);

  let total = $derived(store.instances.length);
  let running = $derived(store.instances.filter((i) => i.status === 'running').length);
  let crashed = $derived(store.instances.filter((i) => i.status === 'crashed').length);
  let rows = $derived(
    [...store.instances].sort((a, b) => ORDER[a.status] - ORDER[b.status]).slice(0, MAX_ROWS),
  );
</script>

<section class="dashboard">
  <h1>대시보드</h1>

  {#if error}
    <div class="banner danger" role="alert">{error}</div>
  {/if}

  {#if store.info === null}
    {#if !store.error}<p class="muted">엔진에 연결하는 중…</p>{/if}
  {:else}
    <div class="tiles">
      <div class="tile">
        <p class="muted small label"><PixelIcon name="block" size={16} />실행 중인 서버</p>
        <p class="value">{running}<span class="muted unit"> / {total}</span></p>
      </div>
      <div class="tile" class:alert={crashed > 0}>
        <p class="muted small label"><PixelIcon name="heart" size={16} />문제 있는 서버</p>
        <p class="value">{crashed}</p>
      </div>
      <div class="tile">
        <p class="muted small label"><PixelIcon name="chip" size={16} />{store.info?.remoteUser ? '서버 PC' : '이 기기'} CPU</p>
        <p class="value">{store.host ? `${store.host.cpuPercent.toFixed(0)}%` : '측정 중'}</p>
      </div>
      <div class="tile">
        <p class="muted small label"><PixelIcon name="chest" size={16} />{store.info?.remoteUser ? '서버 PC' : '이 기기'} 메모리</p>
        <p class="value">
          {#if store.host}
            {formatBytes(store.host.memoryUsedBytes)}<span class="muted unit"> / {formatBytes(store.host.memoryTotalBytes)}</span>
          {:else}
            측정 중
          {/if}
        </p>
      </div>
    </div>

    {#if total === 0}
      <section class="panel empty">
        <PixelIcon name="pickaxe" size={48} />
        <h2>아직 서버가 없어요</h2>
        <p class="muted small">자바(Paper·네트워크)나 베드락 서버를 공식 파일로 받아 몇 분 안에 띄울 수 있어요.</p>
        <a class="button primary" href={href.create}><Icon name="plus" /> 첫 서버 만들기</a>
      </section>
    {:else}
      <section class="panel">
        <div class="head">
          <h2>서버 현황</h2>
          <a class="more" href={href.servers}>전체 보기</a>
        </div>
        <ul class="rows">
          {#each rows as inst (inst.id)}
            <li>
              <span class="row-icon">
                <PixelIcon name="block" size={32} />
                <span class="status {inst.status}"></span>
              </span>
              <a class="name" href={href.server(inst.id)}>
                <span class="title">{inst.name}</span>
                <span class="muted small">
                  {KIND_LABEL[inst.kind]}{inst.version ? ` · ${inst.version}` : ''}{inst.status === 'running' ? ` · 접속 ${inst.playersOnline}명` : ''}
                </span>
              </a>
              <span class="badge {inst.status}">{statusText(inst)}</span>
              <QuickAction instance={inst} onError={(m) => (error = m)} />
            </li>
          {/each}
        </ul>
      </section>
    {/if}
  {/if}
</section>

<style>
  .dashboard {
    width: 100%;
    max-width: 1080px;
  }

  h1 {
    margin: 0 0 18px;
    font-size: 1.75rem;
  }

  .tiles {
    display: grid;
    grid-template-columns: repeat(4, minmax(0, 1fr));
    gap: 12px;
  }

  .tile {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 2px;
    padding: 14px 16px 16px;
    background: var(--surface);
    border: 1px solid var(--card-border);
    border-radius: var(--radius);
    box-shadow: var(--shadow-card);
    min-width: 0;
  }

  .label {
    display: flex;
    align-items: center;
    gap: 8px;
    max-width: 100%;
    margin-bottom: 4px;
  }

  .tile.alert {
    background: var(--danger-soft);
    border-color: transparent;
  }

  .tile.alert .value {
    color: var(--danger);
  }

  .value {
    max-width: 100%;
    margin: 2px 0 0;
    font-size: 1.6rem;
    font-weight: 700;
    letter-spacing: -0.02em;
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .unit {
    margin-left: 4px;
    font-size: 0.85rem;
    font-weight: 400;
  }

  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin-bottom: 6px;
  }

  .head h2 {
    margin: 0;
  }

  .more {
    color: var(--accent);
    font-size: 0.85rem;
    text-decoration: none;
  }

  .more:hover {
    text-decoration: underline;
  }

  .rows {
    list-style: none;
    margin: 0;
    padding: 0;
  }

  .rows li {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 10px 0;
    border-top: 1px solid var(--separator);
  }

  .row-icon {
    position: relative;
    flex: none;
  }

  .row-icon .status {
    position: absolute;
    right: -3px;
    bottom: -3px;
    width: 11px;
    height: 11px;
    border: 2px solid var(--surface);
  }

  .rows li:first-child {
    border-top: none;
  }

  .name {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    color: inherit;
    text-decoration: none;
  }

  .name:hover .title {
    color: var(--accent);
  }

  .title {
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .name .small {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .status {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--muted);
    flex: none;
  }

  .status.running {
    background: var(--ok);
  }

  .status.starting,
  .status.stopping {
    background: var(--warn);
  }

  .status.crashed {
    background: var(--danger);
  }

  .empty {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 8px;
    padding: 36px 16px;
    text-align: center;
  }

  .empty h2 {
    margin: 0;
  }

  .empty .button {
    margin-top: 8px;
  }

  @media (max-width: 960px) {
    .tiles {
      grid-template-columns: repeat(2, minmax(0, 1fr));
    }
  }

  @media (max-width: 720px) {
    h1 {
      font-size: 1.35rem;
    }

    .tile {
      padding: 12px 14px 14px;
    }

    .value {
      font-size: 1.25rem;
    }

    .rows li {
      gap: 8px;
    }

    .rows .badge {
      display: none;
    }
  }
</style>
