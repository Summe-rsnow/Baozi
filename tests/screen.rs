//! Comprehensive Headless UI tests for Baozi using `nsh_testing::Headless` and `TestApp`.

use nsh_core::geometry::{point, px};
use nsh_core::platform::{Idiom, Os};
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
    assert!(app.shows("账号切换"));
    assert!(app.shows("网络加速"));
    assert!(app.shows("脚本配置"));
    assert!(app.shows("自动挂卡"));
    assert!(app.shows("设置"));

    // Verify vertical sidebar order: 账号切换 -> 网络加速 -> 脚本配置 -> 自动挂卡 -> 设置
    let layout = app.screen().layout_nodes();
    let y_of = |label: &str| -> Result<f32, String> {
        let id = app.screen().id(&format!("role:button[{label}]"))?;
        layout
            .iter()
            .find(|n| n.id == id)
            .map(|n| n.bounds.origin.y.0)
            .ok_or_else(|| format!("missing layout bounds for `{label}`"))
    };
    let y_acc = y_of("账号切换")?;
    let y_accel = y_of("网络加速")?;
    let y_scripts = y_of("脚本配置")?;
    let y_farm = y_of("自动挂卡")?;
    let y_settings = y_of("设置")?;
    assert!(y_acc < y_accel && y_accel < y_scripts && y_scripts < y_farm && y_farm < y_settings);
    Ok(())
}

#[test]
fn navigates_across_all_five_rail_routes() -> Result<(), String> {
    let mut app = start_desktop()?;
    // Default route 1: 账号切换（无家庭共享）
    assert!(app.shows("登录新账号"));
    assert!(app.shows("暂无本地 Steam 账号记录"));
    assert!(!app.shows("家庭共享"));

    // Route 2: 网络加速（无代理日志标签）
    app.press("网络加速")?;
    app.wait_for("一键加速")?;
    assert!(app.shows("Steam 服务"));
    assert!(app.shows("Steam 社区"));
    assert!(app.shows("Steam 商店"));
    assert!(!app.shows("代理日志"));

    // Route 3: 脚本配置
    app.press("脚本配置")?;
    app.wait_for("全局脚本注入")?;
    assert!(app.shows("新建脚本"));
    assert!(app.shows("导入脚本"));
    assert!(!app.shows("恢复内置预设"));
    assert!(app.shows("Steam 跳过年龄验证"));

    // Route 4: 自动挂卡（无会话配置、无挂卡设置子页，Steam 未运行时禁止启动）
    app.press("自动挂卡")?;
    app.wait_for("等待 Steam 运行")?;
    assert!(app.shows("添加游戏"));
    assert!(app.shows("刷新"));
    assert!(app.shows("待挂卡队列"));
    assert!(app.shows("运行日志"));
    assert!(!app.shows("挂卡设置"));
    assert!(!app.shows("配置 Steam 会话"));

    // Route 5: 设置（包含居中的自动挂卡设置）
    app.press("设置")?;
    app.wait_for("通用与启动")?;
    assert!(app.shows("Steam 与代理高级设置"));
    assert!(app.shows("自动挂卡设置"));
    assert!(app.shows("智能模式（推荐）"));
    assert!(!app.shows("ASF 路径与 IPC 设置"));
    assert!(app.shows("关于与更新"));

    Ok(())
}

#[test]
fn toggles_steam_group_and_switches_accelerator_modes() -> Result<(), String> {
    let mut app = start_desktop()?;
    app.press("网络加速")?;
    app.wait_for("Hosts · 已选 6/6 项")?;

    // Toggle off Steam 社区 group checkbox (accessibility label matches group label)
    app.press("Steam 社区")?;
    app.wait_for("Hosts · 已选 5/6 项")?;

    // Switch proxy mode via 加速设置 menu
    app.press("加速设置")?;
    app.wait_for("系统代理模式")?;
    app.press("系统代理模式")?;
    app.wait_for("系统代理 :26501 · 已选 5/6 项")?;

    assert!(!app.shows("代理日志"));
    assert!(!app.shows("steamcommunity.com"));
    assert!(!app.shows("store.steampowered.com"));

    Ok(())
}

#[test]
fn toggles_builtin_script_and_opens_script_editor() -> Result<(), String> {
    let mut app = start_desktop()?;
    app.press("脚本配置")?;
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

    app.press("账号切换")?;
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
fn switches_farming_subtabs_adds_manual_appid_and_opens_about_dialog() -> Result<(), String> {
    let mut app = start_desktop()?;
    app.press("自动挂卡")?;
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

    // Switch to Logs sub-tab (virtual_list)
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

    app.press("自动挂卡")?;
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
fn settings_view_uses_bento_close_behavior_selector_and_updates_preferences() -> Result<(), String> {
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
