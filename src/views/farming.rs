//! View 4 — 原生自动挂卡（零 ASF / .NET 依赖）：
//! - 仅在本地 Steam 客户端运行后允许启动挂卡，直连 `steamclient64.dll` IPC 模拟游戏运行
//! - 挂卡策略统一归入「设置」页管理，本页专注队列展示、一键启停与运行日志

use bento::motion::{MotionToken, effective_duration_for};
use nsh_core::prelude::*;

use crate::farming::BadgeGame;
use crate::store::{self, FarmingSubTab, Route};
use crate::ui::{
    BorderRole, ButtonKind, RadiusTier, SurfaceRole, TextRole, ValueTone, action_busy, action_sm,
    action_with_icon, action_with_icon_ref, border_color, card, color, empty_state, icons,
    mono_font, more_menu_trigger, page_banner, radius_tier, section_header, status_badge,
    styled_menu, styled_menu_item, surface_color, text_color_role, underline_tab,
    underline_tab_bar,
};

pub fn farming_view() -> impl IntoElement {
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
                .child(tab_strip()),
        )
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
    let add_game_ref = element_ref();
    let add_game_ref_press = add_game_ref;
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
        .child(action_with_icon_ref(
            ButtonKind::Secondary,
            icons::PLUS,
            "添加游戏",
            &add_game_ref,
            store::is_farming_busy,
            move || store::open_farming_manual_app_dialog_from(add_game_ref_press),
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
                .child(styled_menu_item(
                    "在 Steam 中打开徽章页同步",
                    || {
                        store::trigger_steam_session_sync();
                    },
                ))
                .child(styled_menu_item("粘贴 Steam 会话 Cookie…", || {
                    store::set_farming_session_dialog_open(true);
                }))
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
            .text_color(move || text_color_role(TextRole::Secondary)),
        );

    underline_tab_bar(tabs, trailing)
}

fn queue_panel() -> impl IntoElement {
    let session_needs_attention = move || {
        let configured = store::farming_settings().session.is_configured();
        let snap = store::farming_snapshot();
        snap.session_expired || (!configured && !snap.running)
    };
    let is_session_expired = move || {
        store::farming_settings().session.is_configured()
            && store::farming_snapshot().session_expired
    };
    let show_other_error = move || {
        let snap = store::farming_snapshot();
        snap.last_error.is_some() && !snap.session_expired
    };

    view()
        .flex_1()
        .min_h(px(0.0))
        .gap_3()
        .child(when(session_needs_attention, move || {
            view().w_full().px_6().child(
                view()
                    .test_id("farming-session-banner")
                    .w_full()
                    .px_3p5()
                    .py_2p5()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2p5()
                    .rounded(move || radius_tier(RadiusTier::Md))
                    .border_1()
                    .border_color(move || {
                        let tone = if is_session_expired() {
                            ValueTone::Bad
                        } else {
                            ValueTone::Warn
                        };
                        tone.foreground_color().opacity(0.4)
                    })
                    .bg(move || {
                        if is_session_expired() {
                            ValueTone::Bad.surface_color()
                        } else {
                            ValueTone::Warn.surface_color()
                        }
                    })
                    .child(
                        view()
                            .flex_1()
                            .min_w(px(220.0))
                            .gap(px(2.0))
                            .child(
                                text(move || {
                                    if is_session_expired() {
                                        "Steam 社区会话已过期"
                                    } else {
                                        "尚未捕获 Steam 社区会话"
                                    }
                                })
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || {
                                    if is_session_expired() {
                                        ValueTone::Bad.foreground_color()
                                    } else {
                                        ValueTone::Warn.foreground_color()
                                    }
                                }),
                            )
                            .child(
                                text(move || {
                                    if is_session_expired() {
                                        "登录凭证已失效，请在开启加速后点击「一键同步会话」重新捕获，或手动粘贴新的 steamLoginSecure。"
                                    } else {
                                        "Steam 仅在访问社区页时发送登录 Cookie：点击「一键同步会话」在 Steam 中打开徽章页即可自动同步，也可手动粘贴 Cookie。"
                                    }
                                })
                                .text_xs()
                                .text_color(move || text_color_role(TextRole::Secondary)),
                            ),
                    )
                    .child(
                        view()
                            .flex_shrink_0()
                            .flex_row()
                            .items_center()
                            .gap_1p5()
                            .child(action_sm(
                                ButtonKind::Secondary,
                                move || {
                                    if is_session_expired() {
                                        "重新同步会话"
                                    } else {
                                        "一键同步会话"
                                    }
                                },
                                store::trigger_steam_session_sync,
                            ))
                            .child(action_sm(ButtonKind::Ghost, "粘贴 Cookie", || {
                                store::set_farming_session_dialog_open(true);
                            })),
                    ),
            )
        }))
        .child(when(show_other_error, || {
            view().w_full().px_6().child(
                view()
                    .w_full()
                    .px_3p5()
                    .py_2p5()
                    .rounded(move || radius_tier(RadiusTier::Md))
                    .border_1()
                    .border_color(move || ValueTone::Bad.foreground_color().opacity(0.4))
                    .bg(move || ValueTone::Bad.surface_color())
                    .child(
                        text(move || {
                            store::farming_snapshot()
                                .last_error
                                .unwrap_or_default()
                        })
                        .text_xs()
                        .text_color(move || ValueTone::Bad.foreground_color()),
                    ),
            )
        }))
        .child(when(
            move || store::farming_snapshot().games.is_empty(),
            || {
                empty_state(
                    "暂无待挂卡游戏",
                    "请先启动本地 Steam 客户端；点击上方「一键同步会话」自动获取待掉卡列表，也可点击右上角「添加游戏」直接输入 AppID。",
                )
            },
        ))
        .child(when(
            move || !store::farming_snapshot().games.is_empty(),
            virtualized_queue_list,
        ))
}

