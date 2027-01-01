// 이벤트 메뉴의 분류 이름과 이벤트 설명 (M2.6-3)
// 플레이어 이름·아이템 이름은 게임에서 온 값이라 그대로 글자로만 보여 준다.

import type { EventItem } from './api';

export const EVENT_CATEGORIES: Record<string, { label: string; help: string }> = {
  server: { label: '서버', help: '시작, 종료, 비정상 종료' },
  connection: { label: '접속', help: '입장, 퇴장, 밴으로 막은 접속' },
  admin: { label: '관리', help: '엔진에서 한 작업. 기록은 끌 수 없어요' },
  player: { label: '플레이어', help: '사망, 부활, 게임 모드, 이모트' },
  movement: { label: '차원 이동', help: '네더·엔드 이동' },
  block: { label: '블록', help: '설치, 파괴' },
  interaction: { label: '상호작용', help: '블록·개체 사용, 상자 열기' },
  item: { label: '아이템', help: '사용, 줍기, 버리기' },
  inventory: { label: '인벤토리 변화', help: '양이 아주 많아요' },
  mob: { label: '생물', help: '길들이기, 처치' },
  spawn: { label: '개체 스폰', help: '양이 아주 많아요' },
  combat: { label: '전투', help: '피해, 투사체, 폭발. 양이 많아요' },
  redstone: { label: '레드스톤', help: '레버, 버튼, 압력판, 피스톤. 양이 많아요' },
  world: { label: '월드', help: '날씨, 게임 규칙' },
};

export const categoryLabel = (id: string) => EVENT_CATEGORIES[id]?.label ?? id;

export const PERIODS = [
  { id: '1h', label: '최근 1시간', ms: 3_600_000 },
  { id: '24h', label: '최근 24시간', ms: 86_400_000 },
  { id: '7d', label: '최근 7일', ms: 7 * 86_400_000 },
  { id: 'all', label: '전체', ms: 0 },
] as const;
export type PeriodId = (typeof PERIODS)[number]['id'];

/** `minecraft:iron_pickaxe` → `iron pickaxe` */
export function shortId(value: unknown): string {
  if (typeof value !== 'string' || !value) return '';
  return value.replace(/^minecraft:/, '').replaceAll('_', ' ');
}

const DIMENSIONS: Record<string, string> = { overworld: '오버월드', nether: '네더', the_end: '엔드' };
const GAME_MODES: Record<string, string> = {
  survival: '서바이벌',
  creative: '크리에이티브',
  adventure: '모험',
  spectator: '관전',
};
const mode = (v: unknown) => GAME_MODES[String(v ?? '').toLowerCase()] ?? String(v ?? '');
const num = (v: unknown) => (typeof v === 'number' ? Math.round(v * 10) / 10 : null);

/** 관리 작업한 주체 */
export function actorLabel(by: string | undefined): string {
  if (!by) return '';
  if (by === 'local') return '이 기기';
  if (by === 'remote') return '원격 접속';
  if (by.startsWith('agent:')) return `AI 에이전트 (${by.slice(6)})`;
  return by;
}

export const ADMIN: Record<string, string> = {
  'server.start': '서버 시작',
  'server.stop': '서버 정지',
  'server.kill': '서버 강제 종료',
  'server.restart': '서버 재시작',
  'server.rename': '서버 이름 변경',
  'server.run_settings': '실행 설정 변경',
  'console.command': '콘솔 명령',
  'tuning.apply': '조정',
  'player.action': '플레이어 조작',
  'player.permission': '권한 변경',
  'player.allowlist': '허용 목록 변경',
  'player.ban': '밴',
  'player.unban': '밴 해제',
  'settings.update': '서버 설정 변경',
  'collector.update': '활동 수집 설정',
  'events.update': '이벤트 분류 설정',
  'discord.update': '디스코드 설정',
  'backup.create': '백업',
  'backup.fail': '백업 실패',
  'backup.delete': '백업 삭제',
  'backup.prune': '오래된 예약 백업 정리',
  'backup.schedule': '자동 백업 설정',
  'backup.restore': '백업 복원',
  'backup.restoreFail': '복원 실패',
  'server.update': '서버 버전 업데이트',
  'server.updateFail': '서버 업데이트 실패',
  'cloud.upload': 'Google Drive에 백업 올림',
  'cloud.uploadFail': 'Google Drive 업로드 실패',
  'cloud.download': 'Google Drive에서 백업 받음',
  'cloud.delete': 'Google Drive 백업 삭제',
  'cloud.prune': 'Google Drive의 오래된 자동 백업 정리',
  'cloud.google': 'Google 계정 연결 설정',
  'backup.encryption': '백업 암호 설정',
  'server.recovery_cancel': '자동 재시작 취소',
  'network.external': '외부 접속 설정',
  'skin.upload': '스킨 올리기',
  'skin.remove': '스킨 지우기',
  'skin.model': '스킨 팔 모양 변경',
  'logs.export': '로그 내보내기',
  'world.reset': '월드 초기화',
  'files.save': '설정 파일 저장',
  'files.send': '설정 파일을 퍼블리셔로 보냄',
  'files.create': '설정 파일 만들기',
  'plugin.install': '플러그인 설치',
  'database.install': '데이터베이스 설치',
  'database.start': '데이터베이스 시작',
  'database.stop': '데이터베이스 정지',
  'database.create': '데이터베이스 만들기',
  'database.password': '데이터베이스 비밀번호 바꾸기',
  'database.drop': '데이터베이스 삭제',
  'database.query': '데이터베이스 SQL 실행',
  'database.dump': '데이터베이스 덤프',
  'database.restore': '데이터베이스 되돌리기',
  'database.link': '데이터베이스 연결',
  'server.restartFail': '예약 재시작 실패',
  'server.restartSchedule': '예약 재시작 설정',
  'maintenance.rules': '점검 설정',
  'maintenance.start': '점검 시작·예약',
  'maintenance.change': '점검 시간·안내 바꾸기',
  'maintenance.end': '점검 끝내기',
  'mail.send': '메일 보내기',
  'mail.cancel': '메일 거두기',
  'world.resetFail': '월드 초기화 실패',
  'world.resetSchedule': '월드 초기화 예약 설정',
};

