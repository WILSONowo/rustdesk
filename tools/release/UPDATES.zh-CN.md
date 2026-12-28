# RustDeskRev 客户端更新

## 用户体验

Windows、Linux 和 Android 默认在启动时检查更新。检查开关沿用本机设置。Windows 已安装版另有“自动更新”开关，默认关闭，保留已有选择。自动更新由已安装的后台服务执行，启动约 30 秒后首次检查，随后通常每天一次。更新前会检查远程会话。手动更新时请先保存工作并结束会话。

- Windows 已安装版在首页显示版本、更新按钮和更新日志。Setup 和 MSI 分别更新，保留各自安装方式。Setup 使用原安装目录、服务状态和回滚记录。
- Windows 便携版、Linux 和 Android 通过提示打开版本下载页。用户选择对应的安装包并完成安装。下载页提供 SHA-256。Android 覆盖安装需要沿用原 APK 签名并递增 versionCode。
- 现有 1.0.0 首次升级需手动安装同渠道的新版。已经迁移的设备使用常规安装包。

## 构建与签名

应用版本以 PRODUCT_VERSION 为准，与 Flutter 的版本名一致。每次发版同时递增 Flutter 构建号。通信协议保留上游版本。稳定版号为三段十进制数，每段为 0 至 999。

在 Windows 发布机使用 Python 3.11 或更高版本、cryptography 和 pywin32。首次创建独立发布渠道时运行 `python tools/release/rev_feed.py init` 一次，将输出的公钥写入客户端的 `src/update_metadata/rev.pub` 与 API 的 `http/controller/updates/rev.pub`，再构建。已有发布渠道沿用原公钥。私钥由当前用户的 Windows DPAPI 保护，保存在 `%LOCALAPPDATA%\RustDeskRev-Release\update-v1.dpapi`，需妥善保存发布机和用户配置的可恢复备份。更换密钥要提前安排现有客户端的信任迁移。

将本次常规 Setup、MSI、便携 ZIP、DEB、RPM、AppImage 和签名 APK 集中到同一目录，核查来源、包内版本及签名。由可信构建过程提供对应的 SHA256SUMS。写好纯文本更新日志，最多 8192 字节。从客户端根目录运行以下命令，输出目录应为新目录。

```powershell
python tools/release/rev_feed.py build dist/1.0.5 feed/1.0.5 --notes changes.txt
$env:REV_VERIFY_FEED = (Resolve-Path feed/1.0.5/latest.json).Path
cargo test --locked --release --lib --features flutter,hwcodec,vram verify_release_before_publishing -- --ignored
```

发布工具先复核各安装包摘要和 Setup 文件版本，再对含版本、下载地址、大小、摘要和更新日志的清单签名。一次性迁移程序与私钥均留在更新目录之外。仅将验证完成的目录交给 API。服务器配置见 API 仓库 `deploy/UPDATES.zh-CN.md`。

## 验证与恢复

在隔离环境中用旧一版的可查新客户端分别检查手动和自动流程。测试活动会话、下载取消、同版、降级、损坏文件、错误签名及网络中断。确认配置、路径、服务状态与回滚记录。遇到异常先暂停分发。Setup 可使用执行该次更新的安装包在管理员终端运行 `RustDeskRev-Setup.exe --rollback`。MSI 由 Windows Installer 管理。已升级客户端如需回退，请按相应安装方式恢复。

## Windows EXE 快捷方式与回滚目录（1.0.3）

本节只适用于历史 Go Setup 与一次性 Migration。已分发的 1.0.2 安装包仍按原路径查找备份。

- 已有快捷方式沿用原文件。安装器将新建、停用和回滚时移出的链接存放在系统 Program Files 下的 RustDeskRev Recovery 目录中，按 links-安装事务编号分组。公共快捷方式需要与恢复目录在同一卷，无法安全移动时停止操作。安装目录可在另一块盘上，程序临时目录和回滚目录位于安装目录父级下的 .RustDeskRev-Recovery。
- 升级成功后，只归档已完成记录中可验证的旧链接。安装账户、安装目录、正式链接位置、24 位小写十六进制编号、目标、参数和原摘要均需吻合。已手工移走的残留跳过。安装器保留自定义文件和无凭据的历史项，旧程序目录由管理员单独管理。
- 历史链接归入 RustDeskRev Recovery 下的 history-安装事务编号，文件名为安装记录 Changes 数组的从零开始的索引，补齐至少三位数字并加 .saved。保留对应的 .complete 记录，其中 Saved 和 Prior 是原路径和目录校验值。普通回滚使用对应安装包的 --rollback。若要恢复手工归档前的旧安装器状态，先核验原记录和归档清单，恢复记录引用的文件和目录到原路径，遇到冲突停止。保持独立访问方式，避免依赖待恢复的远控会话。

## 1.0.5 原生安装修订版

升级前保留独立管理员通道，备份安装程序、配置和恢复记录。Setup 与 MSI 分开测试。不要跨安装方式覆盖。使用执行本次更新的原生安装器，在管理员终端运行 RustDeskRev-Setup.exe --rollback。操作会关闭客户端，恢复最近一次原生更新前的程序和登记信息。MSI 安装失败依赖 Windows Installer 事务回滚。主动退版需使用事先验证的虚拟机快照或系统备份，禁止直接降级覆盖。

查看受限恢复目录下的 .health 记录。registered 表示本机探针连续确认注册，waiting-registration 表示本地被控已启动、等待网络注册，ipc-unavailable 表示未确认本机被控服务。desktop-incomplete 提示原桌面未完全恢复。需独立验证远端连接、显示与输入，确认后才可用于无人值守批量更新。


### 如何选择安装包

- 从原版 1.4.x 或 1.5.x 的 Windows x64 EXE 首次切换，使用 RustDeskRev-Migration.exe。已登记 Rev 时迁移工具拒绝覆盖。
- 首次安装或更新已有 Rev EXE 时，双击 RustDeskRev-Setup.exe，确认 UAC 后使用原生安装页。首次安装选择受保护的父目录，使用单独的 RustDeskRev 子目录。已有安装沿用原路径和快捷方式。输入 --silent-install 走原生静默安装。便携 ZIP 仅用于便携运行。
- 查新服务保留原文件名。后台服务与已授权的更新进程使用 --update。不得绕过签名和下载摘要检查。--verify 只在临时目录解包并执行无配置、无网络的启动探针。--verify --update 可检查临时文件名和参数解析。
- 同版本保持原状。先前的 Go Setup 仅用于匹配历史记录的恢复。保留相应原包。新包使用 RustDeskRev Recovery 下独立的 native-pending.json、native-latest.json 和按事务编号保存的记录。旧程序留在安装目录同卷的 .RustDeskRev-Recovery。保留整个目录与状态记录，勿上传。
- 复制失败、校验失败或持续失联时，安装器尝试恢复。意外关闭或断电后若仍有待恢复事务，先用该版本原生包执行 --rollback，检查 .health，再决定是否继续。恢复前若程序或备份发生变化，先核对保留的各份副本。首装没有旧版本可回滚。
- 已有设备采用非标准路径、服务参数、权限或登记信息时可能需要人工核对。不要用迁移程序修复已安装的 Rev。无人值守设备等待专用环境验收完成后再推广。
- 1.0.5 原生 EXE 更新完成后仅保留最近一次有效的程序回滚副本。服务仍在等待注册时暂缓清理。仅清理同一安装目录下有完成记录、校验一致的旧程序副本。迁移备份、配置和异常副本保留。
