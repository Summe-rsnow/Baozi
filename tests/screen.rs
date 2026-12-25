//! Comprehensive Headless UI tests for Baozi using `nsh_testing::Headless` and `TestApp`.

use std::time::Duration;

use nsh_base::theme;
use nsh_core::geometry::{point, px};
use nsh_core::platform::{Idiom, Os};
use nsh_core::prelude::*;
use nsh_engine::{EngineConfig, Points, Root, Size};
use nsh_testing::{DragOptions, Headless};

fn start_desktop() -> Result<Headless, String> {
    let mut cfg = EngineConfig::new(Root::of::<nsh_app_baozi::TestApp>());
    cfg.viewport = Size::new(Points(1040.0), Points(680.0));
    cfg.environment.os = Os::Windows;
    cfg.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("Baozi")?;
    Ok(app)
}

#[test]
fn renders_shell_with_name_version_and_vertical_rail() -> Result<(), String> {
    let app = start_desktop()?;
    assert!(app.shows("Baozi"));
    assert!(app.shows(concat!("v", env!("CARGO_PKG_VERSION"))));
    assert!(app.shows("账号"));
    assert!(!app.shows("网络"));
    assert!(app.shows("扩展"));
    assert!(app.shows("设置"));

    // Verify vertical sidebar order: 账号 -> 扩展 -> 设置
    let layout = app.screen().layout_nodes();
    let y_of = |label: &str| -> Result<f32, String> {
        let id = app.screen().id(&format!("role:button[{label}]"))?;
        layout
            .iter()
            .find(|n| n.id == id)
            .map(|n| n.bounds.origin.y.0)
            .ok_or_else(|| format!("missing layout bounds for `{label}`"))
    };
    let y_acc = y_of("账号")?;
    let y_ext = y_of("扩展")?;
    let y_settings = y_of("设置")?;
    assert!(y_acc < y_ext && y_ext < y_settings);
    Ok(())
}

#[test]
fn navigates_across_all_rail_routes() -> Result<(), String> {
    let mut app = start_desktop()?;
    // Default route 1: 账号切换（无家庭共享）
    assert!(app.shows("登录新账号"));
    assert!(app.shows("暂无本地 Steam 账号记录"));
    assert!(!app.shows("家庭共享"));

    // Route 2: 扩展 -> 脚本配置
    app.press("扩展")?;
    app.press("id:extensions-tabs >> 脚本")?;
    app.wait_for("全局脚本注入")?;
    assert!(app.shows("新建脚本"));
    assert!(app.shows("导入脚本"));
    assert!(!app.shows("恢复内置预设"));
    assert!(app.shows("Steam 跳过年龄验证"));

    // Route 2: 扩展 -> 自动挂卡（无会话配置、无挂卡设置子页，Steam 未运行时禁止启动）
    app.press("扩展")?;
    app.press("id:extensions-tabs >> 挂卡")?;
    app.wait_for("等待 Steam 运行")?;
    assert!(app.shows("添加游戏"));
    assert!(app.shows("刷新"));
    assert!(app.shows("待挂卡队列"));
    assert!(app.shows("运行日志"));
    assert!(!app.shows("挂卡设置"));
    assert!(!app.shows("配置 Steam 会话"));

    // Route 3: 设置（包含 Steam 上游代理设置与自动挂卡设置）
    app.press("设置")?;
    app.wait_for("通用与启动")?;
    assert!(app.shows("Steam 代理设置"));
    assert!(app.shows("自定义上游代理（HTTP / SOCKS5）"));
    assert!(app.shows("自动挂卡设置"));
    assert!(app.shows("智能模式（推荐）"));
    assert!(!app.shows("ASF 路径与 IPC 设置"));
    assert!(app.shows("关于与更新"));

    Ok(())
}

#[test]
fn configures_upstream_proxy_and_switches_proxy_modes_in_settings() -> Result<(), String> {
    let mut app = start_desktop()?;
    app.press("设置")?;
    app.wait_for("Steam 代理设置")?;
    assert!(app.shows("Steam 社区"));
    assert!(app.shows("Steam 商店"));
    assert!(app.shows("自定义上游代理（HTTP / SOCKS5）"));

    // Switch proxy mode to SystemProxy in Settings
    app.press("系统代理模式")?;
    app.wait_for("已切换至系统代理模式")?;

    // Toggle off Steam 社区 group switch in Settings
    app.press("Steam 社区")?;

    Ok(())
}