export interface EventText {
  /** 무슨 일인지 (짧게) */
  action: string;
  /** 대상 (블록·아이템·몹 이름 등) */
  target?: string;
  /** 덧붙일 내용 */
  extra?: string;
}

function adminText(e: EventItem): EventText {
  const d = e.detail ?? {};
  const action = ADMIN[e.kind] ?? `관리 작업 (${e.kind})`;
  switch (e.kind) {
    case 'console.command':
      return { action, target: String(d.command ?? '') };
    case 'tuning.apply': {
      const request = d as Record<string, unknown>;
      const what = String(request.action ?? '');
      if (what === 'gameMode') return { action: '게임 모드 변경', target: String(request.player ?? '전체'), extra: mode(request.mode) };
      if (what === 'rule') return { action: '게임 규칙 변경', target: String(request.key ?? ''), extra: String(request.value ?? '') };
      if (what === 'weather') return { action: '날씨 변경', target: String(request.kind ?? '') };
      if (what === 'time') return { action: '시간 변경', target: `${request.ticks ?? ''}틱` };
      return { action, target: what };
    }
    case 'player.action': {
      const request = (d.request ?? {}) as Record<string, unknown>;
      return { action, target: String(d.player ?? ''), extra: String(request.action ?? '') };
    }
    case 'player.permission':
      return { action, target: String(d.xuid ?? ''), extra: String(d.level ?? '') };
    case 'player.ban':
      return { action, target: String(d.name ?? d.xuid ?? ''), extra: d.reason ? `사유: ${d.reason}` : undefined };
    case 'player.unban':
    case 'player.allowlist':
      return { action, target: String(d.name ?? d.xuid ?? '') };
    default:
      return { action };
  }
}

