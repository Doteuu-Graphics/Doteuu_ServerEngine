import type { PixelIconName } from './pixelArt';

// 화면 이동. 주소의 # 뒤를 쓰므로 뒤로 가기·새로고침이 동작하고, 엔진은 경로마다 처리할 필요가 없다.

export type ServerSection =
  | 'overview'
  | 'console'
  | 'players'
  | 'tuning'
  | 'properties'
  | 'network'
  | 'manage';
export type SettingsSection = 'appearance' | 'network' | 'services' | 'about';

export type Route =
  | { page: 'dashboard' }
  | { page: 'servers' }
  | { page: 'create' }
  | { page: 'server'; id: string; section: ServerSection }
  | { page: 'settings'; section: SettingsSection };

export const SERVER_MENU: { id: ServerSection; label: string; icon: string; pixel: PixelIconName }[] = [
  { id: 'overview', label: '개요', icon: 'overview', pixel: 'compass' },
  { id: 'console', label: '콘솔', icon: 'console', pixel: 'book' },
  { id: 'players', label: '플레이어', icon: 'users', pixel: 'head' },
  { id: 'tuning', label: '조정', icon: 'tune', pixel: 'clock' },
  { id: 'properties', label: '서버 설정', icon: 'sliders', pixel: 'anvil' },
  { id: 'network', label: '외부 접속', icon: 'network', pixel: 'globe' },
  { id: 'manage', label: '관리', icon: 'wrench', pixel: 'chest' },
];

export const SETTINGS_MENU: { id: SettingsSection; label: string; icon: string; pixel: PixelIconName }[] = [
  { id: 'appearance', label: '화면', icon: 'appearance', pixel: 'sun' },
  { id: 'network', label: '네트워크', icon: 'network', pixel: 'globe' },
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
  #guard: (() => boolean) | null = null;
  // 첫 주소의 #token=... 이 되돌리기로 다시 나타나지 않도록 화면 경로만 기억한다
  #current = location.hash.startsWith('#/') ? location.hash : '';

  constructor() {
    this.#remember(this.route);
    window.addEventListener('hashchange', () => {
      // 저장하지 않은 변경이 있어 사용자가 이동을 취소하면 주소를 되돌린다
      if (this.#guard && !this.#guard()) {
        history.replaceState(null, '', this.#current || location.pathname + location.search);
        return;
      }
      this.#current = location.hash;
      this.route = parseRoute(location.hash);
      this.#remember(this.route);
    });
  }

  /** 화면을 떠나기 전 확인 함수를 등록한다. 돌려준 함수를 호출하면 해제된다. */
  setGuard(guard: () => boolean): () => void {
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
