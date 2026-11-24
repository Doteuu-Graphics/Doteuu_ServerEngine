// 앱 안에서 그리는 확인 창. 브라우저 기본 confirm()은 내장 브라우저·웹뷰에 따라 아예 뜨지 않고
// 취소로 처리되는 경우가 있어(2026-11-24 실제 테스트) 쓰지 않는다.

export type ConfirmOptions = {
  title: string;
  message?: string;
  confirmLabel?: string;
  cancelLabel?: string;
  /** 되돌리기 어려운 작업이면 확인 버튼을 위험 색으로 */
  danger?: boolean;
};

type Pending = ConfirmOptions & { resolve: (ok: boolean) => void };

class ConfirmState {
  current = $state<Pending | null>(null);

  ask(options: ConfirmOptions): Promise<boolean> {
    // 이미 떠 있는 창은 취소로 닫고 새 질문을 띄운다
    this.current?.resolve(false);
    return new Promise((resolve) => {
      this.current = { ...options, resolve };
    });
  }

  answer(ok: boolean) {
    const pending = this.current;
    this.current = null;
    pending?.resolve(ok);
  }
}

export const confirmState = new ConfirmState();

export function askConfirm(options: ConfirmOptions): Promise<boolean> {
  return confirmState.ask(options);
}
