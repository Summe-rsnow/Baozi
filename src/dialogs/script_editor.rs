//! Modal overlays for creating, importing, previewing, editing, and deleting userscripts.

use nsh_core::prelude::*;

use crate::store::{self, ScriptEditorTarget};
use crate::ui::{
    BorderRole, ButtonKind, RadiusTier, SurfaceRole, TextRole, ValueTone, action, action_sm,
    border_color, color, confirm_dialog, modal_dialog, mono_font, radius_tier, status_badge,
    surface_color, text_color_role, text_field, textarea,
};

use super::field_label;

const NEW_SCRIPT_TEMPLATE: &str = r#"// ==UserScript==
// @name         自定义 Steam 增强脚本
// @namespace    https://baozi.local/custom
// @version      1.0.0
// @description  在 Steam 商店或社区页面注入自定义增强逻辑
// @author       Baozi User
// @match        *://store.steampowered.com/*
// @match        *://steamcommunity.com/*
// @grant        GM_addStyle
// @run-at       document-end
// ==/UserScript==

(function () {
    'use strict';
    // 在这里编写你的脚本逻辑
})();
"#;

/// Modal dialog to create, import, view, or edit a `.user.js` userscript.
pub fn script_editor_overlay() -> impl IntoElement {
    when(
        move || store::script_editor_target().is_some(),
        || {
            let Some(target) = store::script_editor_target() else {
                return view().into_element();
            };
            script_editor_content(target).into_element()
        },
    )
}

fn script_editor_content(target: ScriptEditorTarget) -> impl IntoElement {
    match target {
        ScriptEditorTarget::Preview(script) => script_preview_content(*script).into_element(),
        ScriptEditorTarget::New => script_editable_content(
            "新建 Steam 用户脚本",
            "可直接在上方自定义脚本名称，并在下方编写油猴脚本源码；保存后立即热生效。",
            None,
            String::new(),
            NEW_SCRIPT_TEMPLATE.to_owned(),
        )
        .into_element(),
        ScriptEditorTarget::Import => script_editable_content(
            "导入 .user.js 脚本",
            "粘贴完整的 Tampermonkey / Greasemonkey `.user.js` 源码，留空名称则自动读取 `@name`。",
            None,
            String::new(),
            String::new(),
        )
        .into_element(),
        ScriptEditorTarget::Edit(s) => {
            let s = *s;
            if s.built_in {
                script_preview_content(s).into_element()
            } else {
                script_editable_content(
                    "编辑自定义脚本源码",
                    "修改名称或源码并保存后立即热生效，刷新 Steam 页面即可应用。",
                    Some(s.id),
                    s.name,
                    s.source,
                )
                .into_element()
            }
        }
    }
}

fn copy_script_source(source: String, ok_msg: &'static str) {
    let answer = set_clipboard_text(source);
    Owner::detached().run(|| {
        spawn(async move {
            match answer.await {
                ClipboardWrite::Written | ClipboardWrite::Requested => {
                    store::notices().notify_ok(ok_msg);
                }
                ClipboardWrite::Failed => {
                    store::notices().notify_bad("复制脚本源码失败：系统剪贴板拒绝写入");
                }
            }
        });
    });
}

fn script_preview_content(script: crate::scripts::UserScript) -> impl IntoElement {
    let source_for_copy = script.source.clone();
    let has_description = !script.description.is_empty();
    let description = script.description;
    let meta_line = if script.author.is_empty() {
        format!("v{}", script.version)
    } else {
        format!("v{} · {}", script.version, script.author)
    };
    let matches_line = if script.matches.is_empty() {
        "未声明 @match".to_owned()
    } else {
        script.matches.join(", ")
    };

    modal_dialog(
        620.0,
        store::close_script_editor,
        view()
            .gap_3()
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                text("预览内置脚本")
                                    .role(AccessibilityRole::Header)
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(move || text_color_role(TextRole::Primary)),
                            )
                            .child(status_badge("只读预览", ValueTone::Info)),
                    )
                    .child(action_sm(ButtonKind::Secondary, "复制源码", move || {
                        copy_script_source(source_for_copy.clone(), "已复制内置脚本源码");
                    })),
            )
            .child(
                text("内置预设脚本仅支持只读预览与复制；如需自定义修改，可复制源码后新建自定义脚本。")
                    .text_xs()
                    .text_color(move || text_color_role(TextRole::Secondary)),
            )
            .child(
                view()
                    .w_full()
                    .px_3p5()
                    .py_2p5()
                    .gap_1()
                    .rounded(move || radius_tier(RadiusTier::Md))
                    .border_1()
                    .border_color(move || border_color(BorderRole::Subtle))
                    .bg(move || surface_color(SurfaceRole::Inset))
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                text(script.name)
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(move || text_color_role(TextRole::Primary)),
                            )
                            .child(
                                text(meta_line)
                                    .text_xs()
                                    .tabular_nums()
                                    .text_color(move || text_color_role(TextRole::Secondary)),
                            ),
                    )
                    .child(when(
                        move || has_description,
                        move || {
                            text(description.clone())
                                .text_xs()
                                .text_color(move || text_color_role(TextRole::Secondary))
                        },
                    ))
                    .child(
                        text(format!("匹配规则：{matches_line}"))
                            .text_xs()
                            .font_family(mono_font)
                            .text_color(move || text_color_role(TextRole::Secondary)),
                    ),
            )
            .child(
                view()
                    .gap_1()
                    .child(field_label("脚本源码（只读）"))
                    .child(
                        view()
                            .w_full()
                            .h(px(280.0))
                            .rounded(move || radius_tier(RadiusTier::Md))
                            .border_1()
                            .border_color(move || color("terminal-border"))
                            .bg(move || color("terminal"))
                            .overflow_hidden()
                            .child(
                                scroll().flex_1().w_full().min_h(px(0.0)).child(
                                    view().w_full().p_3().child(
                                        text(script.source)
                                            .text_xs()
                                            .font_family(mono_font)
                                            .text_color(move || color("terminal-foreground")),
                                    ),
                                ),
                            ),
                    ),
            )
            .child(
                view()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(action(
                        ButtonKind::Primary,
                        "关闭",
                        store::close_script_editor,
                    )),
            ),
    )
}