#[derive(Clone, PartialEq)]
enum QueueItem {
    ActiveHeader(usize),
    ActiveGame(BadgeGame),
    QueuedHeader { count: usize, has_active: bool },
    QueuedGame(BadgeGame),
}

impl QueueItem {
    fn key(&self) -> u64 {
        match self {
            Self::ActiveHeader(_) => u64::MAX - 1,
            Self::ActiveGame(g) => (g.app_id as u64) | (1u64 << 32),
            Self::QueuedHeader { .. } => u64::MAX - 2,
            Self::QueuedGame(g) => g.app_id as u64,
        }
    }

    fn as_game(&self) -> Option<&BadgeGame> {
        match self {
            Self::ActiveGame(g) | Self::QueuedGame(g) => Some(g),
            _ => None,
        }
    }
}

fn build_queue_items() -> Vec<QueueItem> {
    let snap = store::farming_snapshot();
    let blacklist = store::farming_settings().blacklist_app_ids;

    let mut active = Vec::new();
    let mut queued = Vec::new();
    for game in snap.games {
        if snap.active_app_ids.contains(&game.app_id) {
            active.push(game);
        } else {
            queued.push(game);
        }
    }

    active.sort_by(|a, b| {
        b.cards_remaining
            .cmp(&a.cards_remaining)
            .then_with(|| a.app_id.cmp(&b.app_id))
    });
    queued.sort_by(|a, b| {
        let a_skip = blacklist.contains(&a.app_id);
        let b_skip = blacklist.contains(&b.app_id);
        a_skip
            .cmp(&b_skip)
            .then_with(|| b.cards_remaining.cmp(&a.cards_remaining))
            .then_with(|| a.app_id.cmp(&b.app_id))
    });

    let has_active = !active.is_empty();
    let mut items = Vec::with_capacity(active.len() + queued.len() + 2);
    if has_active {
        items.push(QueueItem::ActiveHeader(active.len()));
        for game in active {
            items.push(QueueItem::ActiveGame(game));
        }
    }
    if !queued.is_empty() {
        items.push(QueueItem::QueuedHeader {
            count: queued.len(),
            has_active,
        });
        for game in queued {
            items.push(QueueItem::QueuedGame(game));
        }
    }
    items
}

