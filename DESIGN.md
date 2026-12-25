# Baozi Design Document

> **M1 状态**：已完成 NSH `0.8.0 -> 0.9.0` 纯兼容迁移（外观与行为保持不变，`cargo check --all-targets` 零警告，`cargo test` 45 lib + 10 screen 全通过）。  
> **M4 状态**：已完成 Bento 2.0 语义角色、Motion 2.0 响应式动效重绘与桌面 Keymap (`baozi.keymap.v1`) 接入，并通过全套单元测试与 `nsh_testing::Headless` 端到端验收（`46` lib + `14` screen）。

---

## 1. Product Purpose & Targets

**Baozi** — 轻量、原生的 Steam 加速、脚本注入、账号切换与原生挂卡工具

- **Framework**: Built on **Native Shell (NSH 0.9.0)** and the shared **Bento 2.0** UI/desktop toolkit (`bento::motion`, `bento::keymap`, semantic `SurfaceRole`/`ControlRole`/`BorderRole`/`TextRole`/`RadiusTier`/`ControlDensity`/`ValueTone`).
- **Primary target**: Windows desktop (`minSize: 920×620`, default `1040×680`, native hidden `44px` title bar, system tray residency, pointer + keyboard-first workflow).
- **Visual family**: Shares the Bento Light & Dark semantic tokens (`theme.json`), `0.5rem` (`8px`) base radius (`0.75R / R / 1.5R / 2R`), crisp `1pt` hairlines, tabular numerals on live counters, and a calm Watt-Toolkit-inspired open workspace hierarchy with minimal visual noise.

---

## 2. Design System & Semantic Tokens

All presentation code in `src/` consumes colors strictly via `nsh_base::theme()` and `bento::ui` helpers (`color(...)`, `ValueTone::*`). **Zero raw `rgb(0x...)` or hex literals exist in `src/`.**

| Token Role | Usage in Baozi | M2 Bento 2.0 Role Mapping |
|---|---|---|
| `background` / `foreground` | Root workspace canvas & primary text | `surface/base`, `text/primary` |
| `sidebar` / `sidebar-foreground` / `sidebar-border` | `44px` title bar chrome & `76px` left vertical icon navigation rail | `surface/inset`, `border/subtle` |
| `card` / `card-foreground` | Grouped accordion containers, portrait account avatar cards, flat list containers & settings sections | `surface/raised`, `text/primary` |
| `primary` / `primary-foreground` | Single clear Primary CTA per view (`一键加速`, `开始挂卡`, `新建脚本`, `保存策略`) & active tab/rail indicators | `control/selected`, `border/focus` |
| `secondary` / `secondary-foreground` | Secondary toolbar actions | `control/rest` |
| `muted` / `muted-foreground` | Subtle row hover washes, avatar placeholders, secondary metadata & hints | `surface/inset`, `text/secondary` |
| `accent` / `accent-foreground` | Selected rail item, page icon tile, hover washes | `control/hover`, `control/selected` |
| `destructive` / `destructive-foreground` | `停止加速`, `停止挂卡`, destructive menu items & confirmation CTAs | `status/bad/*` |
| `success` / `warning` / `info` | Paired with explicit Chinese text badges (`运行中`, `挂机中`, `上次登录`, `已信任`, `未保存`) | `status/{ok,warn,info}/{surface,foreground}` |
| `terminal` / `terminal-foreground` / `terminal-border` | Virtualized native card farming log container | `surface/inset`, `border/subtle` |
| `border` / `input` / `ring` / `scrim` | `1pt` hairlines, input borders, keyboard `focus_visible` rings, modal backdrops | `border/{subtle,strong,focus}`, `surface/overlay` |

---

## 3. Window & Screen Architecture

- **Window Model v2 (`bento::shell::desktop_window`)**:
  - `window().id("main")` with `920×620` minimum bounds, `44px` hidden native title bar, `close_on_press = false`, automatic `on_reopen` restore/focus for `singleInstance: true`, and `register_quit_cleanup` restoring Hosts/SystemProxy and stopping local card-farming workers cleanly on quit.
- **Title Bar (`44px` via `bento::shell::title_bar_shell`)**:
  - **Left**: Clickable Baozi brand lockup + `v{CARGO_PKG_VERSION}` pill (opens About & Update Checker dialog).
  - **Center**: Calm drag area; surfaces a quiet `加速中 · Hosts / 系统代理` badge only while acceleration is actively running.
  - **Right**: `System / Light / Dark` segmented appearance switcher + native window controls.
