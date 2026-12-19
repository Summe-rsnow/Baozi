<div align="center">

<img src="assets/logo.svg" alt="Baozi Logo" width="104" />

# Baozi

**轻量、原生的 Steam 加速、脚本注入、账号切换与自动挂卡工具**

基于 **Rust + [NSH](https://github.com/longbridge/nsh) `0.10.0` + [Bento](https://github.com/Summe-rsnow/Bento) `v2.1.4`** 构建，纯原生渲染，无 JavaScript 运行时开销。

<p>
  <a href="https://github.com/Summe-rsnow/Baozi/releases"><img src="https://img.shields.io/github/v/release/Summe-rsnow/Baozi?style=flat-square&label=Release&color=10b981" alt="Latest Release" /></a>
  <img src="https://img.shields.io/badge/Rust-2024-orange?style=flat-square&logo=rust" alt="Rust 2024" />
  <img src="https://img.shields.io/badge/NSH-0.10.0-6366f1?style=flat-square" alt="NSH 0.10.0" />
  <img src="https://img.shields.io/badge/Platform-Windows%2010%2B-0ea5e9?style=flat-square" alt="Platform Windows 10+" />
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-Apache--2.0-146c2e?style=flat-square" alt="License Apache-2.0" /></a>
</p>

<p>
  <a href="https://github.com/Summe-rsnow/Baozi/releases">下载 Release</a> ·
  <a href="https://github.com/Summe-rsnow/Bento#-家族工具集">Bento 家族工具集</a>
</p>

</div>

---

## ✨ 核心功能

- **账号切换**：自动识别本地 Steam 账号与头像缓存，支持响应式动态宽度竖版卡片、拖拽排序、备注与启动参数配置、在线状态选择及一键免密切号重启。
- **网络加速**：支持 **Hosts 代理（默认）** 与 **免管理员系统代理** 双模式，内置 HTTP/1.1 TLS Keep-Alive 连接池、多边缘节点冷却轮换、HTML-only 注入过滤、Steam 常用服务分组、本地 Root CA 与异常退出残留自清理。
- **扩展 · 脚本与挂卡**：精简侧栏将「脚本」与「挂卡」合并至「扩展」双标签页（挂卡运行指示挂在菜单项）：
  - **脚本配置**：代理响应自动注入油猴兼容 `.user.js` 脚本与隔离 `GM_*` 垫片；内置只读 Steam 常用增强预设（可预览/复制），支持自定义新建、导入与在线编辑。
  - **自动挂卡**：零外部运行时依赖，通过本地 `steamclient64.dll` IPC 模拟挂卡，支持 `steam://` 一键主动会话同步与手动粘贴 Cookie、精准单游戏徽章复查与掉卡结算（Drop Flush）、智能/单挂/多开策略与挂卡结束掉卡总结。
- **原生桌面体验**：统一 48px 标题栏、贴边滚动容器、可视化快捷键录制/解绑、鼠标侧键返回、浅色 / 深色 / 跟随系统主题、静默开机自启、关闭最小化到托盘、窗口记忆、退出自动还原代理/Hosts 与 GitHub Releases 更新检测。

---

## 🚀 快速开始

### 下载安装

前往 [GitHub Releases](https://github.com/Summe-rsnow/Baozi/releases) 下载 Windows 安装包（`.exe`）或便携包（`.zip`）。

### 从源码运行

需要 [Rust](https://www.rust-lang.org/tools/install)（Edition 2024）与 [NSH CLI](https://nsh.dev/docs/installation)：

```bash
nsh run                        # 运行开发版
nsh check && nsh test          # 检查与测试
nsh package --target windows   # 打包 Windows 发行版
```

---

## 📄 开源协议

[Apache License 2.0](LICENSE) · 属于 [Bento 家族工具集](https://github.com/Summe-rsnow/Bento#-家族工具集)
