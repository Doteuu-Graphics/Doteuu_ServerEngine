// 조정 메뉴 문구

import type { PlayerGameMode, RuleGroup, WeatherKind } from './api';

export const TIME_PRESETS: { label: string; ticks: number }[] = [
  { label: '새벽', ticks: 23000 },
  { label: '아침', ticks: 1000 },
  { label: '정오', ticks: 6000 },
  { label: '저녁', ticks: 12000 },
  { label: '밤', ticks: 13000 },
  { label: '자정', ticks: 18000 },
];

export const WEATHER_OPTIONS: { kind: WeatherKind; label: string }[] = [
  { kind: 'clear', label: '맑음' },
  { kind: 'rain', label: '비' },
  { kind: 'thunder', label: '천둥' },
];

export const WEATHER_DURATIONS: { minutes: number | null; label: string }[] = [
  { minutes: null, label: '자동' },
  { minutes: 10, label: '10분' },
  { minutes: 30, label: '30분' },
  { minutes: 60, label: '1시간' },
  { minutes: 180, label: '3시간' },
];

export const PLAYER_MODES: { mode: PlayerGameMode; label: string }[] = [
  { mode: 'survival', label: '서바이벌' },
  { mode: 'creative', label: '크리에이티브' },
  { mode: 'adventure', label: '모험' },
  { mode: 'spectator', label: '관전' },
];

export const RULE_GROUPS: { id: RuleGroup; label: string }[] = [
  { id: 'survival', label: '생존 규칙' },
  { id: 'world', label: '월드 규칙' },
  { id: 'display', label: '화면 표시' },
];

/** 시간·날씨·인벤 세이브 카드에서 따로 보여 주는 규칙 */
export const FEATURED_RULES = new Set(['doDayLightCycle', 'doWeatherCycle', 'keepInventory']);

export const RULE_LABELS: Record<string, { label: string; help?: string }> = {
  doDayLightCycle: { label: '시간 흐름' },
  doWeatherCycle: { label: '날씨 자동 변화' },
  keepInventory: { label: '인벤 세이브', help: '죽어도 아이템과 경험치를 잃지 않아요' },
  naturalRegeneration: { label: '자연 회복', help: '배가 부르면 체력이 차올라요' },
  doImmediateRespawn: { label: '즉시 부활', help: '사망 화면 없이 바로 부활해요' },
  fallDamage: { label: '낙하 피해' },
  fireDamage: { label: '화염 피해' },
  drowningDamage: { label: '익사 피해' },
  freezeDamage: { label: '동결 피해' },
  pvp: { label: 'PvP', help: '플레이어끼리 공격할 수 있어요' },
  doInsomnia: { label: '팬텀 출현', help: '오래 자지 않으면 팬텀이 나타나요' },
  playersSleepingPercentage: { label: '밤을 넘길 수면 비율 (%)' },
  spawnRadius: { label: '스폰 반경 (블록)' },
  doMobSpawning: { label: '몹 자연 스폰' },
  mobGriefing: { label: '몹 지형 파괴', help: '크리퍼 폭발, 엔더맨 블록 옮기기 등' },
  doFireTick: { label: '불 번짐' },
  tntExplodes: { label: 'TNT 폭발' },
  tntExplosionDropDecay: { label: 'TNT 드롭 감소', help: '폭발한 블록의 일부만 아이템으로 떨어져요' },
  doEntityDrops: { label: '개체 드롭', help: '수레, 액자 등이 부서질 때 아이템을 떨어뜨려요' },
  doTileDrops: { label: '블록 드롭' },
  doMobLoot: { label: '몹 전리품' },
  respawnBlocksExplode: { label: '리스폰 블록 폭발', help: '다른 차원의 침대·리스폰 정박기가 폭발해요' },
  projectilesCanBreakBlocks: { label: '투사체 블록 파괴' },
  recipesUnlock: { label: '제작법 해금' },
  doLimitedCrafting: { label: '해금한 제작법만 사용' },
  randomTickSpeed: { label: '무작위 틱 속도', help: '작물 성장 속도. 높으면 서버가 느려질 수 있어요' },
  showCoordinates: { label: '좌표 표시' },
  showDaysPlayed: { label: '플레이 일수 표시' },
  showDeathMessages: { label: '사망 메시지' },
  showRecipeMessages: { label: '제작법 해금 알림' },
  showTags: { label: '아이템 태그 표시' },
  showBorderEffect: { label: '경계 효과 표시' },
};

/** 틱을 게임 속 시각으로 (0틱 = 오전 6시) */
export function formatGameTime(ticks: number): string {
  const hour24 = (Math.floor(ticks / 1000) + 6) % 24;
  const minute = Math.floor(((ticks % 1000) * 60) / 1000);
  const period = hour24 < 12 ? '오전' : '오후';
  const hour = hour24 % 12 || 12;
  return `${period} ${hour}:${String(minute).padStart(2, '0')}`;
}

/** 한글 낱말 뒤에 받침에 맞는 조사 '로/으로'를 붙인다 */
export function withRo(word: string): string {
  const code = word.charCodeAt(word.length - 1) - 0xac00;
  const final = code >= 0 && code <= 11171 ? code % 28 : 0;
  return `${word}${final === 0 || final === 8 ? '로' : '으로'}`;
}

/** 서버가 알려 준 거절 이유를 사용자 문구로 */
export function tuningError(message: string): string | null {
  if (message.includes('no players online')) return '지금 접속한 플레이어가 없어요.';
  if (message.includes('player is not online')) return '그 플레이어는 지금 접속해 있지 않아요.';
  if (message.includes('server is not running')) return '서버가 실행 중일 때만 조정할 수 있어요.';
  if (message.includes('did not answer')) return '서버가 응답하지 않았어요. 잠시 후 다시 시도해 주세요.';
  if (message.includes('must not contain')) return '줄바꿈과 @ 기호는 쓸 수 없어요.';
  return null;
}
