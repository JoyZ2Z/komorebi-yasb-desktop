# Komorebi + YASB 桌面配置

这套配置复现 2026 年 12 月 12 日验证过的 Windows 11 x64 桌面。工作区 I 默认双列 Scrolling，其他工作区默认 Vertical Stack。Cosmic 风格顶栏用连起来的浅色高亮标记当前视口，并在应用全屏时自动避让。托盘的「更多」默认折叠。包含同区与跨区 Alt+Tab、三指横纵跟手、纵滑入场透明度、边缘拖动实时调整和 Scrolling 列宽恢复。

## 安装

在 Windows 11 x64 上安装 Git，克隆仓库后从普通桌面账户运行安装程序。

```powershell
git clone https://github.com/JoyZ2Z/komorebi-yasb-desktop.git
cd komorebi-yasb-desktop
.\setup.cmd
```

安装位置默认为 `%LOCALAPPDATA%\KomoDesk`。首次运行需要联网，并可能出现 Visual Studio Build Tools 的 UAC 提示。安装脚本用 Rust 1.96.0 构建 Komorebi 及三个辅助程序，从官方发行包取得 whkd 0.2.10，再用 Python 3.15 构建固定的 YASB 3.0.0 Dev。下载和构建缓存放在同级的 `KomoDesk-build-cache`，便于重试。`Komorebi DWM` 登录任务直接调用 `KomorebiStartup.exe`。它在桌面就绪后静默启动 Komorebi、whkd 和触控板桥，正常冷启动由 C# 直接拉起，PowerShell 7 用于恢复、重载快捷键及合并写入模式偏好。`YASB Reborn` 独立启动并连接 Komorebi。

如果有旧快照中的官方 YASB 安装包，可以跳过 YASB 的源码构建。脚本会校验它是已验证的原包。

```powershell
.\setup.cmd -YasbMsi 'E:\Backup\yasb-dev-x64.msi'
```

已安装的固定应用会在本机重新创建快捷方式。One Commander、VS Code 和 Codex 需要单独安装。便携版 LX Music 可用 `-LxMusicExe 'D:\Apps\lx-music-desktop.exe'` 让媒体栏右键重新打开播放源。三指跟手需要 Windows Precision Touchpad。如果登录当前会话时 Windows 仍响应之前的原生滑动设置，注销再登录一次。

## 常用操作

| 操作 | 快捷键或手势 |
| --- | --- |
| 左右查看 Scrolling 列 | 三指横滑或 Alt+Ctrl+方向键 |
| 上下切换工作区 | 三指纵滑，或 Alt+数字键直达 |
| 聚焦相邻窗口 | Alt+W/A/S/D |
| 移动窗口或 Scrolling 列 | Alt+Shift+W/A/S/D |
| 切换并记住应用的平铺或浮动 | Alt+T |
| 临时切换平铺或浮动 | Alt+Shift+T |
| 切换工作区新开窗口的浮动模式 | Alt+Ctrl+T |
| 最近空工作区 | Alt+N |
| 移动窗口到最近的空工作区 | Alt+Shift+N |
| 检查完整快捷键 | [whkdrc](templates/komorebi/whkdrc) |

横纵三指手势由触控板桥交给 Komorebi，使用原生窗口移动和 DWM 合成。Alt+Tab 选中同一 Scrolling 工作区的屏外窗口时，视口会滑过去。选中其他工作区的窗口时，会进入它原来的工作区并聚焦对应窗口。安装程序恢复已验证的 Windows 高级手势映射，三指的四个原生滑动方向设为无，交由 Komorebi 处理。

## 检查与恢复

