//! View 1 — Steam 账号切换：
//! 借鉴 Watt Toolkit 的竖版头像卡片网格：
//! - 顶部开放式页面头：图标 + 标题/简介 + `+ 登录新账号` + `刷新` + `...` 菜单
//! - 顶部工具栏：搜索框 + 账号计数 + Steam 客户端运行状态
//! - Steam 账号以清爽的竖版头像卡片网格呈现，支持按住拖动自由排序，并标记「上次登录」标签

use bento::motion::{
    MotionToken, PRESS_SCALE, SWAP_MS, effective_duration_for, effective_scale, is_reduced_motion,
    trigger_layout_animation,
};
use nsh_base::{button as base_button, theme};
use nsh_core::drag::{DragEvent, DragValue};
use nsh_core::prelude::*;

use crate::accounts::{PersonaState, SteamAccount};
use crate::store::{self, Route};
use crate::ui::{
    BorderRole, ButtonKind, ControlRole, RadiusTier, SurfaceRole, TextRole, ValueTone,
    action_with_icon, border_color, card, control_color, destructive_menu_item, empty_state,
    focus_ring, hint_tooltip, icons, more_menu_trigger, page_banner, radius_tier, search_input,
    status_badge, styled_menu, styled_menu_item, styled_menu_separator, surface_color,
    text_color_role,
};

use super::format_login_timestamp;

/// Horizontal inset inside `account_portrait_card`: `p_2p5()` (10px × 2) + `border_1()` (1px × 2).
const ACCOUNT_CARD_HORIZONTAL_INSET: f32 = 22.0;

pub fn accounts_view() -> impl IntoElement {
    view()
        .flex_1()
        .min_h(px(0.0))
        .gap_4()
        .child(
            view()
                .px_6()
                .pt_5()
                .gap_4()
                .child(header_banner())
                .child(toolbar()),
        )
        .child(view().flex_1().min_h(px(0.0)).child(accounts_grid_panel()))
}

fn header_banner() -> impl IntoElement {
    let actions = view()
        .flex_row()
        .items_center()
        .gap_1p5()
        .child(action_with_icon(
            ButtonKind::Ghost,
            icons::PLUS,
            "登录新账号",
            store::is_accounts_busy,
            store::login_new_steam_account,
        ))
        .child(action_with_icon(
            ButtonKind::Ghost,
            icons::REFRESH,
            "刷新",
            store::is_accounts_busy,
            store::refresh_steam_accounts,
        ))
        .child(
            styled_menu()
                .trigger(more_menu_trigger("更多账号操作"))
                .child(styled_menu_item(
                    "打开 Steam 目录",
                    store::open_steam_directory,
                ))
                .child(styled_menu_item("自定义 Steam 路径…", || {
                    store::set_route(Route::Settings)
                })),
        );

    page_banner(
        icons::USERS,
        "账号切换",
        "自动读取本地 Steam 账号记录，点击卡片免密切换，按住拖动卡片可自由排序",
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
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_3()
                .child(when(
                    move || store::steam_accounts_count() > 0,
                    || {
                        view().w(px(220.0)).child(search_input(
                            store::accounts_query,
                            "搜索账号或备注…",
                            "搜索 Steam 账号",
                            store::set_accounts_query,
                            || store::set_accounts_query(""),
                        ))
                    },
                ))
                .child(
                    text(move || {
                        let n = store::steam_accounts_count();
                        if n > 0 {
                            format!("共 {n} 个本地账号")
                        } else {
                            "本地 Steam 账号".to_owned()
                        }
                    })
                    .text_xs()
                    .tabular_nums()
                    .text_color(move || theme().muted_foreground),
                ),
        )
        .child(
            text(move || {
                if store::is_steam_running() {
                    "Steam 运行中"
                } else {
                    "Steam 未运行"
                }
            })
            .text_xs()
            .text_color(move || {
                if store::is_steam_running() {
                    ValueTone::Ok.foreground_color()
                } else {
                    text_color_role(TextRole::Secondary)
                }
            }),
        )
}