fn virtualized_queue_list() -> impl IntoElement {
    let items = computed(build_queue_items);

    list(
        move || items.with(Vec::len),
        move |at| {
            let entry = computed(move || items.with(|v| v.get(at.index()).cloned()));
            let is_active_header = move || matches!(entry.get(), Some(QueueItem::ActiveHeader(_)));
            let is_queued_header = move || {
                matches!(
                    entry.get(),
                    Some(QueueItem::QueuedHeader {
                        has_active: true,
                        ..
                    })
                )
            };
            let is_game_row = move || {
                matches!(
                    entry.get(),
                    Some(QueueItem::ActiveGame(_) | QueueItem::QueuedGame(_))
                )
            };

            view()
                .w_full()
                .px_6()
                .child(when(is_active_header, move || {
                    view().w_full().pb_1p5().child(section_header(move || {
                        let count = entry.with(|opt| match opt {
                            Some(QueueItem::ActiveHeader(n)) => *n,
                            _ => 0,
                        });
                        format!("正在挂卡 ({count})")
                    }))
                }))
                .child(when(is_queued_header, move || {
                    view()
                        .w_full()
                        .pt_3()
                        .pb_1p5()
                        .child(section_header(move || {
                            let count = entry.with(|opt| match opt {
                                Some(QueueItem::QueuedHeader { count, .. }) => *count,
                                _ => 0,
                            });
                            format!("等待挂卡 ({count})")
                        }))
                }))
                .child(when(is_game_row, move || {
                    view().w_full().pb_1p5().child(game_row_card(entry))
                }))
        },
    )
    .test_id("farming-queue-list")
    .keys(move || items.with(|v| v.iter().map(QueueItem::key).collect::<Vec<u64>>()))
    .estimated_item_size(px(62.0))
    .flex_1()
    .w_full()
    .min_h(px(0.0))
}

