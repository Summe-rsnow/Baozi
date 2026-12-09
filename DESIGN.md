# Baozi Design Document

## 1. Product Purpose & Targets

**Baozi** — 轻量、原生的 Steam 加速、脚本注入、账号切换与原生挂卡工具

- **Framework**: Built on **Native Shell (NSH 0.8.0)** and the shared **Bento (`v1.11.0`)** UI/desktop toolkit.
- **Primary target**: Windows desktop (`minSize: 920×620`, default `1040×680`, native hidden `44px` title bar, system tray residency, pointer + keyboard-first workflow).
- **Visual family**: Shares the Bento Light & Dark semantic tokens (`theme.json`), `0.5rem` (`8px`) base radius, crisp `1pt` hairlines, tabular numerals on live counters, and a calm Watt-Toolkit-inspired information hierarchy with minimal visual noise.

---

## 2. Design System & Semantic Tokens

All presentation code in `src/` consumes colors strictly via `nsh_base::theme()` and `bento::ui` helpers (`color(...)`, `ValueTone::*`). **Zero raw `rgb(0x...)` or hex literals exist in `src/`.**

| Token Role | Usage in Baozi |
|---|---|
| `background` / `foreground` | Root workspace canvas & primary text |
| `sidebar` / `sidebar-foreground` / `sidebar-border` | `44px` title bar chrome & `76px` left vertical icon navigation rail |
| `card` / `card-foreground` | Grouped accordion containers, portrait account avatar cards, flat list containers & settings sections |
| `primary` / `primary-foreground` | Single clear Primary CTA per view (`一键加速`, `开始挂卡`, `新建脚本`, `保存策略`) & active tab/rail indicators |
| `secondary` / `secondary-foreground` | Secondary toolbar actions |
| `muted` / `muted-foreground` | Subtle row hover washes, avatar placeholders, secondary metadata & hints |
| `accent` / `accent-foreground` | Selected rail item, page icon tile, hover washes |
| `destructive` / `destructive-foreground` | `停止加速`, `停止挂卡`, destructive menu items & confirmation CTAs |
| `success` / `warning` / `info` | Paired with explicit Chinese text badges (`运行中`, `挂机中`, `上次登录`, `已信任`, `未保存`) |
| `terminal` / `terminal-foreground` / `terminal-border` | Virtualized proxy request log & native card farming log |
| `border` / `input` / `ring` / `scrim` | `1pt` hairlines, input borders, keyboard `focus_visible` rings, modal backdrops |

---

## 3. Window & Screen Architecture

- **Window Model v2 (`bento::shell::desktop_window`)**:
  - `window().id("main")` with `920×620` minimum bounds, `44px` hidden native title bar, `close_on_press = false`, automatic `on_reopen` restore/focus for `singleInstance: true`, and `register_quit_cleanup` restoring Hosts/SystemProxy and stopping local card-farming workers cleanly on quit.
- **Title Bar (`44px` via `bento::shell::title_bar_shell`)**:
  - **Left**: Clickable Baozi brand lockup + `v1.1.0` pill (opens About & Update Checker dialog).
  - **Center**: Calm drag area; surfaces a quiet `加速中` badge only while acceleration is actively running.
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
  1. **账号切换 (`views/accounts.rs`)**: `+ 登录新账号`, `刷新`, `...` menu, lightweight search + Steam status toolbar, and a responsive portrait avatar card grid (`166px` cards with `144×144` cached local Steam avatars, `上次登录` badge, and direct pointer drag-and-drop card reordering with persisted custom order).
  2. **网络加速 (`views/accelerator.rs`)**: Primary `一键加速` / `停止加速` CTA, `加速设置` dropdown (proxy mode & Root CA actions), conditional 1-line Root CA notice bar (hidden once trusted), quiet single-line mode status strip, and a single collapsible `Steam 服务` card with master checkbox + 6 minimal default service toggle rows (no proxy log tab, URLs, or complex rule editors).
  3. **脚本配置 (`views/scripts.rs`)**: Global injection switch, primary `新建脚本` (with custom script name input), secondary `导入脚本`, compact search bar, and a single flat grouped list card with 3 read-only Baozi-authored built-in scripts (`Steam 跳过年龄验证`, `Steam 创意工坊大图修复`, `Steam 自动探索队列`) displaying an `EYE` preview action, while custom scripts remain editable (`EDIT`).
  4. **自动挂卡 (`views/farming.rs`)**: Native zero-ASF card farmer using local `steamclient64.dll` IPC (`baozi-idler`) with periodic `Steam_BGetCallback` pumping and cancellable badge scans, gated on local Steam running (`等待 Steam 运行` / `开始挂卡`), zero manual cookie/session clutter, `添加游戏` AppID button, top-level `刷新` queue button, underline tabs (`待挂卡队列` / `运行日志`), virtualized queue & log lists (`virtual_list`), and an automatic post-farming summary modal (`farming_summary_dialog_overlay`) whenever at least 1 card dropped.
  5. **设置 (`views/settings.rs`)**: Centered max-width `780px` grouped cards for General/Startup, Steam & Proxy Advanced Settings, Native Card Farming Settings, and About/Updates.

