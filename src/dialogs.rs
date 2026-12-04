//! Modal dialog overlays for Baozi:
//! - `about_dialog_overlay`: Shared `bento::updater::about_dialog`
//! - `script_editor_overlay`: View / Edit / Create / Import `.user.js` userscripts
//! - `confirm_delete_script_overlay`: Destructive confirmation for deleting custom scripts
//! - `account_editor_overlay`: Edit Steam account remark, preferred persona state & launch args
//! - `confirm_remove_account_overlay`: Destructive confirmation for removing login record
//! - `farming_manual_app_dialog_overlay`: Add custom Steam AppIDs for direct local idling
//! - `farming_summary_dialog_overlay`: Post-session summary modal when dropped cards > 0

use nsh_base::theme;
use nsh_core::prelude::*;

use crate::accounts::PersonaState;
use crate::farming::{FarmingFinishReason, FarmingSessionSummary};
use crate::store::{self, ScriptEditorTarget};
use crate::ui::{
    ButtonKind, ValueTone, action, action_sm, confirm_dialog, divider, filter_chip, icons,
    modal_dialog, status_badge, text_field, textarea,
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
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(move || theme().foreground),
                            )
                            .child(status_badge("只读预览", ValueTone::Info)),
                    )
                    .child(action_sm(ButtonKind::Secondary, "复制源码", move || {
                        drop(set_clipboard(source_for_copy.clone()));
                        store::notices().notify_ok("已复制内置脚本源码");
                    })),
            )
            .child(
                text("内置预设脚本仅支持只读预览与复制；如需自定义修改，可复制源码后新建自定义脚本。")
                    .text_xs()
                    .text_color(move || theme().muted_foreground),
            )
            .child(
                view()
                    .w_full()
                    .px_3p5()
                    .py_2p5()
                    .gap_1()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(move || theme().border)
                    .bg(move || theme().muted)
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
                                    .text_color(move || theme().foreground),
                            )
                            .child(
                                text(meta_line)
                                    .text_xs()
                                    .text_color(move || theme().muted_foreground),
                            ),
                    )
                    .child(when(
                        move || has_description,
                        move || {
                            text(description.clone())
                                .text_xs()
                                .text_color(move || theme().muted_foreground)
                        },
                    ))
                    .child(
                        text(format!("匹配规则：{matches_line}"))
                            .text_xs()
                            .font_family(crate::ui::mono_font)
                            .text_color(move || theme().muted_foreground),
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
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(move || crate::ui::color("terminal-border"))
                            .bg(move || crate::ui::color("terminal"))
                            .overflow_hidden()
                            .child(
                                scroll().flex_1().w_full().min_h(px(0.0)).child(
                                    view().w_full().p_3().child(
                                        text(script.source)
                                            .text_xs()
                                            .font_family(crate::ui::mono_font)
                                            .text_color(move || {
                                                crate::ui::color("terminal-foreground")
                                            }),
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
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(move || theme().foreground),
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
                            false,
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
            let Some(acc) = store::confirm_remove_account_target_untracked() else {
                return view().into_element();
            };
            let display = if acc.persona_name.is_empty() {
                acc.account_name.clone()
            } else {
                acc.persona_name.clone()
            };
            let acc_confirm = acc.clone();
            let desc = if store::is_steam_running() {
                "此操作会备份并修改 Steam 的 loginusers.vdf，移除该账号的本地免密登录记录（不会影响云端账号或已安装游戏）。注意：当前检测到 Steam 正在运行，若移除的是正在登录的账号，Steam 退出时可能会重新写入记录。"
            } else {
                "此操作会备份并修改 Steam 的 loginusers.vdf，移除该账号的本地免密登录记录（不会影响云端账号或已安装游戏）。"
            };
            confirm_dialog(
                420.0,
                true,
                format!("确认移除登录记录：{display}"),
                desc,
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

/// Summary dialog shown after card farming ends whenever at least 1 card dropped.
pub fn farming_summary_dialog_overlay() -> impl IntoElement {
    when(
        move || store::farming_summary_target().is_some(),
        || {
            let Some(summary) = store::farming_summary_target() else {
                return view().into_element();
            };
            farming_summary_content(summary).into_element()
        },
    )
}

fn farming_summary_content(summary: FarmingSessionSummary) -> impl IntoElement {
    let reason_tone = match summary.finish_reason {
        FarmingFinishReason::AllCompleted => ValueTone::Ok,
        FarmingFinishReason::StoppedByUser => ValueTone::Info,
        FarmingFinishReason::SteamExited => ValueTone::Warn,
    };
    let duration_label = format_duration_zh(summary.duration_secs);
    let dropped_games = summary.dropped_games;
    let has_breakdown = !dropped_games.is_empty();
    let dropped_games_count = dropped_games.len();

    modal_dialog(
        460.0,
        store::close_farming_summary_dialog,
        view()
            .gap_3p5()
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
                            .gap_2p5()
                            .child(
                                view()
                                    .w(px(32.0))
                                    .h(px(32.0))
                                    .flex_shrink_0()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(8.0))
                                    .bg(move || theme().accent)
                                    .child(icons::svg_icon(icons::CHECK, 17.0, move || {
                                        theme().primary
                                    })),
                            )
                            .child(
                                text("挂卡结束总结")
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(move || theme().foreground),
                            ),
                    )
                    .child(status_badge(
                        summary.finish_reason.badge_label_zh(),
                        reason_tone,
                    )),
            )
            .child(
                text(summary.finish_reason.description_zh())
                    .text_xs()
                    .text_color(move || theme().muted_foreground),
            )
            .child(
                view()
                    .w_full()
                    .flex_row()
                    .gap_2p5()
                    .child(summary_metric_tile(
                        "本次掉落卡牌",
                        format!("+{} 张", summary.cards_dropped),
                        true,
                    ))
                    .child(summary_metric_tile("挂卡耗时", duration_label, false))
                    .child(summary_metric_tile(
                        "队列剩余",
                        format!("{} 张", summary.remaining_cards),
                        false,
                    )),
            )
            .child(when(
                move || has_breakdown,
                move || {
                    view()
                        .w_full()
                        .gap_1p5()
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .child(field_label("掉落明细"))
                                .child(
                                    text(format!("共 {dropped_games_count} 款游戏掉卡"))
                                        .text_xs()
                                        .tabular_nums()
                                        .text_color(move || theme().muted_foreground),
                                ),
                        )
                        .child(
                            view()
                                .w_full()
                                .max_h(px(190.0))
                                .rounded(px(8.0))
                                .border_1()
                                .border_color(move || theme().border)
                                .bg(move || theme().background)
                                .overflow_hidden()
                                .child(
                                    scroll().w_full().child(
                                        view().w_full().children(
                                            dropped_games.iter().enumerate().map(|(idx, g)| {
                                                let name = g.name.clone();
                                                let count = g.cards_dropped;
                                                view()
                                                    .w_full()
                                                    .child(when(move || idx > 0, divider))
                                                    .child(
                                                        view()
                                                            .w_full()
                                                            .px_3()
                                                            .py_2()
                                                            .flex_row()
                                                            .items_center()
                                                            .justify_between()
                                                            .gap_2()
                                                            .child(
                                                                text(name)
                                                                    .flex_1()
                                                                    .min_w(px(0.0))
                                                                    .text_xs()
                                                                    .number_of_lines(1)
                                                                    .text_color(move || {
                                                                        theme().foreground
                                                                    }),
                                                            )
                                                            .child(status_badge(
                                                                format!("+{count} 张"),
                                                                ValueTone::Ok,
                                                            )),
                                                    )
                                            }),
                                        ),
                                    ),
                                ),
                        )
                },
            ))
            .child(
                view()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(action(
                        ButtonKind::Primary,
                        "知道了",
                        store::close_farming_summary_dialog,
                    )),
            ),
    )
}

fn summary_metric_tile(
    label: &'static str,
    value: String,
    emphasize: bool,
) -> impl IntoElement {
    view()
        .flex_1()
        .min_w(px(0.0))
        .px_3()
        .py_2p5()
        .gap_1()
        .rounded(px(8.0))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().muted)
        .child(
            text(label)
                .text_xs()
                .text_color(move || theme().muted_foreground),
        )
        .child(
            text(value)
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .tabular_nums()
                .text_color(move || {
                    if emphasize {
                        theme().primary
                    } else {
                        theme().foreground
                    }
                }),
        )
}

fn format_duration_zh(total_secs: u64) -> String {
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours} 小时 {mins} 分")
    } else if mins > 0 {
        format!("{mins} 分 {secs} 秒")
    } else {
        format!("{secs} 秒")
    }
}

fn field_label(label: &'static str) -> impl IntoElement {
    text(label)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(move || theme().muted_foreground)
}
