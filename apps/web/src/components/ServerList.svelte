<script lang="ts">
  import type { ServerListView } from '../lib/api';
  import { KIND_LABEL, STATUS_LABEL } from '../lib/labels';
  import { prefs } from '../lib/preferences.svelte';
  import { href } from '../lib/router.svelte';
  import { store } from '../lib/store.svelte';
  import Icon from './Icon.svelte';

  const VIEWS: { id: ServerListView; label: string; icon: string }[] = [
    { id: 'list', label: '리스트', icon: 'list' },
    { id: 'card', label: '카드', icon: 'cards' },
    { id: 'icon', label: '아이콘', icon: 'icons' },
  ];

  let error = $state<string | null>(null);

  async function choose(view: ServerListView) {
    if (view === prefs.serverView) return;
    error = null;
    try {
      await prefs.setServerView(view);
    } catch {
      error = '보기 방식을 저장하지 못했어요.';
    }
  }
</script>

<section class="servers">
  <header>
    <h1>서버 <span class="muted count">{store.instances.length}</span></h1>
    <div class="tools">
      {#if store.instances.length > 0}
        <div class="views" role="radiogroup" aria-label="보기 방식">
          {#each VIEWS as view (view.id)}
            <button
              role="radio"
              aria-checked={prefs.serverView === view.id}
              aria-label={`${view.label} 보기`}
              title={`${view.label} 보기`}
              class:on={prefs.serverView === view.id}
              onclick={() => choose(view.id)}
            >
              <Icon name={view.icon} />
            </button>
          {/each}
        </div>
      {/if}
      <a class="button primary" href={href.create}><Icon name="plus" /> 새 서버</a>
    </div>
  </header>

  {#if error}
    <div class="banner danger" role="alert">{error}</div>
  {/if}

  {#if store.info === null}
    {#if !store.error}<p class="muted">엔진에 연결하는 중…</p>{/if}
  {:else if store.instances.length === 0}
    <section class="panel empty">
      <span class="tile-icon"><Icon name="server" size={28} /></span>
      <h2>아직 서버가 없어요</h2>
      <p class="muted small">공식 베드락 서버를 받아 몇 분 안에 띄울 수 있어요.</p>
      <a class="button primary" href={href.create}><Icon name="plus" /> 첫 서버 만들기</a>
    </section>
  {:else if prefs.serverView === 'list'}
    <ul class="list">
      {#each store.instances as inst (inst.id)}
        <li>
          <a href={href.server(inst.id)}>
            <span class="status {inst.status}"></span>
            <span class="name">{inst.name}</span>
            <span class="muted meta">{KIND_LABEL[inst.kind]}{inst.version ? ` · ${inst.version}` : ''}</span>
            <span class="badge {inst.status}">{STATUS_LABEL[inst.status]}</span>
          </a>
        </li>
      {/each}
    </ul>
  {:else if prefs.serverView === 'card'}
    <ul class="cards">
      {#each store.instances as inst (inst.id)}
        <li>
          <a href={href.server(inst.id)}>
            <span class="card-head">
              <span class="tile-icon small-icon"><Icon name="server" size={20} /></span>
              <span class="badge {inst.status}">{STATUS_LABEL[inst.status]}</span>
            </span>
            <span class="name">{inst.name}</span>
            <span class="muted small">{KIND_LABEL[inst.kind]}{inst.version ? ` · ${inst.version}` : ''}</span>
            <span class="muted small">{new Date(inst.createdAt).toLocaleDateString()} 생성</span>
          </a>
        </li>
      {/each}
    </ul>
  {:else}
    <ul class="icons">
      {#each store.instances as inst (inst.id)}
        <li>
          <a href={href.server(inst.id)} title={`${inst.name} · ${STATUS_LABEL[inst.status]}`}>
            <span class="tile-icon">
              <Icon name="server" size={28} />
              <span class="status corner {inst.status}"></span>
            </span>
            <span class="name">{inst.name}</span>
            <span class="muted small">{STATUS_LABEL[inst.status]}</span>
          </a>
        </li>
      {/each}
    </ul>
  {/if}
</section>

<style>
  .servers {
    width: 100%;
    max-width: 1080px;
  }

  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    flex-wrap: wrap;
    margin-bottom: 16px;
  }

  h1 {
    margin: 0;
    font-size: 1.4rem;
  }

  .count {
    font-size: 1rem;
    font-weight: 500;
  }

  .tools {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .views {
    display: inline-flex;
    gap: 2px;
    padding: 3px;
    border-radius: 9px;
    background: var(--surface-2);
  }

  .views button {
    display: grid;
    place-items: center;
    width: 36px;
    height: 32px;
    padding: 0;
    border-color: transparent;
    background: transparent;
    color: var(--muted);
  }

  .views button.on {
    background: var(--surface);
    border-color: var(--border);
    color: var(--text);
  }

  ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }

  li a {
    color: inherit;
    text-decoration: none;
  }

  .name {
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    min-width: 0;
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

  .tile-icon {
    position: relative;
    display: grid;
    place-items: center;
    width: 56px;
    height: 56px;
    border-radius: 14px;
    background: var(--surface-2);
    color: var(--muted);
    flex: none;
  }

  .small-icon {
    width: 36px;
    height: 36px;
    border-radius: 10px;
  }

  .corner {
    position: absolute;
    right: -2px;
    top: -2px;
    width: 12px;
    height: 12px;
    border: 2px solid var(--surface);
  }

  /* 리스트 */
  .list {
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius);
    overflow: hidden;
  }

  .list li + li {
    border-top: 1px solid var(--border);
  }

  .list a {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr) minmax(0, 200px) 92px;
    align-items: center;
    gap: 12px;
    min-height: 52px;
    padding: 8px 16px;
  }

  .list a:hover,
  .cards a:hover,
  .icons a:hover {
    background: var(--surface-2);
  }

  .meta {
    font-size: 0.85rem;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .list .badge {
    justify-self: end;
  }

  /* 카드 */
  .cards {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(230px, 1fr));
    gap: 12px;
  }

  .cards a {
    display: flex;
    flex-direction: column;
    gap: 3px;
    height: 100%;
    padding: 14px 16px;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius);
  }

  .card-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin-bottom: 8px;
  }

  /* 아이콘 */
  .icons {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(124px, 1fr));
    gap: 8px;
  }

  .icons a {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 4px;
    padding: 14px 8px;
    border-radius: var(--radius);
    text-align: center;
  }

  .icons .name {
    max-width: 100%;
    margin-top: 4px;
    font-size: 0.9rem;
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

  @media (max-width: 720px) {
    h1 {
      font-size: 1.2rem;
    }

    header {
      margin-bottom: 12px;
    }

    .views button {
      width: 44px;
      height: 38px;
    }

    .tools .button {
      min-height: 44px;
    }

    .list a {
      grid-template-columns: auto minmax(0, 1fr) auto;
      min-height: 56px;
    }

    .list .meta {
      display: none;
    }

    .cards {
      grid-template-columns: minmax(0, 1fr);
    }

    .icons {
      grid-template-columns: repeat(3, minmax(0, 1fr));
    }
  }
</style>
