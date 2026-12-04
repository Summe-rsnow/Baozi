//! View 4 — 原生自动挂卡（零 ASF / .NET 依赖）：
//! - 仅在本地 Steam 客户端运行后允许启动挂卡，直连 `steamclient64.dll` IPC 模拟游戏运行
//! - 挂卡策略统一归入「设置」页管理，本页专注队列展示、一键启停与运行日志

use nsh_base::theme;
use nsh_core::prelude::*;

use crate::farming::BadgeGame;
use crate::store::{self, FarmingSubTab, Route};
use crate::ui::{
    ButtonKind, ValueTone, action_busy, action_sm, action_with_icon, card, color, divider,
    empty_state, icons, mono_font, more_menu_trigger, page_banner, section_header, status_badge,
    styled_menu, styled_menu_item, underline_tab, underline_tab_bar,
};

pub fn farming_view() -> impl IntoElement {
    view()
        .flex_1()
        .min_h(px(0.0))
        .px_6()
        .py_5()
        .gap_4()
        .child(header_banner())
        .child(tab_strip())
        .child(
            view()
                .flex_1()
                .min_h(px(0.0))
                .child(when(
                    move || store::farming_sub_tab() == FarmingSubTab::Queue,
                    queue_panel,
                ))
                .child(when(
                    move || store::farming_sub_tab() == FarmingSubTab::Logs,
                    logs_panel,
                )),
        )
}

fn header_banner() -> impl IntoElement {
    let actions = view()
        .flex_row()
        .items_center()
        .gap_2()
        .child(when(
            move || !store::is_farming_running(),
            || {
                action_busy(
                    ButtonKind::Primary,
                    move || {
                        if store::is_steam_running() {
                            "开始挂卡"
                        } else {
                            "等待 Steam 运行"
                        }
                    },
                    move || store::is_farming_busy() || !store::is_steam_running(),
                    store::start_farming,
                )
            },
        ))
        .child(when(store::is_farming_running, || {
            action_busy(
                ButtonKind::Destructive,
                "停止挂卡",
                store::is_farming_stopping,
                store::stop_farming,
            )
        }))
        .child(action_with_icon(
            ButtonKind::Secondary,
            icons::PLUS,
            "添加游戏",
            store::is_farming_busy,
            || store::set_farming_manual_app_dialog_open(true),
        ))
        .child(action_with_icon(
            ButtonKind::Secondary,
            icons::REFRESH,
            "刷新",
            move || store::is_farming_busy() || store::farming_snapshot().scanning,
            store::scan_farming_badges,
        ))
        .child(
            styled_menu()
                .trigger(more_menu_trigger("更多挂卡操作"))
                .child(styled_menu_item("挂卡策略设置…", || {
                    store::set_route(Route::Settings);
                })),
        );

    page_banner(
        icons::BOT,
        "自动挂卡",
        "直连本地运行中的 Steam 客户端模拟挂卡，无需 ASF 与 .NET，退出自动清理",
        actions,
    )
}

