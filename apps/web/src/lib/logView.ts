// 로그 메뉴 표시 도우미 (M2.6-5)
// 서버 출력과 플레이어 이름은 게임에서 온 값이라 글자로만 보여 준다.

import type { EventItem, LogEntry, LogKind } from './api';
import { actorLabel, categoryOf, describeEvent, detailRows } from './eventLabels';
import { isHarmlessWarning, readServerLine, type ServerLine } from './logLine';

export const LOG_KINDS: { id: LogKind; label: string; help: string }[] = [
  { id: 'server', label: '서버 출력', help: '서버 프로그램이 출력한 모든 줄과 엔진 안내' },
  { id: 'activity', label: '활동', help: '수집 애드온이 보낸 플레이어 행동과 접속·서버 이벤트' },
  { id: 'admin', label: '관리', help: '이 엔진으로 한 작업' },
];

/** 분류 칩. `value`는 서버 로그면 엔진의 `topic`, 그 밖에는 `action` 조건(쉼표, 점으로 끝나면 앞부분이 같은 종류) */
export interface LogCategory {
  id: string;
  label: string;
  icon: string;
  /** 색 (`t-…` 클래스) */
  tone: string;
  value: string;
}

export const LOG_CATEGORIES: Record<LogKind, LogCategory[]> = {
  server: [
    { id: 'chat', label: '채팅', icon: 'chat', tone: 't-blue', value: 'chat' },
    { id: 'connection', label: '접속', icon: 'login', tone: 't-green', value: 'connection' },
    { id: 'death', label: '사망', icon: 'sword', tone: 't-red', value: 'death' },
    { id: 'command', label: '명령', icon: 'console', tone: 't-amber', value: 'command' },
    { id: 'advancement', label: '발전 과제', icon: 'star', tone: 't-purple', value: 'advancement' },
    { id: 'server', label: '서버', icon: 'power', tone: 't-accent', value: 'server' },
    { id: 'problem', label: '경고·오류', icon: 'alert', tone: 't-warn', value: 'problem' },
    { id: 'other', label: '기타', icon: 'dot', tone: 't-muted', value: 'other' },
  ],
  activity: [
    { id: 'connection', label: '접속', icon: 'login', tone: 't-green', value: 'player.join,player.leave,ban.blocked' },
    { id: 'block', label: '블록', icon: 'cube', tone: 't-amber', value: 'block.' },
    { id: 'interaction', label: '상호작용', icon: 'pointer', tone: 't-teal', value: 'interact.,container.' },
    { id: 'combat', label: '전투', icon: 'sword', tone: 't-red', value: 'combat.,player.death,mob.kill' },
    { id: 'item', label: '아이템', icon: 'gem', tone: 't-blue', value: 'item.' },
    { id: 'inventory', label: '인벤토리', icon: 'bag', tone: 't-muted', value: 'inventory.' },
    { id: 'mob', label: '생물', icon: 'paw', tone: 't-green', value: 'mob.' },
    { id: 'redstone', label: '레드스톤', icon: 'bolt', tone: 't-red', value: 'redstone.' },
    { id: 'player', label: '플레이어', icon: 'person', tone: 't-purple', value: 'player.spawn,player.gamemode,player.emote,player.dimension' },
    { id: 'world', label: '월드', icon: 'network', tone: 't-teal', value: 'world.' },
    { id: 'server', label: '서버', icon: 'power', tone: 't-accent', value: 'server.' },
  ],
  admin: [
    { id: 'server', label: '서버 제어', icon: 'power', tone: 't-accent', value: 'server.' },
    { id: 'world', label: '월드 초기화', icon: 'network', tone: 't-red', value: 'world.' },
    { id: 'console', label: '콘솔 명령', icon: 'console', tone: 't-amber', value: 'console.command' },
    { id: 'tuning', label: '조정', icon: 'tune', tone: 't-teal', value: 'tuning.apply' },
    { id: 'player', label: '플레이어 관리', icon: 'person', tone: 't-purple', value: 'player.' },
    { id: 'settings', label: '서버 설정', icon: 'sliders', tone: 't-blue', value: 'settings.update' },
    { id: 'backup', label: '백업', icon: 'archive', tone: 't-green', value: 'backup.,cloud.' },
    { id: 'collect', label: '수집·이벤트·디스코드', icon: 'list', tone: 't-muted', value: 'collector.update,events.update,discord.update' },
    { id: 'network', label: '외부 접속', icon: 'network', tone: 't-teal', value: 'network.external' },
    { id: 'skin', label: '스킨', icon: 'person', tone: 't-muted', value: 'skin.' },
    { id: 'export', label: '로그 내보내기', icon: 'archive', tone: 't-muted', value: 'logs.export' },
  ],
};

