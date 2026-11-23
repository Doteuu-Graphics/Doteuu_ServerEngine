//! `server.properties` 읽기/수정. 주석·빈 줄·키 순서·줄바꿈 형식을 그대로 보존한다.

/// 키의 현재 값
pub fn get<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().find_map(|line| {
        let (k, v) = split_entry(line)?;
        (k == key).then_some(v)
    })
}

/// 값 적용: 이미 있는 키는 그 줄의 값만 바꾸고, 없는 키는 끝에 추가한다.
pub fn apply(text: &str, values: &[(&str, String)]) -> String {
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut applied = vec![false; values.len()];
    let mut out: Vec<String> = text
        .lines()
        .map(|line| {
            if let Some((key, _)) = split_entry(line)
                && let Some(i) = values.iter().position(|(k, _)| *k == key)
            {
                applied[i] = true;
                return format!("{key}={}", values[i].1);
            }
            line.to_owned()
        })
        .collect();
    for (i, (key, value)) in values.iter().enumerate() {
        if !applied[i] {
            out.push(format!("{key}={value}"));
        }
    }
    let mut result = out.join(newline);
    result.push_str(newline);
    result
}

/// `key=value` 줄이면 (키, 값). 주석·빈 줄은 None
fn split_entry(line: &str) -> Option<(&str, &str)> {
    let trimmed = line.trim_start();
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('!') {
        return None;
    }
    let (k, v) = trimmed.split_once('=')?;
    Some((k.trim(), v.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "server-name=Dedicated Server\n# Used as the server name\n\ngamemode=survival\n# Allowed values: \"survival\"\nserver-port=19132\n";

    #[test]
    fn replaces_in_place_and_keeps_comments() {
        let out = apply(
            SAMPLE,
            &[("gamemode", "creative".into()), ("server-port", "19134".into())],
        );
        assert_eq!(
            out,
            "server-name=Dedicated Server\n# Used as the server name\n\ngamemode=creative\n# Allowed values: \"survival\"\nserver-port=19134\n"
        );
    }

    #[test]
    fn appends_missing_keys() {
        let out = apply("a=1\n", &[("b", "2".into())]);
        assert_eq!(out, "a=1\nb=2\n");
    }

    #[test]
    fn keeps_crlf() {
        let out = apply("a=1\r\n# c\r\n", &[("a", "9".into())]);
        assert_eq!(out, "a=9\r\n# c\r\n");
    }

    #[test]
    fn get_reads_values() {
        assert_eq!(get(SAMPLE, "server-port"), Some("19132"));
        assert_eq!(get(SAMPLE, "server-name"), Some("Dedicated Server"));
        assert_eq!(get(SAMPLE, "missing"), None);
    }
}
