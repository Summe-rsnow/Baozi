//! Clean, lossless-friendly Valve KeyValues (VDF) text parser and serializer.
//!
//! Preserves original key ordering, supports `\"` / `\\` / `\n` / `\t` / `\r`
//! escape sequences, `//` line comments, and provides case-insensitive lookup
//! and mutation helpers.

use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const MAX_VDF_DEPTH: usize = 64;

/// A parsed Valve KeyValues (VDF) node value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VdfValue {
    /// A scalar string value.
    Str(String),
    /// An ordered list of `(key, value)` entries inside `{ ... }`.
    Section(Vec<(String, VdfValue)>),
}

impl VdfValue {
    /// Returns the inner string if this value is [`VdfValue::Str`].
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
            Self::Section(_) => None,
        }
    }

    /// Returns a slice of child entries if this value is [`VdfValue::Section`].
    pub fn as_section(&self) -> Option<&[(String, VdfValue)]> {
        match self {
            Self::Section(entries) => Some(entries.as_slice()),
            Self::Str(_) => None,
        }
    }

    /// Returns a mutable reference to child entries if this value is [`VdfValue::Section`].
    pub fn as_section_mut(&mut self) -> Option<&mut Vec<(String, VdfValue)>> {
        match self {
            Self::Section(entries) => Some(entries),
            Self::Str(_) => None,
        }
    }

    /// Looks up a child value by key (case-insensitive) if this value is a section.
    pub fn get_ci(&self, key: &str) -> Option<&VdfValue> {
        self.as_section().and_then(|entries| get_ci(entries, key))
    }

    /// Looks up a mutable child value by key (case-insensitive) if this value is a section.
    pub fn get_mut_ci(&mut self, key: &str) -> Option<&mut VdfValue> {
        self.as_section_mut()
            .and_then(|entries| get_mut_ci(entries, key))
    }

    /// Looks up a child string value by key (case-insensitive) if this value is a section.
    pub fn get_str_ci(&self, key: &str) -> Option<&str> {
        self.get_ci(key).and_then(Self::as_str)
    }

    /// Sets or appends a child entry (case-insensitive) if this value is a section.
    ///
    /// Returns `true` if `self` was a section and updated, or `false` if `self` is a string.
    pub fn set_ci(&mut self, key: impl Into<String>, value: VdfValue) -> bool {
        if let Some(entries) = self.as_section_mut() {
            set_ci(entries, key, value);
            true
        } else {
            false
        }
    }

    /// Removes a child entry by key (case-insensitive) if this value is a section.
    pub fn remove_ci(&mut self, key: &str) -> Option<VdfValue> {
        self.as_section_mut()
            .and_then(|entries| remove_ci(entries, key))
    }
}

/// Case-insensitive lookup in an ordered VDF section slice.
pub fn get_ci<'a>(entries: &'a [(String, VdfValue)], key: &str) -> Option<&'a VdfValue> {
    entries
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)
}

/// Case-insensitive mutable lookup in an ordered VDF section slice.
pub fn get_mut_ci<'a>(
    entries: &'a mut [(String, VdfValue)],
    key: &str,
) -> Option<&'a mut VdfValue> {
    entries
        .iter_mut()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)
}

/// Case-insensitive string lookup in an ordered VDF section slice.
pub fn get_str_ci<'a>(entries: &'a [(String, VdfValue)], key: &str) -> Option<&'a str> {
    get_ci(entries, key).and_then(VdfValue::as_str)
}

/// Case-insensitive upsert into an ordered VDF section.
///
/// Updates the existing entry in place (preserving its key casing and position) if
/// a case-insensitive match exists; otherwise appends `(key, value)` at the end.
pub fn set_ci(entries: &mut Vec<(String, VdfValue)>, key: impl Into<String>, value: VdfValue) {
    let key = key.into();
    if let Some((_, existing)) = entries
        .iter_mut()
        .find(|(k, _)| k.eq_ignore_ascii_case(&key))
    {
        *existing = value;
    } else {
        entries.push((key, value));
    }
}

/// Case-insensitive removal from an ordered VDF section.
pub fn remove_ci(entries: &mut Vec<(String, VdfValue)>, key: &str) -> Option<VdfValue> {
    let idx = entries
        .iter()
        .position(|(k, _)| k.eq_ignore_ascii_case(key))?;
    Some(entries.remove(idx).1)
}