#[test]
fn toggles_builtin_script_and_opens_script_editor() -> Result<(), String> {
    let mut app = start_desktop()?;
    app.press("扩展")?;
    app.press("id:extensions-tabs >> 脚本")?;
    app.wait_for("Steam 跳过年龄验证")?;
    assert!(app.shows("Steam 创意工坊大图修复"));
    assert!(app.shows("Steam 自动探索队列"));
    assert!(app.shows("已启用 3 / 3 个脚本"));

    // Toggle off the first built-in userscript switch
    app.press("启用或禁用脚本 >> nth=0")?;
    app.wait_for("已启用 2 / 3 个脚本")?;

    // Built-in scripts expose the preview icon and open a read-only preview modal (no save button)
    app.press("预览内置脚本源码 >> nth=0")?;
    app.wait_for("预览内置脚本")?;
    assert!(app.shows("只读预览"));
    assert!(app.shows("复制源码"));
    assert!(!app.shows("解析并保存脚本"));
    app.press("关闭")?;
    app.wait_for("新建脚本")?;
    assert!(!app.shows("预览内置脚本"));

    // Open New Script editor dialog and create a script with a custom name
    app.press("新建脚本")?;
    app.wait_for("新建 Steam 用户脚本")?;
    assert!(app.shows("解析并保存脚本"));
    app.type_text("label:自定义脚本名称", "我的商店价格高亮")?;
    app.press("解析并保存脚本")?;

    app.wait_for("我的商店价格高亮")?;
    assert!(app.shows("已启用 3 / 4 个脚本"));

    // Custom script exposes the edit button and opens the editable modal
    app.press("编辑脚本源码")?;
    app.wait_for("编辑自定义脚本源码")?;
    assert!(app.shows("解析并保存脚本"));
    app.press("取消")?;

    Ok(())
}

#[test]
fn drags_account_cards_to_reorder_and_shows_last_login_badge() -> Result<(), String> {
    let mut cfg = EngineConfig::new(Root::of::<nsh_app_baozi::SeededAccountsTestApp>());
    cfg.viewport = Size::new(Points(1040.0), Points(680.0));
    cfg.environment.os = Os::Windows;
    cfg.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("Baozi")?;

    app.press("账号")?;
    app.wait_for("Alpha")?;
    assert!(app.shows("Beta"));
    assert!(app.shows("Gamma"));
    assert!(app.shows("上次登录"));

    // Verify pinning menu item has been removed
    app.press("账号操作菜单 >> nth=0")?;
    app.wait_for("编辑备注与启动参数…")?;
    assert!(!app.shows("置顶此账号"));
    assert!(!app.shows("取消置顶"));
    app.press_key("escape")?;

    // Capture initial horizontal card positions (Alpha is leftmost, Gamma is rightmost)
    let layout_before = app.screen().layout_nodes();
    let alpha_id = app.screen().id("role:button[切换至 Steam 账号 Alpha]")?;
    let gamma_id = app.screen().id("role:button[切换至 Steam 账号 Gamma]")?;
    let alpha_before = layout_before
        .iter()
        .find(|n| n.id == alpha_id)
        .map(|n| n.bounds)
        .ok_or("Alpha bounds missing")?;
    let gamma_before = layout_before
        .iter()
        .find(|n| n.id == gamma_id)
        .map(|n| n.bounds)
        .ok_or("Gamma bounds missing")?;
    assert!(
        alpha_before.origin.x.0 < gamma_before.origin.x.0,
        "Alpha should start to the left of Gamma"
    );

    // Drag Alpha card onto Gamma's slot to reorder
    let dx = gamma_before.center().x.0 - alpha_before.center().x.0;
    app.drag(
        "role:button[切换至 Steam 账号 Alpha]",
        point(px(dx), px(0.0)),
        DragOptions::default(),
    )?;

    let layout_after = app.screen().layout_nodes();
    let alpha_id_after = app.screen().id("role:button[切换至 Steam 账号 Alpha]")?;
    let gamma_id_after = app.screen().id("role:button[切换至 Steam 账号 Gamma]")?;
    let alpha_after = layout_after
        .iter()
        .find(|n| n.id == alpha_id_after)
        .map(|n| n.bounds)
        .ok_or("Alpha bounds missing after drag")?;
    let gamma_after = layout_after
        .iter()
        .find(|n| n.id == gamma_id_after)
        .map(|n| n.bounds)
        .ok_or("Gamma bounds missing after drag")?;
    assert!(
        alpha_after.origin.x.0 > gamma_after.origin.x.0,
        "Expected Alpha ({}) to move to the right of Gamma ({}) after drag reorder",
        alpha_after.origin.x.0,
        gamma_after.origin.x.0
    );
    assert!(app.shows("上次登录"));

    Ok(())
}

