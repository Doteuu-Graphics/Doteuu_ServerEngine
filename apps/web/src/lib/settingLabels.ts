// server.properties 항목의 화면 문구. 엔진이 모르는 항목은 키 이름을 그대로 보여 준다.

import type { SettingGroup } from './api';
import { DIFFICULTY_LABEL, GAMEMODE_LABEL } from './labels';

export const SETTING_GROUPS: { id: SettingGroup; label: string; collapsed: boolean }[] = [
  { id: 'general', label: '일반', collapsed: false },
  { id: 'players', label: '플레이어', collapsed: false },
  { id: 'world', label: '월드', collapsed: false },
  { id: 'performance', label: '성능', collapsed: false },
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
};

/** 외부 접속 메뉴에서 바꿀 수 있는 보호 항목 */
export const EXTERNAL_KEYS = new Set(['server-port', 'server-portv6', 'server-udp-ports', 'allow-list']);

const OPTION_TEXT: Record<string, Record<string, string>> = {
  gamemode: GAMEMODE_LABEL,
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