/// Ensures a child section exists for `key` (case-insensitive) and returns a mutable
/// reference to its entries.
pub fn ensure_section_ci(
    entries: &mut Vec<(String, VdfValue)>,
    key: impl Into<String>,
) -> &mut Vec<(String, VdfValue)> {
    let key = key.into();
    if let Some(idx) = entries
        .iter()
        .position(|(k, _)| k.eq_ignore_ascii_case(&key))
    {
        if !matches!(entries[idx].1, VdfValue::Section(_)) {
            entries[idx].1 = VdfValue::Section(Vec::new());
        }
        match &mut entries[idx].1 {
            VdfValue::Section(sec) => sec,
            VdfValue::Str(_) => unreachable!(),
        }
    } else {
        entries.push((key, VdfValue::Section(Vec::new())));
        match &mut entries.last_mut().expect("just pushed").1 {
            VdfValue::Section(sec) => sec,
            VdfValue::Str(_) => unreachable!(),
        }
    }
}

/// Parses a Valve KeyValues VDF document into an ordered list of top-level entries.
pub fn parse_vdf(input: &str) -> Result<Vec<(String, VdfValue)>, String> {
    let input = input.strip_prefix('\u{feff}').unwrap_or(input);
    let mut parser = Parser::new(input);
    parser.parse_entries(false, 0)
}

/// Serializes an ordered list of VDF entries back into Valve KeyValues text format.
pub fn serialize_vdf(entries: &[(String, VdfValue)]) -> String {
    let mut out = String::new();
    write_entries(entries, 0, &mut out);
    out
}

fn write_entries(entries: &[(String, VdfValue)], depth: usize, out: &mut String) {
    let indent = "\t".repeat(depth);
    for (key, value) in entries {
        match value {
            VdfValue::Str(s) => {
                out.push_str(&indent);
                out.push('"');
                escape_vdf_str(key, out);
                out.push_str("\"\t\t\"");
                escape_vdf_str(s, out);
                out.push_str("\"\n");
            }
            VdfValue::Section(children) => {
                out.push_str(&indent);
                out.push('"');
                escape_vdf_str(key, out);
                out.push_str("\"\n");
                out.push_str(&indent);
                out.push_str("{\n");
                write_entries(children, depth + 1, out);
                out.push_str(&indent);
                out.push_str("}\n");
            }
        }
    }
}

fn escape_vdf_str(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
}