#[test]
fn dragging_account_card_shows_preview_supports_gap_drop_and_escape_cancel() -> Result<(), String> {
    let mut cfg = EngineConfig::new(Root::of::<nsh_app_baozi::SeededAccountsTestApp>());
    cfg.viewport = Size::new(Points(1040.0), Points(680.0));
    cfg.environment.os = Os::Windows;
    cfg.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("Baozi")?;
    app.press("账号")?;
    app.wait_for("Alpha")?;

    let card_bounds = |app: &Headless, idx: usize| -> Result<nsh_core::Bounds<Points>, String> {
        let id = app.screen().id(&format!("id:account-card >> nth={idx}"))?;
        app.screen()
            .layout_nodes()
            .iter()
            .find(|n| n.id == id)
            .map(|n| n.bounds)
            .ok_or_else(|| format!("missing bounds for account-card {idx}"))
    };
    let card_x = |app: &Headless, label: &str| -> Result<f32, String> {
        let id = app
            .screen()
            .id(&format!("role:button[切换至 Steam 账号 {label}]"))?;
        app.screen()
            .layout_nodes()
            .iter()
            .find(|n| n.id == id)
            .map(|n| n.bounds.origin.x.0)
            .ok_or_else(|| format!("missing bounds for {label}"))
    };

    let c0 = card_bounds(&app, 0)?;
    let c1 = card_bounds(&app, 1)?;
    let gap_mid_x = (c0.origin.x.0 + c0.size.width.0 + c1.origin.x.0) * 0.5;
    let alpha_x_before = card_x(&app, "Alpha")?;
    let beta_x_before = card_x(&app, "Beta")?;
    assert!(alpha_x_before < beta_x_before);

    // 1. Mid-drag shows the floating drag preview overlay, and Escape cancels without reordering.
    assert!(
        app.screen().id("id:account-drag-preview").is_err(),
        "drag preview must stay hidden before drag starts"
    );
    app.drag_and_hold(
        "id:account-avatar >> nth=0",
        point(px(c1.center().x.0 - c0.center().x.0), px(0.0)),
        DragOptions::default(),
    )?;
    assert!(
        app.screen().id("id:account-drag-preview").is_ok(),
        "expected floating drag preview to be visible mid-drag"
    );
    let preview_id = app.screen().id("id:account-drag-preview")?;
    let preview_bounds = app
        .screen()
        .layout_nodes()
        .iter()
        .find(|n| n.id == preview_id)
        .map(|n| n.bounds)
        .ok_or("drag preview bounds missing")?;
    assert!(
        preview_bounds.origin.x.0 > c0.origin.x.0,
        "expected drag preview ({}) to follow pointer right of source card ({})",
        preview_bounds.origin.x.0,
        c0.origin.x.0
    );

    app.press_key("escape")?;
    app.drop_held()?;
    assert!(
        app.screen().id("id:account-drag-preview").is_err(),
        "drag preview must hide after Escape cancels drag"
    );
    assert!(
        card_x(&app, "Alpha")? < card_x(&app, "Beta")?,
        "Escape must cancel drag without reordering"
    );

    // 2. Dropping in the 12pt gap between Beta and Gamma snaps cleanly to Gamma and reorders.
    let c2 = card_bounds(&app, 2)?;
    let gap_12_x = c1.origin.x.0
        + c1.size.width.0
        + (c2.origin.x.0 - (c1.origin.x.0 + c1.size.width.0)) * 0.65;
    assert!(gap_12_x > gap_mid_x);
    app.drag(
        "id:account-avatar >> nth=0",
        point(px(gap_12_x - c0.center().x.0), px(0.0)),
        DragOptions::default(),
    )?;
    assert!(
        card_x(&app, "Alpha")? > card_x(&app, "Gamma")?,
        "expected dropping in the gap nearest Gamma to move Alpha right of Gamma"
    );

    Ok(())
}