---

## 4. Motion Tokens & Motion Inventory

- `MOTION_INSTANT_MS`: `120ms` — tooltip & overflow menu fade/scale (`0.96 → 1.0`), hover washes, border tints
- `MOTION_FAST_MS`: `150ms` — button press scale (`0.97`), icon button press (`0.94`), rail item press (`0.96`), portrait card press (`0.98`), checkbox/switch transitions, avatar fade-in
- `MOTION_BASE_MS`: `240ms` — theme mode & segmented selection transitions
- `MOTION_SLOW_MS`: `360ms` — modal dialog `MotionPreset::FadeInUp` entrance
- **Reduced Motion**: `reduce_motion()` is honored natively by NSH and Bento; avatar fades collapse to `0ms` and transitions collapse to instant state swaps.

| Surface / Screen | State Change | Tool & Tokens | Reduced Motion | Verified |
|---|---|---|---|---|
| **Title Bar** | Theme switcher (`System/Light/Dark`), brand pill hover/press | `bento::shell::theme_mode_segmented` (`base`), `.active(scale(0.96..0.97))` (`fast`) | Instant swap, no scale | [x] Headless |
| **Left Navigation Rail** | Route selection, left accent indicator, hover wash, press scale | `ui::nav_rail_item` (`fast`) | Instant fill change | [x] Headless |
| **网络加速 View** | Accordion expand/collapse, checkboxes, `加速设置` menu, conditional Root CA notice bar | `checkbox` (`fast`), `styled_menu` (`instant`), `inline_notice_bar` | Instant swap | [x] Headless |
| **账号切换 View** | Portrait card drag-to-reorder translation/scale (`1.03`) + drop target highlight, hover border & press settle, avatar image fade-in, `...` menu | `TouchClaim` + `translate_x`/`translate_y`/`scale`, `image.fade_duration` (`fast`), `styled_menu` (`instant`) | `0ms` fade, no scale lift (`1.0`), instant swap | [x] Headless |
| **脚本配置 View** | Global & per-script toggles, row hover wash, `...` menu | `toggle_switch` (`fast`), `styled_menu` (`instant`) | Instant swap | [x] Headless |
| **自动挂卡 View** | Underline tab switch (`待挂卡队列`/`运行日志`), game row hover wash, `...` menu, `virtual_list` queue & logs | `ui::underline_tab` (`fast`), `styled_menu` (`instant`), `virtual_list` | Instant swap | [x] Headless |
| **设置 View** | Close behavior, theme & farming strategy segmented switchers, autostart/advanced toggles | `segmented_text_item` (`fast`), `toggle_switch` (`fast`) | Instant swap | [x] Headless |
| **Modal Dialogs (7 + Confirm Close)** | Open entrance & Escape/backdrop dismiss (incl. read-only script preview & post-farming summary) | `bento::ui::modal_dialog` (`MotionPreset::FadeInUp`, `slow`) | Instant appear/disappear | [x] Headless |
| **Floating Notice Toast** | Appearance & 3s/6s auto-dismiss | `bento::shell::NoticeCenter` | Instant appear/dismiss | [x] Headless |

---

## 5. Accessibility & Keyboard Contract

- Every interactive control uses semantic `bento::ui` / `ui` wrappers built on `nsh_base` (`button`, `switch`, `checkbox`, `input`, `menu`, `dialog`, `link`).
- Every icon-only button and `...` overflow menu trigger carries an explicit `accessibility_label` and hover `hint_tooltip` where appropriate.
- Every interactive element wires `.focus_visible(bento::ui::focus_ring)` for visible keyboard focus rings.
- Status is **never** conveyed by color alone: all status pills and inline summaries pair semantic tones with explicit Chinese labels (`运行中`, `上次登录`, `已信任`, `未保存`, `IPC 已连接`, `已暂停`).
- Global `Escape` dismisses the topmost open modal dialog cleanly.
- High-volume streams (native card-farming logs) use `virtual_list` with stable monotonic keys and zero per-row local signals.