- **Left Navigation Rail (`76px` via `ui::nav_rail_item`)**:
  - Compact icon-over-label vertical rail with a `3px` primary left indicator bar on the selected route, zero badge clutter, and `设置` pinned to the bottom:
    1. `账号切换` (`USERS`)
    2. `网络加速` (`ZAP`)
    3. `脚本配置` (`FILE_CODE`)
    4. `自动挂卡` (`BOT`)
    5. `设置` (`SETTINGS`, pinned bottom)
- **Unified Open Page Structure (`ui::page_banner` + `ui::underline_tab_bar`)**:
  - Every screen opens with a borderless `page_banner` (`44×44` icon tile + bold title + 1-line subtitle + right-aligned action cluster with `...` overflow menu) followed by crisp underline sub-tabs where applicable.
- **Five Feature Screens**:
  1. **账号切换 (`views/accounts.rs`)**: `+ 登录新账号`, `刷新`, `...` menu, lightweight search + Steam status toolbar, and a responsive portrait avatar card grid (cached local Steam avatars, `上次登录` badge, native `drag_value` + floating `drag_preview` card reordering with grid gap/nearest-center drop snapping and persisted custom order).
  2. **网络加速 (`views/accelerator.rs`)**: Primary `一键加速` / `停止加速` CTA, `加速设置` dropdown (proxy mode & Root CA actions), conditional 1-line Root CA notice bar (hidden once trusted), quiet single-line mode status strip, and a single collapsible `Steam 服务` card with master checkbox + 6 minimal default service toggle rows.
  3. **脚本配置 (`views/scripts.rs`)**: Global injection switch, primary `新建脚本` (with custom script name input), secondary `导入脚本`, compact search bar, and a single flat grouped list card (`each`) with 3 read-only Baozi-authored built-in scripts (`Steam 跳过年龄验证`, `Steam 创意工坊大图修复`, `Steam 自动探索队列`) displaying an `EYE` preview action, while custom scripts remain editable (`EDIT`).
  4. **自动挂卡 (`views/farming.rs`)**: Native zero-ASF card farmer using local `steamclient64.dll` IPC (`baozi-idler`) with periodic `Steam_BGetCallback` pumping and cancellable badge scans, gated on local Steam running (`等待 Steam 运行` / `开始挂卡`), `添加游戏` AppID button, top-level `刷新` queue button, underline tabs (`待挂卡队列` / `运行日志`), virtualized queue & log lists (`nsh_core::list()`), and an automatic post-farming summary modal (`farming_summary_dialog_overlay`) whenever at least 1 card dropped.
  5. **设置 (`views/settings.rs`)**: Centered max-width `780px` grouped cards (`views::section_card`) for General/Startup, Steam & Proxy Advanced Settings, Native Card Farming Settings, and About/Updates.
- **Eight Modal Dialog Overlays (`dialogs/` + `confirm_close_dialog`)**:
  1. `script_editor_overlay` (新建 / 导入 / 只读预览 / 编辑 `.user.js`)
  2. `confirm_delete_script_overlay`
  3. `account_editor_overlay` (备注、首选在线状态 `filter_chip`、启动参数)
  4. `confirm_remove_account_overlay`
  5. `farming_manual_app_dialog_overlay`
  6. `farming_summary_dialog_overlay` (统计条 `summary_metric_tile` + 掉落游戏明细)
  7. `about_dialog_overlay` (`bento::updater::about_dialog`)
  8. `confirm_close_dialog` (`bento::shell::confirm_close_dialog`)

---

## 4. App-Local Widgets & Direct NSH UI Audit

按 `BENTO_2_MOTION_PLAN.md` §01/§04 对 `Baozi/src/` 内所有应用自有控件与直接 `nsh_base`/`nsh_core` UI 调用逐项登记处置标签（`reuse` / `migrate` / `keep` / `n/a`）：

