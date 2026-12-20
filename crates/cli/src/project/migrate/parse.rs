//! Parsing helpers for Gradle Kotlin DSL manifests and brace-delimited blocks.

pub(super) fn extract_custom_repositories(
    text: &str,
    outer: &str,
    defaults: &[&str],
) -> Vec<String> {
    let Some((_, outer_block)) = find_brace_block(text, outer) else {
        return Vec::new();
    };
    let Some((_, repos_block)) = find_brace_block(&outer_block, "repositories") else {
        return Vec::new();
    };
    let Some(inner) = brace_inner(&repos_block) else {
        return Vec::new();
    };
    let mut extras = Vec::new();
    for line in inner.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || defaults.contains(&trimmed) {
            continue;
        }
        extras.push(trimmed.to_owned());
    }
    extras
}

pub(super) fn extract_root_project_name(text: &str) -> Option<String> {
    for line in text.lines() {
        if let Some(rest) = line.trim().strip_prefix("rootProject.name")
            && let Some(value) = rest.trim().strip_prefix('=')
        {
            let value = value.trim();
            if !value.is_empty() {
                return Some(value.to_owned());
            }
        }
    }
    None
}

pub(super) fn extract_extra_includes(text: &str) -> Vec<String> {
    let mut extras = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("include(") {
            if trimmed == "include(\":app\")" || trimmed == "include(\":app\", \":impasto-host\")" {
                continue;
            }
            if trimmed.contains(":impasto-host") {
                let cleaned = trimmed
                    .replace(", \":impasto-host\"", "")
                    .replace("\":impasto-host\", ", "")
                    .replace("\":impasto-host\"", "");
                if cleaned != "include(\":app\")" && cleaned != "include()" {
                    extras.push(cleaned);
                }
                continue;
            }
            extras.push(trimmed.to_owned());
        } else if trimmed.starts_with("project(") && !trimmed.contains("\":impasto-host\"") {
            extras.push(trimmed.to_owned());
        }
    }
    extras
}

pub(super) fn extract_namespace(text: &str) -> Option<String> {
    let (_, android_block) = find_brace_block(text, "android")?;
    for line in android_block.lines() {
        if let Some(rest) = line.trim().strip_prefix("namespace")
            && let Some(val) = rest.trim().strip_prefix('=')
        {
            let unquoted = val.trim().trim_matches('"');
            if !unquoted.is_empty() {
                return Some(unquoted.to_owned());
            }
        }
    }
    None
}

pub(super) fn extract_custom_dependencies(text: &str) -> Vec<String> {
    let Some((_, block)) = find_brace_block(text, "dependencies") else {
        return Vec::new();
    };
    let Some(inner) = brace_inner(&block) else {
        return Vec::new();
    };
    let mut skip_depth: usize = 0;
    let mut custom = Vec::new();
    for line in inner.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if skip_depth > 0 {
            skip_depth = skip_depth
                .saturating_add(trimmed.matches('{').count())
                .saturating_sub(trimmed.matches('}').count());
            continue;
        }
        if trimmed.starts_with("config.getProperty(\"plugin.modules\"") {
            skip_depth = trimmed
                .matches('{')
                .count()
                .saturating_sub(trimmed.matches('}').count());
            continue;
        }
        let is_framework = trimmed.contains("project(\":impasto-host\")")
            || trimmed.contains("implementation(project(it))")
            || trimmed.contains("androidx.activity:activity:")
            || trimmed.contains("androidx.core:core:")
            || trimmed.contains("androidx.window:window-java:");
        if !is_framework {
            custom.push(trimmed.to_owned());
        }
    }
    custom
}

pub(super) fn extract_custom_android_block(text: &str, name: &str) -> Option<String> {
    let (_, android_block) = find_brace_block(text, "android")?;
    let (_, block) = find_brace_block(&android_block, name)?;
    if name == "signingConfigs"
        && block.contains("impastoRelease")
        && !block.contains("create(\"release\"")
    {
        return None;
    }
    Some(block)
}

pub(super) fn extract_flavor_dimensions(text: &str) -> Option<String> {
    let (_, android_block) = find_brace_block(text, "android")?;
    android_block
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("flavorDimensions"))
        .map(str::to_owned)
}

pub(super) fn indent_block(block: &str, spaces: usize) -> String {
    let prefix = " ".repeat(spaces);
    block
        .lines()
        .map(|line| {
            let trimmed = line.trim_end();
            if trimmed.is_empty() {
                String::new()
            } else {
                format!("{prefix}{trimmed}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn find_brace_block(text: &str, header: &str) -> Option<(usize, String)> {
    let mut search_from = 0;
    while let Some(rel_pos) = text[search_from..].find(header) {
        let pos = search_from + rel_pos;
        let line_start = text[..pos].rfind('\n').map_or(0, |idx| idx + 1);
        let prefix = text[line_start..pos].trim();
        let after_header = &text[pos + header.len()..];
        let trimmed_after = after_header.trim_start();
        if !prefix.is_empty() && prefix != "override" && prefix != "private" {
            search_from = pos + header.len();
            continue;
        }
        // Make sure `header` is followed (possibly after `: BaseType()` etc.) by `{` on this statement.
        let mut brace_offset = None;
        for (idx, ch) in trimmed_after.char_indices() {
            if ch == '{' {
                brace_offset =
                    Some(pos + header.len() + (after_header.len() - trimmed_after.len()) + idx);
                break;
            }
            if ch == ';' {
                break;
            }
            if ch == '\n' && !trimmed_after[..idx].contains(':') {
                break;
            }
        }
        let Some(open_idx) = brace_offset else {
            search_from = pos + header.len();
            continue;
        };
        let close_idx = matching_brace(text, open_idx)?;
        let line_no = text[..line_start].bytes().filter(|&b| b == b'\n').count() + 1;
        return Some((line_no, text[line_start..=close_idx].to_owned()));
    }
    None
}

pub(super) fn brace_inner(block: &str) -> Option<&str> {
    let open = block.find('{')?;
    let close = block.rfind('}')?;
    (close > open).then_some(&block[open + 1..close])
}

pub(super) fn matching_brace(text: &str, open_idx: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (rel, ch) in text[open_idx..].char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => depth += 1,
            '}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(open_idx + rel);
                }
            }
            _ => {}
        }
    }
    None
}

pub(super) fn normalize_kotlin_block(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}
