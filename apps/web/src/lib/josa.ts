// 이름 뒤 조사를 받침에 맞춰 고른다 ("LuckPerms를", "점검용 서버를", "config.yml을", "26.3으로")

type Final = 'none' | 'rieul' | 'other';

/** 숫자는 읽는 소리로: 영·삼·육은 받침, 일·칠·팔은 ㄹ 받침 */
const DIGIT: Final[] = ['other', 'rieul', 'none', 'other', 'none', 'none', 'other', 'rieul', 'rieul', 'none'];

function finalOf(word: string): Final {
  // 끝의 닫는 괄호·따옴표·점은 읽지 않는다 ("26.3 (빌드 45)" → 45)
  const s = word.replace(/[\s)\]}"'.]+$/, '');
  const last = s[s.length - 1];
  if (!last) return 'none';
  const code = last.charCodeAt(0);
  if (code >= 0xac00 && code <= 0xd7a3) {
    const f = (code - 0xac00) % 28;
    return f === 0 ? 'none' : f === 8 ? 'rieul' : 'other';
  }
  if (last >= '0' && last <= '9') return DIGIT[+last];
  // 영어는 끝소리로 어림한다: l은 ㄹ, m·n(ng 포함)은 받침
  if (/l$/i.test(s)) return 'rieul';
  return /[mn]$/i.test(s) ? 'other' : 'none';
}

/** 을/를만 (낱말을 따로 꾸밀 때) */
export const eulOf = (word: string) => (finalOf(word) === 'none' ? '를' : '을');

/** 을/를 */
export const eul = (word: string) => `${word}${eulOf(word)}`;

/** 으로/로 (받침 없음·ㄹ 받침은 "로") */
export const ro = (word: string) => `${word}${finalOf(word) === 'other' ? '으로' : '로'}`;