#[test]
fn account_card_avatar_fills_inner_width_symmetrically() -> Result<(), String> {
    let mut cfg = EngineConfig::new(Root::of::<nsh_app_baozi::SeededAccountsTestApp>());
    cfg.viewport = Size::new(Points(1040.0), Points(680.0));
    cfg.environment.os = Os::Windows;
    cfg.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("Baozi")?;

    app.press("账号")?;
    app.wait_for("Alpha")?;

    let layout = app.screen().layout_nodes();
    let card_id = app.screen().id("id:account-card >> nth=0")?;
    let avatar_id = app.screen().id("id:account-avatar >> nth=0")?;
    let card_bounds = layout
        .iter()
        .find(|n| n.id == card_id)
        .map(|n| n.bounds)
        .ok_or("account card bounds missing")?;
    let avatar_bounds = layout
        .iter()
        .find(|n| n.id == avatar_id)
        .map(|n| n.bounds)
        .ok_or("account avatar bounds missing")?;

    let left_gap = avatar_bounds.origin.x.0 - card_bounds.origin.x.0;
    let right_gap = (card_bounds.origin.x.0 + card_bounds.size.width.0)
        - (avatar_bounds.origin.x.0 + avatar_bounds.size.width.0);

    assert!(
        (left_gap - right_gap).abs() <= 1.0,
        "Expected symmetric left/right gaps inside account card, got left={left_gap:.2}, right={right_gap:.2} (card_w={:.2}, avatar_w={:.2})",
        card_bounds.size.width.0,
        avatar_bounds.size.width.0
    );
    assert!(
        (avatar_bounds.size.width.0 - avatar_bounds.size.height.0).abs() <= 1.0,
        "Expected square avatar, got {:.2}x{:.2}",
        avatar_bounds.size.width.0,
        avatar_bounds.size.height.0
    );
    assert!(
        avatar_bounds.size.width.0 > 144.0,
        "Expected avatar width ({:.2}) to scale responsively beyond fixed 144px at 1040px viewport",
        avatar_bounds.size.width.0
    );

    Ok(())
}

#[test]
fn switches_farming_subtabs_adds_manual_appid_and_opens_about_dialog() -> Result<(), String> {
    let mut app = start_desktop()?;
    app.press("扩展")?;
    app.press("id:extensions-tabs >> 挂卡")?;
    app.wait_for("暂无待挂卡游戏")?;
    assert!(app.shows("Steam 未运行"));
    assert!(app.shows("等待 Steam 运行"));

    // Open Add Manual Game dialog and add AppID 730
    app.press("添加游戏")?;
    app.wait_for("添加手动挂机游戏")?;
    app.type_text("label:手动挂机 AppID", "730")?;
    app.press("添加到队列")?;
    app.wait_for("手动挂机 App 730")?;
    assert!(app.shows("待挂卡队列 (1)"));

    // Switch to Logs sub-tab (list)
    app.press("运行日志")?;
    app.wait_for("原生挂卡日志（共 0 条）")?;

    // Open About dialog from title bar version pill
    app.press(concat!("v", env!("CARGO_PKG_VERSION")))?;
    app.wait_for("检测更新")?;
    assert!(app.shows("Summe-rsnow/Baozi"));

    Ok(())
}

#[test]
fn renders_and_dismisses_farming_summary_dialog_when_cards_dropped() -> Result<(), String> {
    let mut cfg = EngineConfig::new(Root::of::<nsh_app_baozi::SeededFarmingSummaryTestApp>());
    cfg.viewport = Size::new(Points(1040.0), Points(680.0));
    cfg.environment.os = Os::Windows;
    cfg.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;

    app.wait_for("挂卡结束总结")?;
    assert!(app.shows("全部挂完"));
    assert!(app.shows("+4 张"));
    assert!(app.shows("1 小时 5 分"));
    assert!(app.shows("Counter-Strike 2"));
    assert!(app.shows("Portal 2"));
    assert!(app.shows("+3 张"));
    assert!(app.shows("+1 张"));

    app.press("知道了")?;
    app.wait_for("登录新账号")?;
    assert!(!app.shows("挂卡结束总结"));

    Ok(())
}