| 模块 / 导出符号 | 来源与当前实现 | 处置标签 | 说明 |
|---|---|---|---|
| `bento::shell::*`（`desktop_window`, `title_bar_shell`, `title_bar_brand_clickable`, `title_bar_right_with_theme`, `theme_mode_segmented`, `NoticeCenter`, `confirm_close_dialog`, `autostart_tray_item`, `close_behavior_submenu`） | 共享壳层组件 | `reuse` | 跟随 Bento 2.0 统一升级，Baozi 保留业务接线 |
| `bento::updater::about_dialog` | 共享关于/更新弹窗 | `reuse` | 跟随 Bento 2.0 `I07` 弹窗规范升级 |
| `bento::ui::*`（`action*`, `icon_action`, `external_link`, `hint_tooltip`, `segmented_text_*`, `text_field`, `textarea`, `search_input`, `checkbox`, `toggle_switch`, `styled_menu*`, `filter_chip`, `setting_row`, `close_behavior_selector`, `card`, `section_header`, `divider`, `status_badge`, `empty_state`, `modal_dialog`, `confirm_dialog`, `icons::*`, `CachedTrayIcon`） | 共享 Bento UI 控件 | `reuse` | 跟随 Bento M3 重绘自动收敛；M4 检查长文案、间距、数字对齐与焦点环 |
| `ui::nav_rail_item` (`src/ui/mod.rs`) | 基于 `nsh_base::button`，使用 `ControlRole::Selected`、`SurfaceRole::Raised` 悬停、`H`/`P`/`S` 响应式动效与 `focus_ring` | `migrate` (已完成) | 已迁移至 Bento 2.0 语义角色与响应式 `bento::motion`（`S` 3px 指示条过渡、`is_reduced_motion()` 零快照） |
| `ui::underline_tab_bar` / `ui::underline_tab` (`src/ui/mod.rs`) | 基于 `nsh_base::button`，`BorderRole::Subtle` 底线与 `S` 激活指示线过渡 | `migrate` (已完成) | 已迁移至 `ControlDensity::Standard`、`RadiusTier::Sm`、`H`/`P`/`S` 动效契约与焦点环 |
| `ui::more_menu_trigger` / `ui::menu_button_trigger` (`src/ui/mod.rs`) | `View` 触发器（含 `.label()`、`ControlDensity`、`H`/`P` 与 `focus_ring`） | `migrate` (已完成) | 已对齐 `28pt`/`34pt` 尺寸、语义边框与悬停/按压态 |
| `ui::destructive_menu_item` (`src/ui/mod.rs`) | 基于 `nsh_base::menu_item` 与 `icons::TRASH` 预留图标槽 | `migrate` (已完成) | 已对齐 `30pt` 行高、`ValueTone::Bad` 语义色与 `H` 悬停过渡 |
| `ui::action_busy_with_icon` / `ui::action_with_icon_ref` (`src/ui/mod.rs`) | 基于 `nsh_base::button`，共用 `build_action_with_icon`（固定 `16pt` 槽位、`G→B` 忙态旋转与可选 `ElementRef` 焦点归还） | `migrate` (已完成) | 已收敛为单一实现，固定加载前后宽度、响应式 `H`/`P`/`B` 与焦点归还 |
| `ui::page_banner` (`src/ui/mod.rs`) | 开放式页面头部（`44×44` 图标块 + `text_xl` 页标题 + 副标题 + 右侧动作区） | `keep` (已对齐) | 已映射 `ControlRole::Selected`、`RadiusTier::Lg`、`BorderRole::Subtle`、`TextRole` |
| `ui::inline_notice_bar` (`src/ui/mod.rs`) | 单行条件提示条（Root CA 未信任提示） | `keep` (已对齐) | 已映射 `ValueTone::{surface_color, foreground_color}` 与 `MotionToken::Swap` |
| `ui::icons::{brand_mark, tray_icon_src}` (`src/ui/icons.rs`) | 本地食物品牌 SVG 与 64×64 托盘位图缓存 | `keep` | `J01` 静态品牌标识，不加循环动画 |
| `views::section_card` (`src/views/mod.rs`) / `dialogs::field_label` (`src/dialogs/mod.rs`) | 分组卡片与表单标签辅助封装 | `keep` (已对齐) | 已映射 `TextRole::{Primary, Secondary}` |
| `views::accelerator::steam_master_row` 折叠按钮 (`src/views/accelerator.rs`) | `nsh_base::button` 切换 `steam_expanded`，配合 `trigger_layout_animation(MotionToken::Layout)` | `migrate` (已完成) | 已移除 `reduce_motion()` 快照与 `MOTION_FAST_MS`，对齐 `ControlDensity::Compact` 与 `H`/`P`/`L` |
| `views::accounts::account_portrait_card` (`src/views/accounts.rs`) | 竖版头像卡、原生 `drag_value` + 浮动 `drag_preview` + 网格缝隙回退吸附 + `L` 释放落位（减弱动态下仅淡化源卡不缩放） | `migrate` (已完成) | 已对齐 `SurfaceRole`/`BorderRole`/`ControlRole`、响应式 `is_reduced_motion()`、`Escape` 取消与边缘自动滚动 |
| `views::farming::{virtualized_queue_list, game_row_card, logs_panel}` (`src/views/farming.rs`) | `nsh_core::list()`（`farming-queue-list` / `farming-logs-list`）渲染挂卡队列与日志终端 | `migrate` (已完成) | 保持稳定 `u64` 业务键与零行内信号；`ValueTone::Ok` 语义面、`.tabular_nums()` 与 `H` 悬停 |
| `views::settings::settings_keymap_section` (`src/views/settings.rs`) + `store::keymap` | `bento::keymap` 注册表（`baozi.keymap.v1`）与内联改绑/冲突替换/重置 UI | `reuse` + `keep` | 复用 `bento::ui::{hotkey_badge, text_field_reactive, action_sm}`，离页 `cleanup` 自动退出录入态 |
| `dialogs::farming::summary_metric_tile` (`src/dialogs/farming.rs`) | 挂卡总结统计条指标块 | `keep` (已对齐) | 已映射 `SurfaceRole::Inset`、`BorderRole::Subtle`、`RadiusTier::Md` 与 `.tabular_nums()` |
| `shell.rs` 托盘、桌面 Keymap 与全局 Esc (`bind_desktop_keymap`, `on_key_with`) | `bento::keymap` 绑定 `app.settings`/`app.refresh`/`navigation.back`/`window.fullscreen`（无 `F11`）+ `N` 路由过渡 | `migrate` (已完成) | `When::Auto` 保护 IME 输入；Escape 先取消录入再交给 `dialog().on_cancel` 保持输入框优先 |
| 后端/状态模块（`accelerator/`, `accounts/`, `farming/`, `scripts/`, `store/`, `bin/baozi-idler.rs`） | 非绘制业务逻辑与 IPC | `n/a` | 仅保持与 UI 解耦的纯读取与命令接口 |

