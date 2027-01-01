//! 설정 파일의 `키 = 값`을 모양 그대로 두고 읽고 바꾸기 (yml · toml · json · HOCON · properties)
//!
//! 모드·플러그인마다 형식이 달라 줄 단위로 읽는다. 주석·차례·들여쓰기·따옴표는 건드리지 않고 값이 있는 자리만 바꾼다.
//! 한 줄에 여러 값을 적은 파일처럼 읽지 못하는 모양은 **없는 것으로** 친다 (짐작해서 고치지 않는다).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Yaml,
    Toml,
    /// JSON · JSON5 · HOCON
    Braces,
    Properties,
}

pub fn format_of(path: &str) -> Option<Format> {
    Some(match path.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
        "yml" | "yaml" => Format::Yaml,
        "toml" => Format::Toml,
        "json" | "json5" | "jsonc" | "conf" | "hocon" => Format::Braces,
        "properties" => Format::Properties,
        _ => return None,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// 구역부터 키까지
    pub path: Vec<String>,
    pub value: String,
    quote: Option<char>,
    /// 파일에서 값이 있는 자리 (따옴표 포함)
    start: usize,
    end: usize,
}

impl Entry {
    pub fn key(&self) -> &str {
        self.path.last().map_or("", String::as_str)
    }
    pub fn section(&self) -> &[String] {
        &self.path[..self.path.len().saturating_sub(1)]
    }
}

/// 값의 글자와 길이 (`rest`는 값이 시작하는 곳부터 줄 끝까지)
fn value(rest: &str, format: Format) -> Option<(String, Option<char>, usize)> {
    if let Some(q @ ('"' | '\'')) = rest.chars().next().filter(|_| format != Format::Properties) {
        let mut out = String::new();
        let mut chars = rest.char_indices().skip(1).peekable();
        while let Some((i, c)) = chars.next() {
            if c == '\\' && q == '"' {
                out.push(chars.next()?.1);
            } else if c == q && q == '\'' && format == Format::Yaml && chars.peek().is_some_and(|(_, n)| *n == q) {
                out.push(q);
                chars.next();
            } else if c == q {
                return Some((out, Some(q), i + 1));
            } else {
                out.push(c);
            }
        }
        return None;
    }
    let end = match format {
        Format::Properties => rest.len(),
        Format::Yaml => rest.find(" #").unwrap_or(rest.len()),
        Format::Toml => rest.find('#').unwrap_or(rest.len()),
        Format::Braces => [" //", "#", ",", "}"].iter().filter_map(|m| rest.find(m)).min().unwrap_or(rest.len()),
    };
    let text = rest[..end].trim_end();
    // 목록·묶음·여러 줄 글은 다루지 않는다
    (!text.starts_with(['[', '{', '|', '>', '&', '*'])).then(|| (text.to_owned(), None, text.len()))
}

/// 키 이름과 그 뒤 (구분자 다음)의 위치
fn key_of(line: &str, separators: &[char]) -> Option<(String, usize)> {
    if let Some(q @ ('"' | '\'')) = line.chars().next() {
        let close = line[1..].find(q)? + 1;
        let after = &line[close + 1..];
        let gap = after.len() - after.trim_start().len();
        after.trim_start().starts_with(separators).then(|| (line[1..close].to_owned(), close + 1 + gap + 1))
    } else {
        let at = line.find(separators)?;
        let key = line[..at].trim_end();
        (!key.is_empty() && !key.contains(['{', '}', '[', ']', '"'])).then(|| (key.to_owned(), at + 1))
    }
}

/// 파일의 모든 `키 = 값`
pub fn entries(format: Format, text: &str) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut stack: Vec<(usize, String)> = Vec::new();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let line_start = offset;
        offset += line.len();
        let body = line.trim_end();
        let trimmed = body.trim_start_matches('\u{feff}').trim_start();
        let indent = body.len() - trimmed.len();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("//") || trimmed.starts_with("/*") || trimmed.starts_with('*') {
            continue;
        }
        let separators: &[char] = match format {
            Format::Yaml => &[':'],
            Format::Toml | Format::Properties => &['='],
            Format::Braces => &[':', '='],
        };
        match format {
            Format::Toml if trimmed.starts_with('[') => {
                let name = trimmed.trim_start_matches('[').split(']').next().unwrap_or("");
                stack = name.split('.').map(|s| (0, s.trim().trim_matches(['"', '\'']).to_owned())).collect();
                continue;
            }
            Format::Yaml if trimmed.starts_with('-') => continue,
            Format::Braces => {
                if trimmed.starts_with(['}', ']']) {
                    for c in trimmed.chars() {
                        match c {
                            '}' | ']' => _ = stack.pop(),
                            ' ' | ',' => {}
                            _ => break,
                        }
                    }
                    continue;
                }
                if trimmed == "{" || trimmed == "[" {
                    stack.push((0, String::new()));
                    continue;
                }
                // HOCON의 `이름 {`
                if let Some(name) = trimmed.strip_suffix('{')
                    && !name.contains([':', '='])
                {
                    stack.push((0, name.trim().trim_matches('"').to_owned()));
                    continue;
                }
            }
            _ => {}
        }
        let Some((key, after)) = key_of(trimmed, separators) else { continue };
        let rest = &trimmed[after..];
        let gap = rest.len() - rest.trim_start().len();
        let rest = rest.trim_start();
        if format == Format::Yaml {
            while stack.last().is_some_and(|(i, _)| *i >= indent) {
                stack.pop();
            }
        }
        if format == Format::Braces && rest.starts_with(['{', '[']) {
            let close = if rest.starts_with('{') { '}' } else { ']' };
            if !rest.contains(close) {
                stack.push((0, key));
            }
            continue;
        }
        if let Some((v, quote, len)) = value(rest, format) {
            let start = line_start + indent + after + gap;
            let path = stack.iter().map(|(_, k)| k).filter(|k| !k.is_empty()).chain([&key]).cloned().collect();
            out.push(Entry { path, value: v, quote, start, end: start + len });
        }
        if format == Format::Yaml {
            stack.push((indent, key));
        }
    }
    out
}

