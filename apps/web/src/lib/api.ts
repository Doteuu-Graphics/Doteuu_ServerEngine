// 엔진 API 클라이언트. 데스크톱 창과 원격 브라우저가 똑같이 사용한다.

const TOKEN_KEY = 'dse.token';
let token: string | null = null;

/**
 * 엔진이 URL 조각(#token=...)으로 넘겨준 로컬 토큰을 읽어 보관하고 주소창에서 지운다.
 * 조각(#)은 서버로 전송되지 않으므로 서버 로그에 남지 않는다.
 */
export function captureTokenFromUrl(): void {
  const params = new URLSearchParams(location.hash.slice(1));
  const fromUrl = params.get('token');
  if (fromUrl) {
    token = fromUrl;
    try {
      sessionStorage.setItem(TOKEN_KEY, fromUrl);
    } catch {
      /* 저장소를 못 써도 이번 페이지 동안은 메모리 값으로 동작 */
    }
    history.replaceState(null, '', location.pathname + location.search);
    return;
  }
  try {
    token = sessionStorage.getItem(TOKEN_KEY);
  } catch {
    token = null;
  }
}

export class ApiError extends Error {
  constructor(
    readonly status: number,
    message: string,
  ) {
    super(message);
  }
}

async function request<T>(path: string, init: RequestInit = {}): Promise<T> {
  const headers = new Headers(init.headers);
  if (token) headers.set('Authorization', `Bearer ${token}`);
  const res = await fetch(`/api/v1${path}`, { ...init, headers });
  if (!res.ok) throw new ApiError(res.status, `${res.status} ${res.statusText}`);
  return (await res.json()) as T;
}

// ---- 타입 (추후 Rust 타입에서 자동 생성 예정) ----

export interface EngineInfo {
  name: string;
  version: string;
  os: string;
  arch: string;
  uptimeSecs: number;
  dataRoot: string;
  dataRootMode: 'portable' | 'installed' | 'custom';
  instanceCount: number;
}

export type ServerKind = 'bedrock' | 'java';
export type InstanceStatus = 'stopped' | 'starting' | 'running' | 'stopping' | 'crashed';

export interface InstanceSummary {
  id: string;
  name: string;
  kind: ServerKind;
  sourceType: 'vanilla' | 'custom';
  version: string | null;
  createdAt: string;
  status: InstanceStatus;
}

export const api = {
  engine: () => request<EngineInfo>('/engine'),
  instances: () => request<InstanceSummary[]>('/instances'),
  instance: (id: string) => request<InstanceSummary>(`/instances/${encodeURIComponent(id)}`),
};