fn tab_strip() -> impl IntoElement {
    let tabs = view()
        .flex_row()
        .items_center()
        .gap_1()
        .child(underline_tab(
            move || store::farming_sub_tab() == FarmingSubTab::Queue,
            move || {
                let n = store::farming_snapshot().games.len();
                if n > 0 {
                    format!("待挂卡队列 ({n})")
                } else {
                    "待挂卡队列".to_owned()
                }
            },
            || store::set_farming_sub_tab(FarmingSubTab::Queue),
        ))
        .child(underline_tab(
            move || store::farming_sub_tab() == FarmingSubTab::Logs,
            "运行日志",
            || store::set_farming_sub_tab(FarmingSubTab::Logs),
        ));

    let trailing = view()
        .flex_row()
        .items_center()
        .gap_2p5()
        .child(when(store::is_farming_running, || {
            status_badge(
                move || {
                    let active = store::farming_snapshot().active_app_ids.len();
                    format!("挂机中 {active} 款")
                },
                ValueTone::Ok,
            )
        }))
        .child(when(
            move || !store::is_farming_running(),
            || {
                status_badge(
                    move || {
                        if store::is_steam_running() {
                            "Steam 运行中"
                        } else {
                            "Steam 未运行"
                        }
                    },
                    move || {
                        if store::is_steam_running() {
                            ValueTone::Ok
                        } else {
                            ValueTone::Warn
                        }
                    },
                )
            },
        ))
        .child(
            text(move || {
                let snap = store::farming_snapshot();
                if snap.running {
                    let mut parts = vec![format!("剩余 {} 张卡", snap.total_cards_remaining)];
                    if snap.cards_dropped_session > 0 {
                        parts.push(format!("本次已掉 {} 张", snap.cards_dropped_session));
                    }
                    if snap.scanning {
                        parts.push("正在复查掉卡…".to_owned());
                    } else if let Some(rem) = snap.next_check_secs {
                        parts.push(format!("{rem}s 后复查"));
                    }
                    parts.join(" · ")
                } else if snap.scanning {
                    "正在扫描待掉卡队列…".to_owned()
                } else if snap.total_cards_remaining > 0 {
                    format!("剩余 {} 张待掉落卡片", snap.total_cards_remaining)
                } else {
                    store::farming_settings().strategy.label_zh().to_owned()
                }
            })
            .text_xs()
            .tabular_nums()
            .text_color(move || theme().muted_foreground),
        );

    underline_tab_bar(tabs, trailing)
}

fn queue_panel() -> impl IntoElement {
    scroll().flex_1().min_h(px(0.0)).child(
        view()
            .w_full()
            .gap_3()
            .pb_4()
            .child(when(
                move || store::farming_snapshot().last_error.is_some(),
                || {
                    view()
                        .w_full()
                        .px_3p5()
                        .py_2p5()
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(move || theme().destructive.opacity(0.4))
                        .bg(move || theme().destructive.opacity(0.08))
                        .child(
                            text(move || {
                                store::farming_snapshot()
                                    .last_error
                                    .unwrap_or_default()
                            })
                            .text_xs()
                            .text_color(move || theme().destructive),
                        )
                },
            ))
            .child(when(
                move || store::farming_snapshot().games.is_empty(),
                || {
                    empty_state(
                        "暂无待挂卡游戏",
                        "请先启动本地 Steam 客户端；开启「网络加速」后浏览 Steam 会自动同步待掉卡队列，也可直接点击右上角「添加游戏」输入 AppID。",
                    )
                },
            ))
            // Pinned section: currently idling games always stay at the top
            .child(when(
                move || !active_farming_games().is_empty(),
                || {
                    view()
                        .w_full()
                        .gap_1p5()
                        .child(section_header(move || {
                            format!("正在挂卡 ({})", active_farming_games().len())
                        }))
                        .child(
                            card()
                                .w_full()
                                .overflow_hidden()
                                .border_color(move || ValueTone::Ok.color().opacity(0.4))
                                .child(each(
                                    active_farming_games,
                                    |g| g.app_id,
                                    move |game_sig, idx_sig| {
                                        view()
                                            .w_full()
                                            .child(when(move || idx_sig.get() > 0, divider))
                                            .child(game_row(game_sig, true))
                                    },
                                )),
                        )
                },
            ))
            // Remaining queued / skipped games
            .child(when(
                move || !queued_farming_games().is_empty(),
                || {
                    view()
                        .w_full()
                        .gap_1p5()
                        .child(when(
                            move || !active_farming_games().is_empty(),
                            || {
                                section_header(move || {
                                    format!("等待挂卡 ({})", queued_farming_games().len())
                                })
                            },
                        ))
                        .child(card().w_full().overflow_hidden().child(each(
                            queued_farming_games,
                            |g| g.app_id,
                            move |game_sig, idx_sig| {
                                view()
                                    .w_full()
                                    .child(when(move || idx_sig.get() > 0, divider))
                                    .child(game_row(game_sig, false))
                            },
                        )))
                },
            )),
    )
}

