//! View 5 — 设置：
//! - 统一开放式页面头 + 可读最大宽度（780pt）分组设置表单，界面干净克制

use bento::keymap::KeymapScope;
use bento::shell::{autostart_enabled, set_autostart_enabled, theme_mode_segmented};
use bento::ui::settings::{close_behavior_selector, setting_row};
use bento::ui::shortcut_recorder_button;
use nsh_core::prelude::*;

use crate::accelerator::{CertStatus, ProxyMode, SteamGroupId};
use crate::farming::FarmingStrategy;
use crate::store;
use crate::ui::{
    BorderRole, ButtonKind, RadiusTier, SurfaceRole, TextRole, ValueTone, action_sm, border_color,
    divider, external_link, icons, page_banner, radius_tier, segmented_text_group,
    segmented_text_item, status_badge, surface_color, text_color_role, text_field, toggle_switch,
};

use super::section_card;

pub fn settings_view() -> impl IntoElement {
    let init_steam_path = store::steam_path_override();
    let init_accel = store::accel_config();
    let init_farming = store::farming_settings();

    let steam_path_draft = signal(init_steam_path);
    let port_draft = signal(init_accel.system_proxy_port.to_string());
    let upstream_proxy_draft = signal(init_accel.upstream_proxy);
    let http80_draft = signal(init_accel.enable_http80_redirect);
    let accel_autostart_draft = signal(init_accel.auto_start_on_launch);
    let farming_strategy_draft = signal(init_farming.strategy);
    let farming_max_conc_draft = signal(init_farming.max_concurrent.to_string());
    let farming_interval_draft = signal((init_farming.check_interval_secs / 60).max(1).to_string());
    let farming_autostart_draft = signal(init_farming.auto_start_on_launch);
    let proxy_validation_err: Signal<Option<String>> = signal(None);
    let farming_validation_err: Signal<Option<String>> = signal(None);
    cleanup(|| store::set_keymap_recording(false));

    view()
        .flex_1()
        .min_h(px(0.0))
        .gap_4()
        .child(
            view()
                .w_full()
                .px_6()
                .pt_5()
                .items_center()
                .child(view().w_full().max_w(px(780.0)).child(page_banner(
                    icons::SETTINGS,
                    "设置",
                    "通用启动行为、Steam 上游代理与原生挂卡配置",
                    view(),
                ))),
        )
        .child(
            scroll().flex_1().w_full().min_h(px(0.0)).child(
                view().w_full().px_6().pb_6().items_center().child(
                    view()
                        .w_full()
                        .max_w(px(780.0))
                        .gap_4()
                    .child(section_card(
                        "通用与启动",
                        view(),
                        view()
                            .w_full()
                            .gap_2p5()
                            .child(setting_row(
                                "开机自动启动",
                                "登录 Windows 时自动在后台启动 Baozi",
                                toggle_switch(
                                    autostart_enabled,
                                    "开机自动启动",
                                    None,
                                    set_autostart_enabled,
                                ),
                            ))
                            .child(divider())
                            .child(setting_row(
                                "点击关闭按钮时",
                                "默认最小化到托盘以保持代理与挂卡运行",
                                close_behavior_selector(
                                    store::close_behavior,
                                    store::set_close_behavior,
                                ),
                            ))
                            .child(divider())
                            .child(setting_row(
                                "启动时自动开启 Steam 代理",
                                "已配置上游代理地址时，打开 Baozi 自动按上次模式启动 Steam 代理",
                                toggle_switch(
                                    move || accel_autostart_draft.get(),
                                    "启动时自动开启 Steam 代理",
                                    None,
                                    move |next| {
                                        accel_autostart_draft.set(next);
                                        let cfg = store::accel_config();
                                        let _ = store::update_accel_advanced_settings(
                                            cfg.system_proxy_port,
                                            cfg.upstream_proxy,
                                            cfg.enable_http80_redirect,
                                            next,
                                        );
                                    },
                                ),
                            ))
                            .child(divider())
                            .child(setting_row(
                                "启动时自动开始原生挂卡",
                                "打开 Baozi 后若已配置会话或手动队列，自动启动本地挂卡",
                                toggle_switch(
                                    move || farming_autostart_draft.get(),
                                    "启动时自动开始原生挂卡",
                                    None,
                                    move |next| {
                                        farming_autostart_draft.set(next);
                                        let s = store::farming_settings();
                                        store::update_farming_settings(
                                            s.strategy,
                                            s.max_concurrent,
                                            s.check_interval_secs,
                                            next,
                                        );
                                    },
                                ),
                            ))
                            .child(divider())
                            .child(setting_row(
                                "外观主题",
                                "跟随系统外观，或固定使用浅色 / 深色主题",
                                theme_mode_segmented(store::theme_mode, store::set_theme_mode),
                            )),
                    ))
                    .child(settings_keymap_section())
                    .child(section_card(
                        "Steam 代理设置",
                        action_sm(ButtonKind::Primary, "保存代理设置", move || {
                            let port = match port_draft.get_untracked().trim().parse::<u16>() {
                                Ok(p) if p > 0 => p,
                                _ => {
                                    let msg = "系统代理端口格式无效，请输入 1-65535 的数字";
                                    proxy_validation_err.set(Some(msg.to_owned()));
                                    store::notices().notify_bad(msg);
                                    return;
                                }
                            };
                            if let Err(err) = store::update_accel_advanced_settings(
                                port,
                                upstream_proxy_draft.get_untracked(),
                                http80_draft.get_untracked(),
                                accel_autostart_draft.get_untracked(),
                            ) {
                                proxy_validation_err.set(Some(err.clone()));
                                store::notices().notify_bad(err);
                            } else {
                                proxy_validation_err.set(None);
                            }
                        }),
                        view()
                            .w_full()
                            .gap_3()
                            .child(setting_row(
                                "Steam 定向代理服务",
                                "开启后仅将 Steam 流量转发至下方自定义上游代理，支持脚本注入与挂卡会话捕获",
                                view()
                                    .flex_row()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(status_badge(
                                        move || {
                                            if store::is_accel_running() {
                                                "运行中"
                                            } else {
                                                "未启动"
                                            }
                                        },
                                        move || {
                                            if store::is_accel_running() {
                                                ValueTone::Ok
                                            } else {
                                                ValueTone::Neutral
                                            }
                                        },
                                    ))
                                    .child(action_sm(
                                        ButtonKind::Secondary,
                                        move || {
                                            if store::is_accel_running() {
                                                "停止代理"
                                            } else {
                                                "启动代理"
                                            }
                                        },
                                        move || {
                                            if !store::is_accel_running() {
                                                let draft =
                                                    upstream_proxy_draft.get_untracked();
                                                let port = match port_draft
                                                    .get_untracked()
                                                    .trim()
                                                    .parse::<u16>()
                                                {
                                                    Ok(p) if p > 0 => p,
                                                    _ => {
                                                        let msg = "系统代理端口格式无效，请输入 1-65535 的数字";
                                                        proxy_validation_err
                                                            .set(Some(msg.to_owned()));
                                                        store::notices().notify_bad(msg);
                                                        return;
                                                    }
                                                };
                                                let http80 = http80_draft.get_untracked();
                                                let autostart =
                                                    accel_autostart_draft.get_untracked();
                                                let cfg = store::accel_config();
                                                if (draft.trim() != cfg.upstream_proxy.trim()
                                                    || port != cfg.system_proxy_port
                                                    || http80 != cfg.enable_http80_redirect
                                                    || autostart != cfg.auto_start_on_launch)
                                                    && let Err(err) =
                                                        store::update_accel_advanced_settings(
                                                            port,
                                                            draft,
                                                            http80,
                                                            autostart,
                                                        )
                                                {
                                                    proxy_validation_err.set(Some(err.clone()));
                                                    store::notices().notify_bad(err);
                                                    return;
                                                }
                                                proxy_validation_err.set(None);
                                            }
                                            store::toggle_accelerator();
                                        },
                                    )),
                            ))
                            .child(divider())
                            .child(setting_row(
                                "自定义上游代理（HTTP / SOCKS5）",
                                "让 Steam 流量通过此代理访问，代理可用性由用户自行保证",
                                text_field(
                                    move || upstream_proxy_draft.get(),
                                    "http://127.0.0.1:7890 或 socks5://127.0.0.1:7890",
                                    move |v| {
                                        upstream_proxy_draft.set(v.to_owned());
                                        proxy_validation_err.set(None);
                                    },
                                )
                                .auto_correct(false)
                                .w(px(280.0)),
                            ))
                            .child(divider())
                            .child(setting_row(
                                "代理接入模式",
                                "Hosts 模式拦截 443 端口（无感）；系统代理模式无需管理员权限",
                                segmented_text_group()
                                    .child(segmented_text_item(
                                        move || store::proxy_mode() == ProxyMode::Hosts443,
                                        "Hosts 模式",
                                        || store::set_proxy_mode(ProxyMode::Hosts443),
                                    ))
                                    .child(segmented_text_item(
                                        move || store::proxy_mode() == ProxyMode::SystemProxy,
                                        "系统代理模式",
                                        || store::set_proxy_mode(ProxyMode::SystemProxy),
                                    )),
                            ))
                            .child(divider())
                            .child(setting_row(
                                "代理生效范围",
                                "选择需要走上游代理的 Steam 域名分组",
                                view().flex_row().flex_wrap().gap_1p5().children(
                                    SteamGroupId::all().iter().copied().map(|group| {
                                        let label = group.label_zh();
                                        toggle_switch(
                                            move || store::is_steam_group_enabled(group),
                                            label,
                                            Some(label),
                                            move |next| store::toggle_steam_group(group, next),
                                        )
                                    }),
                                ),
                            ))
                            .child(divider())
                            .child(setting_row(
                                "自定义 Steam 安装路径",
                                "留空则自动通过注册表与常见目录探测本地 Steam",
                                view()
                                    .flex_row()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        text_field(
                                            move || steam_path_draft.get(),
                                            "例如 C:\\Program Files (x86)\\Steam",
                                            move |v| steam_path_draft.set(v.to_owned()),
                                        )
                                        .auto_correct(false)
                                        .w(px(240.0)),
                                    )
                                    .child(action_sm(
                                        ButtonKind::Secondary,
                                        "应用",
                                        move || {
                                            store::update_steam_path_override(
                                                steam_path_draft.get_untracked(),
                                            );
                                        },
                                    )),
                            ))
                            .child(divider())
                            .child(setting_row(
                                "系统代理监听端口",
                                "仅在「系统代理」模式下生效（默认 26501）",
                                text_field(
                                    move || port_draft.get(),
                                    "26501",
                                    move |v| {
                                        port_draft.set(v.to_owned());
                                        proxy_validation_err.set(None);
                                    },
                                )
                                .auto_correct(false)
                                .tabular_nums()
                                .w(px(120.0)),
                            ))
                            .child(when(
                                move || proxy_validation_err.get().is_some(),
                                move || {
                                    text(move || {
                                        proxy_validation_err.get().unwrap_or_default()
                                    })
                                    .text_xs()
                                    .text_color(move || ValueTone::Bad.foreground_color())
                                },
                            ))
                            .child(divider())
                            .child(setting_row(
                                "HTTP 80 自动跳转 HTTPS 443",
                                "Hosts 模式下同时监听 80 端口并将请求 301 重定向至 443",
                                toggle_switch(
                                    move || http80_draft.get(),
                                    "HTTP 80 自动跳转 443",
                                    None,
                                    move |next| http80_draft.set(next),
                                ),
                            ))
                            .child(divider())
                            .child(setting_row(
                                "Hosts 清理与 Root CA 证书",
                                "管理本地自签名根证书或手动清理异常残留的 Hosts 规则",
                                view()
                                    .flex_row()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_1p5()
                                    .child(status_badge(
                                        move || match store::cert_status() {
                                            CertStatus::Installed { .. } => "已信任",
                                            CertStatus::GeneratedNotInstalled => "未安装",
                                            CertStatus::Missing => "未生成",
                                        },
                                        move || match store::cert_status() {
                                            CertStatus::Installed { .. } => ValueTone::Ok,
                                            CertStatus::GeneratedNotInstalled => ValueTone::Warn,
                                            CertStatus::Missing => ValueTone::Neutral,
                                        },
                                    ))
                                    .child(action_sm(
                                        ButtonKind::Secondary,
                                        "安装根证书",
                                        store::install_root_ca,
                                    ))
                                    .child(action_sm(
                                        ButtonKind::Ghost,
                                        "卸载证书",
                                        store::uninstall_root_ca,
                                    ))
                                    .child(action_sm(
                                        ButtonKind::Ghost,
                                        "清理 Hosts",
                                        store::cleanup_stale_hosts_manual,
                                    ))
                                    .child(action_sm(
                                        ButtonKind::Ghost,
                                        "恢复 Hosts 权限",
                                        store::restore_hosts_permissions_manual,
                                    )),
                            )),
                    ))
                    .child(section_card(
                        "自动挂卡设置",
                        action_sm(ButtonKind::Primary, "保存挂卡设置", move || {
                            let max_c = match farming_max_conc_draft
                                .get_untracked()
                                .trim()
                                .parse::<usize>()
                            {
                                Ok(n) if (1..=30).contains(&n) => n,
                                _ => {
                                    let msg = "多开并发上限格式无效，请输入 1-30 的整数";
                                    farming_validation_err.set(Some(msg.to_owned()));
                                    store::notices().notify_bad(msg);
                                    return;
                                }
                            };
                            let mins = match farming_interval_draft
                                .get_untracked()
                                .trim()
                                .parse::<u64>()
                            {
                                Ok(n) if (1..=30).contains(&n) => n,
                                _ => {
                                    let msg = "掉卡复查间隔格式无效，请输入 1-30 的整数（分钟）";
                                    farming_validation_err.set(Some(msg.to_owned()));
                                    store::notices().notify_bad(msg);
                                    return;
                                }
                            };
                            farming_validation_err.set(None);
                            store::update_farming_settings(
                                farming_strategy_draft.get_untracked(),
                                max_c,
                                mins * 60,
                                farming_autostart_draft.get_untracked(),
                            );
                        }),
                        view()
                            .w_full()
                            .gap_3()
                            .child(setting_row(
                                "挂卡调度模式",
                                "智能模式先多开刷满 2 小时门槛，满 2 小时后自动切单挂以加快掉卡",
                                segmented_text_group().children(
                                    FarmingStrategy::all().iter().copied().map(move |st| {
                                        segmented_text_item(
                                            move || farming_strategy_draft.get() == st,
                                            st.label_zh(),
                                            move || farming_strategy_draft.set(st),
                                        )
                                    }),
                                ),
                            ))
                            .child(divider())
                            .child(setting_row(
                                "多开并发上限",
                                "同时模拟运行的最大游戏数量（1 - 30，Steam 客户端上限约 32）",
                                text_field(
                                    move || farming_max_conc_draft.get(),
                                    "15",
                                    move |v| {
                                        farming_max_conc_draft.set(v.to_owned());
                                        farming_validation_err.set(None);
                                    },
                                )
                                .auto_correct(false)
                                .tabular_nums()
                                .w(px(100.0)),
                            ))
                            .child(divider())
                            .child(setting_row(
                                "掉卡复查间隔（分钟）",
                                "运行期间每隔多少分钟自动复查一次 Steam 徽章掉卡进度（默认 5 分钟）",
                                text_field(
                                    move || farming_interval_draft.get(),
                                    "5",
                                    move |v| {
                                        farming_interval_draft.set(v.to_owned());
                                        farming_validation_err.set(None);
                                    },
                                )
                                .auto_correct(false)
                                .tabular_nums()
                                .w(px(100.0)),
                            ))
                            .child(when(
                                move || farming_validation_err.get().is_some(),
                                move || {
                                    text(move || {
                                        farming_validation_err.get().unwrap_or_default()
                                    })
                                    .text_xs()
                                    .text_color(move || ValueTone::Bad.foreground_color())
                                },
                            )),
                    ))
                    .child(section_card(
                        "关于与更新",
                        action_sm(ButtonKind::Secondary, "检查更新", || {
                            store::set_about_open(true)
                        }),
                        view()
                            .w_full()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                view()
                                    .gap(px(2.0))
                                    .child(
                                        text(format!("Baozi v{}", crate::APP_VERSION))
                                            .text_sm()
                                            .tabular_nums()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(move || text_color_role(TextRole::Primary)),
                                    )
                                    .child(
                                        text(crate::APP_META.tagline)
                                            .text_xs()
                                            .text_color(move || text_color_role(TextRole::Secondary)),
                                    ),
                            )
                            .child(external_link(
                                crate::APP_META.github_repo,
                                Some(SharedString::from(crate::APP_META.github_repo_url())),
                            )),
                    )),
                ),
            ),
        )
}