#[test]
fn removes_account_via_confirm_dialog_without_stuck_busy_state() -> Result<(), String> {
    let mut cfg = EngineConfig::new(Root::of::<nsh_app_baozi::SeededAccountsTestApp>());
    cfg.viewport = Size::new(Points(1040.0), Points(680.0));
    cfg.environment.os = Os::Windows;
    cfg.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("Alpha")?;

    app.press("账号操作菜单 >> nth=0")?;
    app.wait_for("移除登录记录…")?;
    app.press("移除登录记录…")?;
    app.wait_for("确认移除登录记录：Alpha")?;
    app.press("确认移除")?;

    // Dialog closes, Alpha is removed, remaining accounts stay visible, and toolbar buttons remain enabled
    app.wait_for("共 2 个本地账号")?;
    assert!(!app.shows("确认移除登录记录：Alpha"));
    assert!(!app.shows("Alpha"));
    assert!(app.shows("Beta"));
    assert!(app.shows("Gamma"));
    app.press("刷新")?;

    Ok(())
}

#[test]
fn pins_active_farming_games_and_displays_drop_status() -> Result<(), String> {
    let mut cfg = EngineConfig::new(Root::of::<nsh_app_baozi::SeededActiveFarmingTestApp>());
    cfg.viewport = Size::new(Points(1040.0), Points(680.0));
    cfg.environment.os = Os::Windows;
    cfg.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("Baozi")?;

    app.press("扩展")?;
    app.press("id:extensions-tabs >> 挂卡")?;
    app.wait_for("正在挂卡 (1)")?;
    assert!(app.shows("等待挂卡 (2)"));
    assert!(app.shows("Active CS2"));
    assert!(app.shows("已掉 2 张"));
    assert!(app.shows("剩余 1 张"));
    assert!(app.shows("挂机中"));
    assert!(app.shows("未满 2h"));
    assert!(app.shows("排队中"));
    assert!(app.shows("剩余 8 张卡 · 本次已掉 2 张 · 60s 后复查"));

    // Verify Active CS2 is visually pinned above Queued Over 2h
    let layout = app.screen().layout_nodes();
    let active_id = app.screen().id("Active CS2")?;
    let queued_id = app.screen().id("Queued Over 2h")?;
    let y_active = layout
        .iter()
        .find(|n| n.id == active_id)
        .map(|n| n.bounds.origin.y.0)
        .ok_or("Active CS2 bounds missing")?;
    let y_queued = layout
        .iter()
        .find(|n| n.id == queued_id)
        .map(|n| n.bounds.origin.y.0)
        .ok_or("Queued Over 2h bounds missing")?;
    assert!(
        y_active < y_queued,
        "Expected active game ({y_active}) to be pinned above queued game ({y_queued})"
    );

    Ok(())
}

#[test]
fn settings_view_uses_bento_close_behavior_selector_and_updates_preferences() -> Result<(), String>
{
    let mut app = start_desktop()?;
    app.press("设置")?;
    app.wait_for("点击关闭按钮时")?;
    assert!(app.shows("每次询问"));
    assert!(app.shows("最小化到托盘"));
    assert!(app.shows("直接退出应用"));

    app.press("直接退出应用")?;
    app.press("每次询问")?;
    app.press("最小化到托盘")?;

    Ok(())
}