fn script_editable_content(
    title: &'static str,
    hint: &'static str,
    existing_id: Option<String>,
    init_name: String,
    init_source: String,
) -> impl IntoElement {
    let name_sig = signal(init_name);
    let source_sig = signal(init_source);
    let error_sig = signal(Option::<String>::None);

    modal_dialog(
        600.0,
        store::close_script_editor,
        view()
            .gap_3()
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        text(title)
                            .role(AccessibilityRole::Header)
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(move || text_color_role(TextRole::Primary)),
                    )
                    .child(action_sm(
                        ButtonKind::Secondary,
                        "复制源码",
                        move || {
                            copy_script_source(source_sig.get_untracked(), "已复制脚本源码");
                        },
                    )),
            )
            .child(
                text(hint)
                    .text_xs()
                    .text_color(move || text_color_role(TextRole::Secondary)),
            )
            .child(
                view()
                    .gap_1()
                    .child(field_label("脚本名称（自定义，留空则使用源码中的 @name）"))
                    .child(
                        text_field(
                            move || name_sig.get(),
                            "例如：Steam 愿望单价格高亮",
                            move |v| name_sig.set(v.to_owned()),
                        )
                        .label("自定义脚本名称"),
                    ),
            )
            .child(
                view()
                    .gap_1()
                    .child(field_label("脚本源码（.user.js）"))
                    .child(
                        textarea(
                            move || source_sig.get(),
                            "// ==UserScript==\n// @name ...\n// ==/UserScript==",
                            move |v| source_sig.set(v.to_owned()),
                        )
                        .h(px(260.0))
                        .auto_correct(false)
                        .font_family(mono_font),
                    ),
            )
            .child(when(
                move || error_sig.get().is_some(),
                move || {
                    text(move || error_sig.get().unwrap_or_default())
                        .text_xs()
                        .text_color(move || ValueTone::Bad.foreground_color())
                },
            ))
            .child(
                view()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(action(
                        ButtonKind::Secondary,
                        "取消",
                        store::close_script_editor,
                    ))
                    .child(action(
                        ButtonKind::Primary,
                        "解析并保存脚本",
                        move || {
                            let custom_name = name_sig.get_untracked();
                            match store::save_script_from_source_with_name(
                                &source_sig.get_untracked(),
                                Some(custom_name.as_str()),
                                existing_id.clone(),
                                false,
                            ) {
                                Ok(()) => store::close_script_editor(),
                                Err(err) => error_sig.set(Some(err)),
                            }
                        },
                    )),
            ),
    )
}

/// Confirmation dialog before deleting a custom userscript.
pub fn confirm_delete_script_overlay() -> impl IntoElement {
    when(
        move || store::confirm_delete_script_target().is_some(),
        || {
            let id = store::confirm_delete_script_target().unwrap_or_default();
            let id_confirm = id.clone();
            confirm_dialog(
                400.0,
                true,
                "确认删除自定义脚本",
                "删除后将无法恢复该脚本源码，运行中的加速代理也会立即停止注入该脚本。",
                None,
                "取消",
                "确认删除",
                ButtonKind::Destructive,
                store::close_delete_script_confirm,
                move || {
                    store::close_delete_script_confirm();
                    store::delete_script(&id_confirm);
                },
            )
        },
    )
}
