## 1.1.3 起的正式发布

在干净的客户端 Release 附件目录生成 SHA256SUMS，再运行 rev_feed.py build。工具将同一份签名 latest.json 写入分发和附件目录，更新 SHA256SUMS。正式 rev-X.Y.Z 发布前核对草稿中的清单、七包、源码、许可及校验表，公开后设为 latest。不要替换同版本资产。客户端继续使用 v1 签名及原有站点路径。

# RustDeskRev 客户端更新

## 用户体验

Windows、Linux 和 Android 默认在启动时检查更新。检查开关沿用本机设置。Windows 已安装版另有“自动更新”开关，默认关闭，保留已有选择。自动更新由已安装的后台服务执行，启动约 30 秒后首次检查，随后通常每天一次。更新前会检查远程会话。手动更新时请先保存工作并结束会话。

- Windows 已安装版在首页显示版本、更新按钮和更新日志。Setup 和 MSI 分别更新，保留各自安装方式。EXE 使用 RustDesk 的安装界面和更新流程，MSI 使用 Windows Installer。
- Windows 便携版通过提示打开版本下载页，下载 ZIP 后解压使用。
- Linux 首页显示新版提示，点击“下载”打开版本下载页。DEB 和 RPM 用户选择与当前安装方式相同的包，通过系统包管理器升级。AppImage 用户下载新版后替换原文件并保留执行权限。
- Android 在远程 ID 输入框上方显示“下载新版本”。点击后打开版本下载页，下载 ARM64 APK 并在系统安装界面确认覆盖安装。
- 现有 1.0.0 首次升级需手动安装同渠道的新版。已经迁移的设备使用常规安装包。

Linux 和 Android 沿用上游 RustDesk 1.5.5 的[桌面下载入口](https://github.com/rustdesk/rustdesk/blob/1.5.5/flutter/lib/desktop/pages/desktop_home_page.dart#L442-L468)和[移动端下载入口](https://github.com/rustdesk/rustdesk/blob/1.5.5/flutter/lib/mobile/pages/connection_page.dart#L121-L150)。Rev 校验自建更新源的签名清单，打开对应版本的下载页。页面提供各包的 SHA-256。

## 三平台功能同步

每项改进在设计时同时评估 Windows x64、Linux x64 和 Android ARM64 的控制端与被控端。共用逻辑优先在共享层实现，分别检查桌面和手机的入口、默认值、权限与功能效果。平台特有的功能写明适用范围和原因。

按平台记录功能变化、安装包验证和实机结果。跨端功能列出实际测试的控制端与被控端组合，尚未验证的部分单独标明。发布说明按用户可感知的改动编写，共用改动写一次并标出适用平台。

## 构建与签名

应用版本以 PRODUCT_VERSION 为准，与 Flutter 的版本名一致。每次发版同时递增 Flutter 构建号。通信协议保留上游版本。稳定版号为三段十进制数，每段为 0 至 999。

在 Windows 发布机使用 Python 3.11 或更高版本、cryptography 和 pywin32。首次创建独立发布渠道时运行 `python tools/release/rev_feed.py init` 一次，将输出的公钥写入客户端的 `src/update_metadata/rev.pub` 与 API 的 `http/controller/updates/rev.pub`，再构建。已有发布渠道沿用原公钥。私钥由当前用户的 Windows DPAPI 保护，保存在 `%LOCALAPPDATA%\RustDeskRev-Release\update-v1.dpapi`，需妥善保存发布机和用户配置的可恢复备份。更换密钥要提前安排现有客户端的信任迁移。

将本次常规 Setup、MSI、便携 ZIP、DEB、RPM、AppImage 和签名 APK 集中到同一目录，核查来源、包内版本及签名。由可信构建过程提供对应的 SHA256SUMS。写好纯文本更新日志，最多 8192 字节。从客户端根目录运行以下命令，输出目录应为新目录。

```powershell
python tools/release/rev_feed.py build dist/1.1.3 feed/1.1.3 --notes changes.txt
$env:REV_VERIFY_FEED = (Resolve-Path feed/1.1.3/latest.json).Path
cargo test --locked --release --lib --features flutter,hwcodec,vram verify_release_before_publishing -- --ignored
```

发布工具先复核各安装包摘要和 Setup 文件版本，再对含版本、下载地址、大小、摘要和更新日志的清单签名。私钥单独保管。将签名清单与七个安装包一起上传至正式发布页。分发服务验证全部附件后切换版本。服务器配置见 API 仓库 `deploy/UPDATES.zh-CN.md`。

## 升级验证

1.0.6 起使用常规安装包，停止分发 Windows 和 Linux 迁移工具。已有 EXE 设备继续用 EXE，已有 MSI 设备继续用 MSI。旧版备份按对应版本的说明保存。新版没有独立恢复助手和自定义回滚命令。更新前保留独立的访问方式和设备备份。

- 分别检查手动安装、覆盖、应用内更新、后台更新、卸载和开关服务。对照更新前后的安装路径、设备身份、配置及服务状态。
- EXE 更新应覆盖普通用户、管理员和 SYSTEM 启动情形。核实服务注册、被控端连接、首帧和输入，并在桌面验证通知区或折叠区的实际图标和菜单交互。单独记录界面进程与图标的结果。
- MSI 安装使用上游 WiX 动作。静默后台更新沿用上游 /qn LAUNCH_TRAY_APP=N，需单独验证下次打开客户端时的托盘显示。
- 三端分别检查启动查新开关，用上一版验证新版提示和下载入口，用当前版确认同版本不提示。核对签名清单、下载页的七个链接与安装包摘要。
- Linux 分别验证 DEB、RPM 的包名、版本顺序、覆盖升级和 systemd 服务状态。AppImage 验证替换后启动及配置保留。查新使用 AppImage 条目确认 Linux 版本可用，API 同时要求 DEB、RPM 和 AppImage 齐全。
- Android 核实新旧 APK 的包名和签名证书一致、versionCode 递增。在设备上从提示打开下载页，确认覆盖安装后身份、服务器配置与已有设置保留，再检查控制与被控功能。
