### 更新内容

- **GPUI 原生界面**：以 Rust 原生渲染替换 WebView2，常驻内存由约 396 MB 降至约 81 MB，单进程运行
- **完整加速能力**：Hosts / 系统代理 / PAC / 仅代理四种模式，证书安装与信任、IP 池、访问与运行日志、社区 GitHub Hosts 源
- **macOS 原生支持**：Hosts 模式经一次性授权的特权 helper 回环代绑 443 并写入 /etc/hosts，系统代理 / PAC 免提权直接可用
- **自研自动更新**：与 Tauri 0.6.0 共用同一 `latest.json` 与 minisign 私钥，存量用户可经应用内更新静默升级
- **安装契约延续**：沿用 `%LOCALAPPDATA%\Watt Toolkit` 安装目录与 `%APPDATA%\net.steampp.watttoolkit` 数据目录，升级保留设置、证书、IP 池与勾选的加速项目
- **本版修复**：跨页设置互相覆盖、加速勾选并发乱序、系统代理端口回落 0 时清理遗漏、单实例兜底、托盘多语言等 12 项问题；修复 Windows「停止加速后死代理残留」（代理写入改用 WinINET per-connection API 原子同步权威二进制）；托盘菜单文案随语言切换即时重建
