# Komorebi + YASB 桌面配置

这套配置复现 2026 年 12 月 11 日验证过的 Windows 11 x64 桌面。工作区 I 默认双列 Scrolling，其他工作区默认 Vertical Stack。保留 Cosmic 风格顶栏、Komorebi pill、按窗口状态显示的任务栏、应用快捷入口、硬件监控、托盘、媒体和快捷设置。

## 安装

在 Windows 11 x64 上安装 Git，克隆仓库后从普通桌面账户运行安装程序。

```powershell
git clone https://github.com/JoyZ2Z/komorebi-yasb-desktop.git
cd komorebi-yasb-desktop
.\setup.cmd
```

安装位置默认为 `%LOCALAPPDATA%\KomoDesk`。首次运行需要联网，并可能出现 Visual Studio Build Tools 的 UAC 提示。安装脚本用 Rust 1.96.0 构建 Komorebi 及三个辅助程序，从官方发行包取得 whkd 0.2.10，再用 Python 3.15 构建固定的 YASB 3.0.0 Dev。下载和构建缓存放在同级的 `KomoDesk-build-cache`，便于重试。装好后 Komorebi、whkd、触控板桥和 YASB 会通过两项登录任务启动。

如果有旧快照中的官方 YASB 安装包，可以跳过 YASB 的源码构建。脚本会校验它是已验证的原包。

```powershell
.\setup.cmd -YasbMsi 'E:\Backup\yasb-dev-x64.msi'
```

已安装的固定应用会在本机重新创建快捷方式。One Commander、VS Code 和 Codex 需要单独安装。便携版 LX Music 可用 `-LxMusicExe 'D:\Apps\lx-music-desktop.exe'` 让媒体栏右键重新打开播放源。四指手势需要 Windows Precision Touchpad，首次安装后如果 Windows 仍处理四指滑动，注销再登录一次。

## 常用操作

| 操作 | 快捷键或手势 |
| --- | --- |
| 左右查看 Scrolling 列 | 四指横滑或 Alt+Ctrl+方向键 |
| 上下切换工作区 | 四指纵滑，或 Alt+数字键直达 |
| 聚焦相邻窗口 | Alt+W/A/S/D |
| 移动窗口或 Scrolling 列 | Alt+Shift+W/A/S/D |
| 切换并记住应用的平铺或浮动 | Alt+T |
| 临时切换平铺或浮动 | Alt+Shift+T |
| 切换工作区新开窗口的浮动模式 | Alt+Ctrl+T |
| 最近空工作区 | Alt+N |
| 移动窗口到最近的空工作区 | Alt+Shift+N |
| 检查完整快捷键 | [whkdrc](templates/komorebi/whkdrc) |

横纵四指手势由触控板桥直接交给 Komorebi，使用原生窗口移动和 DWM 合成。使用 Alt+Tab 选中其他工作区的窗口时，会先切换到窗口原来的工作区。系统自己的四指滑动映射会为触控板桥让出。

## 检查与恢复

- `.\setup.cmd -PrepareOnly -Root C:\Temp\KomoDesk-preview` 生成配置和本机快捷方式。这个模式不运行程序，也不注册登录任务。
- `.\setup.cmd -BuildOnly -Root C:\Temp\KomoDesk-build` 另构建并封装程序，供隔离验证。
- 默认安装会创建 `Komorebi DWM` 和 `YASB Reborn` 两项登录任务。使用 `-NoStart` 可以延迟到下次登录再启动。已有同名任务时，先迁移或卸下旧桌面。
- 检查 Komorebi、whkd 和触控板连接，运行 `pwsh -NoProfile -File "$env:LOCALAPPDATA\KomoDesk\runtime\WorkspacePanTrial.ps1" -Mode Health`。运行日志和启动错误在安装目录的 `logs` 和 `profiles/yasb`。
- 恢复这份已验证快照时，在新克隆的仓库里运行 `git switch --detach desktop-2026-12-11`，再执行安装。升级前保留旧安装目录及任务备份。恢复时优先备份 `profiles`，其中可能包含后来写入的浮动偏好。
- `.\setup.cmd -Root C:\Temp\KomoDesk-other` 可指定安装位置。安装程序要求新目录，以避免覆盖现有设置。登录任务指向安装目录，所以搬移目录后需要重新安装。
- 移除本仓库安装的登录任务并恢复安装前的系统四指滑动值，运行 `pwsh -ExecutionPolicy Bypass -File .\Remove-Startup.ps1`。该脚本保留安装目录。

公开仓库不包含用户数据、任务计划 XML、桌面历史、快捷方式二进制、下载记录或编译产物。原生软件及字体各自适用上游许可。Komorebi 只包含修改后的源码。YASB 从固定提交本机构建，也可使用自行保存的同版本官方 MSI。

- [Komorebi 上游基线 72aa4c97](https://github.com/LGUG2Z/komorebi/tree/72aa4c97ade72b802a008bdba4bf59cca04df665) · [随源码保留的许可](vendor/komorebi/LICENSE.md)
- [YASB 固定提交 6c57d5f0](https://github.com/amnweb/yasb/tree/6c57d5f04035bdf2ca7da714ce5ff43fac276882) · [YASB 许可](THIRD_PARTY/YASB-LICENSE.txt)
- [whkd v0.2.10](https://github.com/LGUG2Z/whkd/releases/tag/v0.2.10) · [Nerd Fonts v3.5.1](https://github.com/ryanoasis/nerd-fonts/releases/tag/v3.5.1) · [Python 3.15.0 NuGet 包](https://www.nuget.org/packages/python/3.15.0)
