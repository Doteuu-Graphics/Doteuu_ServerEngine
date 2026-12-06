// 화면 문구 (한국어). 다국어(M2 이후)를 대비해 한곳에 모은다.

import type {
  Difficulty,
  GameMode,
  InstanceStatus,
  InstanceSummary,
  PermissionLevel,
  JavaSoftware,
  ServerKind,
  TaskStep,
} from './api';

export const KIND_LABEL: Record<ServerKind, string> = { bedrock: '베드락', java: '자바' };

export const SOFTWARE_LABEL: Record<JavaSoftware, string> = {
  vanilla: '바닐라',
  paper: 'Paper',
  velocity: 'Velocity',
  fabric: 'Fabric',
  neoforge: 'NeoForge',
  forge: 'Forge',
};

/** 목록에 보이는 종류 (예: "자바 · Paper", "베드락") */
export function kindLabel(i: { kind: ServerKind; software?: JavaSoftware }): string {
  return i.software ? `${KIND_LABEL[i.kind]} · ${SOFTWARE_LABEL[i.software]}` : KIND_LABEL[i.kind];
}

export const STATUS_LABEL: Record<InstanceStatus, string> = {
  stopped: '정지',
  starting: '시작 중',
  running: '실행 중',
  stopping: '종료 중',
  crashed: '비정상 종료',
};

/** 자동 재시작 대기까지 반영한 상태 문구 */
export function statusText(instance: InstanceSummary): string {
  return instance.recovery?.state === 'waiting' ? '재시작 대기' : STATUS_LABEL[instance.status];
}

export const MODE_LABEL = { portable: '포터블', installed: '설치형', custom: '사용자 지정' } as const;

export const GAMEMODE_LABEL: Record<GameMode, string> = {
  survival: '서바이벌',
  creative: '크리에이티브',
  adventure: '모험',
};

export const DIFFICULTY_LABEL: Record<Difficulty, string> = {
  peaceful: '평화로움',
  easy: '쉬움',
  normal: '보통',
  hard: '어려움',
};

export const PERMISSION_LABEL: Record<PermissionLevel, string> = {
  visitor: '방문자',
  member: '멤버',
  operator: '운영자',
};

export const PERMISSION_HELP: Record<PermissionLevel, string> = {
  visitor: '둘러볼 수만 있고 블록을 바꿀 수 없어요',
  member: '블록을 놓고 부수며 일반 플레이를 해요',
  operator: '명령어를 쓰고 다른 플레이어를 관리할 수 있어요',
};

export const TASK_STEPS:{ step: TaskStep; label: string }[] = [
  { step: 'resolve', label: '최신 버전 확인' },
  { step: 'download', label: '서버 파일 다운로드' },
  { step: 'verify', label: '파일 검증' },
  { step: 'install', label: '설치' },
  { step: 'configure', label: '설정 적용' },
  { step: 'register', label: '등록' },
];

/** 엔진 오류 코드 → 사용자 안내 */
export function friendlyError(code: string | null): string {
  switch (code) {
    case 'network_error':
      return '공식 서버에 연결하지 못했어요. 인터넷 연결을 확인하거나, 서버 파일을 직접 받아 올려 주세요.';
    case 'invalid_input':
      return '입력값을 확인해 주세요.';
    case 'invalid_file':
      return '서버 파일이 올바르지 않아요.';
    case 'conflict':
      return '지금 상태에서는 할 수 없는 작업이에요.';
    case 'unsupported':
      return '이 기기에서는 지원하지 않아요.';
    case 'permission_denied':
      return '권한이 없어요.';
    case 'instance_not_found':
      return '서버를 찾을 수 없어요.';
    default:
      return '문제가 생겼어요.';
  }
}