const matchesAction = (list: string, s: string) =>
  list
    .split(',')
    .map((a) => a.trim())
    .filter(Boolean)
    .some((a) => s === a || (a.endsWith('.') && s.startsWith(a)));

/** 고른 분류 칩을 엔진 조건으로 */
export function conditionOf(kind: LogKind, picked: string[]): { action: string; topic: string } {
  const values = LOG_CATEGORIES[kind].filter((c) => picked.includes(c.id)).map((c) => c.value);
  if (values.length === 0) return { action: '', topic: '' };
  return kind === 'server' ? { action: '', topic: values.join(',') } : { action: values.join(','), topic: '' };
}

export interface LogFilter {
  since: number | null;
  q: string;
  player: string;
  action: string;
  topic: string;
  place: { x: number; z: number; radius: number } | null;
}

export function entryAsEvent(kind: LogKind, e: LogEntry): EventItem {
  return {
    t: e.t,
    category: kind === 'admin' ? 'admin' : categoryOf(e.s),
    kind: e.s,
    by: e.by,
    detail: e.d,
    admin: kind === 'admin',
  };
}

/** 목록 카드 한 장 */
export interface LogCard {
  category: LogCategory;
  /** 플레이어 (눌러서 그 사람만 보기) */
  player?: string;
  /** 플레이어가 아닌 주체 (엔진, 관리 로그의 작업한 주체) */
  actor?: string;
  /** 플러그인 등 출처 */
  source?: string;
  /** 경고·오류 단계 */
  level?: string;
  text: string;
  /** 서버 원문처럼 고정폭으로 */
  mono: boolean;
  /** 채팅처럼 말풍선으로 */
  quote: boolean;
  /** 알려진 무해한 경고 (흐리게) */
  harmless?: boolean;
}

const FALLBACK: LogCategory = { id: 'other', label: '기타', icon: 'dot', tone: 't-muted', value: '' };

function categoryFor(kind: LogKind, s: string): LogCategory {
  return LOG_CATEGORIES[kind].find((c) => matchesAction(c.value, s)) ?? FALLBACK;
}

const plain = (text: string) => ({ text, quote: false, mono: false });

/** 서버 줄을 짧은 우리말 요약으로. 원문은 상세 보기에 그대로 있다. */
function serverText(line: ServerLine): { text: string; quote: boolean; mono: boolean } {
  const m = line.message;
  const after = line.player && m.startsWith(`${line.player} `) ? m.slice(line.player.length + 1) : null;
  switch (line.topic) {
    case 'chat': {
      const end = m.indexOf('> ');
      if (line.player && end >= 0) return { text: m.slice(end + 2), quote: true, mono: false };
      return { text: m.replace(/^(\[Not Secure\] )?\[Server\] /, ''), quote: true, mono: false };
    }
    case 'connection':
      if (after?.endsWith('joined the game') || m.startsWith('Player connected: ') || m.endsWith(' has connected')) return plain('서버에 들어왔어요');
      if (after === 'left the game' || m.startsWith('Player disconnected: ') || m.endsWith(' has disconnected')) return plain('서버에서 나갔어요');
      if (after?.startsWith('lost connection: ')) return plain(`연결이 끊겼어요 · ${after.slice(17)}`);
      if (m.startsWith('Player Spawned: ')) return plain('월드에 나타났어요');
      // 접속 주소가 들어 있어 목록에는 줄여 보여 준다 (원문은 상세 보기)
      if (m.includes(' logged in with entity id')) return plain('로그인했어요');
      break;
    case 'command':
      if (after?.startsWith('issued server command: ')) return { text: after.slice(23), quote: false, mono: true };
      if (line.player && m.startsWith('[') && m.endsWith(']')) return plain(m.slice(line.player.length + 3, -1));
      break;
    case 'advancement':
    case 'death':
      if (after) return plain(after);
      break;
  }
  return { text: m, quote: false, mono: true };
}