struct Parser<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        Self { src, pos: 0 }
    }

    fn remaining(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn peek(&self) -> Option<char> {
        self.remaining().chars().next()
    }

    fn advance(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn skip_ws_and_comments(&mut self) {
        loop {
            while let Some(ch) = self.peek() {
                if ch.is_whitespace() {
                    self.advance();
                } else {
                    break;
                }
            }
            if self.remaining().starts_with("//") {
                while let Some(ch) = self.advance() {
                    if ch == '\n' {
                        break;
                    }
                }
                continue;
            }
            break;
        }
    }

    fn skip_optional_conditional(&mut self) {
        self.skip_ws_and_comments();
        if self.peek() == Some('[') {
            while let Some(ch) = self.advance() {
                if ch == ']' {
                    break;
                }
            }
        }
    }

    fn parse_entries(
        &mut self,
        inside_braces: bool,
        depth: usize,
    ) -> Result<Vec<(String, VdfValue)>, String> {
        if depth > MAX_VDF_DEPTH {
            return Err(format!(
                "VDF 解析失败：嵌套深度超过上限 ({MAX_VDF_DEPTH})（位置 {}）",
                self.pos
            ));
        }
        let mut entries = Vec::new();
        loop {
            self.skip_ws_and_comments();
            match self.peek() {
                None => {
                    if inside_braces {
                        return Err(format!(
                            "VDF 解析失败：在位置 {} 处遇到意外的文件结束，缺少 '}}'",
                            self.pos
                        ));
                    }
                    return Ok(entries);
                }
                Some('}') => {
                    if inside_braces {
                        self.advance();
                        return Ok(entries);
                    }
                    return Err(format!(
                        "VDF 解析失败：在位置 {} 处遇到多余的 '}}'",
                        self.pos
                    ));
                }
                Some('{') => {
                    return Err(format!(
                        "VDF 解析失败：在位置 {} 处遇到缺少键名的 '{{'",
                        self.pos
                    ));
                }
                Some(_) => {
                    let key = self.parse_token()?;
                    self.skip_optional_conditional();
                    self.skip_ws_and_comments();
                    match self.peek() {
                        Some('{') => {
                            self.advance();
                            let children = self.parse_entries(true, depth + 1)?;
                            self.skip_optional_conditional();
                            entries.push((key, VdfValue::Section(children)));
                        }
                        Some('}') | None => {
                            return Err(format!(
                                "VDF 解析失败：键 \"{}\" 缺少对应的值（位置 {}）",
                                key, self.pos
                            ));
                        }
                        Some(_) => {
                            let val = self.parse_token()?;
                            self.skip_optional_conditional();
                            entries.push((key, VdfValue::Str(val)));
                        }
                    }
                }
            }
        }
    }

    fn parse_token(&mut self) -> Result<String, String> {
        self.skip_ws_and_comments();
        if self.peek() == Some('"') {
            self.parse_quoted()
        } else {
            self.parse_unquoted()
        }
    }

    fn parse_quoted(&mut self) -> Result<String, String> {
        let start = self.pos;
        assert_eq!(self.advance(), Some('"'));
        let mut out = String::new();
        while let Some(ch) = self.advance() {
            match ch {
                '"' => return Ok(out),
                '\\' => match self.advance() {
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some(other) => {
                        // Preserve unrecognized escapes (e.g. unescaped Windows paths)
                        out.push('\\');
                        out.push(other);
                    }
                    None => {
                        return Err(format!(
                            "VDF 解析失败：从位置 {} 开始的字符串在转义符处意外结束",
                            start
                        ));
                    }
                },
                other => out.push(other),
            }
        }
        Err(format!(
            "VDF 解析失败：从位置 {} 开始的字符串缺少闭合引号",
            start
        ))
    }

    fn parse_unquoted(&mut self) -> Result<String, String> {
        let start = self.pos;
        let mut out = String::new();
        while let Some(ch) = self.peek() {
            if ch.is_whitespace() || ch == '{' || ch == '}' || ch == '"' {
                break;
            }
            if ch == '/' && self.remaining().starts_with("//") {
                break;
            }
            out.push(ch);
            self.advance();
        }
        if out.is_empty() {
            return Err(format!(
                "VDF 解析失败：在位置 {} 处期望字符串或标识符",
                start
            ));
        }
        Ok(out)
    }
}

/// Computes the `.bak` backup path for a file (e.g. `loginusers.vdf` -> `loginusers.vdf.bak`).
pub fn backup_path_for(path: &Path) -> PathBuf {
    let mut os = OsString::from(path.as_os_str());
    os.push(".bak");
    PathBuf::from(os)
}

/// Writes `content` to `path`, creating a `<path>.bak` backup first if `path` exists.
///
/// Uses a unique sibling temp file with `create_new` + `sync_all()` and OS atomic replace so
/// partial or failed writes never truncate or corrupt the target file.
pub fn write_file_with_backup(path: &Path, content: &str) -> Result<(), String> {
    static VDF_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("创建目录失败 ({}): {}", parent.display(), e))?;
    }

    if path.exists() {
        let bak = backup_path_for(path);
        fs::copy(path, &bak).map_err(|e| {
            format!(
                "备份文件失败 ({} -> {}): {}",
                path.display(),
                bak.display(),
                e
            )
        })?;
    }

    let pid = std::process::id();
    let mut tmp_path = None;
    let mut tmp_file = None;
    for _ in 0..16 {
        let seq = VDF_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let mut tmp_os = OsString::from(path.as_os_str());
        tmp_os.push(format!(".baozi.{pid}.{seq}.tmp"));
        let candidate = PathBuf::from(tmp_os);
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => {
                tmp_path = Some(candidate);
                tmp_file = Some(file);
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(format!(
                    "创建临时文件失败 ({}): {}",
                    candidate.display(),
                    err
                ));
            }
        }
    }

    let (Some(tmp_path), Some(mut file)) = (tmp_path, tmp_file) else {
        return Err("创建唯一临时 VDF 文件失败".to_string());
    };

    if let Err(err) = file
        .write_all(content.as_bytes())
        .and_then(|()| file.sync_all())
    {
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "写入临时文件失败 ({}): {}",
            tmp_path.display(),
            err
        ));
    }
    drop(file);

    if let Err(rename_err) = crate::accelerator::hosts::replace_file_atomic(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "原子替换目标文件失败 ({}): {}",
            path.display(),
            rename_err
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_serialize_round_trip_preserves_order_and_escapes() {
        let input = r#"
// Steam loginusers sample
"users"
{
	"76561198000000001"
	{
		"AccountName"		"alpha"
		"PersonaName"		"Alpha \"Pro\" \\ Path"
		"RememberPassword"		"1"
		"MostRecent"		"1"
	}
	"76561198000000002"
	{
		"AccountName"		"beta"
		"PersonaName"		"Line1\nLine2\tTab"
		"MostRecent"		"0"
	}
}
"#;
        let parsed = parse_vdf(input).expect("parse should succeed");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].0, "users");

        let users = parsed[0].1.as_section().expect("users section");
        assert_eq!(users.len(), 2);
        assert_eq!(users[0].0, "76561198000000001");
        assert_eq!(users[1].0, "76561198000000002");
        assert_eq!(
            users[0].1.get_str_ci("personaname"),
            Some("Alpha \"Pro\" \\ Path")
        );
        assert_eq!(
            users[1].1.get_str_ci("PERSONANAME"),
            Some("Line1\nLine2\tTab")
        );

        let serialized = serialize_vdf(&parsed);
        let reparsed = parse_vdf(&serialized).expect("reparse should succeed");
        assert_eq!(parsed, reparsed);
    }

    #[test]
    fn case_insensitive_helpers_preserve_position_and_support_removal() {
        let mut entries = parse_vdf(
            r#"
"root"
{
    "First" "1"
    "Second" "2"
    "Third" "3"
}
"#,
        )
        .unwrap();

        let root = get_mut_ci(&mut entries, "ROOT").unwrap();
        assert_eq!(root.get_str_ci("second"), Some("2"));

        assert!(root.set_ci("SECOND", VdfValue::Str("22".into())));
        let sec = root.as_section().unwrap();
        // Order and original casing preserved
        assert_eq!(sec[1].0, "Second");
        assert_eq!(sec[1].1, VdfValue::Str("22".into()));

        assert!(root.set_ci("Fourth", VdfValue::Str("4".into())));
        assert_eq!(root.as_section().unwrap().len(), 4);

        let removed = root.remove_ci("first");
        assert_eq!(removed, Some(VdfValue::Str("1".into())));
        assert_eq!(root.get_ci("First"), None);
        assert_eq!(root.as_section().unwrap()[0].0, "Second");
    }

    #[test]
    fn handles_escaped_json_in_localconfig_and_comments() {
        let input = "\u{feff}// UTF-8 BOM + escaped JSON\n\"UserLocalConfigStore\"\n{\n\t\"WebStorage\"\n\t{\n\t\t\"user_state_12345\"\t\t\"{\\\"ePersonaState\\\":7,\\\"bSignIntoFriends\\\":true}\"\n\t}\n}\n";
        let parsed = parse_vdf(input).unwrap();
        let web = get_ci(&parsed, "userlocalconfigstore")
            .unwrap()
            .get_ci("webstorage")
            .unwrap();
        let json_str = web.get_str_ci("user_state_12345").unwrap();
        let json: serde_json::Value = serde_json::from_str(json_str).unwrap();
        assert_eq!(json["ePersonaState"], 7);
        assert_eq!(json["bSignIntoFriends"], true);

        let serialized = serialize_vdf(&parsed);
        let reparsed = parse_vdf(&serialized).unwrap();
        assert_eq!(parsed, reparsed);
    }

    #[test]
    fn malformed_vdf_returns_error() {
        assert!(parse_vdf("\"root\" { \"k\" \"v\"").is_err());
        assert!(parse_vdf("\"root\" { \"unclosed ").is_err());
        assert!(parse_vdf("\"root\" }").is_err());

        let deep = format!(
            "{}{}",
            "\"a\" { ".repeat(MAX_VDF_DEPTH + 2),
            "} ".repeat(MAX_VDF_DEPTH + 2)
        );
        let err = parse_vdf(&deep).expect_err("deeply nested VDF must fail cleanly");
        assert!(err.contains("嵌套深度"), "unexpected error: {err}");
    }
}
