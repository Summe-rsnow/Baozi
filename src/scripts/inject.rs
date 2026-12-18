//! Isolated GM_* runtime shim generator and HTML `<script>` injection pipeline.

use std::sync::LazyLock;

use regex_lite::Regex;
use serde_json::json;

use super::{UserScript, url_matches_script};

/// Local proxy path intercepted for CORS-free `GM_xmlhttpRequest` calls.
pub const GM_XHR_ENDPOINT: &str = "/__baozi__/gm_xhr";

/// Per-session HTTP header authenticating `GM_xmlhttpRequest` bridge calls.
pub const GM_XHR_TOKEN_HEADER: &str = "X-Baozi-Token";

static META_CSP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)<meta\b[^>]*http-equiv\s*=\s*["']?content-security-policy(?:-report-only)?["']?[^>]*>"#)
        .expect("valid meta CSP regex")
});

/// Generates an isolated IIFE runtime wrapping `script` without a session bridge token.
pub fn build_gm_shim_script(script: &UserScript) -> String {
    build_gm_shim_script_with_token(script, None)
}

/// Generates an isolated IIFE runtime wrapping `script` and exposing:
/// `GM_addStyle`, `GM_getValue`, `GM_setValue`, `GM_deleteValue`, `GM_listValues`,
/// `GM_xmlhttpRequest`, `GM_info`, `GM`, and `unsafeWindow`.
pub fn build_gm_shim_script_with_token(script: &UserScript, gm_xhr_token: Option<&str>) -> String {
    let script_id_json =
        serde_json::to_string(&script.id).unwrap_or_else(|_| "\"baozi-script\"".to_string());
    let gm_info_json = serde_json::to_string(&json!({
        "script": {
            "id": script.id,
            "name": script.name,
            "namespace": script.namespace,
            "version": script.version,
            "description": script.description,
            "author": script.author,
            "matches": script.matches,
            "excludes": script.excludes,
            "grants": script.grants,
            "runAt": script.run_at,
        },
        "scriptHandler": "Baozi",
        "version": env!("CARGO_PKG_VERSION"),
    }))
    .unwrap_or_else(|_| "{}".to_string());

    let xhr_endpoint_json =
        serde_json::to_string(GM_XHR_ENDPOINT).unwrap_or_else(|_| "\"/__baozi__/gm_xhr\"".into());
    let xhr_token_json =
        serde_json::to_string(gm_xhr_token.unwrap_or("")).unwrap_or_else(|_| "\"\"".into());

    format!(
        r#"(function(unsafeWindow) {{
  "use strict";
  var __baoziScriptId = {script_id_json};
  var __baoziPrefix = "baozi_gm::" + __baoziScriptId + "::";
  var __baoziXhrToken = {xhr_token_json};
  var GM_info = {gm_info_json};

  function GM_addStyle(css) {{
    try {{
      var style = document.createElement("style");
      style.setAttribute("data-baozi-style", __baoziScriptId);
      style.textContent = String(css == null ? "" : css);
      (document.head || document.documentElement || document.body).appendChild(style);
      return style;
    }} catch (e) {{
      console.error("[Baozi GM_addStyle]", e);
      return null;
    }}
  }}

  function GM_getValue(key, defaultValue) {{
    try {{
      var raw = window.localStorage.getItem(__baoziPrefix + String(key));
      if (raw === null) return defaultValue;
      return JSON.parse(raw);
    }} catch (e) {{
      return defaultValue;
    }}
  }}

  function GM_setValue(key, value) {{
    try {{
      window.localStorage.setItem(__baoziPrefix + String(key), JSON.stringify(value));
    }} catch (e) {{
      console.error("[Baozi GM_setValue]", e);
    }}
  }}

  function GM_deleteValue(key) {{
    try {{
      window.localStorage.removeItem(__baoziPrefix + String(key));
    }} catch (e) {{
      console.error("[Baozi GM_deleteValue]", e);
    }}
  }}

  function GM_listValues() {{
    var keys = [];
    try {{
      for (var i = 0; i < window.localStorage.length; i++) {{
        var fullKey = window.localStorage.key(i);
        if (fullKey && fullKey.indexOf(__baoziPrefix) === 0) {{
          keys.push(fullKey.slice(__baoziPrefix.length));
        }}
      }}
    }} catch (e) {{}}
    return keys;
  }}

  function GM_xmlhttpRequest(details) {{
    var opts = details || {{}};
    var controller = typeof AbortController !== "undefined" ? new AbortController() : null;
    var timeoutMs = typeof opts.timeout === "number" && opts.timeout > 0 ? opts.timeout : 15000;
    var timedOut = false;
    var timer = controller ? setTimeout(function() {{
      timedOut = true;
      controller.abort();
    }}, timeoutMs) : null;

    var payload = {{
      url: String(opts.url || ""),
      method: String(opts.method || "GET").toUpperCase(),
      headers: opts.headers || {{}},
      data: opts.data != null ? String(opts.data) : null,
      timeout_ms: timeoutMs
    }};

    var reqHeaders = {{ "Content-Type": "application/json" }};
    if (__baoziXhrToken) {{
      reqHeaders["{GM_XHR_TOKEN_HEADER}"] = __baoziXhrToken;
    }}

    fetch({xhr_endpoint_json}, {{
      method: "POST",
      headers: reqHeaders,
      body: JSON.stringify(payload),
      signal: controller ? controller.signal : undefined
    }}).then(function(res) {{
      return res.json();
    }}).then(function(data) {{
      if (timer) clearTimeout(timer);
      if (data && data.error) {{
        if (typeof opts.onerror === "function") opts.onerror(data);
        return;
      }}
      var responseObj = {{
        readyState: 4,
        status: data.status || 0,
        statusText: data.statusText || "",
        responseHeaders: data.responseHeaders || "",
        responseText: data.responseText || "",
        response: data.responseText || "",
        finalUrl: data.finalUrl || payload.url
      }};
      if (opts.responseType === "json") {{
        try {{ responseObj.response = JSON.parse(responseObj.responseText); }} catch (_) {{}}
      }}
      if (typeof opts.onreadystatechange === "function") opts.onreadystatechange(responseObj);
      if (typeof opts.onload === "function") opts.onload(responseObj);
    }}).catch(function(err) {{
      if (timer) clearTimeout(timer);
      if (timedOut && typeof opts.ontimeout === "function") {{
        opts.ontimeout(err);
      }} else if (typeof opts.onerror === "function") {{
        opts.onerror(err);
      }}
    }});

    return {{
      abort: function() {{
        if (timer) clearTimeout(timer);
        if (controller) controller.abort();
      }}
    }};
  }}

  var GM = {{
    info: GM_info,
    addStyle: GM_addStyle,
    getValue: function(k, d) {{ return Promise.resolve(GM_getValue(k, d)); }},
    setValue: function(k, v) {{ GM_setValue(k, v); return Promise.resolve(); }},
    deleteValue: function(k) {{ GM_deleteValue(k); return Promise.resolve(); }},
    listValues: function() {{ return Promise.resolve(GM_listValues()); }},
    xmlHttpRequest: GM_xmlhttpRequest
  }};

  try {{
{source}
    if (typeof console !== "undefined" && console.debug) {{
      console.debug("[Baozi UserScript]", GM_info.script.name, "loaded");
    }}
  }} catch (__baoziErr) {{
    console.error("[Baozi UserScript Error]", GM_info.script.name, __baoziErr);
  }}
}})(typeof window !== "undefined" ? window : globalThis);"#,
        source = script.source
    )
}

