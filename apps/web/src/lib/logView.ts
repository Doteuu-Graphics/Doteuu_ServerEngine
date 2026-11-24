// 로그 메뉴 표시 도우미 (M2.6-5)
// 서버 출력과 플레이어 이름은 게임에서 온 값이라 글자로만 보여 준다.

import type { EventItem, LogEntry, LogKind } from './api';
import { actorLabel, categoryLabel, categoryOf, describeEvent, detailRows } from './eventLabels';

export const LOG_KINDS: { id: LogKind; label: string; help: string }[] = [
  { id: 'server', label: '서버 출력', help: '서버 프로그램이 출력한 모든 줄과 엔진 안내' },
  { id: 'activity', label: '활동', help: '수집 애드온이 보낸 플레이어 행동과 접속·서버 이벤트' },
  { id: 'admin', label: '관리', help: '이 엔진으로 한 작업' },
];

/** 종류별 행동 필터. 값은 엔진의 `action` 조건 (쉼표로 구분, 점으로 끝나면 앞부분이 같은 종류) */
export const LOG_ACTIONS: Record<LogKind, { value: string; label: string }[]> = {
  server: [
    { value: '', label: '모든 출력' },
    { value: 'stdout', label: '서버 출력' },
    { value: 'stderr', label: '오류 출력' },
    { value: 'engine', label: '엔진 안내' },
    { value: 'command', label: '보낸 명령' },
  ],
  activity: [
    { value: '', label: '모든 행동' },
    { value: 'player.join,player.leave,ban.blocked', label: '접속' },
    { value: 'block.', label: '블록' },
    { value: 'interact.,container.', label: '상호작용' },
    { value: 'item.', label: '아이템' },
    { value: 'inventory.', label: '인벤토리 변화' },
    { value: 'player.', label: '플레이어' },
    { value: 'mob.', label: '생물' },
    { value: 'combat.', label: '전투' },
    { value: 'redstone.', label: '레드스톤' },
    { value: 'world.', label: '월드' },
    { value: 'server.', label: '서버' },
  ],
  admin: [
    { value: '', label: '모든 작업' },
    { value: 'server.', label: '서버 제어' },
    { value: 'console.command', label: '콘솔 명령' },
    { value: 'tuning.apply', label: '조정' },
    { value: 'player.', label: '플레이어 관리' },
    { value: 'settings.update', label: '서버 설정' },
    { value: 'collector.update,events.update,discord.update', label: '수집·이벤트·디스코드' },
    { value: 'network.external', label: '외부 접속' },
    { value: 'skin.', label: '스킨' },
    { value: 'logs.export', label: '로그 내보내기' },
  ],
};

export interface LogFilter {
  since: number | null;
  q: string;
  player: string;
  action: string;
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

const SOURCES: Record<string, string> = {
  stdout: '출력',
  stderr: '오류',
  engine: '엔진',
  command: '명령',
  dropped: '누락',
};

export interface LogLine {
  badge: string;
  /** 색 구분 */
  tone: string;
  who?: string;
  text: string;
}

export function lineOf(kind: LogKind, e: LogEntry): LogLine {
  if (kind === 'server') {
    if (e.s === 'dropped') {
      return { badge: SOURCES.dropped, tone: 'warn', text: `출력이 너무 많아 ${e.d?.count ?? '?'}줄을 저장하지 못했어요` };
    }
    const text = e.m ?? '';
    const tone =
      e.s !== 'stdout' ? e.s : text.includes(' ERROR]') ? 'stderr' : text.includes(' WARN]') ? 'warn' : '';
    return { badge: SOURCES[e.s] ?? e.s, tone, text: e.s === 'command' ? `> ${text}` : text };
  }
  const ev = entryAsEvent(kind, e);
  const d = describeEvent(ev);
  return {
    // 관리 로그는 모두 같은 분류라 표시하지 않는다
    badge: kind === 'admin' ? '' : categoryLabel(ev.category),
    tone: `c-${ev.category}`,
    who: kind === 'admin' ? actorLabel(e.by) : e.by,
    text: [d.action, d.target, d.extra].filter(Boolean).join(' · '),
  };
}

/** 상세 보기 값 */
export function detailOf(kind: LogKind, e: LogEntry): { label: string; value: string }[] {
  if (kind === 'server') {
    const rows = [{ label: '출력 종류', value: e.s }];
    if (e.m !== undefined) rows.push({ label: '내용', value: e.m });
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
  const actions = f.action
    .split(',')
    .map((a) => a.trim())
    .filter(Boolean);
  if (actions.length > 0 && !actions.some((a) => e.s === a || (a.endsWith('.') && e.s.startsWith(a)))) return false;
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