---

## 5. Component Ledger（组件台账）

> **状态约定**：M4 已完成 Bento 2.0 语义角色、Motion 2.0 响应式动效、桌面 Keymap 迁移，并通过 `cargo check --all-targets`、`cargo tree -d` 及 `cargo test`（Headless 实测）验收；实机真窗口逐帧人工截图待 Windows 桌面联调补齐。

| 组件 ID | 导出名 / 调用点 | 使用页 | 变体 | 状态 | 负责人 | 证据 | 结论 |
|---|---|---|---|---|---|---|---|
| A01 | `bento::ui::{action, action_sm, action_busy, action_with_icon}` + `ui::{action_busy_with_icon, action_with_icon_ref}` | 全部 5 页 & 8 弹窗 | Primary / Secondary / Destructive / Busy / Sm / WithIcon / Ref | M4 已重绘 | baozi-m4 | `tests/screen.rs` 全 14 用例（含 `keyboard_dialog_open_close_restores_focus_and_supports_nested_escape`） | 通过（Headless） |
| A02 | `bento::ui::icon_action` + `views/accelerator.rs` 折叠键 + `ui::{more_menu_trigger, menu_button_trigger}` | 账号、加速、脚本、挂卡 | Ghost / Accent / Destructive / MenuTrigger | M4 已重绘 | baozi-m4 | `tests/screen.rs`（`toggles_steam_group_...`, `runtime_reduce_motion_...`） | 通过（Headless） |
| A03 | `bento::ui::external_link` | 设置页（关于与协议） | Inline Link | M4 已对齐 | baozi-m4 | `tests/screen.rs`（`navigates_across_all_five_rail_routes`） | 通过（Headless） |
| A04 | `bento::ui::hint_tooltip` | 账号卡片免密标记、脚本/工具图标按钮 | Hover / Focus Tooltip | M4 已对齐 | baozi-m4 | `Bento` M3 台账 + `tests/screen.rs` 账号卡片渲染 | 通过（Headless） |
| A05 | `bento::ui::{segmented_text_group, segmented_text_item}` + `theme_mode_segmented` | 标题栏、设置页 | ThemeMode / FarmingStrategy | M4 已对齐 | baozi-m4 | `tests/screen.rs`（`runtime_reduce_motion_theme_switching_...`, `settings_view_...`） | 通过（Headless） |
| B01 | `bento::ui::{text_field, text_field_reactive, textarea}` | 设置页、账号编辑、添加游戏、脚本编辑 | SingleLine / MultiLine / ValidationError / KeymapInput | M4 已对齐 | baozi-m4 | `tests/screen.rs`（`toggles_builtin_script_...`, `desktop_keymap_ime_...`） | 通过（Headless） |
| B02 | `bento::ui::search_input` | 账号切换、脚本配置 | Search + Clear | M4 已对齐 | baozi-m4 | `tests/screen.rs`（`desktop_keymap_ime_...` `compose` + `type_text` + 清空） | 通过（Headless） |
| B04 | `bento::ui::checkbox` | 网络加速（Steam 主复选框 + 6 服务行） | Checked / Unchecked / Indeterminate | M4 已对齐 | baozi-m4 | `tests/screen.rs`（`toggles_steam_group_and_switches_accelerator_modes`） | 通过（Headless） |
| B06 | `bento::ui::toggle_switch` | 脚本配置（全局/单条）、设置页 | On / Off / Disabled | M4 已对齐 | baozi-m4 | `tests/screen.rs`（`toggles_builtin_script_and_opens_script_editor`） | 通过（Headless） |
| C01/C02 | `bento::ui::hotkey_badge` + `views/settings::settings_keymap_section` | 设置页 Keymap 区块 | Badge / RebindInput / ConflictBanner | M4 新增 | baozi-m4 | `store::tests::baozi_keymap_registry_...` + `tests/screen.rs`（`desktop_keymap_ime_...`） | 通过（Headless） |
| D01 | `bento::ui::styled_menu` + `ui::{more_menu_trigger, menu_button_trigger}` | 账号、加速、脚本、挂卡 | Overflow `...` / Toolbar Dropdown | M4 已重绘 | baozi-m4 | `tests/screen.rs`（`drags_account_cards_...`, `toggles_steam_group_...`） | 通过（Headless） |
| D02 | `bento::ui::{styled_menu_item, styled_menu_item_checked, styled_menu_separator}` + `ui::destructive_menu_item` | 账号、加速、脚本、挂卡 | Standard / Checked / Destructive / Separator | M4 已重绘 | baozi-m4 | `tests/screen.rs`（`removes_account_via_confirm_dialog_...`, `keyboard_dialog_...`） | 通过（Headless） |
| E01 | `ui::nav_rail_item` + `ui::{underline_tab_bar, underline_tab}` | 主壳层左侧导轨、自动挂卡子标签 | Selected / Unselected / Hover | M4 已重绘 | baozi-m4 | `tests/screen.rs`（`renders_shell_...`, `navigates_across_all_five_rail_routes`, `switches_farming_subtabs_...`） | 通过（Headless） |
| E03 | `bento::ui::filter_chip` | 账号编辑弹窗（在线/隐身/离线） | Selected / Unselected | M4 已对齐 | baozi-m4 | `tests/screen.rs`（`desktop_keymap_ime_...` 账号编辑弹窗渲染） | 通过（Headless） |
| G01 | `bento::ui::setting_row` + `views::section_card` | 设置页 | Inline Control / Action Row | M4 已对齐 | baozi-m4 | `tests/screen.rs`（`settings_view_...`, `desktop_keymap_ime_...`） | 通过（Headless） |
| G03 | `bento::ui::close_behavior_selector` | 设置页 | Ask / Tray / Quit | M4 已对齐 | baozi-m4 | `tests/screen.rs`（`settings_view_uses_bento_close_behavior_selector_and_updates_preferences`） | 通过（Headless） |
| I01 | `bento::ui::card` + `views/accounts::account_portrait_card` | 全部 5 页 | Static Card / Draggable Portrait Card | M4 已重绘 | baozi-m4 | `tests/screen.rs`（`drags_account_cards_...`, `runtime_reduce_motion_...` 长备注） | 通过（Headless） |
| I02 | `dialogs::field_label` + `ui::page_banner` + `dialogs/farming::summary_metric_tile` | 全部 5 页 & 表单弹窗 | PageBanner / FieldLabel / MetricTile | M4 已对齐 | baozi-m4 | `tests/screen.rs`（`renders_and_dismisses_farming_summary_dialog_when_cards_dropped`） | 通过（Headless） |
| I03 | `bento::ui::divider` | 网络加速、脚本配置、设置页、挂卡总结 | Horizontal 1pt Rule | M4 已对齐 | baozi-m4 | `tests/screen.rs` 全量渲染通过 | 通过（Headless） |
| I04 | `bento::ui::status_badge` + `ui::inline_notice_bar` | 标题栏、5 页状态条、脚本只读、挂卡总结 | Ok / Warn / Bad / Info / Neutral | M4 已重绘 | baozi-m4 | `tests/screen.rs`（`pins_active_farming_games_...`, `toggles_steam_group_...`） | 通过（Headless） |
| I05 | `bento::ui::empty_state` | 账号切换、脚本配置、自动挂卡队列 | Empty / Filtered Empty | M4 已对齐 | baozi-m4 | `tests/screen.rs`（`navigates_across_all_five_rail_routes`, `switches_farming_subtabs_...`） | 通过（Headless） |
| I07 | `bento::ui::{modal_dialog, confirm_dialog}` + `bento::updater::about_dialog` + `bento::shell::confirm_close_dialog` | 8 个模态弹窗 | Standard / Confirm / ReadonlyPreview / Summary | M4 已对齐 | baozi-m4 | `tests/screen.rs`（`keyboard_dialog_open_close_...`, `renders_and_dismisses_farming_summary_dialog_...`, `removes_account_...`） | 通过（Headless） |
| I09 | `bento::shell::NoticeCenter` | 全局底部浮动提示 | Ok / Warn / Bad (3s/6s) | M4 已对齐 | baozi-m4 | `tests/screen.rs`（`desktop_keymap_ime_...` 刷新 Toast 校验） | 通过（Headless） |
| J01 | `bento::ui::icons::*` + `ui::icons::{brand_mark, tray_icon_src}` | 全应用 | 13–22px Stroke SVG + Brand Mark + 64px Tray | M4 已校准 | baozi-m4 | `tests/screen.rs`（`renders_shell_...`） | 通过（Headless） |
| K01 | `bento::shell::{desktop_window, title_bar_shell, title_bar_brand_clickable, title_bar_right_with_theme}` + `set_tray` + `bento::keymap` | 主窗口与系统托盘 | Hidden 44px TitleBar / SingleInstance / Tray / Keymap | M4 已升级 | baozi-m4 | `store::tests::poll_proxy_snapshot_...` + `tests/screen.rs`（`desktop_keymap_ime_...`） | 通过（Headless） |
| K03 | `nsh_core::prelude::list()` + `bento::ui::section_header` + `views/farming::{virtualized_queue_list, logs_panel}` | 自动挂卡（队列 & 运行日志） | Virtualized Queue / Terminal Log Stream | M4 已重绘 | baozi-m4 | `tests/screen.rs`（`farming_queue_and_logs_virtual_lists_scroll_and_recycle_cleanly` 60 游戏 + 120 日志） | 通过（Headless） |

