// server.properties 항목의 화면 문구. 엔진이 모르는 항목은 키 이름을 그대로 보여 준다.

import type { SettingGroup } from './api';
import { DIFFICULTY_LABEL, GAMEMODE_LABEL } from './labels';

/** 맨 위 "자주 쓰는 설정"에 먼저 보여 줄 항목 (있는 것만, 이 순서로) */
export const COMMON_KEYS = [
  'motd',
  'server-name',
  'difficulty',
  'gamemode',
  'max-players',
  'white-list',
  'allow-list',
  'pvp',
  'allow-cheats',
  'view-distance',
];

export const SETTING_GROUPS: { id: SettingGroup; label: string; collapsed: boolean }[] = [
  { id: 'general', label: '일반', collapsed: true },
  { id: 'players', label: '플레이어', collapsed: true },
  { id: 'world', label: '월드', collapsed: true },
  { id: 'performance', label: '성능', collapsed: true },
  { id: 'advanced', label: '고급', collapsed: true },
  { id: 'network', label: '네트워크·보안', collapsed: true },
];

export const SETTING_TEXT: Record<string, { label: string; help?: string }> = {
  'server-name': { label: '서버 이름', help: '게임의 서버 목록과 이 앱에 표시돼요.' },
  gamemode: { label: '게임 모드', help: '새로 들어오는 플레이어의 기본 모드예요.' },
  'force-gamemode': { label: '게임 모드 강제', help: '월드에 저장된 모드 대신 위 게임 모드를 적용해요.' },
  difficulty: { label: '난이도' },
  'allow-cheats': { label: '치트 허용', help: '켜면 치트 명령을 쓸 수 있어요.' },
  'default-player-permission-level': { label: '기본 권한', help: '처음 접속한 플레이어가 받는 권한이에요.' },
  'max-players': { label: '최대 인원' },
  'player-idle-timeout': { label: '자리 비움 추방 (분)', help: '이 시간 동안 움직임이 없으면 내보내요. 0이면 내보내지 않아요.' },
  'chat-restriction': { label: '채팅 제한' },
  'disable-player-interaction': { label: '플레이어 간 상호작용 끄기' },
  'disable-custom-skins': { label: '커스텀 스킨 끄기' },
  'disable-persona': { label: '페르소나 스킨 끄기' },
  'texturepack-required': { label: '리소스 팩 필수', help: '서버의 리소스 팩을 받아야 접속할 수 있어요.' },
  'level-name': { label: '월드 이름', help: '이름을 바꾸면 그 이름의 월드를 열거나 새로 만들어요. 기존 월드는 지워지지 않아요.' },
  'level-seed': { label: '월드 시드', help: '새 월드를 만들 때만 쓰여요.' },
  'view-distance': { label: '시야 거리 (청크)', help: '값이 클수록 멀리 보이지만 메모리와 네트워크를 더 써요.' },
  'tick-distance': { label: '시뮬레이션 거리 (청크)', help: '값이 클수록 CPU를 더 써요. 4~12 사이로 정해요.' },
  'max-threads': { label: '최대 스레드', help: '0이면 가능한 만큼 사용해요.' },
  'compression-threshold': { label: '압축 기준 (바이트)', help: '이 크기 이상의 네트워크 데이터를 압축해요.' },
  'compression-algorithm': { label: '압축 방식' },
  'client-side-chunk-generation-enabled': { label: '클라이언트 청크 생성', help: '플레이어 기기가 먼 지형을 대신 만들어 서버 부담을 줄여요.' },
  'content-log-file-enabled': { label: '콘텐츠 로그 파일' },
  'content-log-console-output-enabled': { label: '콘텐츠 로그 콘솔 출력' },
  'content-log-level': { label: '콘텐츠 로그 수준' },
  'server-authoritative-movement-strict': { label: '이동 검증 강화' },
  'server-authoritative-dismount-strict': { label: '탑승 해제 검증 강화' },
  'server-authoritative-entity-interactions-strict': { label: '개체 상호작용 검증 강화' },
  'server-authoritative-entity-attack-request-validation': { label: '공격 요청 검증' },
  'server-authoritative-entity-attack-range-validation': { label: '공격 거리 검증' },
  'block-network-ids-are-hashes': { label: '블록 ID 해시 사용' },
  'server-port': { label: '접속 포트' },
  'server-portv6': { label: 'IPv6 포트' },
  'server-udp-ports': { label: 'UDP 포트' },
  'server-ip': { label: '접속 받을 IP' },
  transport: { label: '네트워크 방식' },
  'allow-list': { label: '허용 목록 사용' },
  'online-mode': { label: 'Xbox 인증' },
  'enable-lan-visibility': { label: '같은 네트워크에 표시' },
  'allow-inbound-script-debugging': { label: '스크립트 디버거 접속 받기' },
  'allow-outbound-script-debugging': { label: '스크립트 디버거 접속하기' },
  'script-debugger-auto-attach': { label: '스크립트 디버거 자동 연결' },
  // 자바 (M6-b)
  motd: { label: '서버 소개 문구 (MOTD)', help: '서버 목록에서 이름 아래에 보여요. § 색 코드를 쓸 수 있어요.' },
  hardcore: { label: '하드코어', help: '죽으면 관전 모드가 돼요. 난이도는 어려움으로 고정돼요.' },
  pvp: { label: '플레이어끼리 공격' },
  'allow-flight': { label: '비행 허용', help: '끄면 비행 모드(핵)를 쓰는 사람을 내보내요. 비행 플러그인을 쓰면 켜세요.' },
  'spawn-protection': { label: '스폰 보호 반경', help: '스폰 주변에서 운영자가 아닌 사람은 블록을 못 바꿔요. 0이면 끔.' },
  'white-list': { label: '화이트리스트 사용', help: '켜면 플레이어 화면의 목록에 있는 사람만 들어올 수 있어요.' },
  'enforce-whitelist': { label: '화이트리스트 즉시 적용', help: '목록에서 빠진 사람을 바로 내보내요.' },
  'op-permission-level': { label: '운영자 권한 단계', help: '새로 지정하는 운영자의 권한 (4가 전체).' },
  'function-permission-level': { label: '함수 권한 단계' },
  'hide-online-players': { label: '접속자 숨기기', help: '서버 목록에 접속자 이름을 보여 주지 않아요.' },
  'enforce-secure-profile': { label: '채팅 서명 필수', help: '프록시·Geyser를 쓰면 끄는 경우가 많아요.' },
  'accepts-transfers': { label: '다른 서버에서 이동 받기' },
  'level-type': { label: '월드 종류', help: '예: minecraft:normal, minecraft:flat, minecraft:large_biomes' },
  'generate-structures': { label: '구조물 생성' },
  'simulation-distance': { label: '시뮬레이션 거리 (청크)', help: '이 거리 안에서만 몹·작물이 움직여요.' },
  'max-world-size': { label: '월드 최대 반경 (블록)' },
  'allow-nether': { label: '네더 허용' },
  'spawn-monsters': { label: '몬스터 생성' },
  'network-compression-threshold': { label: '압축 기준 (바이트)', help: '-1이면 압축하지 않아요. 프록시 뒤 서버는 -1을 쓰기도 해요.' },
  'sync-chunk-writes': { label: '청크 동기 저장', help: '켜면 안전하지만 느려요.' },
  'entity-broadcast-range-percentage': { label: '개체 표시 거리 (%)' },
  'max-tick-time': { label: '멈춤 감지 시간 (ms)', help: '서버가 이만큼 멈추면 스스로 종료해요. -1이면 끔.' },
  'rate-limit': { label: '패킷 제한', help: '0이면 끔.' },
  'max-chained-neighbor-updates': { label: '연쇄 블록 갱신 한도' },
  'enable-rcon': { label: 'RCON (원격 콘솔)' },
  'rcon.port': { label: 'RCON 포트' },
  'rcon.password': { label: 'RCON 비밀번호', help: '보안을 위해 값을 보여 주지 않아요.' },
  'enable-query': { label: '쿼리 응답' },
  'query.port': { label: '쿼리 포트' },
  'prevent-proxy-connections': { label: 'VPN·프록시 접속 막기' },
};

/** 외부 접속 메뉴에서 바꿀 수 있는 보호 항목 */
export const EXTERNAL_KEYS = new Set(['server-port', 'server-portv6', 'server-udp-ports', 'allow-list']);

const OPTION_TEXT: Record<string, Record<string, string>> = {
  gamemode: { ...GAMEMODE_LABEL, spectator: '관전' },
  difficulty: DIFFICULTY_LABEL,
  'default-player-permission-level': { visitor: '방문자', member: '멤버', operator: '운영자' },
  'chat-restriction': { None: '제한 없음', Dropped: '메시지 표시 안 함', Disabled: '채팅 끄기' },
  'content-log-level': { error: '오류', warning: '경고', info: '정보', verbose: '상세' },
  'server-authoritative-entity-attack-request-validation': { disabled: '끔', observe: '기록만', enforce: '적용' },
  'server-authoritative-entity-attack-range-validation': { disabled: '끔', observe: '기록만', enforce: '적용' },
};

export function settingLabel(key: string): string {
  return SETTING_TEXT[key]?.label ?? key;
}

export function optionLabel(key: string, option: string): string {
  return OPTION_TEXT[key]?.[option] ?? option;
}