/// 값 자리에 넣을 글자. `bare`면 숫자·참거짓이라 원래 따옴표가 없었으면 그대로 둔다
fn written(entry: &Entry, format: Format, new: &str, bare: bool) -> String {
    match entry.quote {
        _ if format == Format::Properties => new.to_owned(),
        None if bare => new.to_owned(),
        Some('\'') if format == Format::Yaml => format!("'{}'", new.replace('\'', "''")),
        Some('\'') if !new.contains('\'') => format!("'{new}'"),
        None if format == Format::Yaml => format!("'{}'", new.replace('\'', "''")),
        _ => format!("\"{}\"", new.replace('\\', "\\\\").replace('"', "\\\"")),
    }
}

/// 바꿀 값: (항목, 새 값, 숫자·참거짓인지)
pub fn replace(format: Format, text: &str, changes: &[(&Entry, &str, bool)]) -> String {
    let mut changes: Vec<_> = changes.to_vec();
    changes.sort_by_key(|(e, _, _)| std::cmp::Reverse(e.start));
    let mut out = text.to_owned();
    for (e, new, bare) in changes {
        let new = written(e, format, new, bare);
        // `키:` 처럼 값이 비어 있으면 한 칸 띄운다
        let space = if e.start == e.end && format != Format::Properties && !text[..e.start].ends_with(' ') { " " } else { "" };
        out.replace_range(e.start..e.end, &format!("{space}{new}"));
    }
    out
}

pub fn get<S: AsRef<str>>(path: &str, text: &str, key: &[S]) -> Option<String> {
    find(path, text, key).map(|(_, e)| e.value)
}

/// 글자 값을 바꾼다. 그 키가 없으면 `None`
pub fn set<S: AsRef<str>>(path: &str, text: &str, key: &[S], new: &str) -> Option<String> {
    let (format, e) = find(path, text, key)?;
    Some(replace(format, text, &[(&e, new, false)]))
}

fn find<S: AsRef<str>>(path: &str, text: &str, key: &[S]) -> Option<(Format, Entry)> {
    let format = format_of(path)?;
    let same = |e: &Entry| e.path.len() == key.len() && e.path.iter().zip(key).all(|(a, b)| a == b.as_ref());
    entries(format, text).into_iter().find(same).map(|e| (format, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_format_is_read_and_changed_in_place() {
        for (path, text, want) in [
            ("a.yml", "# note\ndb:\n  host: localhost # here\n  pass: ''\nother: 1\n", "# note\ndb:\n  host: '10' # here\n  pass: ''\nother: 1\n"),
            ("a.toml", "[db]\nhost = \"localhost\" # here\npass = \"\"\n[other]\nhost = \"x\"\n", "[db]\nhost = \"10\" # here\npass = \"\"\n[other]\nhost = \"x\"\n"),
            ("a.json", "{\n  \"db\": {\n    \"host\": \"localhost\",\n    \"pass\": \"\"\n  },\n  \"host\": 1\n}\n", "{\n  \"db\": {\n    \"host\": \"10\",\n    \"pass\": \"\"\n  },\n  \"host\": 1\n}\n"),
            ("a.conf", "db {\n  // a\n  host = localhost\n  pass = \"\"\n}\nhost = \"y\"\n", "db {\n  // a\n  host = \"10\"\n  pass = \"\"\n}\nhost = \"y\"\n"),
            ("a.json5", "{\r\n  db: {\r\n    host: 'localhost',\r\n    pass: '',\r\n  },\r\n}\r\n", "{\r\n  db: {\r\n    host: '10',\r\n    pass: '',\r\n  },\r\n}\r\n"),
        ] {
            assert_eq!(get(path, text, &["db", "host"]).as_deref(), Some("localhost"), "{path}");
            assert_eq!(get(path, text, &["db", "pass"]).as_deref(), Some(""), "{path}");
            assert_eq!(set(path, text, &["db", "host"], "10").as_deref(), Some(want), "{path}");
            assert_eq!(set(path, text, &["db", "none"], "10"), None);
        }
        assert_eq!(set("a.properties", "db.host=x\n", &["db.host"], "127.0.0.1:3307").as_deref(), Some("db.host=127.0.0.1:3307\n"));
        assert_eq!(set("a.yml", "a:\nb: 1\n", &["a"], "x").as_deref(), Some("a: 'x'\nb: 1\n"));
    }

    #[test]
    fn quotes_in_values_survive() {
        let text = set("a.json", "{\n  \"p\": \"a\\\"b\"\n}", &["p"], "q\\\"").unwrap();
        assert_eq!(get("a.json", &text, &["p"]).as_deref(), Some("q\\\""));
        let text = set("a.yml", "p: 'it''s'\n", &["p"], "o'k").unwrap();
        assert_eq!((text.as_str(), get("a.yml", &text, &["p"]).as_deref()), ("p: 'o''k'\n", Some("o'k")));
    }
}