---

## 6. Motion 2.0 Contract & Per-Screen Motion Inventory

### 6.1 动效预设基线

- **兼容保留常量**：`MOTION_INSTANT_MS (120ms)`、`MOTION_FAST_MS (150ms)`、`MOTION_BASE_MS (240ms)`、`MOTION_SLOW_MS (360ms)` 在迁移期保持可用。
- **Motion 2.0 目标预设（M2–M4）**：
  - `I 即时 (0ms)`：焦点、禁用、命中、读屏状态、拖拽跟手
  - `P 按压 (80/120ms)`：独立按钮可缩至 `0.97–0.98`，行/输入框/窗口按钮不缩放
  - `H 悬停 (120ms)`：背景与前景缓出过渡
  - `G 替换 (150ms)`：同槽图标/文字交叉淡化（含加载忙态与开关状态）
  - `S 选择 (180ms)`：左侧导轨、子标签与分段选择器的单一指示器重定向
  - `O 浮层 (入 200 / 出 140ms)`：弹窗、下拉菜单、Tooltip、底部浮动提示
  - `L 布局 (220ms)`：手风琴折叠、条件提示条显隐、Toast 队列
  - `N 导航 (260ms)`：5 路由工作区切换（淡入 + 微位移，禁止整页缩放）
  - `D 拖放 (跟手，释放 ≤300ms)`：账号竖版卡片重排吸附与落位
  - `B 忙碌 (~1s/周期)`：`一键加速`/`开始挂卡`/检测更新运行中指示器