/// Injects all enabled `scripts` matching `url` into `html`, returning `(modified_html, injected_count)`.
pub fn inject_scripts_into_html(html: &str, url: &str, scripts: &[UserScript]) -> (String, usize) {
    inject_scripts_into_html_with_token(html, url, scripts, None)
}

/// Injects all enabled `scripts` matching `url` into `html`, embedding `gm_xhr_token` into the
/// generated `GM_xmlhttpRequest` runtime bridge.
///
/// - Scripts with `run_at == "document-start"` are injected before `</head>` (case-insensitive).
/// - All other scripts are injected before `</body>` (case-insensitive).
pub fn inject_scripts_into_html_with_token(
    html: &str,
    url: &str,
    scripts: &[UserScript],
    gm_xhr_token: Option<&str>,
) -> (String, usize) {
    let matched: Vec<&UserScript> = scripts
        .iter()
        .filter(|s| s.enabled && url_matches_script(url, s))
        .collect();

    if matched.is_empty() {
        return (html.to_string(), 0);
    }

    let mut head_block = String::new();
    let mut body_block = String::new();

    for script in &matched {
        let tag = render_script_tags(script, gm_xhr_token);
        if script.run_at.eq_ignore_ascii_case("document-start") {
            head_block.push_str(&tag);
        } else {
            body_block.push_str(&tag);
        }
    }

    let mut output = strip_meta_csp_tags(html);

    if !head_block.is_empty() {
        if let Some(pos) = find_ascii_tag_ci(&output, b"</head>") {
            output.insert_str(pos, &head_block);
        } else if let Some(pos) = rfind_ascii_tag_ci(&output, b"</body>") {
            output.insert_str(pos, &head_block);
        } else {
            output.insert_str(0, &head_block);
        }
    }

    if !body_block.is_empty() {
        if let Some(pos) = rfind_ascii_tag_ci(&output, b"</body>") {
            output.insert_str(pos, &body_block);
        } else if let Some(pos) = rfind_ascii_tag_ci(&output, b"</html>") {
            output.insert_str(pos, &body_block);
        } else {
            output.push_str(&body_block);
        }
    }

    (output, matched.len())
}

