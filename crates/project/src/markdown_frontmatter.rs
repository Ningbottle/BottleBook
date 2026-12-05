//! 笔记 frontmatter 的唯一解析规则：编辑器属性面板与派生索引共用这一份，
//! 保证两边对结束符、标签、空值与行内注释的理解一致。

use std::ops::Range;

use crate::markdown_index::PropertyKind;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PropertyValue {
    Text(String),
    Number(String),
    Checkbox(bool),
    Date(String),
    DateTime(String),
    List(Vec<String>),
    Tags(Vec<String>),
    Opaque,
}

impl PropertyValue {
    pub fn kind(&self) -> PropertyKind {
        match self {
            Self::Text(_) => PropertyKind::Text,
            Self::Number(_) => PropertyKind::Number,
            Self::Checkbox(_) => PropertyKind::Checkbox,
            Self::Date(_) => PropertyKind::Date,
            Self::DateTime(_) => PropertyKind::DateTime,
            Self::List(_) => PropertyKind::List,
            Self::Tags(_) => PropertyKind::Tags,
            Self::Opaque => PropertyKind::Unknown,
        }
    }

    pub fn kind_label(&self) -> &'static str {
        match self {
            Self::Text(_) => "文本",
            Self::Number(_) => "数字",
            Self::Checkbox(_) => "复选",
            Self::Date(_) => "日期",
            Self::DateTime(_) => "时间",
            Self::List(_) => "列表",
            Self::Tags(_) => "标签",
            Self::Opaque => "复合",
        }
    }

    pub fn display_text(&self) -> String {
        match self {
            Self::Text(v) | Self::Number(v) | Self::Date(v) | Self::DateTime(v) => v.clone(),
            Self::Checkbox(b) => if *b { "true" } else { "false" }.to_string(),
            Self::List(items) | Self::Tags(items) => items.join(", "),
            Self::Opaque => "复合 YAML（只读）".to_string(),
        }
    }

    pub fn edit_text(&self) -> String {
        match self {
            Self::List(items) | Self::Tags(items) => {
                let items = items
                    .iter()
                    .map(|item| quote_yaml_scalar(item))
                    .collect::<Vec<_>>();
                format!("[{}]", items.join(", "))
            }
            Self::Text(value) if !value.is_empty() => format_yaml_scalar(value),
            value => value.display_text(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrontmatterEntry {
    pub key: String,
    pub value: PropertyValue,
    pub entry_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrontmatterParseResult {
    None,
    InvalidYaml {
        range: Range<usize>,
        reason: String,
    },
    Parsed {
        block_range: Range<usize>,
        close_line_start: usize,
        line_ending: &'static str,
        entries: Vec<FrontmatterEntry>,
    },
}

pub fn parse_frontmatter(source: &str) -> FrontmatterParseResult {
    let (body_start, line_ending) = if source.starts_with("---\r\n") {
        (5usize, "\r\n")
    } else if source.starts_with("---\n") {
        (4usize, "\n")
    } else {
        return FrontmatterParseResult::None;
    };

    let mut pos = body_start;
    let mut close_line_start = None;
    let mut block_end = None;
    let mut body_lines: Vec<(usize, usize, &str)> = Vec::new();

    for raw_line in source[body_start..].split_inclusive('\n') {
        let line_start = pos;
        let line_end = pos + raw_line.len();
        pos = line_end;
        let trimmed = raw_line.trim_end_matches(['\r', '\n']);
        if trimmed == "---" || trimmed == "..." {
            close_line_start = Some(line_start);
            block_end = Some(line_start + 3);
            break;
        }
        body_lines.push((line_start, line_end, trimmed));
    }

    let (Some(close_start), Some(end)) = (close_line_start, block_end) else {
        return FrontmatterParseResult::None;
    };
    let block_range = 0..end;

    let mut entries = Vec::new();
    let mut i = 0usize;
    while i < body_lines.len() {
        let (line_start, line_end, line) = body_lines[i];
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            i += 1;
            continue;
        }
        if line.starts_with([' ', '\t']) {
            return FrontmatterParseResult::InvalidYaml {
                range: block_range,
                reason: "顶层属性存在意外缩进".to_string(),
            };
        }
        let Some((raw_key, raw_val)) = line.split_once(':') else {
            return FrontmatterParseResult::InvalidYaml {
                range: block_range,
                reason: format!("无效属性行：{line}"),
            };
        };
        let key = raw_key.trim();
        if key.is_empty() || key.starts_with('-') {
            return FrontmatterParseResult::InvalidYaml {
                range: block_range,
                reason: format!("无效属性名：{line}"),
            };
        }
        let val_trimmed = raw_val.trim();
        if !val_trimmed.is_empty() && has_unbalanced_yaml_inline_delimiters(val_trimmed) {
            return FrontmatterParseResult::InvalidYaml {
                range: block_range,
                reason: format!("YAML 值括号或引号未闭合：{line}"),
            };
        }
        let is_tags_key = key.eq_ignore_ascii_case("tags") || key.eq_ignore_ascii_case("tag");

        if val_trimmed.is_empty() || val_trimmed.starts_with('#') {
            let mut j = i + 1;
            let mut entry_end = line_end;
            let mut list_items: Option<Vec<String>> = Some(Vec::new());
            let mut list_indent = None;

            while j < body_lines.len() {
                let (_, sub_end, sub_line) = body_lines[j];
                let sub_trim = sub_line.trim();
                if sub_trim.is_empty() || sub_trim.starts_with('#') {
                    j += 1;
                    continue;
                }
                if sub_line.starts_with('\t') {
                    return FrontmatterParseResult::InvalidYaml {
                        range: block_range,
                        reason: "YAML 不允许使用制表符缩进".to_string(),
                    };
                }
                let raw_item = sub_trim
                    .strip_prefix("- ")
                    .map(str::trim)
                    .or_else(|| (sub_trim == "-").then_some(""));
                let indent = sub_line.len() - sub_line.trim_start_matches(' ').len();
                if indent == 0 && raw_item.is_none() {
                    break;
                }
                entry_end = sub_end;
                if let (Some(items), Some(item)) =
                    (&mut list_items, raw_item.and_then(parse_yaml_list_scalar))
                    && *list_indent.get_or_insert(indent) == indent
                {
                    items.push(item);
                } else {
                    list_items = None;
                }
                j += 1;
            }

            let value = if entry_end == line_end {
                if is_tags_key {
                    PropertyValue::Tags(Vec::new())
                } else {
                    PropertyValue::Text(String::new())
                }
            } else if let Some(items) = list_items {
                if is_tags_key {
                    PropertyValue::Tags(items)
                } else {
                    PropertyValue::List(items)
                }
            } else {
                PropertyValue::Opaque
            };

            entries.push(FrontmatterEntry {
                key: key.to_string(),
                value,
                entry_range: line_start..entry_end,
            });
            i = j;
            continue;
        }

        let value = classify_inline_yaml_value(strip_inline_yaml_comment(val_trimmed), is_tags_key);
        entries.push(FrontmatterEntry {
            key: key.to_string(),
            value,
            entry_range: line_start..line_end,
        });
        i += 1;
    }

    FrontmatterParseResult::Parsed {
        block_range,
        close_line_start: close_start,
        line_ending,
        entries,
    }
}

fn has_unbalanced_yaml_inline_delimiters(val: &str) -> bool {
    let trimmed = val.trim();
    if let Some(after_open) = trimmed.strip_prefix('"') {
        return parse_double_quoted_scalar(after_open)
            .is_none_or(|(_, tail)| !is_empty_or_yaml_comment(tail));
    }
    if let Some(after_open) = trimmed.strip_prefix('\'') {
        return parse_single_quoted_scalar(after_open)
            .is_none_or(|(_, tail)| !is_empty_or_yaml_comment(tail));
    }
    if !trimmed.starts_with(['[', '{']) {
        return false;
    }
    flow_collection_end(trimmed).is_none_or(|end| !is_empty_or_yaml_comment(&trimmed[end..]))
}

/// 行内 `[...]` 或 `{...}` 在最外层闭合后的字节位置；括号或引号不平衡时返回 `None`。
fn flow_collection_end(trimmed: &str) -> Option<usize> {
    let mut bracket_depth = 0usize;
    let mut brace_depth = 0usize;
    let mut expect_scalar_start = false;
    let mut chars = trimmed.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        match ch {
            '"' if expect_scalar_start => {
                let Some((_, tail)) = parse_double_quoted_scalar(&trimmed[idx + 1..]) else {
                    return None;
                };
                let consumed = trimmed[idx + 1..].len() - tail.len();
                let target = idx + 1 + consumed;
                while chars.peek().is_some_and(|(next_i, _)| *next_i < target) {
                    chars.next();
                }
                expect_scalar_start = false;
            }
            '\'' if expect_scalar_start => {
                let Some((_, tail)) = parse_single_quoted_scalar(&trimmed[idx + 1..]) else {
                    return None;
                };
                let consumed = trimmed[idx + 1..].len() - tail.len();
                let target = idx + 1 + consumed;
                while chars.peek().is_some_and(|(next_i, _)| *next_i < target) {
                    chars.next();
                }
                expect_scalar_start = false;
            }
            '[' => {
                bracket_depth += 1;
                expect_scalar_start = true;
            }
            '{' => {
                brace_depth += 1;
                expect_scalar_start = true;
            }
            ',' | ':' => expect_scalar_start = true,
            ']' => {
                if bracket_depth == 0 {
                    return None;
                }
                bracket_depth -= 1;
                expect_scalar_start = false;
                if bracket_depth == 0 && brace_depth == 0 {
                    return Some(idx + 1);
                }
            }
            '}' => {
                if brace_depth == 0 {
                    return None;
                }
                brace_depth -= 1;
                expect_scalar_start = false;
                if bracket_depth == 0 && brace_depth == 0 {
                    return Some(idx + 1);
                }
            }
            c if c.is_whitespace() => {}
            _ => expect_scalar_start = false,
        }
    }
    None
}


/// 去掉值后面的行内注释。YAML 只把前面有空白的 `#` 当注释，引号和括号里的 `#` 属于值本身。
fn strip_inline_yaml_comment(raw: &str) -> &str {
    let raw = raw.trim();
    let value_end = if let Some(after_open) = raw.strip_prefix('"') {
        parse_double_quoted_scalar(after_open).map(|(_, tail)| raw.len() - tail.len())
    } else if let Some(after_open) = raw.strip_prefix('\'') {
        parse_single_quoted_scalar(after_open).map(|(_, tail)| raw.len() - tail.len())
    } else if raw.starts_with(['[', '{']) {
        flow_collection_end(raw)
    } else {
        raw.char_indices()
            .find(|&(index, ch)| ch == '#' && raw[..index].ends_with([' ', '\t']))
            .map(|(index, _)| index)
    };
    match value_end {
        Some(end) if is_empty_or_yaml_comment(&raw[end..]) => raw[..end].trim_end(),
        _ => raw,
    }
}

fn is_empty_or_yaml_comment(tail: &str) -> bool {
    let trimmed = tail.trim_start();
    trimmed.is_empty() || trimmed.starts_with('#')
}

fn parse_double_quoted_scalar(after_open: &str) -> Option<(String, &str)> {
    let mut out = String::new();
    let mut escaped = false;
    for (idx, ch) in after_open.char_indices() {
        if escaped {
            match ch {
                '\\' | '"' | '/' => out.push(ch),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                other => {
                    out.push('\\');
                    out.push(other);
                }
            }
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '"' => return Some((out, &after_open[idx + 1..])),
            other => out.push(other),
        }
    }
    None
}

fn parse_single_quoted_scalar(after_open: &str) -> Option<(String, &str)> {
    let mut out = String::new();
    let mut chars = after_open.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        if ch == '\'' {
            if let Some((_, '\'')) = chars.peek() {
                chars.next();
                out.push('\'');
                continue;
            }
            return Some((out, &after_open[idx + 1..]));
        }
        out.push(ch);
    }
    None
}

fn split_yaml_flow_list(inner: &str) -> Option<Vec<String>> {
    let mut items = Vec::new();
    let mut rest = inner.trim();
    while !rest.is_empty() {
        let (item, after_item) = if let Some(after_open) = rest.strip_prefix('"') {
            parse_double_quoted_scalar(after_open)?
        } else if let Some(after_open) = rest.strip_prefix('\'') {
            parse_single_quoted_scalar(after_open)?
        } else {
            let mut end = 0usize;
            for (idx, ch) in rest.char_indices() {
                match ch {
                    ',' => break,
                    '[' | ']' | '{' | '}' => return None,
                    _ => end = idx + ch.len_utf8(),
                }
            }
            let raw_item = rest[..end].trim();
            if raw_item.is_empty() {
                return None;
            }
            (raw_item.to_string(), &rest[end..])
        };
        items.push(item);
        let after_ws = after_item.trim_start();
        if after_ws.is_empty() {
            break;
        }
        let after_comma = after_ws.strip_prefix(',')?;
        rest = after_comma.trim_start();
    }
    Some(items)
}

fn parse_yaml_list_scalar(raw: &str) -> Option<String> {
    if let Some(quoted) = raw.strip_prefix('"') {
        let (value, rest) = parse_double_quoted_scalar(quoted)?;
        return is_empty_or_yaml_comment(rest).then_some(value);
    }
    if let Some(quoted) = raw.strip_prefix('\'') {
        let (value, rest) = parse_single_quoted_scalar(quoted)?;
        return is_empty_or_yaml_comment(rest).then_some(value);
    }
    let value = if raw.starts_with('#') {
        ""
    } else {
        raw.split_once(" #")
            .map_or(raw, |(value, _)| value.trim_end())
    };
    (!value.starts_with(['[', '{', '&', '*', '!', '|', '>'])
        && !value.starts_with("- ")
        && !value.starts_with("? ")
        && !value.contains(": ")
        && !value.contains(":\t")
        && !value.ends_with(':'))
    .then(|| value.to_string())
}

fn classify_inline_yaml_value(raw: &str, is_tags_key: bool) -> PropertyValue {
    if raw.starts_with('[') {
        if let Some(inner) = raw.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
            && let Some(items) = split_yaml_flow_list(inner.trim())
        {
            return if is_tags_key {
                PropertyValue::Tags(items)
            } else {
                PropertyValue::List(items)
            };
        }
        return PropertyValue::Opaque;
    }
    if raw.starts_with('{') {
        return PropertyValue::Opaque;
    }
    if raw == "true" {
        return PropertyValue::Checkbox(true);
    }
    if raw == "false" {
        return PropertyValue::Checkbox(false);
    }
    let unquoted = unquote_yaml_scalar(raw);
    if is_iso_date(&unquoted) {
        return PropertyValue::Date(unquoted);
    }
    if is_iso_datetime(&unquoted) {
        return PropertyValue::DateTime(unquoted);
    }
    if !raw.starts_with(['"', '\'']) && is_yaml_number(raw) {
        return PropertyValue::Number(raw.to_string());
    }
    if is_tags_key {
        let items = unquoted
            .split([',', ' '])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        return PropertyValue::Tags(items);
    }
    PropertyValue::Text(unquoted)
}

pub fn infer_property_value(key: &str, raw_input: &str) -> PropertyValue {
    let trimmed = raw_input.trim();
    let is_tags_key = key.eq_ignore_ascii_case("tags") || key.eq_ignore_ascii_case("tag");
    if is_tags_key && !trimmed.starts_with('[') {
        let items = trimmed
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        return PropertyValue::Tags(items);
    }
    classify_inline_yaml_value(trimmed, is_tags_key)
}

fn unquote_yaml_scalar(raw: &str) -> String {
    if let Some(after_open) = raw.strip_prefix('"')
        && let Some((val, tail)) = parse_double_quoted_scalar(after_open)
        && tail.trim().is_empty()
    {
        return val;
    }
    if let Some(after_open) = raw.strip_prefix('\'')
        && let Some((val, tail)) = parse_single_quoted_scalar(after_open)
        && tail.trim().is_empty()
    {
        return val;
    }
    raw.to_string()
}

fn format_yaml_scalar(s: &str) -> String {
    let needs_quotes = s.is_empty()
        || s == "true"
        || s == "false"
        || s == "null"
        || is_yaml_number(s)
        || s.contains(": ")
        || s.contains(" #")
        || s.contains(',')
        || s.ends_with(':')
        || s.contains(['\n', '\r', '\t'])
        || s.starts_with(['[', '{', '-', '#', '&', '*', '!', '\'', '"'])
        || s.trim() != s;
    if needs_quotes {
        quote_yaml_scalar(s)
    } else {
        s.to_string()
    }
}

fn quote_yaml_scalar(s: &str) -> String {
    let escaped = s
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t");
    format!("\"{escaped}\"")
}

fn format_yaml_entry(key: &str, value: &PropertyValue, line_ending: &str) -> String {
    match value {
        PropertyValue::Checkbox(b) => format!("{key}: {b}{line_ending}"),
        PropertyValue::Number(n) => format!("{key}: {n}{line_ending}"),
        PropertyValue::Date(d) | PropertyValue::DateTime(d) => format!("{key}: {d}{line_ending}"),
        PropertyValue::Text(t) => {
            if t.is_empty() {
                format!("{key}:{line_ending}")
            } else {
                format!("{key}: {}{line_ending}", format_yaml_scalar(t))
            }
        }
        PropertyValue::List(items) | PropertyValue::Tags(items) => {
            if items.is_empty() {
                format!("{key}: []{line_ending}")
            } else {
                let mut out = format!("{key}:{line_ending}");
                for item in items {
                    out.push_str(&format!("  - {}{line_ending}", format_yaml_scalar(item)));
                }
                out
            }
        }
        PropertyValue::Opaque => String::new(),
    }
}

fn is_iso_date_bytes(b: &[u8]) -> bool {
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[0..4].iter().all(|c| c.is_ascii_digit())
        && b[5..7].iter().all(|c| c.is_ascii_digit())
        && b[8..10].iter().all(|c| c.is_ascii_digit())
}

fn is_iso_date(s: &str) -> bool {
    is_iso_date_bytes(s.as_bytes())
}

fn is_iso_datetime(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 16
        && is_iso_date_bytes(&b[..10])
        && matches!(b[10], b'T' | b' ')
        && b[13] == b':'
        && b[11..13].iter().all(|c| c.is_ascii_digit())
        && b[14..16].iter().all(|c| c.is_ascii_digit())
}

fn is_yaml_number(s: &str) -> bool {
    !s.is_empty() && (s.parse::<i64>().is_ok() || s.parse::<f64>().is_ok_and(|f| f.is_finite()))
}

pub fn is_valid_property_name(key: &str) -> bool {
    let key = key.trim();
    !key.is_empty()
        && !key.contains(':')
        && !key.chars().any(char::is_control)
        && !key.starts_with([
            '-', '#', '[', '{', ']', '}', ',', '!', '&', '*', '?', '|', '>', '%', '@', '`',
        ])
        && !key.contains(" #")
        && !has_unbalanced_yaml_inline_delimiters(key)
}

pub fn build_set_property_edit(
    source: &str,
    key: &str,
    new_value: &PropertyValue,
) -> Option<(Range<usize>, String)> {
    if matches!(new_value, PropertyValue::Opaque) {
        return None;
    }
    let clean_key = key.trim();
    if !is_valid_property_name(clean_key) {
        return None;
    }
    match parse_frontmatter(source) {
        FrontmatterParseResult::None => {
            let entry = format_yaml_entry(clean_key, new_value, "\n");
            Some((0..0, format!("---\n{entry}---\n\n")))
        }
        FrontmatterParseResult::InvalidYaml { .. } => None,
        FrontmatterParseResult::Parsed {
            close_line_start,
            line_ending,
            entries,
            ..
        } => {
            if let Some(existing) = entries.into_iter().find(|e| e.key == clean_key) {
                if matches!(existing.value, PropertyValue::Opaque) {
                    return None;
                }
                let formatted = format_yaml_entry(clean_key, new_value, line_ending);
                Some((existing.entry_range, formatted))
            } else {
                let formatted = format_yaml_entry(clean_key, new_value, line_ending);
                Some((close_line_start..close_line_start, formatted))
            }
        }
    }
}

pub fn build_remove_property_edit(source: &str, key: &str) -> Option<(Range<usize>, String)> {
    let FrontmatterParseResult::Parsed { entries, .. } = parse_frontmatter(source) else {
        return None;
    };
    let existing = entries.into_iter().find(|e| e.key == key)?;
    if matches!(existing.value, PropertyValue::Opaque) {
        return None;
    }
    Some((existing.entry_range, String::new()))
}
