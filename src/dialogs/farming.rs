//! Modal overlays for adding manual card-farming AppIDs and showing post-session summaries.

use nsh_base::theme;
use nsh_core::prelude::*;

use crate::farming::{FarmingFinishReason, FarmingSessionSummary};
use crate::store;
use crate::ui::{
    BorderRole, ButtonKind, ControlRole, RadiusTier, SurfaceRole, TextRole, ValueTone, action,
    border_color, control_color, divider, icons, modal_dialog, radius_tier, status_badge,
    surface_color, text_color_role, text_field,
};

use super::field_label;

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
                        .role(AccessibilityRole::Header)
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || text_color_role(TextRole::Primary)),
                )
                .child(
                    text("输入你已拥有的 Steam 游戏 AppID（支持多个 AppID 用逗号分隔），需在本地 Steam 运行后启动挂卡。")
                        .text_xs()
                        .text_color(move || text_color_role(TextRole::Secondary)),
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
                            .auto_correct(false)
                            .label("手动挂机 AppID"),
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

/// Modal dialog to manually paste `steamLoginSecure` or a full Steam Community `Cookie:` header.
pub fn farming_session_dialog_overlay() -> impl IntoElement {
    when(store::farming_session_dialog_open, || {
        let input_sig = signal(String::new());
        let error_sig = signal(Option::<String>::None);

        modal_dialog(
            480.0,
            || store::set_farming_session_dialog_open(false),
            view()
                .gap_3()
                .child(
                    text("配置 Steam 社区会话")
                        .role(AccessibilityRole::Header)
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || text_color_role(TextRole::Primary)),
                )
                .child(
                    text("粘贴 steamcommunity.com 的 steamLoginSecure 值或完整 Cookie 请求头；仅用于本地查询你的徽章掉卡进度，不会上传至任何第三方服务器。")
                        .text_xs()
                        .text_color(move || text_color_role(TextRole::Secondary)),
                )
                .child(
                    view()
                        .gap_1()
                        .child(field_label("steamLoginSecure / Cookie"))
                        .child(
                            text_field(
                                move || input_sig.get(),
                                "例如 7656119...%7C%7CeyJ... 或 sessionid=...; steamLoginSecure=...",
                                move |v| input_sig.set(v.to_owned()),
                            )
                            .auto_correct(false)
                            .label("Steam 会话 Cookie"),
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
                        .child(action(ButtonKind::Secondary, "取消", || {
                            store::set_farming_session_dialog_open(false);
                        }))
                        .child(action(ButtonKind::Primary, "保存并扫描", move || {
                            match store::save_manual_farming_session(&input_sig.get_untracked()) {
                                Ok(()) => store::set_farming_session_dialog_open(false),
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
                                    .rounded(move || radius_tier(RadiusTier::Md))
                                    .bg(move || control_color(ControlRole::Selected))
                                    .child(icons::svg_icon(icons::CHECK, 17.0, move || {
                                        theme().primary
                                    })),
                            )
                            .child(
                                text("挂卡结束总结")
                                    .role(AccessibilityRole::Header)
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(move || text_color_role(TextRole::Primary)),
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
                    .text_color(move || text_color_role(TextRole::Secondary)),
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
                                        .text_color(move || text_color_role(TextRole::Secondary)),
                                ),
                        )
                        .child(
                            view()
                                .w_full()
                                .max_h(px(190.0))
                                .rounded(move || radius_tier(RadiusTier::Md))
                                .border_1()
                                .border_color(move || border_color(BorderRole::Subtle))
                                .bg(move || surface_color(SurfaceRole::Base))
                                .overflow_hidden()
                                .child(scroll().w_full().child(view().w_full().children(
                                    dropped_games.iter().enumerate().map(|(idx, g)| {
                                        let name = g.name.clone();
                                        let count = g.cards_dropped;
                                        view().w_full().child(when(move || idx > 0, divider)).child(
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
                                                            text_color_role(TextRole::Primary)
                                                        }),
                                                )
                                                .child(status_badge(
                                                    format!("+{count} 张"),
                                                    ValueTone::Ok,
                                                )),
                                        )
                                    }),
                                ))),
                        )
                },
            ))
            .child(view().flex_row().justify_end().gap_2().child(action(
                ButtonKind::Primary,
                "知道了",
                store::close_farming_summary_dialog,
            ))),
    )
}

fn summary_metric_tile(label: &'static str, value: String, emphasize: bool) -> impl IntoElement {
    view()
        .flex_1()
        .min_w(px(0.0))
        .px_3()
        .py_2p5()
        .gap_1()
        .rounded(move || radius_tier(RadiusTier::Md))
        .border_1()
        .border_color(move || border_color(BorderRole::Subtle))
        .bg(move || surface_color(SurfaceRole::Inset))
        .child(
            text(label)
                .text_xs()
                .text_color(move || text_color_role(TextRole::Secondary)),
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
                        text_color_role(TextRole::Primary)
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
