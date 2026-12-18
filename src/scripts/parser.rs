//! Userscript metadata header (`// ==UserScript== ... // ==/UserScript==`) parser.

use ring::digest;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UserScript {
    pub id: String,
    pub name: String,
    pub namespace: String,
    pub version: String,
    pub description: String,
    pub author: String,
    pub enabled: bool,
    pub built_in: bool,
    pub matches: Vec<String>,
    pub excludes: Vec<String>,
    pub requires: Vec<String>,
    pub grants: Vec<String>,
    pub run_at: String,
    pub source: String,
}

/// Parses a Tampermonkey/Greasemonkey-compatible userscript source into a `UserScript`.
pub fn parse_userscript(
    source: &str,
    id: Option<String>,
    built_in: bool,
) -> Result<UserScript, String> {
    let mut in_header = false;
    let mut found_start = false;
    let mut found_end = false;

    let mut name = String::new();
    let mut localized_name = String::new();
    let mut namespace = String::new();
    let mut version = String::new();
    let mut description = String::new();
    let mut localized_description = String::new();
    let mut author = String::new();
    let mut matches = Vec::new();
    let mut excludes = Vec::new();
    let mut requires = Vec::new();
    let mut grants = Vec::new();
    let mut run_at = String::new();

    for raw_line in source.lines() {
        let trimmed = raw_line.trim();
        let Some(comment_body) = trimmed.strip_prefix("//") else {
            if in_header {
                continue;
            }
            continue;
        };
        let content = comment_body.trim();

        if !found_start {
            if content == "==UserScript==" {
                found_start = true;
                in_header = true;
            }
            continue;
        }

        if content == "==/UserScript==" {
            found_end = true;
            break;
        }

        if !in_header || !content.starts_with('@') {
            continue;
        }

        let (key, value) = split_meta_directive(content);
        let value = value.trim();
        if value.is_empty() {
            continue;
        }

        match key {
            "@name" => {
                if name.is_empty() {
                    name = value.to_string();
                }
            }
            "@name:zh-CN" | "@name:zh" | "@name:zh-Hans" => {
                if localized_name.is_empty() {
                    localized_name = value.to_string();
                }
            }
            "@namespace" => {
                if namespace.is_empty() {
                    namespace = value.to_string();
                }
            }
            "@version" => {
                if version.is_empty() {
                    version = value.to_string();
                }
            }
            "@description" => {
                if description.is_empty() {
                    description = value.to_string();
                }
            }
            "@description:zh-CN" | "@description:zh" | "@description:zh-Hans" => {
                if localized_description.is_empty() {
                    localized_description = value.to_string();
                }
            }
            "@author" => {
                if author.is_empty() {
                    author = value.to_string();
                }
            }
            "@match" | "@include" => {
                let pat = value.to_string();
                if !matches.contains(&pat) {
                    matches.push(pat);
                }
            }
            "@exclude" => {
                let pat = value.to_string();
                if !excludes.contains(&pat) {
                    excludes.push(pat);
                }
            }
            "@require" => {
                let req = value.to_string();
                if !requires.contains(&req) {
                    requires.push(req);
                }
            }
            "@grant" => {
                let grant = value.to_string();
                if !grants.contains(&grant) {
                    grants.push(grant);
                }
            }
            "@run-at" => {
                run_at = normalize_run_at(value).to_string();
            }
            _ => {}
        }
    }

    if !found_start || !found_end {
        return Err(
            "Invalid userscript: missing `// ==UserScript==` or `// ==/UserScript==` metadata block"
                .to_string(),
        );
    }

    if name.is_empty() {
        name = localized_name;
    }
    if name.is_empty() {
        return Err("Invalid userscript: missing required `@name` metadata field".to_string());
    }

    if description.is_empty() {
        description = localized_description;
    }
    if version.is_empty() {
        version = "1.0.0".to_string();
    }
    if run_at.is_empty() {
        run_at = "document-end".to_string();
    }

    let resolved_id = match id.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        Some(custom) => custom,
        None => derive_script_id(&namespace, &name),
    };

    Ok(UserScript {
        id: resolved_id,
        name,
        namespace,
        version,
        description,
        author,
        enabled: true,
        built_in,
        matches,
        excludes,
        requires,
        grants,
        run_at,
        source: source.to_string(),
    })
}

/// Applies an optional user-entered custom script name to a `.user.js` source string.
///
/// - If `custom_name` is blank, returns `source` unchanged.
/// - If `source` contains a `// ==UserScript== ... // ==/UserScript==` block, updates its `@name`
///   directive (or inserts one right after `// ==UserScript==` if missing).
/// - If `source` does not contain a userscript header block at all, wraps it with a minimal valid
///   Steam userscript header using `custom_name`.
pub fn apply_custom_name_to_source(source: &str, custom_name: &str) -> String {
    let clean_name: String = custom_name.replace(['\r', '\n'], " ").trim().to_string();
    if clean_name.is_empty() {
        return source.to_string();
    }

    let mut lines: Vec<String> = source.lines().map(str::to_string).collect();
    let mut start_idx = None;
    let mut end_idx = None;
    let mut name_idx = None;

    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        let Some(comment_body) = trimmed.strip_prefix("//") else {
            continue;
        };
        let content = comment_body.trim();
        if start_idx.is_none() {
            if content == "==UserScript==" {
                start_idx = Some(idx);
            }
            continue;
        }
        if content == "==/UserScript==" {
            end_idx = Some(idx);
            break;
        }
        if content.starts_with('@') {
            let (key, _) = split_meta_directive(content);
            if key == "@name" && name_idx.is_none() {
                name_idx = Some(idx);
            }
        }
    }

    let name_line = format!("// @name         {clean_name}");
    if let (Some(s_idx), Some(_e_idx)) = (start_idx, end_idx) {
        if let Some(n_idx) = name_idx {
            lines[n_idx] = name_line;
        } else {
            lines.insert(s_idx + 1, name_line);
        }
        let mut out = lines.join("\n");
        if source.ends_with('\n') {
            out.push('\n');
        }
        return out;
    }

    let body = source.trim();
    format!(
        "// ==UserScript==\n\
         {name_line}\n\
         // @namespace    https://baozi.local/custom\n\
         // @version      1.0.0\n\
         // @description  自定义 Steam 用户脚本\n\
         // @author       Baozi User\n\
         // @match        *://store.steampowered.com/*\n\
         // @match        *://steamcommunity.com/*\n\
         // @grant        GM_addStyle\n\
         // @run-at       document-end\n\
         // ==/UserScript==\n\n\
         {body}\n"
    )
}

fn split_meta_directive(line: &str) -> (&str, &str) {
    match line.find(|c: char| c.is_ascii_whitespace()) {
        Some(idx) => (&line[..idx], &line[idx..]),
        None => (line, ""),
    }
}

fn normalize_run_at(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "document-start" => "document-start",
        "document-body" => "document-start",
        "document-idle" => "document-idle",
        _ => "document-end",
    }
}

fn derive_script_id(namespace: &str, name: &str) -> String {
    let mut ctx = digest::Context::new(&digest::SHA256);
    ctx.update(namespace.as_bytes());
    ctx.update(b"::");
    ctx.update(name.as_bytes());
    let hash = ctx.finish();
    let hex_prefix: String = hash
        .as_ref()
        .iter()
        .take(4)
        .map(|b| format!("{b:02x}"))
        .collect();

    let slug: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");

    if slug.is_empty() {
        format!("script-{hex_prefix}")
    } else {
        let short_slug: String = slug.chars().take(24).collect();
        format!("{short_slug}-{hex_prefix}")
    }
}