export function cardOf(kind: LogKind, e: LogEntry): LogCard {
  if (kind === 'server') {
    const problem = LOG_CATEGORIES.server.find((c) => c.id === 'problem') ?? FALLBACK;
    if (e.s === 'dropped') {
      return { category: problem, text: `출력이 너무 많아 ${e.d?.count ?? '?'}줄을 저장하지 못했어요`, mono: false, quote: false };
    }
    const line = readServerLine(e.s, e.m ?? '');
    const shown = serverText(line);
    return {
      category: LOG_CATEGORIES.server.find((c) => c.id === line.topic) ?? FALLBACK,
      player: line.player,
      actor: e.s === 'engine' ? '엔진 안내' : e.s === 'command' ? '보낸 명령' : line.topic === 'chat' && !line.player ? '서버 방송' : undefined,
      source: line.source,
      level: line.level && line.level !== 'INFO' ? line.level : e.s === 'stderr' ? 'ERROR' : undefined,
      text: e.s === 'command' ? `> ${shown.text}` : shown.text,
      mono: shown.mono,
      quote: shown.quote,
      harmless: e.s === 'stdout' && isHarmlessWarning(e.m ?? ''),
    };
  }
  const d = describeEvent(entryAsEvent(kind, e));
  const at = Array.isArray(e.d?.at) ? (e.d.at as unknown[]).map((v) => (typeof v === 'number' ? Math.round(v) : v)).join(', ') : '';
  return {
    category: categoryFor(kind, e.s),
    player: kind === 'admin' ? undefined : e.by,
    actor: kind === 'admin' ? actorLabel(e.by) : undefined,
    text: [d.action, d.target, d.extra, at && `(${at})`].filter(Boolean).join(' · '),
    mono: false,
    quote: false,
  };
}

/** 상세 보기 값 */
export function detailOf(kind: LogKind, e: LogEntry): { label: string; value: string }[] {
  if (kind === 'server') {
    const rows = [{ label: '출력 종류', value: e.s }];
    const line = readServerLine(e.s, e.m ?? '');
    if (line.level) rows.push({ label: '단계', value: line.level });
    if (line.source) rows.push({ label: '출처', value: line.source });
    if (line.player) rows.push({ label: '플레이어', value: line.player });
    if (e.m !== undefined) rows.push({ label: '원문', value: e.m });
    if (e.d) rows.push({ label: '세부', value: JSON.stringify(e.d) });
    return rows;
  }
  const rows = detailRows(entryAsEvent(kind, e));
  if (e.by) rows.unshift({ label: kind === 'admin' ? '작업한 주체' : '플레이어', value: kind === 'admin' ? actorLabel(e.by) : e.by });
  return rows;
}

const pad = (n: number, width = 2) => String(n).padStart(width, '0');

/** 목록용 날짜 `11/24` */
export function shortDate(t: number): string {
  const d = new Date(t / 1000);
  return `${pad(d.getMonth() + 1)}/${pad(d.getDate())}`;
}

/** 목록용 시각 `12:03:04` */
export function clock(t: number): string {
  const d = new Date(t / 1000);
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

/** `11/24 12:03:04` */
export function shortTime(t: number): string {
  return `${shortDate(t)} ${clock(t)}`;
}

/** 상세용 `2026-11-24 12:03:04.123` */
export function fullTime(t: number): string {
  const d = new Date(t / 1000);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}.${pad(d.getMilliseconds(), 3)}`;
}

/** 실시간 기록이 조건에 맞는지 (엔진의 조건과 같다) */
export function matchesLog(kind: LogKind, e: LogEntry, f: LogFilter): boolean {
  if (f.since !== null && e.t < f.since) return false;
  if (f.action.trim() && !matchesAction(f.action, e.s)) return false;
  if (kind === 'server' && f.topic.trim()) {
    const topic = readServerLine(e.s, e.m ?? '').topic;
    if (!f.topic.split(',').some((t) => t.trim() === topic)) return false;
  }
  if (f.place) {
    const at = e.d?.at;
    if (!Array.isArray(at) || typeof at[0] !== 'number' || typeof at[2] !== 'number') return false;
    if (Math.abs(at[0] - f.place.x) > f.place.radius || Math.abs(at[2] - f.place.z) > f.place.radius) return false;
  }
  const player = f.player.trim().toLowerCase();
  if (player) {
    if (kind === 'server') {
      if (!(e.m ?? '').toLowerCase().includes(player)) return false;
    } else {
      const named = [e.by, e.d?.name, e.d?.player].some((v) => typeof v === 'string' && v.toLowerCase() === player);
      if (!named) return false;
    }
  }
  const q = f.q.trim().toLowerCase();
  if (q) {
    const found =
      [e.s, e.by, e.m].some((v) => v?.toLowerCase().includes(q)) ||
      (e.d !== undefined && JSON.stringify(e.d).toLowerCase().includes(q));
    if (!found) return false;
  }
  return true;
}