fn render_script_tags(script: &UserScript, gm_xhr_token: Option<&str>) -> String {
    let mut out = String::new();
    for req in &script.requires {
        let escaped_src = escape_html_attr(req);
        out.push_str(&format!(
            "\n<script data-baozi-require=\"{}\" src=\"{escaped_src}\"></script>",
            escape_html_attr(&script.id)
        ));
    }

    let iife = escape_closing_script_tag(&build_gm_shim_script_with_token(script, gm_xhr_token));
    out.push_str(&format!(
        "\n<script data-baozi-script=\"{}\">\n{iife}\n</script>\n",
        escape_html_attr(&script.id)
    ));
    out
}

fn escape_html_attr(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Prevents literal `</script>` inside JS strings from closing the injected `<script>` element early.
fn escape_closing_script_tag(js: &str) -> String {
    let bytes = js.as_bytes();
    let needle = b"</script";
    if bytes.len() < needle.len() {
        return js.to_string();
    }

    let mut out = String::with_capacity(js.len());
    let mut i = 0;
    let mut last_copied = 0;
    while i + needle.len() <= bytes.len() {
        if bytes[i..i + needle.len()].eq_ignore_ascii_case(needle) {
            out.push_str(&js[last_copied..i]);
            out.push_str("<\\/script");
            i += needle.len();
            last_copied = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&js[last_copied..]);
    out
}

/// Removes `<meta http-equiv="Content-Security-Policy" ...>` tags that could block injected inline scripts.
fn strip_meta_csp_tags(html: &str) -> String {
    if !html
        .to_ascii_lowercase()
        .contains("content-security-policy")
    {
        return html.to_string();
    }
    META_CSP_RE.replace_all(html, "").into_owned()
}

/// Finds the first ASCII case-insensitive occurrence of `needle_lower` in `haystack`.
/// Because `needle_lower` is pure ASCII, any matched byte offset is guaranteed to lie on a UTF-8 char boundary.
fn find_ascii_tag_ci(haystack: &str, needle_lower: &[u8]) -> Option<usize> {
    let bytes = haystack.as_bytes();
    if needle_lower.is_empty() || bytes.len() < needle_lower.len() {
        return None;
    }
    for i in 0..=(bytes.len() - needle_lower.len()) {
        if bytes[i..i + needle_lower.len()].eq_ignore_ascii_case(needle_lower) {
            return Some(i);
        }
    }
    None
}

/// Finds the last ASCII case-insensitive occurrence of `needle_lower` in `haystack`.
fn rfind_ascii_tag_ci(haystack: &str, needle_lower: &[u8]) -> Option<usize> {
    let bytes = haystack.as_bytes();
    if needle_lower.is_empty() || bytes.len() < needle_lower.len() {
        return None;
    }
    for i in (0..=(bytes.len() - needle_lower.len())).rev() {
        if bytes[i..i + needle_lower.len()].eq_ignore_ascii_case(needle_lower) {
            return Some(i);
        }
    }
    None
}