#[test]
fn keyboard_dialog_open_close_restores_focus_and_supports_nested_escape() -> Result<(), String> {
    let mut app = start_desktop()?;
    app.press("扩展")?;
    app.press("id:extensions-tabs >> 挂卡")?;
    app.wait_for("添加游戏")?;

    // Open Add Manual Game dialog via trigger button, close with Escape, and verify focus restores to trigger.
    // Note: if an input inside the modal receives initial focus, first Escape blurs input (input-first Escape),
    // and second Escape dismisses the modal cleanly.
    app.press("添加游戏")?;
    app.wait_for("添加手动挂机游戏")?;
    app.press_key("escape")?;
    if app.screen().shows("添加手动挂机游戏") {
        app.press_key("escape")?;
    }
    app.wait_for_gone("添加手动挂机游戏", Duration::from_secs(2))?;

    // Focus restored to `添加游戏`, so pressing Space re-opens the dialog from keyboard.
    app.press_key("space")?;
    app.wait_for("添加手动挂机游戏")?;
    app.press_key("escape")?;
    if app.screen().shows("添加手动挂机游戏") {
        app.press_key("escape")?;
    }
    app.wait_for_gone("添加手动挂机游戏", Duration::from_secs(2))?;

    // Switch to 脚本配置, create a custom script, then open Delete Confirm and dismiss via Escape.
    app.press("扩展")?;
    app.press("id:extensions-tabs >> 脚本")?;
    app.wait_for("新建脚本")?;
    app.press("新建脚本")?;
    app.wait_for("新建 Steam 用户脚本")?;
    app.type_text("label:自定义脚本名称", "键盘聚焦测试脚本")?;
    app.press("解析并保存脚本")?;
    app.wait_for("键盘聚焦测试脚本")?;

    app.press("更多脚本操作")?;
    app.wait_for("删除此脚本…")?;
    app.press("删除此脚本…")?;
    app.wait_for("确认删除自定义脚本")?;
    app.press_key("escape")?;
    app.wait_for_gone("确认删除自定义脚本", Duration::from_secs(2))?;
    assert!(app.screen().shows("键盘聚焦测试脚本"));

    Ok(())
}

#[component]
fn LargeFarmingListTestApp() -> impl IntoElement {
    use nsh_app_baozi::farming::{BadgeGame, FarmingLogEntry, FarmingSnapshot};
    use nsh_app_baozi::{APP_META, shell, store};

    store::load(true);

    let games: Vec<BadgeGame> = (0..60)
        .map(|i| BadgeGame {
            app_id: 1000 + i,
            name: format!("Bulk Queue Game {i:03}"),
            cards_remaining: (i % 5) + 1,
            hours_played: 2.5,
            manual: false,
        })
        .collect();
    store::seed_farming_snapshot_for_test(FarmingSnapshot {
        running: true,
        scanning: false,
        session_expired: false,
        active_app_ids: vec![1000],
        games,
        total_cards_remaining: 180,
        cards_dropped_session: 0,
        dropped_by_app: std::collections::HashMap::new(),
        last_scan_time: Some("12:00:00".into()),
        last_error: None,
        next_check_secs: Some(45),
    });

    let logs: Vec<FarmingLogEntry> = (0..120)
        .map(|i| FarmingLogEntry {
            id: i as u64 + 1,
            timestamp: format!("12:{:02}:{:02}", (i / 60) % 60, i % 60),
            level: if i == 119 { "error" } else { "info" }.to_owned(),
            message: format!("Farming worker tick #{i:04}"),
        })
        .collect();
    store::seed_farming_logs_for_test(logs);

    bento::shell::desktop_window(APP_META.name, 920.0, 620.0, 44.0, || {
        view()
            .flex_1()
            .bg(move || theme().background)
            .text_color(move || theme().foreground)
            .child(shell::screen())
    })
}

#[test]
fn farming_queue_and_logs_virtual_lists_scroll_and_recycle_cleanly() -> Result<(), String> {
    let mut cfg = EngineConfig::new(Root::of::<LargeFarmingListTestApp>());
    cfg.viewport = Size::new(Points(1040.0), Points(680.0));
    cfg.environment.os = Os::Windows;
    cfg.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("Baozi")?;

    app.press("扩展")?;
    app.press("id:extensions-tabs >> 挂卡")?;
    app.wait_for("正在挂卡 (1)")?;
    assert!(app.shows("等待挂卡 (59)"));
    assert!(app.shows("Bulk Queue Game 000"));

    // Scroll virtualized queue list down to the bottom and verify tail item renders without stale data.
    app.scroll("id:farming-queue-list", Points(5000.0))?;
    app.wait_for("Bulk Queue Game 055")?;

    // Scroll back up to verify active pinned game remains at top.
    app.scroll("id:farming-queue-list", Points(-5000.0))?;
    app.wait_for("Bulk Queue Game 000")?;

    // Switch to virtualized Logs tab and verify scrolling from entry #0000 to #0119.
    app.press("运行日志")?;
    app.wait_for("原生挂卡日志（共 120 条）")?;
    app.wait_for("Farming worker tick #0000")?;
    app.scroll("id:farming-logs-list", Points(4000.0))?;
    app.wait_for("Farming worker tick #0119")?;

    Ok(())
}

