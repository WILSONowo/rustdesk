# RustDeskRev

RustDeskRev 是基于 RustDesk 的远程桌面客户端，提供 Windows x64、Linux x64 和 Android ARM64 版本。

[1.0.9 直连与画面节奏](docs/multipath/1.0.9-release.zh-CN.md) · [1.0.8 选路与游戏兼容](docs/multipath/1.0.8-release.zh-CN.md) · [1.0.7 画质与连接诊断](docs/multipath/1.0.7-release.zh-CN.md) · [1.0.6 安装与更新](docs/multipath/1.0.6-release.zh-CN.md) · [1.0.5 游戏串流与验收](docs/multipath/MP6.2.zh-CN.md) · [1.0.4 采集与编码改进](docs/multipath/MP6.1.zh-CN.md)

## 开始使用

1. 选择对应平台的安装包。Windows 新装可使用 Setup，升级时关闭会话并沿用原安装方式。
2. 在两端的网络设置中导入同一组 ID 服务器、中继和公钥。可选填 API 地址使用账号和通讯录。没有内置的默认 ID 服务器。
3. 两端显示就绪后，用设备 ID 发起连接。首次连接尝试直连，网络变化时可切换线路，直连不可用时回退中继。

默认允许自适应线路、TCP 打洞、UDP 打洞、IPv6 P2P、QUIC 中继和备用连接。WebRTC P2P 需手动开启。具体路径受网络和服务端能力影响。

1.0.0 用户请按原安装方式手动升级一次。后续版本可在客户端检查更新，Windows 安装版可开启自动更新。详见[客户端更新](tools/release/UPDATES.zh-CN.md)。

## 诊断与改进

配置引导链接与诊断服务使用项目维护者的站点。即使更换自己的 ID 服务器或账号 API，诊断目的地也不会随之改变。首次提示默认勾选，确认允许后才发送。可以在设置中关闭并丢弃待上传数据。

上传内容包括版本、平台、连接阶段、线路变化、帧耗时和错误类别，不上传屏幕内容、密码或原始日志。接收端及网络代理仍能看到请求来源 IP。详见[上传实现](src/diagnostics/upload.rs)和[配置引导](flutter/lib/common/widgets/server_setup_link.dart)。

## 构建

克隆时使用 `git clone --recurse-submodules --branch rev https://github.com/WILSONowo/rustdesk.git`。在仓库根目录执行 `sha256sum -c BRIDGES.sha256` 核对四份随仓库提供的原生桥接文件。使用 Rust 1.90.0、Flutter 3.24.5 和锁定的依赖。不要替换子模块指针。

参阅[各平台构建步骤](docs/multipath/BUILD.zh-CN.md)、[许可原文](LICENCE)和[上游说明](README.upstream.md)。源码基于 [RustDesk](https://github.com/rustdesk/rustdesk)，配套使用 [Rev 服务端](https://github.com/WILSONowo/rustdesk-server/tree/rev)。

## 连接与诊断

Windows、Linux 和 Android 默认允许在符合条件的物理网络上尝试 ID 连接，可能绕过系统代理并向对端暴露公网地址。可在设置中关闭后重连。手动 IP 连接沿用系统路由。已授权的 ID 直连可保留 TCP 控制并协商视频通道。可在诊断与改进中关闭质量统计上传。

## 游戏串流

在连接工具栏的画质菜单中选择“游戏模式”，客户端会记住当前设备的偏好并自动协商。旧版设置过码率上限的设备可恢复自动调节。连接质量面板显示协商状态、目标帧率和码率预算。单人单屏最高支持 2560 × 1440，需开启自适应码率且未录制。优先使用可动态调节码率的硬件编码器，其他编码器可按帧率调节，软编上限为 30 FPS。无法执行指定码率上限时沿用原画质。

## Windows 隐私模式与升级

1.0.4 优化虚拟屏采集，在输出稳定后尝试恢复 DirectX 采集和兼容的硬件编码。请更新被控端，首次使用虚拟显示时可能需要管理员权限。

Windows x64 的虚拟显示驱动 USB Mobile Monitor IDD 由 Amyuni Technologies Inc. 提供（Copyright 2014-2021）。发行包保留原始文件和 `usbmmidd_v2/License.txt`。按许可说明，使用时可能出现广告页面。