fn accounts_grid_panel() -> impl IntoElement {
    let drop_target = signal(Option::<String>::None);
    let (card_w, on_grid_layout) = bento::responsive::responsive_card_width_state(
        bento::responsive::CardGridSpec::portrait_tile(),
        800.0,
    );

    scroll().flex_1().w_full().min_h(px(0.0)).child(
        view()
            .w_full()
            .px_6()
            .pb_5()
            .child(when(
                move || store::filtered_steam_accounts().is_empty(),
                || {
                    empty_state(
                        "暂无本地 Steam 账号记录",
                        "请确认 Steam 已安装并登录过勾选「记住密码」的账号，或在设置中指定 Steam 目录。",
                    )
                },
            ))
            .child(when(
                move || !store::filtered_steam_accounts().is_empty(),
                move || {
                    let on_layout = on_grid_layout.clone();
                    view()
                        .w_full()
                        .on_layout(move |b: &Bounds<Points>| on_layout(b))
                        .flex_row()
                        .flex_wrap()
                        .gap_3()
                        .child(each(
                            store::filtered_steam_accounts,
                            |acc| acc.steam_id64.clone(),
                            move |acc_sig, _| account_portrait_card(acc_sig, card_w, drop_target),
                        ))
                },
            )),
    )
}

fn account_portrait_card(
    acc_sig: ReadSignal<SteamAccount>,
    card_w: Signal<f32>,
    drop_target: Signal<Option<String>>,
) -> impl IntoElement {
    let card_id = acc_sig.with_untracked(|a| a.steam_id64.clone());

    let id_can_drop = card_id.clone();
    let id_enter = card_id.clone();
    let id_leave = card_id.clone();
    let id_drop = card_id.clone();
    let id_border = card_id.clone();
    let id_bg = card_id.clone();
    let id_last_login_badge = card_id.clone();

    card()
        .test_id("account-card")
        .w(move || px(card_w.get()))
        .p_2p5()
        .gap_2()
        .app_class("data-dragging:opacity-50 data-dragging:scale-95")
        .bg(move || {
            let targeted = drop_target.with(|t| t.as_deref() == Some(id_bg.as_str()));
            if targeted {
                control_color(ControlRole::Selected)
            } else {
                surface_color(SurfaceRole::Raised)
            }
        })
        .border_color(move || {
            let targeted = drop_target.with(|t| t.as_deref() == Some(id_border.as_str()));
            if targeted {
                theme().primary
            } else if store::is_last_logged_in_account(&id_border) {
                theme().primary.opacity(0.55)
            } else {
                border_color(BorderRole::Subtle)
            }
        })
        .hover(|s| s.border_color(move || border_color(BorderRole::Focus)))
        .transition_colors()
        .duration(move || effective_duration_for(MotionToken::Hover))
        .drag_value(DragValue::new(card_id))
        .can_drop(move |val: &DragValue| {
            val.downcast_ref::<String>()
                .is_some_and(|src| src != &id_can_drop)
        })
        .on_drag_enter(move |_: &DragEvent| {
            drop_target.set(Some(id_enter.clone()));
        })
        .on_drag_leave(move |_: &DragEvent| {
            if drop_target.with_untracked(|t| t.as_deref() == Some(id_leave.as_str())) {
                drop_target.set(None);
            }
        })
        .on_drop(move |e: &DragEvent| {
            if drop_target.with_untracked(|t| t.as_deref() == Some(id_drop.as_str())) {
                drop_target.set(None);
            }
            if let Some(src_id) = e.value.downcast_ref::<String>()
                && src_id != &id_drop
            {
                trigger_layout_animation(MotionToken::Layout);
                store::reorder_steam_account(src_id, &id_drop);
            }
        })
        .child({
            // Primary clickable area: avatar + identity + timestamp -> switch account
            base_button()
                .on_press(move || store::switch_steam_account(acc_sig.get_untracked()))
                .disabled(store::is_accounts_busy)
                .accessibility_label(move || {
                    Some(SharedString::from(acc_sig.with(|a| {
                        let name = if a.persona_name.is_empty() {
                            &a.account_name
                        } else {
                            &a.persona_name
                        };
                        format!("切换至 Steam 账号 {name}")
                    })))
                })
                .w_full()
                .gap_2()
                .rounded(move || radius_tier(RadiusTier::Md))
                .transition()
                .ease_out()
                .duration(move || effective_duration_for(MotionToken::Hover))
                .active(|s| s.scale(move || effective_scale(PRESS_SCALE)))
                .focus_visible(focus_ring)
                .disabled_style(|s| s.opacity(0.6))
                .child(
                    // Square Steam avatar filling the card's inner width symmetrically
                    view()
                        .test_id("account-avatar")
                        .w_full()
                        .h(move || px((card_w.get() - ACCOUNT_CARD_HORIZONTAL_INSET).max(96.0)))
                        .relative()
                        .overflow_hidden()
                        .rounded(move || radius_tier(RadiusTier::Md))
                        .bg(move || surface_color(SurfaceRole::Inset))
                        .items_center()
                        .justify_center()
                        .child(icons::svg_icon(icons::USER, 36.0, move || {
                            text_color_role(TextRole::Secondary).opacity(0.45)
                        }))
                        .child(when(
                            move || {
                                let id = acc_sig.with(|a| a.steam_id64.clone());
                                store::account_avatar_src(&id).is_some()
                            },
                            move || {
                                let fade_ms = if untracked(is_reduced_motion) {
                                    0.0
                                } else {
                                    SWAP_MS
                                };
                                image(move || {
                                    let id = acc_sig.with(|a| a.steam_id64.clone());
                                    store::account_avatar_src(&id)
                                        .unwrap_or_else(|| nsh_core::element::ImageSrc::from(""))
                                })
                                .object_fit(ResizeMode::Cover)
                                .fade_duration(fade_ms)
                                .absolute()
                                .inset_0()
                                .w_full()
                                .h_full()
                            },
                        )),
                )
                .child(
                    // Name, username, and login timestamp
                    view()
                        .w_full()
                        .px(px(2.0))
                        .gap(px(2.0))
                        .child(
                            text(move || {
                                acc_sig.with(|a| {
                                    if !a.remark.is_empty() {
                                        a.remark.clone()
                                    } else if !a.persona_name.is_empty() {
                                        a.persona_name.clone()
                                    } else {
                                        a.account_name.clone()
                                    }
                                })
                            })
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .number_of_lines(1)
                            .text_color(move || theme().foreground),
                        )
                        .child(
                            text(move || acc_sig.with(|a| a.account_name.clone()))
                                .text_xs()
                                .number_of_lines(1)
                                .text_color(move || theme().muted_foreground),
                        )
                        .child(
                            view().pt_1().child(
                                text(move || {
                                    let (date, time) =
                                        acc_sig.with(|a| format_login_timestamp(a.timestamp));
                                    if time.is_empty() {
                                        date
                                    } else {
                                        format!("{date}\n{time}")
                                    }
                                })
                                .text_xs()
                                .tabular_nums()
                                .text_color(move || theme().muted_foreground),
                            ),
                        ),
                )
        })
        .child(
            // Calm footer row: Last-login tag + remembered checkmark + overflow `...` menu
            view()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_1()
                .pt(px(2.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .child(when(
                            move || store::is_last_logged_in_account(&id_last_login_badge),
                            || status_badge("上次登录", ValueTone::Info),
                        ))
                        .child(when(
                            move || acc_sig.with(|a| a.remember_password),
                            || {
                                view()
                                    .tooltip(hint_tooltip("已记住密码，支持免密切换"))
                                    .child(icons::svg_icon(icons::CHECK, 13.0, move || {
                                        ValueTone::Ok.color()
                                    }))
                            },
                        )),
                )
                .child(
                    styled_menu()
                        .trigger(more_menu_trigger("账号操作菜单"))
                        .child(styled_menu_item("切换并启动 Steam", move || {
                            store::switch_steam_account(acc_sig.get_untracked())
                        }))
                        .child(styled_menu_item("以在线状态登录", move || {
                            store::switch_steam_account_with_state(
                                acc_sig.get_untracked(),
                                PersonaState::Online,
                            )
                        }))
                        .child(styled_menu_item("以隐身状态登录", move || {
                            store::switch_steam_account_with_state(
                                acc_sig.get_untracked(),
                                PersonaState::Invisible,
                            )
                        }))
                        .child(styled_menu_item("以离线状态登录", move || {
                            store::switch_steam_account_with_state(
                                acc_sig.get_untracked(),
                                PersonaState::Offline,
                            )
                        }))
                        .child(styled_menu_separator())
                        .child(styled_menu_item(
                            "编辑备注与启动参数…",
                            move || store::open_account_editor(acc_sig.get_untracked()),
                        ))
                        .child(styled_menu_separator())
                        .child(destructive_menu_item("移除登录记录…", move || {
                            store::request_remove_account(acc_sig.get_untracked())
                        })),
                ),
        )
}
