//! Desktop application shell for Baozi:
//! - Calm 44px hidden native title bar (`bento::shell::title_bar_shell`) with clickable brand
//!   lockup, quiet running indicator (only shown while accelerating), and appearance switcher
//! - Sleek 76px vertical icon-over-label navigation rail (`ui::nav_rail_item`) with Settings
//!   pinned to the bottom, matching Watt Toolkit's clean, open workspace ergonomics
//! - System tray with live reactive acceleration toggle, route shortcuts, autostart, close behavior
//! - `bento::keymap` (`app.settings`, `app.refresh`, `navigation.back`, `window.fullscreen`)
//!   with `When::Auto` IME safety, modal isolation, and Escape recording cancellation
//! - `register_quit_cleanup` for deterministic Hosts/SystemProxy restoration and idler worker shutdown

use bento::keymap::{actions as keymap_actions, bind_desktop_keymap};
use bento::motion::{NAVIGATION_MS, NAVIGATION_SHIFT_PT, is_reduced_motion};
use bento::shell::{
    autostart_tray_item, bind_aux_navigation, bind_close_handler, close_behavior_submenu,
    confirm_close_dialog, register_quit_cleanup, remember_window_placement,
    restore_and_focus_window, title_bar_brand_clickable, title_bar_right_with_theme,
    title_bar_shell, toggle_window_fullscreen,
};
use nsh_base::theme;
use nsh_core::desktop::MenuRole;
use nsh_core::element::desktop::{MenuItem, current_window, set_tray, tray};
use nsh_core::keymap::When;
use nsh_core::prelude::*;

use crate::accelerator::ProxyMode;
use crate::dialogs;
use crate::store::{self, ExtensionsTab, Route};
use crate::ui::{SurfaceRole, ValueTone, color, icons, nav_rail_item, status_badge, surface_color};
use crate::views;

/// Root desktop screen of Baozi.
pub fn screen() -> impl IntoElement {
    let win = current_window();
    remember_window_placement(win.clone(), 920.0, 620.0);
    let close_confirm_open = signal(false);

    // Deterministic quit cleanup: restore Hosts/SystemProxy and stop local card-farming workers
    register_quit_cleanup(store::stop_all_services_on_quit);

    // Background polling & floating toast auto-dismiss
    store::start_background_pollers();
    store::notices().install_auto_dismiss();

    let any_dialog_open = move || close_confirm_open.get() || store::any_dialog_open();

    // Desktop Keymap (`app.settings` Ctrl+,, `app.refresh` Ctrl+R, `navigation.back` Alt+Left,
    // `window.fullscreen` Alt+Enter — zero F11). Honors `When::Auto`, recording & modal isolation.
    let win_keymap = win.clone();
    bind_desktop_keymap(
        store::desktop_keymap(),
        Vec::new,
        any_dialog_open,
        move |action_id| match action_id {
            keymap_actions::APP_SETTINGS => {
                store::set_route(Route::Settings);
            }
            keymap_actions::APP_REFRESH => {
                store::refresh_current_view();
            }
            keymap_actions::NAVIGATION_BACK => {
                let _ = store::navigate_back();
            }
            keymap_actions::WINDOW_FULLSCREEN => {
                toggle_window_fullscreen(&win_keymap);
            }
            _ => {}
        },
    );

    // Global Escape shortcut: cancel shortcut recording first; otherwise let semantic
    // `dialog().on_cancel` handle modal dismissal (preserving input-first Escape handling).
    on_key_with(
        "escape",
        KeyOptions {
            when: When::Auto,
            ..Default::default()
        },
        move |_| {
            if store::is_keymap_recording() {
                store::set_keymap_recording(false);
            } else if close_confirm_open.get_untracked() {
                close_confirm_open.set(false);
            } else {
                store::dismiss_top_dialog();
            }
        },
    );

    // Window close-button interception honoring CloseBehavior (Tray by default)
    bind_close_handler(win.clone(), store::close_behavior_untracked, move || {
        close_confirm_open.set(true);
    });

    // System tray reflecting live accelerator state, CloseBehavior, and AutoStart
    let win_tray = win.clone();
    effect(move || {
        let accel_running = store::is_accel_running();
        let behavior = store::close_behavior();
        let show_win_click = win_tray.clone();
        let show_win = win_tray.clone();
        let accounts_win = win_tray.clone();
        let farming_win = win_tray.clone();
        let about_win = win_tray.clone();

        let accel_menu_label = if accel_running {
            "停止 Steam 加速"
        } else {
            "启动 Steam 加速"
        };

        set_tray(
            tray()
                .icon(icons::tray_icon_src())
                .tooltip(format!(
                    "Baozi v{} — Steam 加速{}",
                    crate::APP_VERSION,
                    if accel_running { "（运行中）" } else { "" }
                ))
                .on_click(move |_| restore_and_focus_window(&show_win_click))
                .menu([
                    MenuItem::new("显示主窗口")
                        .on_select(move || restore_and_focus_window(&show_win)),
                    MenuItem::new(accel_menu_label).on_select(store::toggle_accelerator),
                    MenuItem::new("切换至账号切换").on_select(move || {
                        restore_and_focus_window(&accounts_win);
                        store::set_route(Route::Accounts);
                    }),
                    MenuItem::new("切换至自动挂卡").on_select(move || {
                        restore_and_focus_window(&farming_win);
                        store::set_extensions_tab(ExtensionsTab::Farming);
                        store::set_route(Route::Extensions);
                    }),
                    MenuItem::separator(),
                    autostart_tray_item(),
                    close_behavior_submenu(behavior, store::set_close_behavior),
                    MenuItem::separator(),
                    MenuItem::new("关于 Baozi").on_select(move || {
                        restore_and_focus_window(&about_win);
                        store::set_about_open(true);
                    }),
                    MenuItem::role(MenuRole::Quit).label("退出 Baozi"),
                ]),
        );
    });
    cleanup(|| set_tray(None));

    view()
        .flex_1()
        .relative()
        .bg(move || surface_color(SurfaceRole::Base))
        .child(title_bar())
        .child(
            view()
                .flex_1()
                .min_h(px(0.0))
                .flex_row()
                .child(nav_rail())
                .child(workspace()),
        )
        // Floating bottom notice toast (hidden while modal dialogs are open)
        .child(store::notices().overlay(move || !any_dialog_open()))
        // Modal overlays
        .child(dialogs::script_editor_overlay())
        .child(dialogs::confirm_delete_script_overlay())
        .child(dialogs::account_editor_overlay())
        .child(dialogs::confirm_remove_account_overlay())
        .child(dialogs::farming_manual_app_dialog_overlay())
        .child(dialogs::farming_session_dialog_overlay())
        .child(dialogs::farming_summary_dialog_overlay())
        .child(dialogs::about_dialog_overlay())
        .child(when(
            move || close_confirm_open.get(),
            move || {
                confirm_close_dialog(
                    close_confirm_open,
                    win.clone(),
                    crate::APP_META.name,
                    store::set_close_behavior,
                )
            },
        ))
}