- **Reduced Motion**：`reduce_motion()` 响应系统设置；终止在途位移、缩放与循环，头像淡入与状态切换收口为 `0ms` 即时终态，保留明确的文本/勾选/进度语义。

### 6.2 分屏 Motion Inventory（对应 §06 / §08 验收台账）

| 组件/页面与变体 | 触发→终态 | 工具/预设 | 减弱与中断 | 平台/主题/语言 | 截图或录屏/测试 | 结论与责任人 |
|---|---|---|---|---|---|---|
| **主壳层与标题栏 (`shell.rs`)** · 主题切换/品牌胶囊/单实例恢复/托盘 | 切换 `System/Light/Dark`→全工作区更新；点击品牌→打开关于；关闭→最小化托盘或弹窗确认 | `K01` + `A05` (`S`/`I`)；`I04` 加速状态徽标 `G` | `is_reduced_motion()` 下即时切色无全屏过渡；窗口隐藏后不跑装饰帧 | Windows 920×620~1040×680 / 浅深 / 中文 | `tests/screen.rs::runtime_reduce_motion_theme_switching_and_long_copy_stress` + `renders_shell_with_name_version_and_vertical_rail` | Headless 通过 / baozi-m4 |
| **左侧导航导轨 (`shell.rs`, `ui::nav_rail_item`)** · 5 路由切换 | 点击/键盘选择 5 个路由之一→`3px` 主色指示条过渡 + 工作区 `N` 切换 | `E01` (`H`/`P`/`S`/`N`) | `0ms` 即时切换，不播入场位移；连续快切最后目标胜出 | Windows / 浅深 / 中文 | `tests/screen.rs::navigates_across_all_five_rail_routes` + `desktop_keymap_ime_modal_isolation_rebind_conflict_and_reset` | Headless 通过 / baozi-m4 |
| **账号切换 (`views/accounts.rs`)** · 搜索/头像淡入/拖拽重排/溢出菜单 | 输入关键词→过滤卡片；头像加载→淡入；拖拽卡片→浮起 `drag_preview` 跟手 + 源卡淡化 + 目标槽/缝隙吸附高亮→释放 `L` 落位；`Esc` 取消；点击 `...`→菜单弹出 | `B02` (`G`), `image` (`G`), `drag_value`/`drag_preview`/`can_drop`/`on_drop` (`D`/`L`), `D01` (`O`), `I05` | 减弱动态下源卡仅淡化 (`opacity-50`) 不缩放、头像淡入收口为 `0ms`；`Esc`/中断立即隐藏预览并清除高亮 | Windows / 浅深 / 中文（含超长备注） | `tests/screen.rs::drags_account_cards_to_reorder_and_shows_last_login_badge` + `dragging_account_card_shows_preview_supports_gap_drop_and_escape_cancel` + `runtime_reduce_motion_theme_switching_and_long_copy_stress` | Headless 通过 / baozi-m4 |
| **网络加速 (`views/accelerator.rs`)** · 一键启停/折叠面板/复选框/Root CA 提示条 | 点击 `一键加速`/`停止加速`→按钮 `busy` 并切换状态条；点击折叠→展开/收起 6 项服务；点击全选→主框切换；信任 CA→隐藏提示条 | `A01` (`H`/`P`/`G→B`), `A02`+`L` 折叠, `B04` (`G`), `D01` (`O`), `inline_notice_bar` (`L`) | `0ms` 展开与状态切换；`busy` 时禁用重复触发；运行时切 `reduce_motion` 即时收口 | Windows / 浅深 / 中文 | `tests/screen.rs::toggles_steam_group_and_switches_accelerator_modes` + `runtime_reduce_motion_theme_switching_and_long_copy_stress` | Headless 通过 / baozi-m4 |
| **脚本配置 (`views/scripts.rs`)** · 全局开关/行开关/搜索/预览与编辑入口 | 切换全局或单条开关→状态即时落库并反馈；输入搜索→空态/列表切换；点击预览/编辑/删除→对应弹窗打开 | `B06` (`S`), `B02` (`G`), `I05` (`G`), `D01` (`O`), `A02` | 即时切换滑块终态；开关操作先提交状态不阻塞 | Windows / 浅深 / 中文（长脚本名与 `@match`） | `tests/screen.rs::toggles_builtin_script_and_opens_script_editor` + `keyboard_dialog_open_close_restores_focus_and_supports_nested_escape` | Headless 通过 / baozi-m4 |
| **自动挂卡 (`views/farming.rs`)** · 队列/日志子标签/统计条/虚拟列表滚动与更新 | 切换 `待挂卡队列`/`运行日志`→下划线指示器 `S` 移动；刷新/挂卡中→`list()` 增量刷新置顶正在挂卡游戏与日志 | `E01` (`S`), `K03` (`list()`, `H`/`I`), `I04` (`G`/`I` `tabular_nums`), `A01` (`B`) | `0ms` 切标签与状态切换；虚拟列表滚动与高频日志不做逐行入场动画，复用不串态 | Windows / 浅深 / 中文（60 游戏 + 120 日志） | `tests/screen.rs::farming_queue_and_logs_virtual_lists_scroll_and_recycle_cleanly` + `pins_active_farming_games_and_displays_drop_status` | Headless 通过 / baozi-m4 |
| **设置 (`views/settings.rs`)** · 策略与关闭行为/Keymap 改绑/表单保存/更新检查 | 切换关闭行为、主题、挂卡策略→更新控件态；编辑 Keymap→校验/冲突替换/重置；编辑路径/端口→保存反馈 | `G03` (`S`), `A05` (`S`), `B01` (`H`/`I`), `C01`/`C02`, `B06` (`S`), `G01` | 即时切换；拒绝 `F11` 与非法输入；离开设置页自动取消录入状态 | Windows / 浅深 / 中文 | `tests/screen.rs::settings_view_...` + `desktop_keymap_ime_modal_isolation_rebind_conflict_and_reset` | Headless 通过 / baozi-m4 |
| **模态弹窗族 8 套 (`dialogs/` + `confirm_close_dialog`)** · 打开/只读预览/复制/确认/汇总/Esc 退出与焦点归还 | 点击或键盘触发→遮罩淡入与弹窗入场；`Esc`/按钮→关闭并将焦点归还触发按钮（`action_with_icon_ref`）；掉卡结束→弹出汇总弹窗 | `I07` (`O`), `I04` `summary_metric_tile`, `B01`, `E03` | `0ms` 显隐；输入框聚焦时 `Esc` 先退出编辑再按页面规则关闭弹窗并归还焦点 | Windows / 浅深 / 中文 | `tests/screen.rs::keyboard_dialog_open_close_restores_focus_and_supports_nested_escape` + `renders_and_dismisses_farming_summary_dialog_when_cards_dropped` + `removes_account_via_confirm_dialog_...` | Headless 通过 / baozi-m4 |
| **全局浮动提示 (`NoticeCenter` in `shell.rs`)** · 通知弹出与弹窗让位 | 操作触发成功/警告/错误→底部提示入场并在 3s/6s 收起；任意弹窗打开→提示隐藏不遮挡弹窗 | `I09` (`O`/`L`) | `0ms` 显隐；不抢键盘焦点；同类连续消息合并 | Windows / 浅深 / 中文 | `tests/screen.rs::desktop_keymap_ime_modal_isolation_rebind_conflict_and_reset` | Headless 通过 / baozi-m4 |

