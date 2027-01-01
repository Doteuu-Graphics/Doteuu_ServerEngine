import type { PixelIconName } from './pixelArt';

// 화면 이동. 주소의 # 뒤를 쓰므로 뒤로 가기·새로고침이 동작하고, 엔진은 경로마다 처리할 필요가 없다.

export type ServerSection =
  | 'overview'
  | 'console'
  | 'events'
  | 'logs'
  | 'world'
  | 'players'
  | 'plugins'
  | 'tuning'
  | 'properties'
  | 'files'
  | 'network'
  | 'maintenance'
  | 'mail'
  | 'backup'
  | 'manage';
export type SettingsSection = 'appearance' | 'network' | 'remote' | 'database' | 'services' | 'about';

/** 베드락 전용 화면 (자바는 M6-d 이후) */
const BEDROCK_ONLY: ServerSection[] = ['world', 'tuning'];
/** 자바 전용 화면 */
const JAVA_ONLY: ServerSection[] = ['plugins', 'maintenance', 'mail'];
/** 프록시(Velocity)에 없는 화면 */
const NOT_FOR_PROXY: ServerSection[] = ['properties', 'mail'];

/** 메뉴 이름 (모드 서버의 플러그인 화면은 "모드") */
export function sectionLabel(section: ServerSection, instance: { software?: string } | null): string {
  if (section === 'plugins' && ['fabric', 'neoforge', 'forge'].includes(instance?.software ?? '')) return '모드';
  return SERVER_MENU.find((m) => m.id === section)?.label ?? '';
}

/** 이 서버에서 쓸 수 있는 화면인지 */
export function sectionAvailable(
  section: ServerSection,
  instance: { kind: 'bedrock' | 'java'; software?: string } | null,
): boolean {
  if (!instance) return true;
  if (instance.kind === 'bedrock') return !JAVA_ONLY.includes(section);
  if (BEDROCK_ONLY.includes(section)) return false;
  return !(instance.software === 'velocity' && NOT_FOR_PROXY.includes(section));
}

export type Route =
  | { page: 'dashboard' }
  | { page: 'servers' }
  | { page: 'create' }
  | { page: 'server'; id: string; section: ServerSection }
  | { page: 'settings'; section: SettingsSection };

export const SERVER_MENU: { id: ServerSection; label: string; icon: string; pixel: PixelIconName }[] = [
  { id: 'overview', label: '개요', icon: 'overview', pixel: 'compass' },
  { id: 'console', label: '콘솔', icon: 'console', pixel: 'book' },
  { id: 'events', label: '이벤트', icon: 'bell', pixel: 'bell' },
  { id: 'logs', label: '로그', icon: 'list', pixel: 'scroll' },
  { id: 'world', label: '월드', icon: 'network', pixel: 'map' },
  { id: 'players', label: '플레이어', icon: 'users', pixel: 'head' },
  { id: 'plugins', label: '플러그인', icon: 'list', pixel: 'pickaxe' },
  { id: 'tuning', label: '조정', icon: 'tune', pixel: 'clock' },
  { id: 'properties', label: '서버 설정', icon: 'sliders', pixel: 'anvil' },
  { id: 'files', label: '설정 파일', icon: 'list', pixel: 'book' },
  { id: 'network', label: '외부 접속', icon: 'network', pixel: 'globe' },
  { id: 'maintenance', label: '점검', icon: 'bell', pixel: 'clock' },
  { id: 'mail', label: '메일', icon: 'list', pixel: 'scroll' },
  { id: 'backup', label: '백업', icon: 'archive', pixel: 'vault' },
  { id: 'manage', label: '관리', icon: 'wrench', pixel: 'chest' },
];

export const SETTINGS_MENU: { id: SettingsSection; label: string; icon: string; pixel: PixelIconName }[] = [
  { id: 'appearance', label: '화면', icon: 'appearance', pixel: 'sun' },
  { id: 'network', label: '네트워크', icon: 'network', pixel: 'globe' },
  { id: 'remote', label: '원격 접속', icon: 'link', pixel: 'compass' },
  { id: 'database', label: '데이터베이스', icon: 'archive', pixel: 'chest' },
  { id: 'services', label: '외부 서비스', icon: 'link', pixel: 'bell' },
  { id: 'about', label: '정보', icon: 'info', pixel: 'scroll' },
];

export const href = {
  dashboard: '#/',
  servers: '#/servers',
  create: '#/servers/new',
  server: (id: string, section: ServerSection = 'overview') =>
    `#/servers/${encodeURIComponent(id)}/${section}`,
  settings: (section: SettingsSection = 'appearance') => `#/settings/${section}`,
};

export function parseRoute(hash: string): Route {
  const parts = hash.replace(/^#\/?/, '').split('/').filter(Boolean);
  if (parts[0] === 'servers') {
    if (parts.length === 1) return { page: 'servers' };
    if (parts[1] === 'new') return { page: 'create' };
    const section = SERVER_MENU.find((m) => m.id === parts[2])?.id ?? 'overview';
    return { page: 'server', id: decodeURIComponent(parts[1]), section };
  }
  if (parts[0] === 'settings') {
    return {
      page: 'settings',
      section: SETTINGS_MENU.find((m) => m.id === parts[1])?.id ?? 'appearance',
    };
  }
  return { page: 'dashboard' };
}

class Router {
  route = $state<Route>(parseRoute(location.hash));
  /** 설정에서 나갈 때 돌아갈 메인 화면 */
  settingsExit = $state<string>(href.dashboard);
  #guard: (() => boolean | Promise<boolean>) | null = null;
  /** 확인 창에서 허락한 이동은 다시 묻지 않는다 */
  #approved = false;
  // 첫 주소의 #token=... 이 되돌리기로 다시 나타나지 않도록 화면 경로만 기억한다
  #current = location.hash.startsWith('#/') ? location.hash : '';

  constructor() {
    this.#remember(this.route);
    window.addEventListener('hashchange', () => {
      const target = location.hash;
      // 저장하지 않은 변경이 있으면 주소를 되돌려 두고, 사용자가 허락하면 다시 이동한다
      if (this.#guard && !this.#approved) {
        const verdict = this.#guard();
        if (verdict !== true) {
          history.replaceState(null, '', this.#current || location.pathname + location.search);
          if (verdict !== false) {
            verdict.then((ok) => {
              if (!ok) return;
              this.#approved = true;
              location.hash = target;
            });
          }
          return;
        }
      }
      this.#approved = false;
      this.#current = location.hash;
      this.route = parseRoute(location.hash);
      this.#remember(this.route);
    });
  }

  /** 화면을 떠나기 전 확인 함수를 등록한다. 돌려준 함수를 호출하면 해제된다. */
  setGuard(guard: () => boolean | Promise<boolean>): () => void {
    this.#guard = guard;
    return () => {
      if (this.#guard === guard) this.#guard = null;
    };
  }

  go(target: string) {
    location.hash = target;
  }

  #remember(route: Route) {
    if (route.page === 'dashboard') this.settingsExit = href.dashboard;
    else if (route.page !== 'settings') this.settingsExit = href.servers;
  }
}

export const router = new Router();