fn active_farming_games() -> Vec<BadgeGame> {
    let snap = store::farming_snapshot();
    if snap.active_app_ids.is_empty() {
        return Vec::new();
    }
    let mut active: Vec<BadgeGame> = snap
        .games
        .into_iter()
        .filter(|g| snap.active_app_ids.contains(&g.app_id))
        .collect();
    active.sort_by(|a, b| {
        b.cards_remaining
            .cmp(&a.cards_remaining)
            .then_with(|| a.app_id.cmp(&b.app_id))
    });
    active
}

fn queued_farming_games() -> Vec<BadgeGame> {
    let snap = store::farming_snapshot();
    let blacklist = store::farming_settings().blacklist_app_ids;
    let mut queued: Vec<BadgeGame> = snap
        .games
        .into_iter()
        .filter(|g| !snap.active_app_ids.contains(&g.app_id))
        .collect();
    // Eligible games first, skipped/blacklisted games at the bottom
    queued.sort_by(|a, b| {
        let a_skip = blacklist.contains(&a.app_id);
        let b_skip = blacklist.contains(&b.app_id);
        a_skip
            .cmp(&b_skip)
            .then_with(|| b.cards_remaining.cmp(&a.cards_remaining))
            .then_with(|| a.app_id.cmp(&b.app_id))
    });
    queued
}

fn game_row(game_sig: ReadSignal<BadgeGame>, is_active: bool) -> impl IntoElement {
    let app_id = game_sig.with_untracked(|g| g.app_id);

    view()
        .w_full()
        .relative()
        .px_4()
        .py_3()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
        .style_when(
            move || is_active,
            |s| s.bg(move || ValueTone::Ok.color().opacity(0.05)),
        )
        .hover(|s| s.bg(move || theme().muted))
        .child(when(
            move || is_active,
            || {
                view()
                    .absolute()
                    .left(px(0.0))
                    .top(px(6.0))
                    .bottom(px(6.0))
                    .w(px(3.0))
                    .rounded_full()
                    .bg(move || ValueTone::Ok.color())
            },
        ))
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
                            text(move || game_sig.with(|g| g.name.clone()))
                                .text_sm()
                                .font_weight(if is_active {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .number_of_lines(1)
                                .text_color(move || {
                                    let skipped = store::farming_settings()
                                        .blacklist_app_ids
                                        .contains(&app_id);
                                    if skipped {
                                        theme().muted_foreground
                                    } else {
                                        theme().foreground
                                    }
                                }),
                        )
                        .child(when(
                            move || is_active,
                            move || {
                                status_badge(
                                    move || {
                                        game_sig.with(|g| {
                                            if !g.manual && g.hours_played < 2.0 {
                                                "挂机刷时长"
                                            } else {
                                                "挂机中"
                                            }
                                        })
                                    },
                                    ValueTone::Ok,
                                )
                            },
                        ))
                        .child(when(
                            move || {
                                !is_active
                                    && store::farming_settings()
                                        .blacklist_app_ids
                                        .contains(&app_id)
                            },
                            || status_badge("已跳过", ValueTone::Neutral),
                        ))
                        .child(when(
                            move || {
                                !is_active
                                    && !store::farming_settings()
                                        .blacklist_app_ids
                                        .contains(&app_id)
                                    && game_sig.with(|g| !g.manual && g.hours_played < 2.0)
                            },
                            || status_badge("未满 2h", ValueTone::Warn),
                        ))
                        .child(when(
                            move || {
                                !is_active
                                    && !store::farming_settings()
                                        .blacklist_app_ids
                                        .contains(&app_id)
                                    && game_sig.with(|g| !g.manual && g.hours_played >= 2.0)
                            },
                            || status_badge("排队中", ValueTone::Neutral),
                        )),
                )
                .child(
                    text(move || {
                        game_sig.with(|g| {
                            if g.manual {
                                format!("AppID {} · 手动挂机", g.app_id)
                            } else {
                                format!(
                                    "AppID {} · 已玩 {:.1} 小时",
                                    g.app_id, g.hours_played
                                )
                            }
                        })
                    })
                    .text_xs()
                    .tabular_nums()
                    .text_color(move || theme().muted_foreground),
                ),
        )
        .child(
            view()
                .flex_shrink_0()
                .flex_row()
                .items_center()
                .gap_2()
                .child(when(
                    move || {
                        store::farming_snapshot()
                            .dropped_by_app
                            .get(&app_id)
                            .copied()
                            .unwrap_or(0)
                            > 0
                    },
                    move || {
                        status_badge(
                            move || {
                                let dropped = store::farming_snapshot()
                                    .dropped_by_app
                                    .get(&app_id)
                                    .copied()
                                    .unwrap_or(0);
                                format!("已掉 {dropped} 张")
                            },
                            ValueTone::Ok,
                        )
                    },
                ))
                .child(when(
                    move || game_sig.with(|g| !g.manual),
                    move || {
                        status_badge(
                            move || format!("剩余 {} 张", game_sig.with(|g| g.cards_remaining)),
                            ValueTone::Info,
                        )
                    },
                ))
                .child(when(
                    move || game_sig.with(|g| g.manual),
                    move || {
                        action_sm(ButtonKind::Ghost, "移除", move || {
                            store::remove_manual_farming_app(app_id);
                        })
                    },
                ))
                .child(when(
                    move || game_sig.with(|g| !g.manual),
                    move || {
                        action_sm(
                            ButtonKind::Ghost,
                            move || {
                                if store::farming_settings()
                                    .blacklist_app_ids
                                    .contains(&app_id)
                                {
                                    "恢复"
                                } else {
                                    "跳过"
                                }
                            },
                            move || store::toggle_farming_blacklist(app_id),
                        )
                    },
                )),
        )
}

