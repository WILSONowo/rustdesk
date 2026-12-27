# RustDeskRev MP2.1 试用前检查（历史记录）

> 以下内容和旧版 checks 数据保留作对照，仅适用于标注的历史版本。MP3 的参数、限制和本轮实测见 [MP3 验收报告](MP3.zh-CN.md)。安装请以 [当前试用指南](README.zh-CN.md) 为准。

本轮从 MP2 的客户端 `67b29994` 和服务端 `c967160` 开始，保留先前的独立程序、交付包和回滚材料。检查范围为 MP2 改动、相邻的登录授权与传输逻辑、桌面和 Android 打包、服务容器及依赖清单。未改账号 API、Web、现网密钥、调度策略或线上服务。建议只在自有设备和独立试用组内验证。跨运营商、企业网和真机效果仍需实际测量。

## 运行时修复与复核范围

| 位置 | 发现及处理 | 需要注意 |
|---|---|---|
| server/src/common.rs、rendezvous_server.rs、relay_server.rs | 两个入口使用相同的配对标识规则，限制为 1 至 128 个 ASCII 字母、数字、短横线或下划线。握手后丢弃原始请求，配对成功立即唤醒等待任务，旧超时任务不会清除新配对。 | 额外限制在途握手、等待配对和活动中继，容量见 [部署文档](../../../server/deploy/mp/README.zh-CN.md)。这不提供用户级授权。公开 Key 不能当成私有访问密码。 |
| 同上及 server/src/peer.rs、client/src/client.rs、server.rs、rendezvous_mediator.rs | 删除配对标识、设备 UUID、原始公钥不匹配值、数据库连接串和启动参数 Key 的若干日志。WebSocket 只用套接字对端地址，忽略来源请求头。 | 反代后会看到代理地址，真实用户的来源限制放到可信入口。仍应保护 IP、设备 ID 等日志数据。参考 [MDN 转发头信任边界](https://developer.mozilla.org/en-US/docs/Web/HTTP/Reference/Headers/X-Forwarded-For) 和 [OWASP 日志建议](https://cheatsheetseries.owasp.org/cheatsheets/Logging_Cheat_Sheet.html)。 |
| server/src/udp_punch.rs、deploy/mp | 单 IP 超额请求不再消耗其余用户的全局额度。主机网络同机部署会检查信令、中继和衍生端口冲突，设置文件描述符上限。 | 配对和带宽限制独立。部署前核对所有监听端口是否已被占用，开放范围尽量只覆盖试用网络。 |
| client/src/multipath/route.rs | 双方都遵守本机 UDP 打洞和 IPv6 P2P 设置。每次发起前和运行中约每秒复核一次服务器、公开 Key、代理、WebSocket、UDP 和自适应开关。策略失效会释放任务并取消后续尝试。 | 从进程读到设置变更后生效。新开设置需重连。主路已损坏时停止唯一备份会结束会话。原本就已直连的连接不受这一开关控制。 |
| client/src/multipath/quality.rs、transport.rs | 忽略重复或过密心跳，不回应也不延长保活时间。握手遇到非预期来源时丢弃，保留尝试次数和总超时上限。 | 继续要求预期端点、会话协商和证书校验。未扩大候选地址范围或探测预算。 |
| client/flutter/android/app/src/main | 禁用应用备份，并通过 XML 排除云备份和设备迁移目录。 | 按 [Android 备份文档](https://developer.android.com/identity/data/autobackup) 设置，厂商迁移行为仍需真机复核。覆盖更新保留应用包名和签名。 |
| client/libs/portable、tools/multipath | Windows 便携版使用按构建分开的解包目录。不会清空旧目录，不按本地可写元数据删除文件。拒绝异常路径、重解析点、损坏数据和失败写入。安装包工具检查目录类型、资源格式及常见敏感文件。 | 多版便携缓存会占用额外磁盘。若提示缓存异常，请先退出程序，核实对应目录并将其移走。清单与内嵌摘要用于一致性检查，不能证明发行者身份。 |

授权路径检查包括 client/src/client/io_loop.rs 和 client/src/server/connection.rs。控制端仍要求普通桌面、已加密的中继和对端公钥。被控端只有通过远控授权才处理路线消息。没有为新通道增加独立账号入口或绕过用户确认的分支。文件传输、终端、隐私模式及权限管理未做全面端到端重测。

## 本轮验证

- 服务端 48 项测试通过。另用断网容器验证 6 个端点观测场景、重叠端口拒绝、两项健康检查、重启公钥一致、私钥未挂载到中继，核对启动日志没有回显测试 Key。
- Linux 客户端 27 项多路径测试通过。另跑一轮 60 个模拟网络样本。特意构造的 4×4 映射位置测试中，旧策略 4/16，新策略 16/16。UDP 完全阻断以及两端都严格改写并过滤时，双方策略均未直连。该结果不能代表公网成功率。
- 14 种独立桌面场景均通过，覆盖 IPv6、不同 NAT、双出口、候补 TLS、强制中继、WebRTC、开关关闭和高延迟。另测四对同时远控，按各自输入、画面与主通道断开后的预期行为核对。全程只使用临时测试身份与隔离网络。
- 约 245 秒的合成输入测试中，两端分别加入 32 ms 延迟、5 ms 抖动和 0.5% 丢包。先切断直连，回到主路后再恢复直连，随后停止主中继，备份接管。2400 个字符顺序一致，23 个画面采样的时码差中位数 111 ms、P95 为 303 ms，包含抓屏开销。长尾仍明显，不保证公网体验。三轮本地合成 QUIC 传输在 60 Hz 和 120 Hz 目标下分别达到 60.3 和 119.9 至 120.0 帧每秒，仅测试传输，不含真实桌面编解码。
- Windows 便携版 6 项测试通过，覆盖实际内嵌数据解包两次、异常缓存阻止启动与旧目录标记保留。EXE 内嵌内容、ZIP 和 MSI 管理解包核对 92 个文件。检查版本和构建日期命令，没有在宿主系统注册服务。Debian 12 和 Fedora 44 容器完成 DEB、RPM 安装、普通用户启动和卸载，AppImage 解包运行。桌面打包检查的两个测试分别在 Windows 和 Linux 通过。
- Android ARM64 APK 已验签、校验页面对齐，并在一次性 Android 15 模拟器从 2075 升级至 2076，确认系统移除 ALLOW_BACKUP 标记且应用进入前台。没有重做整套触控测试。
- `checks/mp21-*` 记录本轮 Linux 数据。原 MP2 的截图、官方客户端对接和其他历史对照保留在 [历史验证记录](QA.zh-CN.md)，不计入本轮。Windows 和 Linux 复用同版本、未改动的 Flutter 界面资源，重新构建并核对原生核心及安装包。

## 仍需关注

- 在相同 RustSec 数据库快照 `bc59f0e1` 上重跑 Cargo.lock 审计，结果与 MP2 一致。客户端完整锁文件仍报 [time 0.1.45](https://rustsec.org/advisories/RUSTSEC-2020-0071.html)，原三平台依赖树中未进入交付目标。Linux 运行依赖的 [glib 0.18.5](https://rustsec.org/advisories/RUSTSEC-2024-0429.html) 和构建链 atty 仍有不健全代码警告，另有停止维护的依赖。未全面升级 GTK、GStreamer 或重新审计全部原生编解码器。详见 `checks/rust-advisories.csv`。
- Windows 未签 Authenticode，Linux 没有仓库签名。MSI 使用安装器版本 1.5.6 支持版本排序，应用仍为 1.5.5。未实测 Windows 管理员安装、驱动、UAC、升级卸载和 Wayland。建议先用便携版，限制远控权限，试用前保留原客户端和服务。
- [试用和回退](README.zh-CN.md) 与 [构建步骤](BUILD.zh-CN.md) 随包提供。本轮没有在生产网络测吞吐或做公开分发，试用通过后再决定是否上线。
