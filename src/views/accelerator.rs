//! View 2 — 网络加速（Steam 加速）：
//! - 顶部开放式页面头：图标 + 标题/简介 + 主 CTA（一键加速 / 停止加速）+ 加速设置菜单
//! - 仅在 Root CA 未信任时显示一行轻提示条（已信任后零冗余干扰）
//! - 单一可折叠「Steam 服务」卡片，6 个默认加速项采用极简勾选列表，无冗余代理日志与复杂规则编辑

use bento::motion::{
    effective_duration_for, effective_scale, trigger_layout_animation, MotionToken,
    PRESS_ICON_SCALE,
};
use nsh_base::{button as base_button, theme};
use nsh_core::prelude::*;

use crate::accelerator::{CertStatus, ProxyMode, SteamGroupId};
use crate::store::{self, Route};
use crate::ui::{
    action_busy_with_icon, action_sm, card, checkbox, control_color, divider, focus_ring, icons,
    inline_notice_bar, menu_button_trigger, page_banner, radius_tier, status_badge, styled_menu,
    styled_menu_item, styled_menu_item_checked, styled_menu_separator, surface_color,
    text_color_role, ButtonKind, ControlDensity, ControlRole, RadiusTier, SurfaceRole, TextRole,
    ValueTone,
};

pub fn accelerator_view() -> impl IntoElement {
    let prev_cert_installed =
        stored(untracked(|| matches!(store::cert_status(), CertStatus::Installed { .. })));
    effect(move || {
        let installed = matches!(store::cert_status(), CertStatus::Installed { .. });
        if prev_cert_installed.replace(installed) != installed {
            trigger_layout_animation(MotionToken::Layout);
        }
    });

    view()
        .flex_1()
        .min_h(px(0.0))
        .px_6()
        .py_5()
        .gap_4()
        .child(header_banner())
        .child(when(
            move || !matches!(store::cert_status(), CertStatus::Installed { .. }),
            cert_inline_notice,
        ))
        .child(status_strip())
        .child(view().flex_1().min_h(px(0.0)).child(services_accordion_panel()))
}

fn header_banner() -> impl IntoElement {
    let actions = view()
        .flex_row()
        .items_center()
        .gap_2()
        .child(when(
            move || !store::is_accel_running(),
            || {
                action_busy_with_icon(
                    ButtonKind::Primary,
                    icons::ZAP,
                    move || {
                        if store::is_accel_busy() {
                            "正在启动…"
                        } else {
                            "一键加速"
                        }
                    },
                    store::is_accel_busy,
                    store::start_accelerator,
                )
            },
        ))
        .child(when(store::is_accel_running, || {
            action_busy_with_icon(
                ButtonKind::Destructive,
                icons::STOP,
                move || {
                    if store::is_accel_busy() {
                        "正在停止…"
                    } else {
                        "停止加速"
                    }
                },
                store::is_accel_busy,
                store::stop_accelerator,
            )
        }))
        .child(
            styled_menu()
                .trigger(menu_button_trigger(icons::SETTINGS, "加速设置"))
                .child(styled_menu_item_checked(
                    move || store::proxy_mode() == ProxyMode::Hosts443,
                    "Hosts 代理模式",
                    || store::set_proxy_mode(ProxyMode::Hosts443),
                ))
                .child(styled_menu_item_checked(
                    move || store::proxy_mode() == ProxyMode::SystemProxy,
                    "系统代理模式",
                    || store::set_proxy_mode(ProxyMode::SystemProxy),
                ))
                .child(styled_menu_separator())
                .child(styled_menu_item("安装 / 更新根证书", store::install_root_ca))
                .child(styled_menu_item("卸载根证书", store::uninstall_root_ca))
                .child(styled_menu_item("打开证书目录", store::open_cert_directory))
                .child(styled_menu_separator())
                .child(styled_menu_item("高级代理设置…", || {
                    store::set_route(Route::Settings)
                })),
        );

    page_banner(
        icons::ZAP,
        "网络加速",
        "提供 Steam 社区、商店、登录与 CDN 等服务的本地加速及脚本注入",
        actions,
    )
}

fn cert_inline_notice() -> impl IntoElement {
    inline_notice_bar(
        ValueTone::Warn,
        icons::SHIELD_CHECK,
        move || match store::cert_status() {
            CertStatus::GeneratedNotInstalled => {
                "本地根证书已生成但尚未安装，请点击右侧按钮导入系统受信任根证书库。"
            }
            _ => "首次使用 Steam HTTPS 加速前，需生成并信任本地自签名根证书。",
        },
        action_sm(ButtonKind::Primary, "安装根证书", store::install_root_ca),
    )
}