fn logs_panel() -> impl IntoElement {
    view()
        .flex_1()
        .min_h(px(0.0))
        .gap_2()
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    text(move || format!("原生挂卡日志（共 {} 条）", store::farming_log_count()))
                        .text_xs()
                        .tabular_nums()
                        .text_color(move || theme().muted_foreground),
                )
                .child(action_sm(ButtonKind::Ghost, "清空日志", store::clear_farming_logs)),
        )
        .child(
            view()
                .flex_1()
                .min_h(px(0.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(move || color("terminal-border"))
                .bg(move || color("terminal"))
                .p_2()
                .child(
                    virtual_list(store::farming_log_count, move |at| {
                        let entry = computed(move || store::farming_log_at(at.index()));
                        view()
                            .w_full()
                            .px_2()
                            .py(px(2.0))
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                text(move || {
                                    entry.with(|opt| {
                                        opt.as_ref().map(|l| l.timestamp.clone()).unwrap_or_default()
                                    })
                                })
                                .text_xs()
                                .font_family(mono_font)
                                .tabular_nums()
                                .text_color(move || theme().muted_foreground),
                            )
                            .child(
                                text(move || {
                                    entry.with(|opt| {
                                        opt.as_ref().map(|l| l.message.clone()).unwrap_or_default()
                                    })
                                })
                                .text_xs()
                                .font_family(mono_font)
                                .number_of_lines(1)
                                .text_color(move || {
                                    let is_err = entry.with(|opt| {
                                        opt.as_ref().is_some_and(|l| l.level == "error")
                                    });
                                    if is_err {
                                        theme().destructive
                                    } else {
                                        color("terminal-foreground")
                                    }
                                }),
                            )
                    })
                    .keys(store::farming_log_ids)
                    .estimated_item_size(px(22.0))
                    .flex_1()
                    .w_full()
                    .min_h(px(0.0)),
                ),
        )
}