#[test]
fn desktop_keymap_ime_modal_isolation_rebind_conflict_and_reset() -> Result<(), String> {
    let mut cfg = EngineConfig::new(Root::of::<nsh_app_baozi::SeededAccountsTestApp>());
    cfg.viewport = Size::new(Points(1040.0), Points(680.0));
    cfg.environment.os = Os::Windows;
    cfg.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("Alpha")?;
    app.press("账号")?;
    app.wait_for("Alpha")?;

    // `Mod+R` (`app.refresh`) refreshes the active route.
    app.press_key("mod+r")?;
    app.wait_for("已刷新账号列表")?;

    // `Alt+Enter` (`window.fullscreen`, non-F11) requests FullScreen cleanly.
    app.clear_commands();
    app.press_key("alt+enter")?;
    assert!(
        app.screen().commands().iter().any(|(_, cmd)| matches!(
            cmd,
            nsh_core::Command::Desktop(d)
                if matches!(
                    d.as_ref(),
                    nsh_core::desktop::DesktopCommand::Request(
                        nsh_core::desktop::WindowRequest::SetMode(
                            nsh_core::desktop::WindowMode::FullScreen
                        )
                    )
                )
        )),
        "expected Alt+Enter to request WindowMode::FullScreen"
    );

    // IME composition protection (`When::Auto`): compose + typing inside search input is never hijacked.
    app.compose("label:搜索 Steam 账号", "小号")?;
    app.type_text("label:搜索 Steam 账号", "Alpha")?;
    assert_eq!(
        app.screen().input_text("label:搜索 Steam 账号")?,
        Some("Alpha")
    );
    app.wait_for_gone("Beta", Duration::from_secs(2))?;
    app.press("label:清空搜索")?;
    app.wait_for("Beta")?;

    // Modal isolation: while account editor modal is open, `mod+,` and `alt+left` must NOT switch routes.
    app.press("账号操作菜单 >> nth=0")?;
    app.wait_for("编辑备注与启动参数…")?;
    app.press("编辑备注与启动参数…")?;
    app.wait_for("编辑账号设置 — Alpha")?;
    app.press_key("mod+,")?;
    app.press_key("alt+left")?;
    assert!(app.shows("编辑账号设置 — Alpha"));
    assert!(!app.shows("应用内快捷键 (Keymap)"));
    // Input-first Escape inside modal: first Escape blurs input if focused, second dismisses modal.
    app.press_key("escape")?;
    if app.screen().shows("编辑账号设置 — Alpha") {
        app.press_key("escape")?;
    }
    app.wait_for_gone("编辑账号设置 — Alpha", Duration::from_secs(2))?;

    // `Mod+,` navigates to Settings (`应用内快捷键 (Keymap)`), and `Alt+Left` navigates back.
    app.press_key("mod+,")?;
    app.wait_for("应用内快捷键 (Keymap)")?;
    app.press_key("alt+left")?;
    app.wait_for("登录新账号")?;
    app.press_key("mod+,")?;
    app.wait_for("应用内快捷键 (Keymap)")?;

    // Keycap recorder (`ISSUE-004`): toggle recording mode on/off, unbind via clear icon, reset all.
    app.press("id:keymap-row-app.refresh >> role:button >> nth=0")?;
    app.wait_for("请按下快捷键，Esc 取消")?;
    app.press("请按下快捷键，Esc 取消")?;
    app.wait_for_gone("请按下快捷键，Esc 取消", Duration::from_secs(2))?;
    assert!(app.shows("应用内快捷键 (Keymap)"));

    app.press("id:keymap-row-app.refresh >> label:清除快捷键")?;
    app.wait_for("未设置")?;

    app.press("恢复全部默认")?;
    app.wait_for_gone("未设置", Duration::from_secs(2))?;

    // Default `mod+r` triggers `app.refresh` on Extensions -> Scripts.
    app.press_key("alt+left")?;
    app.wait_for("登录新账号")?;
    app.press("扩展")?;
    app.press("id:extensions-tabs >> 脚本")?;
    app.wait_for("新建脚本")?;
    app.press_key("mod+r")?;
    app.wait_for("已刷新脚本列表")?;

    Ok(())
}

