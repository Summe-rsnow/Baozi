//! Modal dialog overlays for Baozi:
//! - `about_dialog_overlay`: Shared `bento::updater::about_dialog`
//! - `script_editor_overlay`: View / Edit / Create / Import `.user.js` userscripts
//! - `confirm_delete_script_overlay`: Destructive confirmation for deleting custom scripts
//! - `account_editor_overlay`: Edit Steam account remark, preferred persona state & launch args
//! - `confirm_remove_account_overlay`: Destructive confirmation for removing login record
//! - `farming_manual_app_dialog_overlay`: Add custom Steam AppIDs for direct local idling

use nsh_base::theme;
use nsh_core::prelude::*;

use crate::accounts::PersonaState;
use crate::store::{self, ScriptEditorTarget};
use crate::ui::{
    ButtonKind, ValueTone, action, action_sm, confirm_dialog, filter_chip, modal_dialog,
    status_badge, text_field, textarea,
};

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

/// Shared Bento About & GitHub Releases update checker dialog.
pub fn about_dialog_overlay() -> impl IntoElement {
    when(store::about_open, || {
        bento::updater::about_dialog(
            crate::APP_META,
            store::update_status,
            store::check_for_updates,
            || store::set_about_open(false),
        )
    })
}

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
    let (title, hint, existing_id, built_in, init_name, init_source) = match target {
        ScriptEditorTarget::New => (
            "新建 Steam 用户脚本",
            "可直接在上方自定义脚本名称，并在下方编写油猴脚本源码；保存后立即热生效。",
            None,
            false,
            String::new(),
            NEW_SCRIPT_TEMPLATE.to_owned(),
        ),
        ScriptEditorTarget::Import => (
            "导入 .user.js 脚本",
            "粘贴完整的 Tampermonkey / Greasemonkey `.user.js` 源码，留空名称则自动读取 `@name`。",
            None,
            false,
            String::new(),
            String::new(),
        ),
        ScriptEditorTarget::Edit(s) => {
            let s = *s;
            (
                if s.built_in {
                    "查看内置 Steam 脚本源码"
                } else {
                    "编辑自定义脚本源码"
                },
                if s.built_in {
                    "内置预设脚本可直接查看与复制；如需定制，请修改源码或新建自定义脚本。"
                } else {
                    "修改名称或源码并保存后立即热生效，刷新 Steam 页面即可应用。"
                },
                Some(s.id),
                s.built_in,
                s.name,
                s.source,
            )
        }
    };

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
                        view()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                text(title)
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(move || theme().foreground),
                            )
                            .child(when(
                                move || built_in,
                                || status_badge("内置预设", ValueTone::Info),
                            )),
                    )
                    .child(action_sm(ButtonKind::Secondary, "复制源码", move || {
                        drop(set_clipboard(source_sig.get_untracked()));
                        store::notices().notify_ok("已复制脚本源码");
                    })),
            )
            .child(
                text(hint)
                    .text_xs()
                    .text_color(move || theme().muted_foreground),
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
                        .font_family(crate::ui::mono_font),
                    ),
            )
            .child(when(
                move || error_sig.get().is_some(),
                move || {
                    text(move || error_sig.get().unwrap_or_default())
                        .text_xs()
                        .text_color(move || theme().destructive)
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
                    .child(action(ButtonKind::Primary, "解析并保存脚本", move || {
                        let custom_name = name_sig.get_untracked();
                        match store::save_script_from_source_with_name(
                            &source_sig.get_untracked(),
                            Some(custom_name.as_str()),
                            existing_id.clone(),
                            built_in,
                        ) {
                            Ok(()) => store::close_script_editor(),
                            Err(err) => error_sig.set(Some(err)),
                        }
                    })),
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

/// Modal dialog to edit a Steam account's remark, preferred persona state, and launch arguments.
pub fn account_editor_overlay() -> impl IntoElement {
    when(
        move || store::account_editor_target().is_some(),
        || {
            let Some(acc) = store::account_editor_target() else {
                return view().into_element();
            };
            let remark_sig = signal(acc.remark.clone());
            let args_sig = signal(acc.custom_launch_args.clone());
            let state_sig = signal(acc.preferred_state);
            let steam_id64 = acc.steam_id64.clone();
            let display_name = if acc.persona_name.is_empty() {
                acc.account_name.clone()
            } else {
                acc.persona_name.clone()
            };

            modal_dialog(
                460.0,
                store::close_account_editor,
                view()
                    .gap_3()
                    .child(
                        text(format!("编辑账号设置 — {display_name}"))
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(move || theme().foreground),
                    )
                    .child(
                        text(format!("SteamID64：{} · 账号：{}", acc.steam_id64, acc.account_name))
                            .text_xs()
                            .font_family(crate::ui::mono_font)
                            .text_color(move || theme().muted_foreground),
                    )
                    .child(
                        view()
                            .gap_1()
                            .child(field_label("自定义备注"))
                            .child(text_field(
                                move || remark_sig.get(),
                                "例如 主号 / 国区小号 / 挂卡专用",
                                move |v| remark_sig.set(v.to_owned()),
                            )),
                    )
                    .child(
                        view()
                            .gap_1()
                            .child(field_label("默认登录后在线状态"))
                            .child(
                                view()
                                    .flex_row()
                                    .flex_wrap()
                                    .gap_1p5()
                                    .children(PersonaState::all().iter().copied().map(move |st| {
                                        filter_chip(
                                            move || state_sig.get() == st,
                                            st.label_zh(),
                                            move || state_sig.set(st),
                                        )
                                    })),
                            ),
                    )
                    .child(
                        view()
                            .gap_1()
                            .child(field_label("自定义启动参数（传给 steam.exe）"))
                            .child(text_field(
                                move || args_sig.get(),
                                "例如 -silent -noverifyfiles -bigpicture",
                                move |v| args_sig.set(v.to_owned()),
                            )),
                    )
                    .child(
                        view()
                            .flex_row()
                            .justify_end()
                            .gap_2()
                            .child(action(
                                ButtonKind::Secondary,
                                "取消",
                                store::close_account_editor,
                            ))
                            .child(action(ButtonKind::Primary, "保存设置", move || {
                                store::save_account_override(
                                    steam_id64.clone(),
                                    remark_sig.get_untracked(),
                                    args_sig.get_untracked(),
                                    state_sig.get_untracked(),
                                );
                                store::close_account_editor();
                            })),
                    ),
            )
            .into_element()
        },
    )
}

/// Confirmation dialog before removing a Steam account entry from `loginusers.vdf`.
pub fn confirm_remove_account_overlay() -> impl IntoElement {
    when(
        move || store::confirm_remove_account_target().is_some(),
        || {
            let Some(acc) = store::confirm_remove_account_target() else {
                return view().into_element();
            };
            let display = if acc.persona_name.is_empty() {
                acc.account_name.clone()
            } else {
                acc.persona_name.clone()
            };
            let acc_confirm = acc.clone();
            confirm_dialog(
                420.0,
                true,
                format!("确认移除登录记录：{display}"),
                "此操作会备份并修改 Steam 的 loginusers.vdf，移除该账号的本地免密登录记录（不会影响云端账号或已安装游戏）。",
                None,
                "取消",
                "确认移除",
                ButtonKind::Destructive,
                store::close_remove_account_confirm,
                move || {
                    store::close_remove_account_confirm();
                    store::remove_steam_account(acc_confirm.clone());
                },
            )
            .into_element()
        },
    )
}

/// Modal dialog to add one or more Steam AppIDs directly for local idling.
pub fn farming_manual_app_dialog_overlay() -> impl IntoElement {
    when(store::farming_manual_app_dialog_open, || {
        let input_sig = signal(String::new());
        let error_sig = signal(Option::<String>::None);

        modal_dialog(
            440.0,
            || store::set_farming_manual_app_dialog_open(false),
            view()
                .gap_3()
                .child(
                    text("添加手动挂机游戏")
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme().foreground),
                )
                .child(
                    text("输入你已拥有的 Steam 游戏 AppID（支持多个 AppID 用逗号分隔），需在本地 Steam 运行后启动挂卡。")
                        .text_xs()
                        .text_color(move || theme().muted_foreground),
                )
                .child(
                    view()
                        .gap_1()
                        .child(field_label("Steam AppID"))
                        .child(
                            text_field(
                                move || input_sig.get(),
                                "例如 730, 620",
                                move |v| input_sig.set(v.to_owned()),
                            )
                            .label("手动挂机 AppID"),
                        ),
                )
                .child(when(
                    move || error_sig.get().is_some(),
                    move || {
                        text(move || error_sig.get().unwrap_or_default())
                            .text_xs()
                            .text_color(move || theme().destructive)
                    },
                ))
                .child(
                    view()
                        .flex_row()
                        .justify_end()
                        .gap_2()
                        .child(action(ButtonKind::Secondary, "取消", || {
                            store::set_farming_manual_app_dialog_open(false);
                        }))
                        .child(action(ButtonKind::Primary, "添加到队列", move || {
                            match store::add_manual_farming_app(&input_sig.get_untracked()) {
                                Ok(()) => store::set_farming_manual_app_dialog_open(false),
                                Err(err) => error_sig.set(Some(err)),
                            }
                        })),
                ),
        )
        .into_element()
    })
}

fn field_label(label: &'static str) -> impl IntoElement {
    text(label)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(move || theme().muted_foreground)
}
