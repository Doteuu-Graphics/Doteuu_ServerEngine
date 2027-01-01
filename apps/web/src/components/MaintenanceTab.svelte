<script lang="ts">
  // 점검: 지금 점검·예약 점검·정기 점검, 점검 중에도 들어올 사람. 예고와 접속 막기는 서버 안의 도트 점검 모드가 한다.
  import { untrack } from 'svelte';
  import {
    api,
    ApiError,
    type InstanceSummary,
    type MaintenanceKind,
    type MaintenanceSettings,
    type MaintenanceView,
    type MaintenanceWindow,
    type RegularMaintenance,
  } from '../lib/api';
  import { askConfirm } from '../lib/confirm.svelte';
  import { friendlyError } from '../lib/labels';
  import { href } from '../lib/router.svelte';

  let { instance }: { instance: InstanceSummary } = $props();

  const WEEKDAYS = ['월', '화', '수', '목', '금', '토', '일'];
  const LENGTHS = [10, 20, 30, 60, 90, 120, 180, 240, 360];
  const STARTS: [string, string][] = [
    ['0', '지금 바로'],
    ['60', '1분 뒤'],
    ['300', '5분 뒤'],
    ['600', '10분 뒤'],
    ['1800', '30분 뒤'],
    ['3600', '1시간 뒤'],
    ['at', '시각 정하기'],
  ];
  const ENDS: [string, string][] = [
    ['none', '아직 모름'],
    ['10', '10분 뒤'],
    ['30', '30분 뒤'],
    ['60', '1시간 뒤'],
    ['120', '2시간 뒤'],
    ['at', '시각 정하기'],
  ];
  const myOffset = -new Date().getTimezoneOffset();
  const when = new Intl.DateTimeFormat('ko-KR', { month: 'long', day: 'numeric', weekday: 'short', hour: '2-digit', minute: '2-digit', hour12: false });
  const kindName = (k: MaintenanceKind) => (k === 'emergency' ? '긴급 점검' : '정기 점검');

  let view = $state<MaintenanceView | null>(null);
  let rules = $state<MaintenanceSettings | null>(null);
  let names = $state('');
  let busy = $state(false);
  let error = $state<string | null>(null);
  let notice = $state<string | null>(null);
  let now = $state(Date.now());

  // 새 점검·바꾸기 창
  let form = $state<{ id: string | null; kind: MaintenanceKind; start: string; startAt: string; end: string; endAt: string; message: string; started: boolean } | null>(null);

  let current = $derived(view?.windows.find((w) => w.active) ?? null);
  let upcoming = $derived(view?.windows.filter((w) => !w.active) ?? []);
  let showAll = $state(false);

  function describe(e: unknown): string {
    if (!(e instanceof ApiError)) return '요청을 처리하지 못했어요.';
    if (e.message.includes('not after the start')) return '끝나는 시각이 시작보다 뒤여야 해요.';
    if (e.message.includes('a week at most')) return '점검은 일주일까지만 할 수 있어요.';
    if (e.message.includes('player name')) return '들어올 수 있는 사람에는 게임 이름만 적어 주세요.';
    if (e.message.includes('message is too long')) return '안내는 500자까지 쓸 수 있어요.';
    if (e.message.includes('no such maintenance')) return '이미 끝난 점검이에요.';
    return `${friendlyError(e.code)} (${e.message})`;
  }

  function toRules(v: MaintenanceView): MaintenanceSettings {
    return {
      regular: v.regular.map((r) => {
        // 다른 시간대에서 저장했으면 이 화면의 시각으로 바꿔 보인다
        const shifted = r.atMinutes + myOffset - r.utcOffsetMinutes;
        const day = Math.floor(shifted / 1440);
        return {
          ...r,
          atMinutes: ((shifted % 1440) + 1440) % 1440,
          utcOffsetMinutes: myOffset,
          weekdays: r.weekdays.map((d) => (d + day + 7) % 7).sort((a, b) => a - b),
        };
      }),
      allowOps: v.allowOps,
      allowNames: [...v.allowNames],
      standIn: v.standIn,
    };
  }

  function take(v: MaintenanceView, resetRules: boolean) {
    view = v;
    now = Date.now();
    if (resetRules || !rules) {
      rules = toRules(v);
      names = v.allowNames.join(', ');
    }
  }

  $effect(() => {
    void instance.id;
    untrack(() => {
      view = null;
      rules = null;
      form = null;
      error = null;
      notice = null;
      showAll = false;
    });
  });
  $effect(() => {
    void instance.status;
    const id = instance.id;
    api
      .maintenance(id)
      .then((v) => untrack(() => take(v, false)))
      .catch((e) => (error = describe(e)));
  });
  // 남은 시간을 보여 주고, 시작하거나 끝나면 다시 읽는다 (화면이 열려 있을 때만)
  $effect(() => {
    if (!view?.windows.length) return;
    const timer = setInterval(() => {
      const before = now;
      now = Date.now();
      const passed = (t: string | null) => t !== null && Date.parse(t) > before && Date.parse(t) <= now;
      if (view?.windows.some((w) => passed(w.startsAt) || passed(w.endsAt))) {
        api.maintenance(instance.id).then((v) => take(v, false)).catch(() => {});
      }
    }, 1000);
    return () => clearInterval(timer);
  });

  let sentRules = $derived(rules ? { ...rules, allowNames: names.split(/[\s,]+/).filter(Boolean) } : null);
  let dirty = $derived(view && sentRules ? JSON.stringify(sentRules) !== JSON.stringify(toRules(view)) : false);

  function left(iso: string): string {
    const secs = Math.max(0, Math.round((Date.parse(iso) - now) / 1000));
    const d = Math.floor(secs / 86400);
    const h = Math.floor((secs % 86400) / 3600);
    const m = Math.floor((secs % 3600) / 60);
    if (d) return `${d}일${h ? ` ${h}시간` : ''}`;
    if (h) return `${h}시간${m ? ` ${m}분` : ''}`;
    if (m >= 10) return `${m}분`;
    return m ? `${m}분 ${secs % 60}초` : `${secs}초`;
  }

  function localInput(ms: number): string {
    const d = new Date(ms - new Date(ms).getTimezoneOffset() * 60_000);
    return d.toISOString().slice(0, 16);
  }

  function openNew(kind: MaintenanceKind) {
    notice = null;
    error = null;
    form = {
      id: null,
      kind,
      // 접속한 사람이 있으면 정리할 시간을 준다
      start: kind === 'scheduled' ? 'at' : instance.playersOnline > 0 ? '300' : '0',
      startAt: localInput(Math.ceil((Date.now() + 3600_000) / 600_000) * 600_000),
      end: kind === 'scheduled' ? '60' : 'none',
      endAt: '',
      message: '',
      started: false,
    };
  }

  function openEdit(w: MaintenanceWindow) {
    notice = null;
    error = null;
    form = {
      id: w.id,
      kind: w.kind,
      start: 'at',
      startAt: localInput(Date.parse(w.startsAt)),
      end: w.endsAt ? 'at' : 'none',
      endAt: w.endsAt ? localInput(Date.parse(w.endsAt)) : '',
      message: w.message,
      started: w.active,
    };
  }

  async function run(job: () => Promise<MaintenanceView>, done: string, resetRules = false) {
    busy = true;
    error = null;
    notice = null;
    try {
      take(await job(), resetRules);
      notice = done;
      return true;
    } catch (e) {
      error = describe(e);
      return false;
    } finally {
      busy = false;
    }
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (!form) return;
    const f = form;
    const base = f.started ? Date.now() : f.start === 'at' ? Date.parse(f.startAt) : Date.now() + Number(f.start) * 1000;
    if (!Number.isFinite(base)) {
      error = '시작하는 시각을 정해 주세요.';
      return;
    }
    let endsAt: number | null = null;
    if (f.end === 'at') {
      endsAt = Math.floor(Date.parse(f.endAt) / 1000);
      if (!Number.isFinite(endsAt)) {
        error = '끝나는 시각을 정해 주세요.';
        return;
      }
    } else if (f.end !== 'none') {
      endsAt = Math.floor(base / 1000) + Number(f.end) * 60;
    }
    const nowStart = !f.started && f.start === '0';
    if (nowStart && instance.playersOnline > 0) {
      const ok = await askConfirm({
        title: '지금 바로 점검을 시작할까요?',
        message: `접속한 ${instance.playersOnline}명 가운데 운영자와 허용한 사람을 뺀 모두가 예고 없이 나가게 돼요.`,
        confirmLabel: '점검 시작',
        danger: true,
      });
      if (!ok) return;
    }
    const ok = await run(
      () =>
        api.putMaintenance(instance.id, {
          id: f.id ?? undefined,
          kind: f.kind,
          ...(f.started ? {} : f.start === 'at' ? { startsAt: Math.floor(base / 1000) } : { inSecs: Number(f.start) }),
          endsAt,
          message: f.message,
        }),
      f.id ? '바꿨어요.' : nowStart ? '점검을 시작했어요.' : '점검을 예약했어요.',
    );
    if (ok) form = null;
  }

  async function close(w: MaintenanceWindow) {
    const ok = await askConfirm(
      w.active
        ? { title: '점검을 끝낼까요?', message: '모두 다시 접속할 수 있게 돼요.', confirmLabel: '점검 끝내기' }
        : {
            title: w.regular ? '이번 정기 점검을 건너뛸까요?' : '예약한 점검을 취소할까요?',
            message: `${when.format(new Date(w.startsAt))} 점검을 하지 않아요.${w.regular ? ' 다음 회차부터는 그대로 해요.' : ''}`,
            confirmLabel: w.regular ? '건너뛰기' : '점검 취소',
          },
    );
    if (ok) await run(() => api.closeMaintenance(instance.id, w.id), w.active ? '점검을 끝냈어요.' : '하지 않기로 했어요.');
  }

  const time = (m: number) => `${String(Math.floor(m / 60)).padStart(2, '0')}:${String(m % 60).padStart(2, '0')}`;

  function setTime(r: RegularMaintenance, value: string) {
    const [h, m] = value.split(':').map(Number);
    if (Number.isFinite(h) && Number.isFinite(m)) r.atMinutes = h * 60 + m;
  }

  /** 비어 있으면 매일이라, 화면에서는 모두 켠 것으로 보인다 */
  function toggleDay(r: RegularMaintenance, day: number) {
    const all = r.weekdays.length ? r.weekdays : [0, 1, 2, 3, 4, 5, 6];
    const next = all.includes(day) ? all.filter((d) => d !== day) : [...all, day].sort((a, b) => a - b);
    if (next.length) r.weekdays = next.length === 7 ? [] : next;
  }

  function lengthName(m: number): string {
    return m < 60 ? `${m}분` : m % 60 ? `${Math.floor(m / 60)}시간 ${m % 60}분` : `${m / 60}시간`;
  }