fn game_row_card(entry: Memo<Option<QueueItem>>) -> impl IntoElement {
    let is_active = move || entry.with(|opt| matches!(opt, Some(QueueItem::ActiveGame(_))));
    let is_blacklisted = move || {
        let app_id = entry.with(|opt| opt.as_ref().and_then(QueueItem::as_game).map(|g| g.app_id));
        app_id.is_some_and(|id| store::farming_settings().blacklist_app_ids.contains(&id))
    };
    let is_manual = move || {
        entry.with(|opt| {
            opt.as_ref()
                .and_then(QueueItem::as_game)
                .is_some_and(|g| g.manual)
        })
    };
    let is_under_two_hours = move || {
        entry.with(|opt| {
            opt.as_ref()
                .and_then(QueueItem::as_game)
                .is_some_and(|g| !g.manual && g.hours_played < 2.0)
        })
    };
    let dropped_count = move || {
        let app_id = entry.with(|opt| opt.as_ref().and_then(QueueItem::as_game).map(|g| g.app_id));
        app_id
            .and_then(|id| store::farming_snapshot().dropped_by_app.get(&id).copied())
            .unwrap_or(0)
    };

    card()
        .w_full()
        .relative()
        .overflow_hidden()
        .px_4()
        .py_3()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
        .border_color(move || {
            if is_active() {
                ValueTone::Ok.foreground_color().opacity(0.4)
            } else {
                border_color(BorderRole::Subtle)
            }
        })
        .style_when(is_active, |s| s.bg(move || ValueTone::Ok.surface_color()))
        .hover(|s| s.bg(move || surface_color(SurfaceRole::Inset)))
        .transition_colors()
        .duration(move || effective_duration_for(MotionToken::Hover))
        .child(when(is_active, || {
            view()
                .absolute()
                .left(px(0.0))
                .top(px(6.0))
                .bottom(px(6.0))
                .w(px(3.0))
                .rounded_full()
                .bg(move || ValueTone::Ok.foreground_color())
        }))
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
                            text(move || {
                                entry.with(|opt| {
                                    opt.as_ref()
                                        .and_then(QueueItem::as_game)
                                        .map(|g| g.name.clone())
                                        .unwrap_or_default()
                                })
                            })
                            .text_sm()
                            .style_with(move |s| {
                                if is_active() {
                                    s.font_weight(FontWeight::SEMIBOLD)
                                } else {
                                    s.font_weight(FontWeight::MEDIUM)
                                }
                            })
                            .number_of_lines(1)
                            .text_color(move || {
                                if is_blacklisted() {
                                    text_color_role(TextRole::Secondary)
                                } else {
                                    text_color_role(TextRole::Primary)
                                }
                            }),
                        )
                        .child(when(is_active, move || {
                            status_badge(
                                move || {
                                    if is_under_two_hours() {
                                        "挂机刷时长"
                                    } else {
                                        "挂机中"
                                    }
                                },
                                ValueTone::Ok,
                            )
                        }))
                        .child(when(
                            move || !is_active() && is_blacklisted(),
                            || status_badge("已跳过", ValueTone::Neutral),
                        ))
                        .child(when(
                            move || !is_active() && !is_blacklisted() && is_under_two_hours(),
                            || status_badge("未满 2h", ValueTone::Warn),
                        ))
                        .child(when(
                            move || {
                                !is_active()
                                    && !is_blacklisted()
                                    && !is_manual()
                                    && !is_under_two_hours()
                            },
                            || status_badge("排队中", ValueTone::Neutral),
                        )),
                )
                .child(
                    text(move || {
                        entry.with(|opt| {
                            let Some(g) = opt.as_ref().and_then(QueueItem::as_game) else {
                                return String::new();
                            };
                            if g.manual {
                                format!("AppID {} · 手动挂机", g.app_id)
                            } else {
                                format!("AppID {} · 已玩 {:.1} 小时", g.app_id, g.hours_played)
                            }
                        })
                    })
                    .text_xs()
                    .tabular_nums()
                    .text_color(move || text_color_role(TextRole::Secondary)),
                ),
        )
        .child(
            view()
                .flex_shrink_0()
                .flex_row()
                .items_center()
                .gap_2()
                .child(when(
                    move || dropped_count() > 0,
                    move || {
                        status_badge(
                            move || format!("已掉 {} 张", dropped_count()),
                            ValueTone::Ok,
                        )
                    },
                ))
                .child(when(
                    move || !is_manual(),
                    move || {
                        status_badge(
                            move || {
                                let rem = entry.with(|opt| {
                                    opt.as_ref()
                                        .and_then(QueueItem::as_game)
                                        .map(|g| g.cards_remaining)
                                        .unwrap_or(0)
                                });
                                format!("剩余 {rem} 张")
                            },
                            ValueTone::Info,
                        )
                    },
                ))
                .child(when(is_manual, move || {
                    action_sm(ButtonKind::Ghost, "移除", move || {
                        if let Some(app_id) = entry.with_untracked(|opt| {
                            opt.as_ref().and_then(QueueItem::as_game).map(|g| g.app_id)
                        }) {
                            store::remove_manual_farming_app(app_id);
                        }
                    })
                }))
                .child(when(
                    move || !is_manual(),
                    move || {
                        action_sm(
                            ButtonKind::Ghost,
                            move || {
                                if is_blacklisted() { "恢复" } else { "跳过" }
                            },
                            move || {
                                if let Some(app_id) = entry.with_untracked(|opt| {
                                    opt.as_ref().and_then(QueueItem::as_game).map(|g| g.app_id)
                                }) {
                                    store::toggle_farming_blacklist(app_id);
                                }
                            },
                        )
                    },
                )),
        )
}

fn logs_panel() -> impl IntoElement {
    view()
        .flex_1()
        .min_h(px(0.0))
        .px_6()
        .pb_5()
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
                        .text_color(move || text_color_role(TextRole::Secondary)),
                )
                .child(action_sm(
                    ButtonKind::Ghost,
                    "清空日志",
                    store::clear_farming_logs,
                )),
        )
        .child(
            view()
                .flex_1()
                .min_h(px(0.0))
                .rounded(move || radius_tier(RadiusTier::Md))
                .border_1()
                .border_color(move || color("terminal-border"))
                .bg(move || color("terminal"))
                .p_2()
                .child(
                    list(store::farming_log_count, move |at| {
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
                                        opt.as_ref()
                                            .map(|l| l.timestamp.clone())
                                            .unwrap_or_default()
                                    })
                                })
                                .text_xs()
                                .font_family(mono_font)
                                .tabular_nums()
                                .text_color(move || text_color_role(TextRole::Secondary)),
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
                                        ValueTone::Bad.foreground_color()
                                    } else {
                                        color("terminal-foreground")
                                    }
                                }),
                            )
                    })
                    .test_id("farming-logs-list")
                    .keys(store::farming_log_ids)
                    .estimated_item_size(px(22.0))
                    .flex_1()
                    .w_full()
                    .min_h(px(0.0)),
                ),
        )
}