fn status_strip() -> impl IntoElement {
    view()
        .w_full()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            text("勾选需要加速的 Steam 服务分组，启动后自动按默认规则代理并注入已启用脚本")
                .text_xs()
                .text_color(move || theme().muted_foreground),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(when(store::is_accel_running, || {
                    status_badge("运行中", ValueTone::Ok)
                }))
                .child(
                    text(move || {
                        let mode_str = match store::proxy_mode() {
                            ProxyMode::Hosts443 => "Hosts".to_owned(),
                            ProxyMode::SystemProxy => {
                                format!("系统代理 :{}", store::accel_config().system_proxy_port)
                            }
                        };
                        if store::is_accel_running() {
                            let st = store::proxy_stats();
                            format!(
                                "{mode_str} · {} 请求 · {} 注入",
                                st.requests_total, st.scripts_injected
                            )
                        } else {
                            format!(
                                "{mode_str} · 已选 {}/{} 项",
                                store::enabled_rule_groups_count(),
                                SteamGroupId::all().len()
                            )
                        }
                    })
                    .text_xs()
                    .tabular_nums()
                    .text_color(move || theme().muted_foreground),
                ),
        )
}

fn services_accordion_panel() -> impl IntoElement {
    let steam_expanded = signal(true);

    scroll().flex_1().min_h(px(0.0)).child(
        view().w_full().pb_4().child(
            card()
                .w_full()
                .overflow_hidden()
                .child(steam_master_row(steam_expanded))
                .child(when(
                    move || steam_expanded.get(),
                    || {
                        view()
                            .w_full()
                            .child(divider())
                            .child(
                                view()
                                    .w_full()
                                    .py_1p5()
                                    .px_2()
                                    .gap(px(2.0))
                                    .children(
                                        SteamGroupId::all()
                                            .iter()
                                            .copied()
                                            .map(steam_group_row),
                                    ),
                            )
                    },
                )),
        ),
    )
}

fn steam_master_row(expanded: Signal<bool>) -> impl IntoElement {
    view()
        .w_full()
        .h(px(50.0))
        .px_4()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .flex_row()
                .items_center()
                .gap_3()
                .child(checkbox(
                    store::are_all_steam_groups_enabled,
                    store::are_some_steam_groups_enabled,
                    "全选或取消所有 Steam 加速项",
                    None,
                    store::set_all_steam_groups_enabled,
                ))
                .child(
                    view()
                        .w(px(26.0))
                        .h(px(26.0))
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(move || theme().accent)
                        .child(icons::svg_icon(icons::GAMEPAD, 14.0, move || {
                            theme().primary
                        })),
                )
                .child(
                    text("Steam 服务")
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme().foreground),
                ),
        )
        .child(
            view()
                .flex_shrink_0()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    text(move || {
                        format!(
                            "{}/{}",
                            store::enabled_rule_groups_count(),
                            SteamGroupId::all().len()
                        )
                    })
                    .text_xs()
                    .tabular_nums()
                    .text_color(move || theme().muted_foreground),
                )
                .child({
                    let size = ControlDensity::Compact.control_height();
                    base_button()
                        .on_press(move || {
                            trigger_layout_animation(MotionToken::Layout);
                            expanded.update(|v| *v = !*v);
                        })
                        .accessibility_label("展开或收起 Steam 服务")
                        .w(px(size))
                        .h(px(size))
                        .items_center()
                        .justify_center()
                        .rounded(move || radius_tier(RadiusTier::Md))
                        .hover(|s| s.bg(move || control_color(ControlRole::Hover)))
                        .active(|s| s.scale(move || effective_scale(PRESS_ICON_SCALE)))
                        .transition()
                        .ease_out()
                        .duration(move || effective_duration_for(MotionToken::Hover))
                        .focus_visible(focus_ring)
                        .child(when(
                            move || expanded.get(),
                            || {
                                icons::svg_icon(icons::CHEVRON_UP, 15.0, move || {
                                    text_color_role(TextRole::Secondary)
                                })
                            },
                        ))
                        .child(when(
                            move || !expanded.get(),
                            || {
                                icons::svg_icon(icons::CHEVRON_DOWN, 15.0, move || {
                                    text_color_role(TextRole::Secondary)
                                })
                            },
                        ))
                }),
        )
}

fn steam_group_row(group: SteamGroupId) -> impl IntoElement {
    let label = group.label_zh();

    view()
        .w_full()
        .h(px(40.0))
        .pl_10()
        .pr_4()
        .flex_row()
        .items_center()
        .gap_3()
        .rounded(move || radius_tier(RadiusTier::Sm))
        .hover(|s| s.bg(move || surface_color(SurfaceRole::Inset)))
        .transition_colors()
        .duration(move || effective_duration_for(MotionToken::Hover))
        .child(checkbox(
            move || store::is_steam_group_enabled(group),
            || false,
            label,
            None,
            move |next| store::toggle_steam_group(group, next),
        ))
        .child(
            text(label)
                .text_sm()
                .text_color(move || {
                    if store::is_steam_group_enabled(group) {
                        text_color_role(TextRole::Primary)
                    } else {
                        text_color_role(TextRole::Secondary)
                    }
                }),
        )
}
