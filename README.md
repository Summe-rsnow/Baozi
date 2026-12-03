<div align="center">

<img src="assets/logo.svg" alt="Baozi Logo" width="104" />

# Baozi

**轻量、原生的 Steam 加速、脚本注入、账号切换与自动挂卡工具**

基于 **Rust + [NSH](https://github.com/longbridge/nsh) + [Bento](https://github.com/Summe-rsnow/Bento)** 构建，纯原生渲染，无 JavaScript 运行时开销。

<p>
  <a href="https://github.com/Summe-rsnow/Baozi/releases"><img src="https://img.shields.io/github/v/release/Summe-rsnow/Baozi?style=flat-square&label=Release&color=10b981" alt="Latest Release" /></a>
  <img src="https://img.shields.io/badge/Rust-2024-orange?style=flat-square&logo=rust" alt="Rust 2024" />
  <img src="https://img.shields.io/badge/Platform-Windows-0ea5e9?style=flat-square" alt="Platform Windows" />
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-Apache--2.0-146c2e?style=flat-square" alt="License Apache-2.0" /></a>
</p>

<p>
  <a href="https://github.com/Summe-rsnow/Baozi/releases">下载 Release</a> ·
  <a href="https://github.com/Summe-rsnow/Bento#-家族工具集">Bento 家族工具集</a>
</p>

</div>

---

## ✨ 核心功能

- **账号切换**：自动识别本地 Steam 账号与头像缓存，支持卡片拖拽排序、备注与启动参数配置、在线状态选择及一键免密切号重启。
- **网络加速**：支持 **Hosts + 本地 443 反代（默认）** 与 **免管理员系统代理** 双模式，内置 Steam 常用服务分组、本地 Root CA 与异常退出残留自清理。
- **脚本配置**：代理响应自动注入油猴兼容 `.user.js` 脚本与隔离 `GM_*` 垫片；内置只读 Steam 常用增强预设（可预览/复制），支持自定义新建、导入与在线编辑。
- **自动挂卡**：零外部运行时依赖，通过本地 `steamclient64.dll` IPC 模拟挂卡，自动扫描徽章掉卡进度、支持智能/单挂/多开策略与挂卡结束掉卡总结。
- **原生桌面体验**：浅色 / 深色 / 跟随系统主题、静默开机自启、关闭最小化到托盘、窗口记忆、退出自动还原代理/Hosts 与 GitHub Releases 更新检测。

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
