//! View 5 — 设置：
//! - 统一开放式页面头 + 可读最大宽度（780pt）分组设置表单，界面干净克制

use bento::keymap::{KeymapRebindError, KeymapScope};
use bento::shell::{
    autostart_enabled, set_autostart_enabled, theme_mode_segmented,
};
use bento::ui::settings::{close_behavior_selector, setting_row};
use nsh_core::prelude::*;

use crate::accelerator::CertStatus;
use crate::farming::FarmingStrategy;
use crate::store;
use crate::ui::{
    action_sm, border_color, divider, external_link, hotkey_badge, icons, mono_font, page_banner,
    radius_tier, segmented_text_group, segmented_text_item, status_badge, surface_color,
    text_color_role, text_field, text_field_reactive, toggle_switch, BorderRole, ButtonKind,
    RadiusTier, SurfaceRole, TextRole, ValueTone,
};

use super::section_card;

pub fn settings_view() -> impl IntoElement {
    let init_steam_path = store::steam_path_override();
    let init_accel = store::accel_config();
    let init_farming = store::farming_settings();

    let steam_path_draft = signal(init_steam_path);
    let port_draft = signal(init_accel.system_proxy_port.to_string());
    let doh_draft = signal(init_accel.doh_url);
    let http80_draft = signal(init_accel.enable_http80_redirect);
    let accel_autostart_draft = signal(init_accel.auto_start_on_launch);
    let farming_strategy_draft = signal(init_farming.strategy);
    let farming_max_conc_draft = signal(init_farming.max_concurrent.to_string());
    let farming_interval_draft = signal((init_farming.check_interval_secs / 60).max(1).to_string());
    let farming_autostart_draft = signal(init_farming.auto_start_on_launch);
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
                    "通用启动行为、Steam 安装路径与代理高级参数",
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
                                "默认最小化到托盘以保持加速与挂卡运行",
                                close_behavior_selector(
                                    store::close_behavior,
                                    store::set_close_behavior,
                                ),
                            ))
                            .child(divider())
                            .child(setting_row(
                                "启动时自动开启 Steam 加速",
                                "打开 Baozi 后自动按上次模式启动加速",
                                toggle_switch(
                                    move || accel_autostart_draft.get(),
                                    "启动时自动开启 Steam 加速",
                                    None,
                                    move |next| {
                                        accel_autostart_draft.set(next);
                                        let cfg = store::accel_config();
                                        let _ = store::update_accel_advanced_settings(
                                            cfg.system_proxy_port,
                                            cfg.doh_url,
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
                        "Steam 与代理高级设置",
                        action_sm(ButtonKind::Primary, "保存代理设置", move || {
                            let port = match port_draft.get_untracked().trim().parse::<u16>() {
                                Ok(p) if p > 0 => p,
                                _ => {
                                    store::notices()
                                        .notify_bad("系统代理端口格式无效，请输入 1-65535 的数字");
                                    return;
                                }
                            };
                            if let Err(err) = store::update_accel_advanced_settings(
                                port,
                                doh_draft.get_untracked(),
                                http80_draft.get_untracked(),
                                accel_autostart_draft.get_untracked(),
                            ) {
                                store::notices().notify_bad(err);
                            }
                        }),
                        view()
                            .w_full()
                            .gap_3()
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
                                    move |v| port_draft.set(v.to_owned()),
                                )
                                .tabular_nums()
                                .w(px(120.0)),
                            ))
                            .child(divider())
                            .child(setting_row(
                                "DoH 上游解析地址",
                                "用于绕过本地 DNS 污染解析 Steam 上游 IP",
                                text_field(
                                    move || doh_draft.get(),
                                    "https://dns.alidns.com/dns-query",
                                    move |v| doh_draft.set(v.to_owned()),
                                )
                                .w(px(260.0)),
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
                            let max_c = farming_max_conc_draft
                                .get_untracked()
                                .trim()
                                .parse::<usize>()
                                .unwrap_or(15)
                                .clamp(1, 30);
                            let mins = farming_interval_draft
                                .get_untracked()
                                .trim()
                                .parse::<u64>()
                                .unwrap_or(5)
                                .clamp(1, 30);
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
                                    move |v| farming_max_conc_draft.set(v.to_owned()),
                                )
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
                                    move |v| farming_interval_draft.set(v.to_owned()),
                                )
                                .tabular_nums()
                                .w(px(100.0)),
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
    let editing_action: Signal<Option<String>> = signal(None);
    let draft: Signal<String> = signal(String::new());
    let error_msg: Signal<Option<String>> = signal(None);
    let conflict_shortcut: Signal<Option<String>> = signal(None);
    let rebind_input_ref = element_ref();

    effect(move || {
        if !store::is_keymap_recording() && editing_action.get_untracked().is_some() {
            editing_action.set(None);
            error_msg.set(None);
            conflict_shortcut.set(None);
        }
    });

    let actions_meta: Vec<(String, String, &'static str)> = store::desktop_keymap().read(|reg| {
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

    let apply_rebind = move || {
        let Some(action_id) = editing_action.get_untracked() else {
            return;
        };
        let raw = draft.get_untracked();
        match store::rebind_desktop_shortcut(&action_id, &raw) {
            Ok(()) => {
                editing_action.set(None);
                error_msg.set(None);
                conflict_shortcut.set(None);
                store::set_keymap_recording(false);
            }
            Err(KeymapRebindError::Conflict {
                existing_title_zh,
                normalized_shortcut,
                ..
            }) => {
                conflict_shortcut.set(Some(normalized_shortcut.clone()));
                error_msg.set(Some(format!(
                    "快捷键 {normalized_shortcut} 与「{existing_title_zh}」冲突，请更换或点击「替换冲突」"
                )));
            }
            Err(KeymapRebindError::Validation(err)) => {
                conflict_shortcut.set(None);
                error_msg.set(Some(format!("无效或系统保留快捷键：{err}")));
            }
            Err(err) => {
                conflict_shortcut.set(None);
                error_msg.set(Some(err.to_string()));
            }
        }
    };

    let replace_conflict = move || {
        let Some(action_id) = editing_action.get_untracked() else {
            return;
        };
        let Some(norm) = conflict_shortcut.get_untracked() else {
            return;
        };
        if store::replace_desktop_shortcut_conflicts(&action_id, &norm).is_ok() {
            editing_action.set(None);
            error_msg.set(None);
            conflict_shortcut.set(None);
            store::set_keymap_recording(false);
            store::notices().notify_info("已替换冲突的应用内快捷键");
        }
    };

    let cancel_edit = move || {
        editing_action.set(None);
        error_msg.set(None);
        conflict_shortcut.set(None);
        store::set_keymap_recording(false);
    };

    section_card(
        "应用内快捷键 (Keymap)",
        action_sm(ButtonKind::Ghost, "恢复全部默认", move || {
            cancel_edit();
            store::reset_all_desktop_shortcuts();
        }),
        view()
            .w_full()
            .gap_1p5()
            .children(actions_meta.into_iter().map(move |(action_id, title, scope_label)| {
                let id_badge = action_id.clone();
                let id_start = action_id.clone();
                let id_reset = action_id.clone();
                let id_is_editing = action_id.clone();
                let id_is_editing_err = action_id.clone();
                let title_for_a11y = title.clone();
                let input_ref_focus = rebind_input_ref;

                view()
                    .test_id(&format!("keymap-row-{action_id}"))
                    .w_full()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .rounded(move || radius_tier(RadiusTier::Md))
                    .border_1()
                    .border_color(move || border_color(BorderRole::Subtle))
                    .bg(move || surface_color(SurfaceRole::Base))
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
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
                                        text(scope_label)
                                            .text_xs()
                                            .text_color(move || {
                                                text_color_role(TextRole::Secondary)
                                            }),
                                    ),
                            )
                            .child(
                                view()
                                    .flex_shrink_0()
                                    .flex_row()
                                    .items_center()
                                    .gap_1p5()
                                    .child(hotkey_badge(move || {
                                        store::desktop_keymap_label(&id_badge)
                                            .unwrap_or_else(|| "未绑定".to_owned())
                                    }))
                                    .child(action_sm(ButtonKind::Secondary, "改绑", move || {
                                        let current_raw = store::desktop_keymap().read(|reg| {
                                            reg.effective_shortcut(&id_start)
                                                .unwrap_or_default()
                                                .to_owned()
                                        });
                                        editing_action.set(Some(id_start.clone()));
                                        draft.set(current_raw);
                                        error_msg.set(None);
                                        conflict_shortcut.set(None);
                                        store::set_keymap_recording(true);
                                        input_ref_focus.focus();
                                    }))
                                    .child(action_sm(ButtonKind::Ghost, "重置", move || {
                                        if editing_action.get_untracked().as_deref()
                                            == Some(id_reset.as_str())
                                        {
                                            cancel_edit();
                                        }
                                        let _ = store::reset_desktop_shortcut(&id_reset);
                                    })),
                            ),
                    )
                    .child(when(
                        move || editing_action.get().as_deref() == Some(id_is_editing.as_str()),
                        move || {
                            let title_label = title_for_a11y.clone();
                            let apply_submit = apply_rebind;
                            view()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(
                                    text_field_reactive(
                                        move || draft.get(),
                                        "输入组合键 (如 ctrl+shift+r)".to_owned(),
                                        format!("输入 {title_label} 快捷键"),
                                        move |val| {
                                            draft.set(val.to_owned());
                                            error_msg.set(None);
                                            conflict_shortcut.set(None);
                                        },
                                    )
                                    .element_ref(&rebind_input_ref)
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .font_family(mono_font)
                                    .on_key_down(move |ev: &KeyEvent| {
                                        if ev.key == "Escape" {
                                            cancel_edit();
                                        }
                                    })
                                    .on_submit(move |_: &str| apply_submit()),
                                )
                                .child(action_sm(ButtonKind::Primary, "应用", apply_rebind))
                                .child(action_sm(ButtonKind::Ghost, "取消", cancel_edit))
                        },
                    ))
                    .child(when(
                        move || {
                            editing_action.get().as_deref() == Some(id_is_editing_err.as_str())
                                && error_msg.get().is_some()
                        },
                        move || {
                            view()
                                .px_2p5()
                                .py_1p5()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .rounded(move || radius_tier(RadiusTier::Sm))
                                .border_1()
                                .border_color(move || ValueTone::Warn.foreground_color().opacity(0.45))
                                .bg(move || ValueTone::Warn.surface_color())
                                .child(
                                    view()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .flex_row()
                                        .items_center()
                                        .gap_1p5()
                                        .child(icons::svg_icon(
                                            icons::ALERT_TRIANGLE,
                                            13.0,
                                            move || ValueTone::Warn.foreground_color(),
                                        ))
                                        .child(
                                            text(move || error_msg.get().unwrap_or_default())
                                                .flex_1()
                                                .min_w(px(0.0))
                                                .text_xs()
                                                .text_color(move || {
                                                    ValueTone::Warn.foreground_color()
                                                }),
                                        ),
                                )
                                .child(when(
                                    move || conflict_shortcut.get().is_some(),
                                    move || {
                                        action_sm(
                                            ButtonKind::Secondary,
                                            "替换冲突",
                                            replace_conflict,
                                        )
                                    },
                                ))
                        },
                    ))
            })),
    )
}
