//! Userscript metadata parsing, URL matching, preset Steam scripts, and HTML/GM_* injection runtime.

pub mod inject;
pub mod matcher;
pub mod parser;
pub mod presets;

pub use inject::{
    GM_XHR_ENDPOINT, GM_XHR_TOKEN_HEADER, build_gm_shim_script, build_gm_shim_script_with_token,
    inject_scripts_into_html, inject_scripts_into_html_with_token,
};
pub use matcher::{pattern_matches_url, url_matches_script};
pub use parser::{UserScript, apply_custom_name_to_source, parse_userscript};
pub use presets::built_in_steam_scripts;

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_SCRIPT: &str = r#"// ==UserScript==
// @name         Demo Steam Helper
// @namespace    https://baozi.local/test
// @version      2.1.0
// @description  Enhances Steam store pages
// @author       Baozi Tester
// @match        *://*.steamcommunity.com/*
// @include      https://store.steampowered.com/app/*
// @exclude      https://steamcommunity.com/login/*
// @require      https://cdn.example.com/lib.js
// @grant        GM_addStyle
// @grant        GM_getValue
// @grant        GM_setValue
// @grant        GM_xmlhttpRequest
// @run-at       document-start
// ==/UserScript==

console.log("hello </script> world");
"#;

    #[test]
    fn parses_userscript_headers_completely() {
        let parsed = parse_userscript(SAMPLE_SCRIPT, Some("demo-1".into()), false)
            .expect("should parse valid userscript");

        assert_eq!(parsed.id, "demo-1");
        assert_eq!(parsed.name, "Demo Steam Helper");
        assert_eq!(parsed.namespace, "https://baozi.local/test");
        assert_eq!(parsed.version, "2.1.0");
        assert_eq!(parsed.description, "Enhances Steam store pages");
        assert_eq!(parsed.author, "Baozi Tester");
        assert!(parsed.enabled);
        assert!(!parsed.built_in);
        assert_eq!(
            parsed.matches,
            vec![
                "*://*.steamcommunity.com/*".to_string(),
                "https://store.steampowered.com/app/*".to_string()
            ]
        );
        assert_eq!(
            parsed.excludes,
            vec!["https://steamcommunity.com/login/*".to_string()]
        );
        assert_eq!(
            parsed.requires,
            vec!["https://cdn.example.com/lib.js".to_string()]
        );
        assert_eq!(parsed.grants.len(), 4);
        assert_eq!(parsed.run_at, "document-start");
    }

    #[test]
    fn rejects_invalid_userscript_headers() {
        assert!(parse_userscript("console.log(1);", None, false).is_err());

        let no_name = "// ==UserScript==\n// @version 1.0\n// ==/UserScript==\n";
        assert!(parse_userscript(no_name, None, false).is_err());
    }

    #[test]
    fn matches_and_excludes_urls_accurately() {
        let script = parse_userscript(SAMPLE_SCRIPT, None, false).unwrap();

        assert!(url_matches_script(
            "https://steamcommunity.com/market/",
            &script
        ));
        assert!(url_matches_script(
            "https://www.steamcommunity.com/id/gabelogannewell",
            &script
        ));
        assert!(url_matches_script(
            "http://steamcommunity.com/app/730",
            &script
        ));
        assert!(url_matches_script(
            "https://store.steampowered.com/app/730/CounterStrike_2/",
            &script
        ));

        // Excluded path must not match
        assert!(!url_matches_script(
            "https://steamcommunity.com/login/home/",
            &script
        ));

        // Non-matching domains / spoofing domains must not match
        assert!(!url_matches_script(
            "https://evilsteamcommunity.com/market/",
            &script
        ));
        assert!(!url_matches_script(
            "https://store.steampowered.com/news/",
            &script
        ));
        assert!(!url_matches_script("https://example.com/", &script));
    }

    #[test]
    fn supports_regex_and_all_urls_patterns() {
        assert!(pattern_matches_url(
            "/store\\.steampowered\\.com\\/app\\/\\d+/i",
            "https://STORE.steampowered.com/app/570/"
        ));
        assert!(pattern_matches_url(
            "<all_urls>",
            "https://steamcommunity.com/"
        ));
        assert!(!pattern_matches_url("<all_urls>", "javascript:alert(1)"));
    }

    #[test]
    fn generates_isolated_gm_shim_and_injects_into_head_or_body() {
        let head_script = parse_userscript(SAMPLE_SCRIPT, Some("head-s".into()), false).unwrap();
        let body_script = built_in_steam_scripts()
            .into_iter()
            .find(|s| s.id == "builtin-workshop-image-repair")
            .expect("workshop image repair preset must exist");

        let shim = build_gm_shim_script(&head_script);
        assert!(shim.contains("GM_addStyle"));
        assert!(shim.contains("GM_getValue"));
        assert!(shim.contains("GM_setValue"));
        assert!(shim.contains("GM_deleteValue"));
        assert!(shim.contains("GM_listValues"));
        assert!(shim.contains("GM_xmlhttpRequest"));
        assert!(shim.contains("GM_info"));
        assert!(shim.contains("unsafeWindow"));
        assert!(shim.contains(GM_XHR_ENDPOINT));
        assert!(shim.contains("baozi_gm::"));

        let html = "<!doctype html><html><HEAD><title>Steam</title></HEAD><body><img id=\"previewImageMain\"></body></html>";
        let (injected, count) = inject_scripts_into_html(
            html,
            "https://steamcommunity.com/sharedfiles/filedetails/?id=12345",
            &[head_script, body_script],
        );

        assert_eq!(count, 2);
        let head_script_pos = injected.find("data-baozi-script=\"head-s\"").unwrap();
        let head_close_pos = injected.find("</HEAD>").unwrap();
        assert!(
            head_script_pos < head_close_pos,
            "document-start must be before </HEAD>"
        );

        let body_script_pos = injected
            .find("data-baozi-script=\"builtin-workshop-image-repair\"")
            .unwrap();
        let body_close_pos = injected.find("</body>").unwrap();
        assert!(body_script_pos > head_close_pos && body_script_pos < body_close_pos);

        // Ensure literal </script> inside user script source was escaped safely
        assert!(injected.contains("<\\/script>"));
    }

    #[test]
    fn skips_disabled_scripts_during_injection() {
        let mut s = built_in_steam_scripts().remove(0);
        s.enabled = false;
        let html = "<html><head></head><body>hi</body></html>";
        let (out, count) =
            inject_scripts_into_html(html, "https://store.steampowered.com/app/730/", &[s]);
        assert_eq!(count, 0);
        assert_eq!(out, html);
    }

    #[test]
    fn built_in_steam_scripts_has_three_baozi_authored_presets() {
        let presets = built_in_steam_scripts();
        assert_eq!(presets.len(), 3);
        assert!(
            presets
                .iter()
                .any(|p| p.id == "builtin-age-gate-bypass" && p.name == "Steam 跳过年龄验证")
        );
        assert!(
            presets
                .iter()
                .any(|p| p.id == "builtin-workshop-image-repair"
                    && p.name == "Steam 创意工坊大图修复")
        );
        let queue = presets
            .iter()
            .find(|p| p.id == "builtin-auto-discovery-queue" && p.name == "Steam 自动探索队列")
            .expect("discovery queue preset");
        assert!(queue.source.contains("Promise.all"));
        assert!(queue.source.contains("/app/10"));
        for p in &presets {
            assert!(p.built_in);
            assert!(p.enabled);
            assert_eq!(p.author, "Baozi");
            assert_eq!(p.version, "1.0.0");
            assert!(!p.name.is_empty());
            assert!(!p.matches.is_empty());
            assert!(!p.source.is_empty());
        }
    }

    #[test]
    fn applies_custom_script_name_to_header_and_plain_js() {
        let replaced = apply_custom_name_to_source(SAMPLE_SCRIPT, "我的商店脚本");
        let parsed = parse_userscript(&replaced, None, false).expect("parse replaced");
        assert_eq!(parsed.name, "我的商店脚本");
        assert!(parsed.source.contains("// @name         我的商店脚本"));

        let missing_name_header = "// ==UserScript==\n// @match *://store.steampowered.com/*\n// ==/UserScript==\nconsole.log(1);";
        let inserted = apply_custom_name_to_source(missing_name_header, "补全名称脚本");
        let parsed_inserted = parse_userscript(&inserted, None, false).expect("parse inserted");
        assert_eq!(parsed_inserted.name, "补全名称脚本");

        let plain_js = "console.log('hello baozi');";
        let wrapped = apply_custom_name_to_source(plain_js, "纯JS自定义脚本");
        let parsed_wrapped = parse_userscript(&wrapped, None, false).expect("parse wrapped");
        assert_eq!(parsed_wrapped.name, "纯JS自定义脚本");
        assert!(
            parsed_wrapped
                .source
                .contains("console.log('hello baozi');")
        );
        assert!(url_matches_script(
            "https://store.steampowered.com/app/730/",
            &parsed_wrapped
        ));
    }

    #[test]
    fn strips_meta_csp_and_matches_workshop_urls_without_trailing_slash() {
        let presets = built_in_steam_scripts();
        let workshop = presets
            .iter()
            .find(|p| p.id == "builtin-workshop-image-repair")
            .expect("workshop preset");
        assert!(url_matches_script(
            "https://steamcommunity.com/sharedfiles/filedetails/?id=12345",
            workshop
        ));
        assert!(url_matches_script(
            "https://steamcommunity.com/sharedfiles/filedetails?id=12345",
            workshop
        ));
        assert!(url_matches_script(
            "https://steamcommunity.com/workshop/filedetails?id=12345",
            workshop
        ));

        let queue = presets
            .iter()
            .find(|p| p.id == "builtin-auto-discovery-queue")
            .expect("discovery queue preset");
        assert!(url_matches_script("https://store.steampowered.com/", queue));
        assert!(url_matches_script(
            "https://store.steampowered.com/explore/",
            queue
        ));

        let html = r#"<!doctype html><html><head><meta http-equiv="Content-Security-Policy" content="default-src 'self'"><title>Workshop</title></head><body><img id="previewImageMain"></body></html>"#;
        let (out, count) = inject_scripts_into_html(
            html,
            "https://steamcommunity.com/sharedfiles/filedetails?id=12345",
            &presets,
        );
        assert!(count >= 2);
        assert!(!out.to_ascii_lowercase().contains("content-security-policy"));
        assert!(out.contains("data-baozi-script=\"builtin-workshop-image-repair\""));
    }
}