fn title_bar() -> impl IntoElement {
    let left = title_bar_brand_clickable(crate::APP_META, || store::set_about_open(true));

    // Keep the drag region calm; only surface a subtle status pill while actively accelerating.
    let center = view()
        .flex_1()
        .min_w(px(0.0))
        .flex_row()
        .items_center()
        .justify_center()
        .child(when(store::is_accel_running, || {
            status_badge(
                move || match store::proxy_mode() {
                    ProxyMode::Hosts443 => "加速中 · Hosts",
                    ProxyMode::SystemProxy => "加速中 · 系统代理",
                },
                ValueTone::Ok,
            )
        }));

    let right = title_bar_right_with_theme(view(), store::theme_mode, store::set_theme_mode);

    title_bar_shell(48.0, left, center, right).bg(move || theme().sidebar)
}

fn nav_rail() -> impl IntoElement {
    view()
        .w(px(76.0))
        .flex_shrink_0()
        .h_full()
        .bg(move || theme().sidebar)
        .border_r_1()
        .border_color(move || color("sidebar-border"))
        .px_1p5()
        .py_3()
        .justify_between()
        .child(
            view()
                .w_full()
                .gap_1p5()
                .child(nav_rail_item(
                    move || store::active_route() == Route::Accounts,
                    icons::USERS,
                    "账号",
                    || store::set_route(Route::Accounts),
                ))
                .child(nav_rail_item(
                    move || store::active_route() == Route::Accelerator,
                    icons::ZAP,
                    "网络",
                    || store::set_route(Route::Accelerator),
                ))
                .child(
                    view()
                        .w_full()
                        .relative()
                        .child(nav_rail_item(
                            move || store::active_route() == Route::Extensions,
                            icons::LAYERS,
                            "扩展",
                            || store::set_route(Route::Extensions),
                        ))
                        .child(when(
                            move || store::farming_snapshot().running,
                            || {
                                view()
                                    .absolute()
                                    .top(px(6.0))
                                    .right(px(8.0))
                                    .size(px(8.0))
                                    .rounded_full()
                                    .bg(move || ValueTone::Ok.color())
                            },
                        )),
                ),
        )
        .child(nav_rail_item(
            move || store::active_route() == Route::Settings,
            icons::SETTINGS,
            "设置",
            || store::set_route(Route::Settings),
        ))
}

fn workspace() -> impl IntoElement {
    let nav_opacity = animated_value(1.0);
    let nav_y = animated_value(0.0);
    let prev_route = stored(untracked(store::active_route));
    effect(move || {
        let next = store::active_route();
        let prev = prev_route.replace(next);
        if is_reduced_motion() {
            nav_opacity.set(1.0);
            nav_y.set(0.0);
        } else if prev != next {
            let forward = (next as usize) >= (prev as usize);
            nav_opacity.set(0.0);
            nav_y.set(if forward {
                NAVIGATION_SHIFT_PT
            } else {
                -NAVIGATION_SHIFT_PT
            });
            nav_opacity.timing(1.0, NAVIGATION_MS, Easing::EaseOut);
            nav_y.timing(0.0, NAVIGATION_MS, Easing::EaseOut);
        }
    });

    bind_aux_navigation(
        view()
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .bind_opacity(&nav_opacity)
            .bind_translate_y(&nav_y)
            .child(when(
                move || store::active_route() == Route::Accelerator,
                views::accelerator_view,
            ))
            .child(when(
                move || store::active_route() == Route::Accounts,
                views::accounts_view,
            ))
            .child(when(
                move || store::active_route() == Route::Extensions,
                views::extensions_view,
            ))
            .child(when(
                move || store::active_route() == Route::Settings,
                views::settings_view,
            )),
        || {
            let _ = store::navigate_back();
        },
        || {},
    )
}
