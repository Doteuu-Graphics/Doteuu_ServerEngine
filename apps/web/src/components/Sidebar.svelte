<script lang="ts">
  import { store } from '../lib/store.svelte';
  import { KIND_LABEL, STATUS_LABEL } from '../lib/labels';

  let {
    selectedId,
    creating,
    onSelect,
    onCreate,
  }: {
    selectedId: string | null;
    creating: boolean;
    onSelect: (id: string) => void;
    onCreate: () => void;
  } = $props();
</script>

<aside class="sidebar">
  <div class="brand">
    <span class="dot"></span>
    <span>도트 서버 엔진</span>
    <span
      class="live"
      class:on={store.live}
      title={store.live ? '실시간 연결됨' : '연결 끊김 — 다시 연결하는 중'}
    ></span>
  </div>
  <nav class="servers" aria-label="서버 목록">
    <p class="muted small label">서버</p>
    {#each store.instances as inst (inst.id)}
      <button
        class="server"
        class:active={!creating && inst.id === selectedId}
        onclick={() => onSelect(inst.id)}
      >
        <span class="status {inst.status}" title={STATUS_LABEL[inst.status]}></span>
        <span class="server-name">{inst.name}</span>
        <span class="muted small">{KIND_LABEL[inst.kind]}</span>
      </button>
    {:else}
      <p class="muted small">아직 없음</p>
    {/each}
  </nav>
  <button class="primary new" class:active={creating} onclick={onCreate}>+ 새 서버</button>
</aside>

<style>
  .sidebar {
    display: flex;
    flex-direction: column;
    gap: 16px;
    padding: 16px;
    background: var(--surface);
    border-right: 1px solid var(--border);
    min-width: 0;
  }

  .brand {
    display: flex;
    align-items: center;
    gap: 10px;
    font-weight: 700;
    font-size: 1.05rem;
  }

  .dot {
    width: 14px;
    height: 14px;
    border-radius: 4px;
    background: var(--accent);
  }

  .live {
    margin-left: auto;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--danger);
  }

  .live.on {
    background: var(--ok);
  }

  .servers {
    flex: 1;
    display: flex;
    flex-direction: column;
    gap: 4px;
    overflow-y: auto;
  }

  .label {
    margin-bottom: 4px;
  }

  .server {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    text-align: left;
    border-color: transparent;
    background: transparent;
  }

  .server.active {
    background: var(--bg);
    border-color: var(--border);
  }

  .server-name {
    flex: 1;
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

  @media (max-width: 720px) {
    .sidebar {
      border-right: none;
      border-bottom: 1px solid var(--border);
      gap: 10px;
    }

    .servers {
      flex-direction: row;
      align-items: center;
      overflow-x: auto;
    }

    .label {
      display: none;
    }

    .server {
      width: auto;
      flex: none;
    }

    .new {
      align-self: flex-start;
    }
  }
</style>