fn settings_keymap_section() -> impl IntoElement {
    let keymap = store::desktop_keymap();
    let actions_meta: Vec<(String, String, &'static str)> = keymap.read(|reg| {
        reg.actions()
            .iter()
            .map(|a| {
                let scope_label = match &a.scope {
                    KeymapScope::Global => "全局",
                    KeymapScope::Page(_) => "页面",
                    KeymapScope::Modal => "弹窗",
                };
                (a.id.clone(), a.title_zh.clone(), scope_label)
            })
            .collect()
    });

    section_card(
        "应用内快捷键 (Keymap)",
        action_sm(ButtonKind::Ghost, "恢复全部默认", move || {
            store::set_keymap_recording(false);
            store::reset_all_desktop_shortcuts();
        }),
        view()
            .w_full()
            .gap_1p5()
            .children(
                actions_meta
                    .into_iter()
                    .map(move |(action_id, title, scope_label)| {
                        view()
                            .test_id(&format!("keymap-row-{action_id}"))
                            .px_3()
                            .py_2()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .rounded(move || radius_tier(RadiusTier::Md))
                            .border_1()
                            .border_color(move || border_color(BorderRole::Subtle))
                            .bg(move || surface_color(SurfaceRole::Base))
                            .child(
                                view()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        text(title)
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(move || text_color_role(TextRole::Primary)),
                                    )
                                    .child(
                                        text(scope_label).text_xs().text_color(move || {
                                            text_color_role(TextRole::Secondary)
                                        }),
                                    ),
                            )
                            .child(shortcut_recorder_button(
                                keymap,
                                action_id,
                                store::persist_desktop_keymap,
                            ))
                    }),
            ),
    )
}
