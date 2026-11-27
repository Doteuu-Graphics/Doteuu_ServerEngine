// 화면 환경설정. 데스크톱은 실행마다 포트가 바뀌어 브라우저 저장소가 유지되지 않으므로 엔진에 저장한다 (D-025).

import { api, type CloseAction, type PlayerListView, type ServerListView, type ThemePreference } from './api';

function applyTheme(theme: ThemePreference) {
  const root = document.documentElement;
  if (theme === 'system') delete root.dataset.theme;
  else root.dataset.theme = theme;
}

class Preferences {
  theme = $state<ThemePreference>('system');
  serverView = $state<ServerListView>('list');
  playerView = $state<PlayerListView>('list');
  closeAction = $state<CloseAction>('whenRunning');

  /** 저장된 값을 적용한다. 실패하면 기본값(시스템 테마, 리스트)을 그대로 쓴다. */
  async load(): Promise<void> {
    try {
      const saved = await api.uiPreferences();
      this.theme = saved.theme;
      this.serverView = saved.serverView;
      this.playerView = saved.playerView;
      this.closeAction = saved.closeAction ?? 'whenRunning';
      applyTheme(saved.theme);
    } catch {
      /* 인증 전이거나 엔진 연결 실패 */
    }
  }

  async setTheme(next: ThemePreference): Promise<void> {
    const previous = this.theme;
    this.theme = next;
    applyTheme(next);
    try {
      await api.updateUiPreferences({ theme: next });
    } catch (e) {
      this.theme = previous;
      applyTheme(previous);
      throw e;
    }
  }

  async setServerView(next: ServerListView): Promise<void> {
    const previous = this.serverView;
    this.serverView = next;
    try {
      await api.updateUiPreferences({ serverView: next });
    } catch (e) {
      this.serverView = previous;
      throw e;
    }
  }

  async setCloseAction(next: CloseAction): Promise<void> {
    const previous = this.closeAction;
    this.closeAction = next;
    try {
      await api.updateUiPreferences({ closeAction: next });
    } catch (e) {
      this.closeAction = previous;
      throw e;
    }
  }

  async setPlayerView(next: PlayerListView): Promise<void> {
    const previous = this.playerView;
    this.playerView = next;
    try {
      await api.updateUiPreferences({ playerView: next });
    } catch (e) {
      this.playerView = previous;
      throw e;
    }
  }
}

export const prefs = new Preferences();
