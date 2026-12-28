# RustDeskRev 客户端更新

## 用户体验

Windows、Linux 和 Android 默认在启动时检查更新。检查开关沿用本机设置。Windows 已安装版另有“自动更新”开关，默认关闭，保留已有选择。自动更新由已安装的后台服务执行，启动约 30 秒后首次检查，随后通常每天一次。更新前会检查远程会话。手动更新时请先保存工作并结束会话。

- Windows 已安装版在首页显示版本、更新按钮和更新日志。Setup 和 MSI 分别更新，保留各自安装方式。EXE 使用 RustDesk 的安装界面和更新流程，MSI 使用 Windows Installer。
- Windows 便携版、Linux 和 Android 通过提示打开版本下载页。用户选择对应的安装包并完成安装。下载页提供 SHA-256。Android 覆盖安装需要沿用原 APK 签名并递增 versionCode。
- 现有 1.0.0 首次升级需手动安装同渠道的新版。已经迁移的设备使用常规安装包。

## 构建与签名

应用版本以 PRODUCT_VERSION 为准，与 Flutter 的版本名一致。每次发版同时递增 Flutter 构建号。通信协议保留上游版本。稳定版号为三段十进制数，每段为 0 至 999。

在 Windows 发布机使用 Python 3.11 或更高版本、cryptography 和 pywin32。首次创建独立发布渠道时运行 `python tools/release/rev_feed.py init` 一次，将输出的公钥写入客户端的 `src/update_metadata/rev.pub` 与 API 的 `http/controller/updates/rev.pub`，再构建。已有发布渠道沿用原公钥。私钥由当前用户的 Windows DPAPI 保护，保存在 `%LOCALAPPDATA%\RustDeskRev-Release\update-v1.dpapi`，需妥善保存发布机和用户配置的可恢复备份。更换密钥要提前安排现有客户端的信任迁移。

将本次常规 Setup、MSI、便携 ZIP、DEB、RPM、AppImage 和签名 APK 集中到同一目录，核查来源、包内版本及签名。由可信构建过程提供对应的 SHA256SUMS。写好纯文本更新日志，最多 8192 字节。从客户端根目录运行以下命令，输出目录应为新目录。

```powershell
python tools/release/rev_feed.py build dist/1.0.6 feed/1.0.6 --notes changes.txt
$env:REV_VERIFY_FEED = (Resolve-Path feed/1.0.6/latest.json).Path
cargo test --locked --release --lib --features flutter,hwcodec,vram verify_release_before_publishing -- --ignored
```

发布工具先复核各安装包摘要和 Setup 文件版本，再对含版本、下载地址、大小、摘要和更新日志的清单签名。私钥单独保管。仅将验证完成的目录交给 API。服务器配置见 API 仓库 `deploy/UPDATES.zh-CN.md`。

## 升级验证

1.0.6 起使用常规安装包，停止分发 Windows 和 Linux 迁移工具。已有 EXE 设备继续用 EXE，已有 MSI 设备继续用 MSI。旧版备份按对应版本的说明保存。新版没有独立恢复助手和自定义回滚命令。更新前保留独立的访问方式和设备备份。

- 分别检查手动安装、覆盖、应用内更新、后台更新、卸载和开关服务。对照更新前后的安装路径、设备身份、配置及服务状态。
- EXE 更新应覆盖普通用户、管理员和 SYSTEM 启动情形。核实服务注册、被控端连接、首帧和输入，并在桌面验证通知区或折叠区的实际图标和菜单交互。单独记录界面进程与图标的结果。
- MSI 安装使用上游 WiX 动作。静默后台更新沿用上游 /qn LAUNCH_TRAY_APP=N，需单独验证下次打开客户端时的托盘显示。
- Linux 使用同一包管理器升级，核实 systemd 的启停和卸载行为。AppImage 更换文件即可。
