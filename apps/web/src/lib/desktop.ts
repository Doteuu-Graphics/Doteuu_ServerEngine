// 데스크톱 앱(테두리 없는 창)의 창 버튼. 엔진 UI는 Tauri IPC를 쓰지 않지만(D-009),
// 창 버튼만은 셸이 이 UI 주소에 최소·최대화·닫기·끌기 권한만 열어 준다(apps/desktop).
// 브라우저(원격 접속)에서는 이 객체가 없어 버튼을 숨긴다.

type Internals = { invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> };

const internals = (globalThis as { __TAURI_INTERNALS__?: Internals }).__TAURI_INTERNALS__;

export const inDesktop = internals !== undefined;

function windowCall<T>(cmd: string): Promise<T> {
  if (!internals) return Promise.reject(new Error('not in the desktop app'));
  return internals.invoke(`plugin:window|${cmd}`, { label: 'main' }) as Promise<T>;
}

export const desktop = {
  minimize: () => windowCall<void>('minimize'),
  toggleMaximize: () => windowCall<void>('toggle_maximize'),
  close: () => windowCall<void>('close'),
  isMaximized: () => windowCall<boolean>('is_maximized'),
};