/** 이벤트 한 줄 설명. 플레이어 이름은 `by`로 따로 보여 준다. */
export function describeEvent(e: EventItem): EventText {
  if (e.admin) return adminText(e);
  const d = e.detail ?? {};
  const id = shortId(d.id);
  const o = shortId(d.o);
  const n = num(d.n);
  switch (e.kind) {
    case 'server.started':
      return { action: '서버 시작됨' };
    case 'server.stopped':
      return { action: '서버 종료됨', extra: n !== null ? `종료 코드 ${n}` : undefined };
    case 'server.crashed':
      return { action: '서버가 비정상 종료됨', extra: n !== null ? `종료 코드 ${n}` : undefined };
    case 'player.join':
      return { action: '입장' };
    case 'player.leave':
      return { action: '퇴장' };
    case 'ban.blocked':
      return { action: '밴된 플레이어의 접속을 막음' };
    case 'player.spawn':
      return { action: n === 1 ? '접속 후 스폰' : '부활' };
    case 'player.death':
      return { action: '사망', target: id || undefined, extra: o ? `원인: ${o}` : undefined };
    case 'player.gamemode':
      return { action: '게임 모드 변경', target: `${mode(d.id)} → ${mode(d.o)}` };
    case 'player.emote':
      return { action: '이모트' };
    case 'player.dimension':
      return {
        action: '차원 이동',
        target: `${DIMENSIONS[String(d.id)] ?? d.id} → ${DIMENSIONS[String(d.o)] ?? d.o}`,
      };
    case 'block.break':
      return { action: '블록 파괴', target: id, extra: o ? `도구: ${o}` : undefined };
    case 'block.place':
      return { action: '블록 설치', target: id };
    case 'interact.block':
      return { action: '블록 사용', target: id, extra: o ? `손에 든 것: ${o}` : undefined };
    case 'interact.entity':
      return { action: '개체 상호작용', target: id, extra: o ? `손에 든 것: ${o}` : undefined };
    case 'container.open':
      return { action: '보관함 열기', target: id };
    case 'container.close':
      return { action: '보관함 닫기', target: id };
    case 'item.use':
      return { action: '아이템 사용', target: id };
    case 'item.pickup':
      return { action: '아이템 줍기', target: id };
    case 'item.drop':
      return { action: '아이템 버리기', target: id };
    case 'inventory.change':
      return {
        action: '인벤토리 변화',
        target: id || '빈 칸',
        extra: [n !== null ? `${n}번 칸` : '', o ? `이전: ${o}` : ''].filter(Boolean).join(' · ') || undefined,
      };
    case 'mob.tame':
      return { action: '길들이기', target: id };
    case 'mob.kill':
      return { action: '처치', target: id };
    case 'mob.spawn':
      return { action: '스폰', target: id, extra: o ? `원인: ${o}` : undefined };
    case 'combat.hurt': {
      const victim = d.id === 'minecraft:player';
      const amount = n !== null ? `피해 ${n}` : '';
      const source = shortId(d.src);
      return victim
        ? { action: '피해를 입음', target: source || o, extra: [amount, o].filter(Boolean).join(' · ') }
        : { action: '피해를 줌', target: id, extra: [amount, o].filter(Boolean).join(' · ') };
    }
    case 'combat.hit':
      return { action: '타격', target: id, extra: o ? `공격: ${o}` : undefined };
    case 'combat.projectile':
      return { action: d.o === 'entity' ? '투사체가 개체에 맞음' : '투사체가 블록에 맞음', target: id };
    case 'combat.explosion':
      return { action: '폭발', target: id || undefined, extra: n !== null ? `블록 ${n}개` : undefined };
    case 'redstone.lever':
      return { action: n === 1 ? '레버 켜기' : '레버 끄기' };
    case 'redstone.button':
      return { action: '버튼 누르기', target: id };
    case 'redstone.plate':
      return { action: '압력판 작동', target: id };
    case 'redstone.tripwire':
      return { action: '인계철선 작동' };
    case 'redstone.piston':
      return { action: n === 1 ? '피스톤 늘어남' : '피스톤 줄어듦' };
    case 'world.weather':
      return { action: '날씨 변화', target: `${o} → ${id}` };
    case 'world.rule':
      return { action: '게임 규칙 변경', target: String(d.id ?? ''), extra: String(d.o ?? '') };
    default:
      return { action: e.kind };
  }
}

/** 활동 종류 → 이벤트 분류 (엔진의 category_of와 같다) */
export function categoryOf(kind: string): string {
  if (['player.join', 'player.leave', 'ban.blocked'].includes(kind)) return 'connection';
  if (kind === 'player.dimension') return 'movement';
  if (kind === 'mob.spawn') return 'spawn';
  const head = kind.split('.')[0];
  if (head === 'interact' || head === 'container') return 'interaction';
  return EVENT_CATEGORIES[head] ? head : 'player';
}

/** 상세 보기에서 보여 줄 값 */
export function detailRows(e: EventItem): { label: string; value: string }[] {
  const rows: { label: string; value: string }[] = [{ label: '종류', value: e.kind }];
  const d = e.detail ?? {};
  if (e.admin) {
    for (const [key, value] of Object.entries(d)) {
      rows.push({ label: key, value: typeof value === 'string' ? value : JSON.stringify(value) });
    }
    return rows;
  }
  if (typeof d.w === 'string') rows.push({ label: '차원', value: DIMENSIONS[d.w] ?? d.w });
  if (Array.isArray(d.at)) rows.push({ label: '좌표', value: d.at.join(', ') });
  if (d.id !== undefined) rows.push({ label: '대상', value: String(d.id) });
  if (d.o !== undefined) rows.push({ label: '세부', value: String(d.o) });
  if (d.src !== undefined) rows.push({ label: '원인 개체', value: String(d.src) });
  if (d.n !== undefined) rows.push({ label: '값', value: String(d.n) });
  if (typeof d.xuid === 'string') rows.push({ label: 'XUID', value: d.xuid });
  return rows;
}

/** 이벤트가 이 플레이어와 관련 있는지 (관리 기록은 대상 이름으로 본다) */
export function involves(e: EventItem, player: string): boolean {
  const p = player.trim().toLowerCase();
  if (!p) return true;
  if (!e.admin) return e.by?.toLowerCase() === p;
  const d = e.detail ?? {};
  return [d.name, d.player].some((v) => typeof v === 'string' && v.toLowerCase() === p);
}
