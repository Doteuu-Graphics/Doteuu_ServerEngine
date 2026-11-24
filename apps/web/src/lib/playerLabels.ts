// 플레이어 화면 문구와 표시 도우미

import type { EffectKind, PlayerEntry, PlayerListView } from './api';

export const PLAYER_VIEWS: { id: PlayerListView; label: string; icon: string }[] = [
  { id: 'list', label: '리스트', icon: 'list' },
  { id: 'gallery', label: '갤러리', icon: 'icons' },
  { id: 'table', label: '표', icon: 'table' },
];

export type PlayerFilter = 'all' | 'online' | 'allowlisted' | 'operator' | 'banned';

export const PLAYER_FILTERS: { id: PlayerFilter; label: string; match: (p: PlayerEntry) => boolean }[] = [
  { id: 'all', label: '전체', match: () => true },
  { id: 'online', label: '접속 중', match: (p) => p.online },
  { id: 'allowlisted', label: '허용 목록', match: (p) => p.allowlisted },
  { id: 'operator', label: '운영자', match: (p) => p.permission === 'operator' },
  { id: 'banned', label: '밴', match: (p) => p.ban !== null },
];

export const BAN_DURATIONS: { minutes: number | null; label: string }[] = [
  { minutes: null, label: '영구' },
  { minutes: 60, label: '1시간' },
  { minutes: 1_440, label: '1일' },
  { minutes: 10_080, label: '7일' },
  { minutes: 43_200, label: '30일' },
];

export const EFFECTS: { id: EffectKind; label: string }[] = [
  { id: 'speed', label: '신속' },
  { id: 'haste', label: '성급함' },
  { id: 'strength', label: '힘' },
  { id: 'jump_boost', label: '점프 강화' },
  { id: 'regeneration', label: '재생' },
  { id: 'resistance', label: '저항' },
  { id: 'fire_resistance', label: '화염 저항' },
  { id: 'water_breathing', label: '수중 호흡' },
  { id: 'invisibility', label: '투명' },
  { id: 'night_vision', label: '야간 투시' },
  { id: 'saturation', label: '포화' },
  { id: 'slow_falling', label: '느린 낙하' },
  { id: 'slowness', label: '구속' },
  { id: 'weakness', label: '나약함' },
  { id: 'poison', label: '독' },
  { id: 'levitation', label: '공중 부양' },
  { id: 'blindness', label: '실명' },
];

export const COMMON_ITEMS: { id: string; label: string }[] = [
  { id: 'diamond', label: '다이아몬드' },
  { id: 'emerald', label: '에메랄드' },
  { id: 'iron_ingot', label: '철 주괴' },
  { id: 'gold_ingot', label: '금 주괴' },
  { id: 'netherite_ingot', label: '네더라이트 주괴' },
  { id: 'cooked_beef', label: '스테이크' },
  { id: 'bread', label: '빵' },
  { id: 'golden_apple', label: '황금 사과' },
  { id: 'torch', label: '횃불' },
  { id: 'oak_log', label: '참나무 원목' },
  { id: 'cobblestone', label: '조약돌' },
  { id: 'arrow', label: '화살' },
  { id: 'ender_pearl', label: '엔더 진주' },
  { id: 'elytra', label: '겉날개' },
];

export const playerKey = (p: PlayerEntry) => p.xuid ?? `name:${p.name}`;
export const playerName = (p: PlayerEntry) => p.name ?? `이름 모름 (…${p.xuid?.slice(-4) ?? ''})`;

/** 누적 접속 시간 */
export function formatPlayTime(seconds: number): string {
  if (seconds < 60) return seconds > 0 ? `${seconds}초` : '0분';
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes}분`;
  const hours = Math.floor(minutes / 60);
  const rest = minutes % 60;
  return rest ? `${hours.toLocaleString('ko-KR')}시간 ${rest}분` : `${hours.toLocaleString('ko-KR')}시간`;
}

const fullDate = new Intl.DateTimeFormat('ko-KR', { dateStyle: 'medium', timeStyle: 'short' });

export function formatDate(iso: string | null): string {
  return iso ? fullDate.format(new Date(iso)) : '기록 없음';
}

/** 가까운 시각은 "3분 전"으로, 오래된 시각은 날짜로 */
export function formatAgo(iso: string | null, now = Date.now()): string {
  if (!iso) return '기록 없음';
  const seconds = Math.max(0, Math.floor((now - new Date(iso).getTime()) / 1000));
  if (seconds < 60) return '방금';
  if (seconds < 3600) return `${Math.floor(seconds / 60)}분 전`;
  if (seconds < 86_400) return `${Math.floor(seconds / 3600)}시간 전`;
  if (seconds < 30 * 86_400) return `${Math.floor(seconds / 86_400)}일 전`;
  return fullDate.format(new Date(iso));
}

export function banError(message: string): string | null {
  if (message.includes('player is banned')) return '밴된 플레이어는 허용 목록에 넣을 수 없어요. 먼저 밴을 해제해 주세요.';
  if (message.includes('ban reason must')) return '사유는 100자까지 쓸 수 있어요.';
  if (message.includes('ban reason contains')) return '사유에는 줄바꿈과 @, 따옴표, 역슬래시, § 기호를 쓸 수 없어요.';
  if (message.includes('invalid player name')) return '게이머태그를 확인해 주세요.';
  if (message.includes('ban list is full')) return '밴 목록이 가득 찼어요.';
  if (message.includes('starting or stopping')) return '서버가 시작하거나 종료하는 중이에요. 잠시 후 다시 시도해 주세요.';
  return null;
}

/** 서버가 알려 준 거절 이유를 사용자 문구로. 서버 출력은 화면에 그대로 옮기지 않는다. */
export function playerActionError(message: string): string | null {
  if (message.includes('player is not online')) return '그 플레이어는 지금 접속해 있지 않아요.';
  if (message.includes('server is not running')) return '서버가 실행 중일 때만 조작할 수 있어요.';
  if (message.includes('player name does not match')) return '대상 이름이 맞지 않아요.';
  if (message.includes('invalid item id')) return '아이템 ID는 영문 소문자, 숫자, 밑줄로 입력해 주세요.';
  if (message.includes('cannot be given')) return '서버 관리용 아이템은 여기서 지급할 수 없어요.';
  if (message.includes('themselves')) return '자기 자신에게는 이동할 수 없어요.';
  if (message.includes('out of range') || message.includes('count must be')) return '입력한 값이 허용 범위를 벗어났어요.';
  if (message.includes('server rejected')) return '서버가 이 값을 받지 않았어요. 아이템 ID나 입력값을 확인해 주세요.';
  return null;
}