#[component]
fn RuntimeMotionThemeLongCopyTestApp() -> impl IntoElement {
    use nsh_app_baozi::accounts::{PersonaState, SteamAccount};
    use nsh_app_baozi::{APP_META, shell, store};

    store::load(true);
    store::seed_steam_accounts_for_test(
        vec![SteamAccount {
            steam_id64: "76561198000000099".into(),
            account_id32: 99,
            account_name: "very_long_steam_account_identifier_for_baozi_m4_layout_overflow_check"
                .into(),
            persona_name: "Very Long Display Name For Baozi M4 Responsive Card Layout Verification"
                .into(),
            remember_password: true,
            most_recent: true,
            wants_offline_mode: false,
            timestamp: 1_710_000_099,
            remark: "超长自定义备注用于验证 Baozi M4 账号卡片单行省略与主题切换稳定性_0123456789"
                .into(),
            custom_launch_args: "-silent -noverifyfiles".into(),
            preferred_state: PersonaState::Online,
        }],
        Some("76561198000000099".into()),
    );

    bento::shell::desktop_window(APP_META.name, 920.0, 620.0, 44.0, || {
        view()
            .flex_1()
            .relative()
            .bg(move || theme().background)
            .text_color(move || theme().foreground)
            .child(shell::screen())
            .child(
                view()
                    .test_id("toggle-runtime-reduced")
                    .size(px(20.0))
                    .on_press(|| {
                        let next = !bento::motion::simulated_reduce_motion();
                        bento::motion::set_simulated_reduce_motion(next);
                    }),
            )
    })
}

#[test]
fn runtime_reduce_motion_theme_switching_and_long_copy_stress() -> Result<(), String> {
    let mut cfg = EngineConfig::new(Root::of::<RuntimeMotionThemeLongCopyTestApp>());
    cfg.viewport = Size::new(Points(920.0), Points(620.0));
    cfg.environment.os = Os::Windows;
    cfg.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;

    app.wait_for("超长自定义备注用于验证 Baozi M4 账号卡片单行省略与主题切换稳定性_0123456789")?;

    // Toggle reduce_motion ON at runtime, switch Light -> Dark -> System, navigate across routes,
    // and open/close About dialog (`O`).
    app.press("id:toggle-runtime-reduced")?;
    app.press("label:深色模式")?;
    app.press("设置")?;
    app.wait_for("Steam 代理设置")?;
    assert!(app.shows("Steam 社区"));

    app.press(concat!("v", env!("CARGO_PKG_VERSION")))?;
    app.wait_for("检测更新")?;
    app.press_key("escape")?;
    app.wait_for_gone("检测更新", Duration::from_secs(2))?;

    // Toggle reduce_motion back OFF and restore Light mode cleanly.
    app.press("id:toggle-runtime-reduced")?;
    app.press("label:浅色模式 >> nth=0")?;
    app.press("账号")?;
    app.wait_for("登录新账号")?;

    Ok(())
}

#[test]
fn farming_session_banner_and_cookie_dialog_open_and_close() -> Result<(), String> {
    let mut cfg = EngineConfig::new(Root::of::<nsh_app_baozi::TestApp>());
    cfg.viewport = Size::new(Points(920.0), Points(620.0));
    cfg.environment.os = Os::Windows;
    cfg.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;

    app.wait_for("登录新账号")?;
    app.press("扩展")?;
    app.press("挂卡")?;

    // Unconfigured session shows non-alarming capture banner with direct sync & cookie paste actions
    app.wait_for("尚未捕获 Steam 社区会话")?;
    app.wait_for("一键同步会话")?;
    app.press("粘贴 Cookie")?;
    app.wait_for("配置 Steam 社区会话")?;
    app.press("取消")?;
    app.wait_for_gone("配置 Steam 社区会话", Duration::from_secs(2))?;

    Ok(())
}
