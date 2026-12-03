<div align="center">

<img src="assets/logo.svg" alt="Baozi Logo" width="112" />

# Baozi

**轻量、原生的 Steam 加速、脚本注入、账号切换与原生挂卡工具**

基于 **Rust + [NSH](https://github.com/longbridge/nsh) `0.8.0` + [Bento](https://github.com/Summe-rsnow/Bento) `v1.5.0`** 构建，纯原生渲染，无 JavaScript 运行时开销。

<p>
  <a href="https://github.com/Summe-rsnow/Baozi/releases"><img src="https://img.shields.io/badge/Version-v1.0.0-10b981?style=flat-square" alt="Version v1.0.0" /></a>
  <img src="https://img.shields.io/badge/Rust-2024-orange?style=flat-square&logo=rust" alt="Rust 2024" />
  <img src="https://img.shields.io/badge/Platform-Windows-0ea5e9?style=flat-square" alt="Platform Windows" />
  <img src="https://img.shields.io/badge/UI-NSH%20Native-6366f1?style=flat-square" alt="UI NSH Native" />
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-Apache--2.0-146c2e?style=flat-square" alt="License Apache-2.0" /></a>
</p>

<p>
  <a href="#-核心功能模块">核心功能模块</a> ·
  <a href="#-快速开始">快速开始</a> ·
  <a href="#-项目结构">项目结构</a> ·
  <a href="#-家族工具集">家族工具集</a> ·
  <a href="https://github.com/Summe-rsnow/Baozi/releases">下载 Release</a>
</p>

</div>

---

## ✨ 核心功能模块

1. **账号切换 (`accounts/`)**：
   - 自动探测本地 Steam 安装目录与 `loginusers.vdf`，以竖版头像卡片网格展示本地缓存头像与上次登录时间。
   - 支持按住拖动卡片自由排序（持久化顺序）、标记「上次登录」、自定义备注、启动参数、登录后在线状态（在线 / 隐身 / 离线）以及一键免密重启切号。
2. **网络加速 (`accelerator/`)**：
   - 双模式拦截：**Hosts + 本地 443 反向代理（默认）** 与 **零管理员权限 Windows 系统代理模式**（仅拦截 Steam 域名，非 Steam 流量透明直通）。
   - 内置 6 大 Steam 服务分组预设（社区 / 商店 / 登录鉴权 / 图片与 CDN / 好友聊天 / 更新与创意工坊），采用 Akamai 边缘转发 + 多源 DoH/UDP 解析，一键折叠勾选启停。
   - 纯 Rust ECDSA P-256 本地 Root CA + 动态 SAN 证书签发、按需 UAC 提权助手、系统托盘实时启停、异常退出 Hosts 残留启动自清理与权限一键恢复。
3. **脚本配置 (`scripts/`)**：
   - 在加速代理响应 HTML 中热注入油猴兼容 `.user.js` 用户脚本，内置隔离的 `GM_addStyle` / `GM_getValue` / `GM_setValue` / `GM_deleteValue` / `GM_listValues` / `GM_xmlhttpRequest` 垫片并自动剥离 CSP/缓存头。
   - 内置 3 套 Baozi 自研 Steam 增强脚本（全部为 `v1.0.0`：**Steam 跳过年龄验证**、**Steam 创意工坊大图修复**、**Steam 自动探索队列**），支持自定义脚本名称新建、导入 `.user.js`、在线编辑与一键恢复内置预设。
4. **自动挂卡 (`farming/` + `bin/baozi-idler.rs`)**：
   - 零 ASF / 零外部运行时依赖：在本地 Steam 运行时直接通过 `steamclient64.dll` IPC 模拟游戏运行，无需下载游戏，退出自动清理全部挂卡进程。
   - 借助内置 Akamai 通道扫描 Steam 徽章掉卡进度（开启加速浏览 Steam 时自动被动同步会话，也支持手动添加多个 AppID），提供智能模式（`<2h` 多开刷时长 + `≥2h` 单挂快掉卡）/ 逐个单挂 / 多开齐挂策略、黑名单跳过与 `virtual_list` 虚拟化运行日志。
5. **桌面体验与设置 (`shell.rs` + `views/settings.rs`)**：
   - `44px` 隐藏原生标题栏 + `76px` 竖向图标导航栏 + 浅色/深色/跟随系统三段主题切换。
   - 支持 Windows 静默开机自启（`--silent`）、关闭最小化到托盘、窗口尺寸与位置记忆、退出前确定性还原 Hosts/系统代理与 GitHub Releases 自动检测更新。

---

## 🚀 快速开始

### 环境要求

- [Rust](https://www.rust-lang.org/tools/install)（`1.97+`，Edition 2024）
- [NSH CLI](https://nsh.dev/docs/installation)（`0.8.0+`）

### 运行与检查

```bash
cargo check --all-targets
cargo test
nsh check
nsh test
nsh run
```

---

## 📁 项目结构

```text
Baozi/
├── .github/workflows/
│   └── release.yml         # Tag 推送自动构建并发布 GitHub Release 工作流
├── Cargo.toml              # Crate 元信息与依赖（Bento v1.5.0 / NSH 0.8.0）
├── nsh.json                # 应用元信息、版本号（1.0.0）、窗口配置与主题声明
├── theme.json              # 浅色 / 深色语义色 Token（与 Bento 家族规范对齐）
├── DESIGN.md               # 设计规范、布局架构、动效清单与无障碍约定
├── assets/                 # 家族标准品牌图标（logo.svg / icon.png / logo-mark.svg / tray-icon.png）
├── src/
│   ├── accelerator/        # Steam 双模式代理引擎、ECDSA Root CA、Hosts/UAC、系统代理与 DoH
│   ├── scripts/            # .user.js 解析、URL 匹配、GM_* 垫片注入与内置 Steam 预设（v1.0.0）
│   ├── accounts/           # VDF 解析序列化与 Steam 本地账号免密切换
│   ├── bin/baozi-idler.rs  # 纯 Rust 本地 Steamworks IPC 挂卡子进程（直连 steamclient64.dll）
│   ├── farming/            # 原生自动挂卡：Akamai 徽章扫描、智能调度与挂卡进程池
│   ├── store/              # 集中式私有响应式状态与异步命令（mod.rs / actions.rs）
│   ├── views/              # 5 大功能视图（accounts / accelerator / scripts / farming / settings）
│   ├── ui/                 # Bento 样式层扩展与品牌/托盘图标导出
│   ├── dialogs.rs          # 6 个业务弹窗（脚本编辑/删除、账号编辑/移除、手动挂机 AppID、关于更新）
│   ├── shell.rs            # 44px 隐藏标题栏、76px 竖向图标导航栏、系统托盘与退出清理钩子
│   ├── lib.rs              # 根组件 App / TestApp（#[native_module]）与 APP_META
│   └── main.rs             # 桌面二进制入口（含 --baozi-elevated UAC 助手分发）
└── tests/
    └── screen.rs           # Rust Headless 端到端 UI 交互测试
```

---

## 🍱 家族工具集

| 工具 | 当前版本 | 仓库地址 | 定位与职责 |
|---|---|---|---|
| **Bento** | `v1.5.0` | [Summe-rsnow/Bento](https://github.com/Summe-rsnow/Bento) | 共享原生 UI 组件库、统一 24×24 图标库与桌面壳基础设施 |
| **Wonton** | `v1.5.0` | [Summe-rsnow/Wonton](https://github.com/Summe-rsnow/Wonton) | 专为 Antigravity 打造的进程级独立代理与多账号额度管理工具 |
| **Sundae** | `v1.3.0` | [Summe-rsnow/Sundae](https://github.com/Summe-rsnow/Sundae) | 专为 Windows Scoop 打造的轻快原生桌面软件包管理器 |
| **Ramen** | `v1.3.1` | [Summe-rsnow/Ramen](https://github.com/Summe-rsnow/Ramen) | 专为 Windows 打造的极速桌面文件搜索与即时索引检索工具 |
| **Mango** | `v1.1.0` | [Summe-rsnow/Mango](https://github.com/Summe-rsnow/Mango) | 轻量高性能原生本地漫画阅读器 |
| **Baozi** | `v1.0.0` | [Summe-rsnow/Baozi](https://github.com/Summe-rsnow/Baozi) | 轻量、原生的 Steam 加速、脚本注入、账号切换与原生挂卡工具 |

---

## 📄 开源协议

本项目基于 [Apache License 2.0](LICENSE) 开源。