</script>

<div class="stack">
  {#if view && !view.addon.installed}
    <div class="note" role="status">
      <strong>서버에 도트 점검 모드가 아직 없어요.</strong>
      <p>
        예고를 띄우고 접속을 막는 일은 서버 안의 <b>도트 점검(Dot Maintenance)</b>이 해요. 퍼블리셔의 모드 목록에서 넣어 배포하거나,
        파일을 이 서버의 모드 폴더에 넣고 <a href={href.server(instance.id, 'plugins')}>모드 화면</a>에서 확인해 주세요. 계획은 지금 세워 둬도 돼요.
      </p>
    </div>
  {:else if view?.addon.error}
    <div class="note" role="alert"><strong>점검 모드가 계획을 읽지 못했어요.</strong><p>{view.addon.error}</p></div>
  {:else if view && !view.addon.version}
    <p class="small muted">점검 모드가 들어 있어요. 서버를 다시 시작하면 동작해요.</p>
  {/if}

  {#if !view}
    {#if !error}<p class="muted">불러오는 중…</p>{/if}
  {:else}
    <section class="panel" class:live={current}>
      {#if current}
        <div class="panel-head">
          <div class="grow">
            <h2>{kindName(current.kind)} 중이에요</h2>
            <p class="big">{current.endsAt ? `${left(current.endsAt)} 남았어요` : '끝나는 시각을 아직 정하지 않았어요'}</p>
            <p class="small muted">
              {when.format(new Date(current.startsAt))} 시작{#if current.endsAt}{' · '}{when.format(new Date(current.endsAt))} 끝{/if}
            </p>
          </div>
        </div>
        {#if current.message}<p class="message">{current.message}</p>{/if}
        {#if view.standingIn}
          <p class="small muted">서버가 꺼져 있어서, 접속하려는 사람과 런처에는 엔진이 대신 점검 중이라고 알리고 있어요.</p>
        {:else if view.standInProblem}
          <p class="small problem">꺼진 서버 대신 안내하지 못했어요. 다른 프로그램이 포트를 쓰고 있는지 확인해 주세요. ({view.standInProblem})</p>
        {/if}
        <div class="actions">
          <button class="primary" disabled={busy} onclick={() => close(current!)}>점검 끝내기</button>
          <button disabled={busy} onclick={() => openEdit(current!)}>{current.endsAt ? '시간·안내 바꾸기' : '끝나는 시각 정하기'}</button>
        </div>
      {:else}
        <div class="panel-head">
          <div class="grow">
            <h2>지금은 점검 중이 아니에요</h2>
            <p class="desc">
              {#if upcoming[0]}다음: {kindName(upcoming[0].kind)} · {when.format(new Date(upcoming[0].startsAt))} ({left(upcoming[0].startsAt)} 뒤)
              {:else}점검이 시작되면 운영자와 허용한 사람 말고는 들어올 수 없어요.{/if}
            </p>
          </div>
        </div>
        {#if !form}
          <div class="actions">
            <button class="danger-text" disabled={busy} onclick={() => openNew('emergency')}>긴급 점검…</button>
            <button disabled={busy} onclick={() => openNew('scheduled')}>점검 예약…</button>
          </div>
        {/if}
      {/if}

      {#if form}
        <form class="edit" onsubmit={submit}>
          <h3>{form.id ? '점검 바꾸기' : form.kind === 'emergency' ? '긴급 점검' : '점검 예약'}</h3>
          <div class="fields">
            {#if !form.started}
              <label>
                <span>시작</span>
                <select bind:value={form.start}>{#each STARTS as [v, label] (v)}<option value={v}>{label}</option>{/each}</select>
                {#if form.start === 'at'}<input type="datetime-local" bind:value={form.startAt} required aria-label="시작하는 시각" />{/if}
              </label>
            {/if}
            <label>
              <span>끝</span>
              <select bind:value={form.end}>
                {#each ENDS as [v, label] (v)}<option value={v}>{v === 'none' || v === 'at' ? label : form.started ? `지금부터 ${label}` : `시작하고 ${label}`}</option>{/each}
              </select>
              {#if form.end === 'at'}<input type="datetime-local" bind:value={form.endAt} required aria-label="끝나는 시각" />{/if}
            </label>
            <label>
              <span>종류</span>
              <select bind:value={form.kind}><option value="emergency">긴급 점검</option><option value="scheduled">정기·예정 점검</option></select>
            </label>
          </div>
          <label class="wide">
            <span>점검하는 이유와 안내 (런처와 접속 화면에 보여요)</span>
            <textarea rows="3" maxlength="500" bind:value={form.message} placeholder={form.kind === 'emergency' ? '예: 월드에 문제가 생겨 고치고 있어요.' : '예: 모드를 새 판으로 바꿔요.'}></textarea>
          </label>
          <p class="small muted">
            {#if form.started}바꾸면 런처와 접속 화면에 바로 반영돼요.
            {:else if form.start === '0'}예고 없이 바로 시작해요. 접속 중인 사람이 있으면 몇 분 뒤로 정하는 편이 좋아요.
            {:else}시작 전에 게임 화면에 크게 알리고, 10초 전부터 숫자를 세요. 5분 전부터는 안전한 곳에 머물러 달라고 해요.{/if}
          </p>
          <div class="actions">
            <button class="primary" type="submit" disabled={busy}>{form.id ? '저장' : form.start === '0' ? '점검 시작' : '예약'}</button>
            <button type="button" disabled={busy} onclick={() => (form = null)}>닫기</button>
          </div>
        </form>
      {/if}
      {#if error}<p class="problem small" role="alert">{error}</p>{:else if notice}<p class="ok small" role="status">{notice}</p>{/if}
    </section>

    {#if upcoming.length}
      <section class="panel">
        <h2>다가오는 점검</h2>
        <ul>
          {#each showAll ? upcoming : upcoming.slice(0, 3) as w (w.id)}
            <li>
              <span class="tag" class:hot={w.kind === 'emergency'}>{kindName(w.kind)}</span>
              <span class="grow">
                {when.format(new Date(w.startsAt))}{w.endsAt ? ` · ${lengthName(Math.round((Date.parse(w.endsAt) - Date.parse(w.startsAt)) / 60_000))}` : ' · 끝나는 시각 모름'}
                {#if w.message}<span class="small muted line">{w.message}</span>{/if}
              </span>
              <button class="small" disabled={busy} onclick={() => openEdit(w)}>바꾸기</button>
              <button class="small" disabled={busy} onclick={() => close(w)}>{w.regular ? '건너뛰기' : '취소'}</button>
            </li>
          {/each}
        </ul>
        {#if upcoming.length > 3}<button class="small" onclick={() => (showAll = !showAll)}>{showAll ? '접기' : `${upcoming.length - 3}개 더 보기`}</button>{/if}
      </section>
    {/if}

    {#if rules}
      <section class="panel">
        <h2>정기 점검</h2>
        <p class="desc">정한 시각마다 저절로 점검에 들어가고, 시간이 지나면 저절로 열려요. 1시간 전부터 게임 안에서 미리 알려요.</p>
        {#each rules.regular as r, i (r.id || i)}
          <div class="rule" class:off={!r.enabled}>
            <div class="row">
              <input type="checkbox" class="switch" aria-label="이 정기 점검 쓰기" bind:checked={r.enabled} />
              <input type="time" value={time(r.atMinutes)} onchange={(e) => setTime(r, e.currentTarget.value)} aria-label="시작하는 시각" />
              <span class="small muted">부터</span>
              <select bind:value={r.minutes} aria-label="점검 시간">
                {#each [...new Set([...LENGTHS, r.minutes])].sort((a, b) => a - b) as m (m)}<option value={m}>{lengthName(m)}</option>{/each}
              </select>
              <div class="days" role="group" aria-label="요일">
                {#each WEEKDAYS as d, day (day)}
                  {@const on = !r.weekdays.length || r.weekdays.includes(day)}
                  <button type="button" class="chip" class:on aria-pressed={on} onclick={() => toggleDay(r, day)}>{d}</button>
                {/each}
              </div>
              <button type="button" class="small danger-text" onclick={() => rules!.regular.splice(i, 1)}>지우기</button>
            </div>
            <input class="text" maxlength="500" bind:value={r.message} placeholder="안내 (예: 매일 새벽 정기 점검이에요.)" aria-label="안내" />
          </div>
        {/each}
        <div>
          <button
            type="button"
            disabled={rules.regular.length >= 10}
            onclick={() => rules!.regular.push({ id: '', enabled: true, weekdays: [], atMinutes: 5 * 60, utcOffsetMinutes: myOffset, minutes: 30, message: '' })}
          >
            정기 점검 추가
          </button>
        </div>
      </section>

      <section class="panel">
        <h2>점검 중에도 들어올 수 있는 사람</h2>
        <label class="check"><input type="checkbox" class="switch" bind:checked={rules.allowOps} /> 서버 운영자(OP)</label>
        <label class="wide">
          <span>그 밖의 사람 (게임 이름, 쉼표로 나눠요)</span>
          <input class="text" bind:value={names} placeholder="예: Steve, Alex" autocomplete="off" spellcheck="false" />
        </label>
        <label class="check">
          <input type="checkbox" class="switch" bind:checked={rules.standIn} />
          <span>점검 중에 서버가 꺼져 있으면 엔진이 대신 안내하기
            <span class="small muted line">서버를 꺼 두고 작업해도 런처와 서버 목록에 점검 중이라고 보여요. 처음 한 번 윈도우가 네트워크 허용을 물을 수 있어요.</span>
          </span>
        </label>
        <div class="actions">
          <button class="primary" disabled={busy || !dirty} onclick={() => run(() => api.updateMaintenance(instance.id, sentRules!), '저장했어요.', true)}>
            {busy ? '저장 중…' : '정기 점검과 사람 저장'}
          </button>
          {#if dirty}
            <button disabled={busy} onclick={() => view && take(view, true)}>되돌리기</button>
            <span class="small muted">저장하지 않은 변경이 있어요</span>
          {/if}
        </div>
      </section>
    {/if}
  {/if}
  {#if !view && error}<p class="problem" role="alert">{error}</p>{/if}
</div>

<style>
  .stack,
  .panel {
    display: flex;
    flex-direction: column;
  }

  .panel {
    gap: 10px;
  }

  .panel h2,
  h3,
  p {
    margin: 0;
  }

  .panel .desc {
    margin: 0;
  }

  h3 {
    font-size: 0.95rem;
  }

  .live {
    border-color: color-mix(in srgb, var(--warn) 60%, transparent);
  }

  .big {
    font-size: 1.4rem;
    font-weight: 700;
    font-variant-numeric: tabular-nums;
  }

  .message {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }

  .note {
    margin-top: 12px;
    padding: 12px 16px;
    border-radius: var(--radius-sm);
    border: 1px solid color-mix(in srgb, var(--warn) 45%, transparent);
    background: color-mix(in srgb, var(--warn) 10%, transparent);
  }

  .actions,
  .row,
  .days {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px 10px;
  }

  .days {
    gap: 4px;
  }

  .edit {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding-top: 12px;
    border-top: 1px solid var(--separator);
  }

  .fields {
    display: flex;
    flex-wrap: wrap;
    gap: 10px 18px;
  }

  label > span:first-child {
    font-size: 0.84rem;
  }

  .fields label {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }

  .wide {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .check {
    display: flex;
    align-items: center;
    gap: 10px;
  }

  .check span {
    font-size: inherit;
  }

  .line {
    display: block;
    overflow-wrap: anywhere;
  }

  select,
  textarea,
  input:not([type='checkbox']) {
    font: inherit;
    min-height: 36px;
    padding: 6px 10px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--field-border);
    background: var(--field);
    color: var(--text);
  }

  textarea {
    resize: vertical;
  }

  .text {
    width: 100%;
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

  li:first-child {
    border-top: 0;
  }

  .tag {
    flex: none;
    font-size: 0.78rem;
    padding: 2px 9px;
    border-radius: 999px;
    background: var(--accent-soft);
    color: var(--accent-ink);
  }

  .tag.hot {
    background: var(--danger-soft);
    color: var(--danger);
  }

  .rule {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 10px 0;
    border-top: 1px solid var(--separator);
  }

  .rule.off :is(select, input:not([type='checkbox']), .chip) {
    opacity: 0.55;
  }

  .chip {
    min-height: 30px;
    min-width: 34px;
    padding: 3px 8px;
    border-radius: 999px;
    border: 1px solid var(--border);
    background: transparent;
    font-size: 0.84rem;
    color: var(--muted);
  }

  .chip.on {
    border-color: color-mix(in srgb, var(--accent) 55%, transparent);
    background: var(--accent-soft);
    color: var(--accent-ink);
  }

  .problem {
    color: var(--danger);
  }

  .ok {
    color: var(--ok);
  }

  @media (max-width: 720px) {
    select,
    input:not([type='checkbox']),
    .chip,
    .actions button,
    li button {
      min-height: 44px;
    }

    li {
      flex-wrap: wrap;
    }

    li .grow {
      flex-basis: 60%;
    }
  }
</style>
