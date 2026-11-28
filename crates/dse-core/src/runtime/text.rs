//! 서버 콘솔 입출력 인코딩.
//!
//! 2026-11-19 BDS 1.26.66.1(Windows, 한국어 CP949)에서 확인한 동작:
//! - **출력**: 대부분 UTF-8이지만, 일부 줄(예: server.properties 내용)은 시스템 ANSI 코드 페이지(CP949)로
//!   나온다. → 올바른 UTF-8이면 그대로, 아니면 ANSI 코드 페이지로 해석한다.
//! - **입력**: stdin이 파이프면 `ReadFile`로 읽은 각 바이트를 Latin-1 문자 하나로 받아들인다. UTF-8로 보내도,
//!   CP949로 보내도 한글이 깨진다(`allowlist add 도트테스트` → `ëí¸íì¤í¸`). stdin이 콘솔이면 `ReadConsoleW`로
//!   유니코드를 받아 정상이다. → Windows에서는 ConPTY로 콘솔 입력을 준다([`super::conpty`]).
//!   ConPTY를 못 쓰는 경우에만 ASCII 명령으로 제한한다([`super::LaunchSpec::ascii_only_input`]).

/// 서버 출력 한 줄을 문자열로. 터미널 제어 문자열(색 등)은 지운다 —
/// 자바 서버(Paper·Velocity)와 플러그인이 콘솔에 색을 넣는다 (2026-11-28 Velocity 4.3.1 실측).
pub fn decode_output(bytes: &[u8]) -> String {
    let text = match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => decode_ansi(bytes),
    };
    if text.contains(ESC) { strip_escapes(&text) } else { text }
}

const ESC: char = '\u{1b}';
const BEL: char = '\u{7}';

/// `ESC [ 인자 끝문자`(CSI)와 `ESC ] … BEL 또는 ESC \`(OSC)를 지운다. 그 밖의 ESC는 ESC만 지운다.
fn strip_escapes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != ESC {
            out.push(c);
            continue;
        }
        match chars.peek() {
            Some('[') => {
                chars.next();
                // 인자·중간 문자 뒤의 끝문자(0x40–0x7E)까지
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                while let Some(c) = chars.next() {
                    if c == BEL {
                        break;
                    }
                    if c == ESC && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(windows)]
fn decode_ansi(bytes: &[u8]) -> String {
    use windows_sys::Win32::Globalization::{CP_ACP, MultiByteToWideChar};
    let lossy = || String::from_utf8_lossy(bytes).into_owned();
    let Ok(len) = i32::try_from(bytes.len()) else {
        return lossy();
    };
    if len == 0 {
        return String::new();
    }
    // SAFETY: 입력 버퍼와 길이가 일치하고, 출력 버퍼는 첫 호출이 알려준 크기로 할당한다.
    let needed =
        unsafe { MultiByteToWideChar(CP_ACP, 0, bytes.as_ptr(), len, std::ptr::null_mut(), 0) };
    if needed <= 0 {
        return lossy();
    }
    let mut wide = vec![0u16; needed as usize];
    let written =
        unsafe { MultiByteToWideChar(CP_ACP, 0, bytes.as_ptr(), len, wide.as_mut_ptr(), needed) };
    if written <= 0 {
        return lossy();
    }
    String::from_utf16_lossy(&wide[..written as usize])
}

#[cfg(not(windows))]
fn decode_ansi(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_terminal_colors() {
        let line = "[15:50:53 INFO]: \u{1b}[38;5;11m플레이어 \u{1b}[38;5;10m0\u{1b}[0m명\u{1b}]0;title\u{7}";
        assert_eq!(decode_output(line.as_bytes()), "[15:50:53 INFO]: 플레이어 0명");
        assert_eq!(decode_output(b"no escapes"), "no escapes");
    }

    #[test]
    fn utf8_passes_through() {
        assert_eq!(decode_output("안녕 hello".as_bytes()), "안녕 hello");
    }

    /// 한국어 Windows(CP949)에서만 의미 있는 검사
    #[cfg(windows)]
    #[test]
    fn cp949_output_on_korean_windows() {
        let acp = unsafe { windows_sys::Win32::Globalization::GetACP() };
        if acp != 949 {
            return;
        }
        let cp949 = [0xC5, 0xD7, 0xBD, 0xBA, 0xC6, 0xAE]; // "테스트"
        assert_eq!(decode_output(&cp949), "테스트");
    }
}