---

## 7. Accessibility & Keyboard Contract

- Every interactive control uses semantic `bento::ui` / `ui` wrappers built on `nsh_base` (`button`, `switch`, `checkbox`, `input`, `menu`, `dialog`, `link`).
- Every icon-only button and `...` overflow menu trigger carries an explicit `accessibility_label` and hover `hint_tooltip` where appropriate.
- Every interactive element wires `.focus_visible(bento::ui::focus_ring)` for visible keyboard focus rings.
- Status is **never** conveyed by color alone: all status pills and inline summaries pair semantic tones with explicit Chinese labels (`运行中`, `上次登录`, `已信任`, `未保存`, `IPC 已连接`, `已暂停`).
- Desktop Keymap (`bento::keymap`, persisted independently under `baozi.keymap.v1`):
  - `app.settings` (`Ctrl+,` / `mod+,`): 跳转至「设置」路由并记录历史栈
  - `app.refresh` (`Ctrl+R` / `mod+r`): 刷新当前路由数据
  - `navigation.back` (`Alt+Left`): 按历史栈返回上一页（或从挂卡日志切回队列）
  - `window.fullscreen` (`Alt+Enter`, zero `F11` bindings): 切换全屏模式
  - All bound actions use `When::Auto` for IME composition protection, suspend during shortcut recording (`is_keymap_recording()`), and are isolated while modal dialogs are open.
- Global `Escape` cancels active shortcut recording first, then delegates to semantic `dialog().on_cancel` (preserving NSH 0.9.0 input-first Escape handling when an input is focused) and restores focus to triggering buttons (`action_with_icon_ref` + `store::dialogs`).
- High-volume streams (card-farming queue & logs) use `nsh_core::prelude::list()` with stable business/monotonic keys and zero per-row local signals.
