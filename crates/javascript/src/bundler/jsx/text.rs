//! Text, identifier, HTML entity, and edit-distance helpers for JSX lowering.

/// `web-view` -> `WebView`: a lowercase tag as the PascalCase name it
/// likely meant.
pub(super) fn pascal(tag: &str) -> String {
    tag.split(['-', '_'])
        .map(|part| {
            let mut chars = part.chars();
            chars.next().map_or_else(String::new, |c| {
                c.to_ascii_uppercase().to_string() + chars.as_str()
            })
        })
        .collect()
}

/// The edit distance of `a` and `b`, ignoring case.
pub(super) fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().map(|c| c.to_ascii_lowercase()).collect();
    let b: Vec<char> = b.chars().map(|c| c.to_ascii_lowercase()).collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let next = (prev + usize::from(ca != cb))
                .min(row[j] + 1)
                .min(row[j + 1] + 1);
            prev = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}

/// A JS string literal.
pub(super) fn quote(s: &str) -> String {
    serde_json::Value::String(s.to_owned()).to_string()
}

/// An object key: bare when it is an identifier, quoted otherwise.
pub(super) fn key(name: &str) -> String {
    let ident = !name.is_empty()
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '$')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
    if ident { name.to_owned() } else { quote(name) }
}

/// JSX text as React and Solid render it (Babel's algorithm): lines
/// trimmed except at the text's ends, whitespace-only lines dropped, the
/// rest joined with a space; entities decoded. One line keeps its spaces
/// (`{a} {b}`).
pub(super) fn clean_text(raw: &str) -> Option<String> {
    let lines: Vec<&str> = raw.split(['\n', '\r']).collect();
    let last_non_empty = lines
        .iter()
        .rposition(|l| l.contains(|c| c != ' ' && c != '\t'))
        .unwrap_or(0);
    let mut out = String::new();
    for (i, line) in lines.iter().enumerate() {
        let line = line.replace('\t', " ");
        let mut t: &str = &line;
        if i != 0 {
            t = t.trim_start();
        }
        if i != lines.len() - 1 {
            t = t.trim_end();
        }
        if t.is_empty() {
            continue;
        }
        out.push_str(t);
        if i != last_non_empty {
            out.push(' ');
        }
    }
    (!out.is_empty()).then(|| decode_entities(&out))
}

fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        // Search the bytes rather than slice the text: byte 12 may fall
        // inside a character (`& 中文测试`). `;` is ASCII, so its index is a
        // character boundary, which the slices below rely on.
        let Some(end) = rest.bytes().take(12).position(|b| b == b';') else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some('\u{a0}'),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| entity.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Whether cleaned JSX text is only spacing: what is left of whitespace
/// written on one line between children (`<Text>a</Text> <Text>b</Text>`).
pub(super) fn is_spacing(text: &str) -> bool {
    text.trim().is_empty()
}