- `.\setup.cmd -PrepareOnly -Root C:\Temp\KomoDesk-preview` 生成配置和本机快捷方式。这个模式不运行程序，也不注册登录任务。
- `.\setup.cmd -BuildOnly -Root C:\Temp\KomoDesk-build` 另构建并封装程序，供隔离验证。
- 默认安装会创建 `Komorebi DWM` 和 `YASB Reborn` 两项登录任务。使用 `-NoStart` 可以延迟到下次登录再启动。已有同名任务时，先迁移或卸下旧桌面。
- 检查 Komorebi、whkd 和触控板连接，运行 `pwsh -NoProfile -File "$env:LOCALAPPDATA\KomoDesk\runtime\WorkspacePanTrial.ps1" -Mode Health`。启动器日志为 `logs/task-launcher.log`，桌面集成日志在 `profiles/yasb`。
- 重装系统或换电脑时，从 GitHub 克隆 `main` 后运行 `setup.cmd`，即可重建新版启动器及完整配置。升级前备份 `profiles`，其中可能包含后来写入的浮动偏好。Git 标签保留历史版本。
- 已完成安装时，可用 `pwsh -ExecutionPolicy Bypass -File .\Restore-Startup.ps1` 恢复两项登录任务和安装时的触控板映射。自定义安装目录时加 `-Root`。用 `-NoStart` 将首次启动留到下一次登录。
- `.\setup.cmd -Root C:\Temp\KomoDesk-other` 可指定安装位置。安装程序要求新目录，以避免覆盖现有设置。登录任务指向安装目录，所以搬移目录后需要重新安装。
- 移除本仓库安装的登录任务并恢复安装前的触控板设置，运行 `pwsh -ExecutionPolicy Bypass -File .\Remove-Startup.ps1`。该脚本保留安装目录。

公开仓库包含可移植配置、修改过的 Komorebi 源码和启动器源码。安装程序从固定提交构建 YASB，或使用自行保存的同版本官方 MSI。两种方式都加载同一套视口和托盘补丁。原生软件及字体各自适用上游许可。

- [Komorebi 上游基线 72aa4c97](https://github.com/LGUG2Z/komorebi/tree/72aa4c97ade72b802a008bdba4bf59cca04df665) · [随源码保留的许可](vendor/komorebi/LICENSE.md)
- [YASB 固定提交 6c57d5f0](https://github.com/amnweb/yasb/tree/6c57d5f04035bdf2ca7da714ce5ff43fac276882) · [YASB 许可](THIRD_PARTY/YASB-LICENSE.txt)
- [whkd v0.2.10](https://github.com/LGUG2Z/whkd/releases/tag/v0.2.10) · [Nerd Fonts v3.5.1](https://github.com/ryanoasis/nerd-fonts/releases/tag/v3.5.1) · [Python 3.15.0 NuGet 包](https://www.nuget.org/packages/python/3.15.0)

## 稳定性和验证

- 正常登录使用事件等待。启动器、触控板桥、快捷键和窗口管理器分别保持一个实例。两项启动任务优先级为 4。额外应用只会从本机已有的快捷方式启动，仓库不分发用户的快捷方式。
- 标准布局使用 runtime/bin 和 profiles。旧版分目录桌面可以用同一份 KomorebiStartup.cs 加编译选项 /define:LEGACY_LAYOUT，沿用其原有任务、工具路径和恢复脚本。普通安装不要启用该选项。
- 便携版程序可传入 -OneCommanderExe、-CodexExe 和 -LxMusicExe。未识别的可选应用会给出警告。Alt+T 使用配置旁的 save-komorebi-window-modes.ps1 批量保存，Alt+Shift+T 仍然是临时切换。
- 安装及恢复会先检查必要文件。正常启动后检查进程、管理器状态、手势桥及 YASB 首个有效监视器快照。-NoStart 只配置，延后运行验证。-PrepareOnly 可在新目录预览配置，不会注册登录任务。
- 在仓库根目录运行 Python 3.15 的 `python -I -B tests/test_feed.py` 和 Node.js 的 `node tests/stack-actions.cjs` 可离线回放状态及模拟焦点切换。两者只用于开发测试。用 PowerShell 7 运行 `./tests/Test-Portable.ps1 -Root <隔离目录>` 可检查已准备的配置及缺件拦截，成品目录加 `-Built`。
- Rust 源码在 vendor/komorebi，使用 Rust 1.96 MSVC 和 Cargo.lock。窗口管理集成测试可能操作桌面，应在专用 Windows 测试会话中执行。发布前验证普通切焦点、快速三指往返、取消、跨区 Alt+Tab、单列拆分、Stack、全屏恢复及 YASB 断开重连。
