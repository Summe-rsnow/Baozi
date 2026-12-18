//! View 3 — 脚本配置：
//! - 统一开放式页面头：图标 + 标题/简介 + 全局注入开关 + 新建脚本 + 导入脚本
//! - 轻量搜索栏 + 单一平铺分组卡片，彻底移除冗余标签云与多层嵌套卡片

use bento::motion::{MotionToken, effective_duration_for};
use nsh_core::prelude::*;

use crate::store;
use crate::ui::{
    ButtonKind, IconKind, SurfaceRole, TextRole, action_with_icon, action_with_icon_ref, card,
    destructive_menu_item, divider, empty_state, icon_action, icons, more_menu_trigger,
    page_banner, search_input, styled_menu, surface_color, text_color_role, toggle_switch,
};

pub fn scripts_view() -> impl IntoElement {
    view()
        .flex_1()
        .min_h(px(0.0))
        .gap_4()
        .child(
            view()
                .px_6()
                .pt_4()
                .gap_4()
                .child(header_banner())
                .child(toolbar()),
        )
        .child(
            scroll().flex_1().w_full().min_h(px(0.0)).child(
                view()
                    .w_full()
                    .px_6()
                    .pb_5()
                    .child(when(
                        move || store::filtered_scripts().is_empty(),
                        || {
                            empty_state(
                                "没有匹配的 Steam 用户脚本",
                                "尝试清空搜索关键词，或点击右上角按钮导入 .user.js / 新建脚本。",
                            )
                        },
                    ))
                    .child(when(
                        move || !store::filtered_scripts().is_empty(),
                        || {
                            card().w_full().overflow_hidden().child(each(
                                store::filtered_scripts,
                                |script| script.id.clone(),
                                move |script_sig, idx_sig| {
                                    view()
                                        .w_full()
                                        .child(when(move || idx_sig.get() > 0, divider))
                                        .child(script_row(script_sig))
                                },
                            ))
                        },
                    )),
            ),
        )
}

fn header_banner() -> impl IntoElement {
    let new_script_ref = element_ref();
    let new_script_ref_press = new_script_ref;
    let actions = view()
        .flex_row()
        .items_center()
        .gap_2()
        .child(toggle_switch(
            store::global_script_injection_enabled,
            "全局脚本注入开关",
            Some("全局脚本注入"),
            store::set_global_script_injection,
        ))
        .child(action_with_icon_ref(
            ButtonKind::Primary,
            icons::PLUS,
            "新建脚本",
            &new_script_ref,
            || false,
            move || store::open_new_script_dialog_from(new_script_ref_press),
        ))
        .child(action_with_icon(
            ButtonKind::Secondary,
            icons::FOLDER_OPEN,
            "导入脚本",
            || false,
            store::open_import_script_dialog,
        ));

    page_banner(
        icons::FILE_CODE,
        "脚本配置",
        "在 Steam 加速代理响应中自动注入兼容油猴的用户脚本",
        actions,
    )
}

fn toolbar() -> impl IntoElement {
    view()
        .w_full()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
        .child(view().w(px(280.0)).child(search_input(
            store::scripts_query,
            "搜索脚本名称、作者或匹配域名…",
            "搜索 Steam 脚本",
            store::set_scripts_query,
            || store::set_scripts_query(""),
        )))
        .child(
            text(move || {
                format!(
                    "已启用 {} / {} 个脚本",
                    store::enabled_scripts_count(),
                    store::scripts_list().len()
                )
            })
            .text_xs()
            .tabular_nums()
            .text_color(move || text_color_role(TextRole::Secondary)),
        )
}

fn script_row(script_sig: ReadSignal<crate::scripts::UserScript>) -> impl IntoElement {
    view()
        .w_full()
        .px_4()
        .py_3()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_4()
        .hover(|s| s.bg(move || surface_color(SurfaceRole::Inset)))
        .transition_colors()
        .duration(move || effective_duration_for(MotionToken::Hover))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(3.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            text(move || script_sig.with(|s| s.name.clone()))
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(move || {
                                    if script_sig.with(|s| s.enabled) {
                                        text_color_role(TextRole::Primary)
                                    } else {
                                        text_color_role(TextRole::Secondary)
                                    }
                                }),
                        )
                        .child(
                            text(move || {
                                script_sig.with(|s| {
                                    let kind = if s.built_in { "内置" } else { "自定义" };
                                    if s.author.is_empty() {
                                        format!("v{} · {kind}", s.version)
                                    } else {
                                        format!("v{} · {kind} · {}", s.version, s.author)
                                    }
                                })
                            })
                            .text_xs()
                            .tabular_nums()
                            .text_color(move || text_color_role(TextRole::Secondary)),
                        ),
                )
                .child(
                    text(move || {
                        script_sig.with(|s| {
                            if s.description.is_empty() {
                                s.matches.join(", ")
                            } else {
                                s.description.clone()
                            }
                        })
                    })
                    .text_xs()
                    .number_of_lines(1)
                    .text_color(move || text_color_role(TextRole::Secondary)),
                ),
        )
        .child(
            view()
                .flex_shrink_0()
                .flex_row()
                .items_center()
                .gap_1p5()
                .child(toggle_switch(
                    move || script_sig.with(|s| s.enabled),
                    "启用或禁用脚本",
                    None,
                    move |next| {
                        let id = script_sig.with_untracked(|s| s.id.clone());
                        store::toggle_script(&id, next);
                    },
                ))
                .child(when(
                    move || script_sig.with(|s| s.built_in),
                    move || {
                        icon_action(
                            IconKind::Subtle,
                            icons::EYE,
                            "预览内置脚本源码",
                            move || store::open_preview_script_dialog(script_sig.get_untracked()),
                        )
                    },
                ))
                .child(when(
                    move || !script_sig.with(|s| s.built_in),
                    move || {
                        icon_action(
                            IconKind::Subtle,
                            icons::EDIT,
                            "编辑脚本源码",
                            move || store::open_edit_script_dialog(script_sig.get_untracked()),
                        )
                    },
                ))
                .child(when(
                    move || !script_sig.with(|s| s.built_in),
                    move || {
                        styled_menu()
                            .trigger(more_menu_trigger("更多脚本操作"))
                            .child(destructive_menu_item("删除此脚本…", move || {
                                let id = script_sig.with_untracked(|s| s.id.clone());
                                store::request_delete_script(id);
                            }))
                    },
                )),
        )
}
