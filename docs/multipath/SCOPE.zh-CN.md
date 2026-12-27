# RustDeskRev MP2 实现与变更范围（历史记录）

> 以下内容和旧版 checks 数据保留作对照，仅适用于标注的历史版本。MP3 的参数、限制和本轮实测见 [MP3 验收报告](MP3.zh-CN.md)。安装请以 [当前试用指南](README.zh-CN.md) 为准。

> 本文保留 MP2 初版的记录。MP2.1 的变更、复测范围与仍需实测的项目见 [试用前检查](AUDIT.zh-CN.md)。未带 mp21 前缀的测试数据和截图为初版记录。

`checks/changes.csv` 和 `checks/commits.csv` 分别列出各仓库的路径与阶段提交。以下重点说明相对 MP1.1 的行为变化，以及开启、退出新功能会触达哪些现有路径。客户端、服务端和各自的公共库分别提交，使用明确的子模块指针。原有工作树与线路保留。

## 设计来源与取舍

| 参考实现 | 在 RustDeskRev 中的落点 | 适用范围 |
|---|---|---|
| [EasyTier 多套接字管理](https://github.com/EasyTier/EasyTier/blob/f7186de73ef4fbd63f1c0b778fbd56919977058a/easytier-core/src/connectivity/hole_punch/udp/socket_array.rs) 与 [UDP 打洞客户端](https://github.com/EasyTier/EasyTier/blob/f7186de73ef4fbd63f1c0b778fbd56919977058a/easytier-core/src/connectivity/hole_punch/udp/client.rs) | 让多个源端口保留自己的映射，按地址族配对，最终直接复用胜出的 UDP 套接字运行 QUIC。失败或超时取消其余任务。 | 本版只服务已授权的单条桌面会话。没有虚拟网卡、组网转发或任意目标列表。 |
| [FastP2P 映射样本](https://github.com/windows0041/fastp2p/blob/de8889c62ca34c222b6c6432758329237d791335/src/client.c#L3476) 和 [另一出口的对照](https://github.com/windows0041/fastp2p/blob/de8889c62ca34c222b6c6432758329237d791335/src/client.c#L33248) | 用同一个套接字访问两个独立验证的观测点。只依据已签名的地址和端口变化分配尝试预算，采样失败保留未知状态。 | 同一 IP 不同端口只能观察一种差异。即使两个结果一致，也不能据此断定 NAT 的完整映射或过滤类型。 |
| [FastP2P 资源上限](https://github.com/windows0041/fastp2p/blob/de8889c62ca34c222b6c6432758329237d791335/src/client.c#L24313) 与 [分段节奏](https://github.com/windows0041/fastp2p/blob/de8889c62ca34c222b6c6432758329237d791335/src/client.c#L3039) | 集中管理待验证套接字数，前密后疏地匹配不同组合。控制端确认具体配对后才开始认证，避免两边选中不同端点。 | 仅匹配双方提供的有效证明。端口漂移限于同一已验证 IP 的实际回包，不猜端口或扫描地址段。 |

上述思路在现有 RustDesk 的会话与授权框架内独立实现，未复制两个项目的实现，也没有加入其运行时依赖。选路沿用 MP1 参考 [Airhand](https://github.com/sqlpxc/airhand) 的会话内路径升级方向。NAT 映射与过滤要分开看，可参阅 [RFC 4787](https://www.rfc-editor.org/rfc/rfc4787)、[RFC 5128](https://www.rfc-editor.org/rfc/rfc5128) 和 [ICE 配对与提名](https://www.rfc-editor.org/rfc/rfc8445)。MP2 有独立的候选握手，不能当成标准 ICE 实现。

## 资源与安全边界

- 原通道完成加密、认证和桌面授权之后，双方才在 MediaRoute 的字段 10 协商 `adaptive_probe`。旧端不声明时仍可保留原有候选逻辑。对端没有任何线路能力时留在原通道。试用建议两端同版，未做各历史版本的组合认证。
- 从配置的 ID 入口解析最多 16 个结果。先使用同族不同 IPv4 地址，如果没有，再用 hbbs 加密目录 MediaRelays 字段 4 明确允许的 UDP 辅助端口。辅助端口号等于 ID 端口减一。对照使用新的随机挑战，不把对照证明交给对端。目录超时不信任备选中继，也不会自行开放辅助端口。
- v1 每族最多 2 个候选。MP2 单轮最多 6 个 IPv4、2 个 IPv6。映射一致时首轮使用 1 个 IPv4，未知时 2 个，端口或出口变化时 4 个。第二轮为 3 或 4 个，第三轮为 6 个。IPv6 首轮通常一个，重试可用两个。主观测不可达时也可尝试第二地址或已获准的观测端口。数字为预算，实际收到的有效证明可能更少。
- 单进程限制 48 个待验证的观测和打洞套接字，不含已完成匹配的连接。每轮每个套接字最多主动发 2 个查询、回 2 个响应，11 轮等待共 2310 ms。命中后控制端最多发送 3 次提名。单个打洞包 40 字节。每侧八个候选全部用尽时，双端单次匹配的报文上界按 `2 × 8 × (11 × 4 + 3) × 40` 计算为 30,080 字节，未含协议头、观测、认证和应用流量。这是宽松上限。正常成功后会提前停止。
- 每次挑战请求长度固定 128 字节。返回的 cookie 为 72 字节，签名证明 122 字节。校验来源、挑战时段和地址，两个端口的 cookie 不互认，两个端口共享每 IP 128 次/秒、全局 4096 次/秒的窗口。观察者只确认公网映射，设备登录与授权仍走原会话。限流不替代公网防火墙或账号策略。
- 收到的候选集先按字节上限拦截，再检查数量、地址族和签名。MP2 最多 1856 字节、8 份证明和 3 个候补中继。v1 仍为 1536 字节、4 份证明。每份证明与方向、会话随机数和端点绑定，验证通过再尝试配对。受信候选间的应答和提名分阶段确认，连接仍须校验会话内交换的临时证书。
- 原生直连、WebRTC 和上游已配置后的 STUN 逻辑独立保留。关闭自适应不会关闭这些功能。未配置服务器时不向内置服务注册。设置项不会覆写用户的 DNS、路由表、TUN 或系统防火墙。

## 弱网视频延迟

动态切换能绕开慢中继，但直连自身发生抖动时，视频也会在发送端积压。测试中观察到持续落后和队列瞬间满载引发的额外回退。为此做了三处调整。

1. 被控端每约 400 ms 按当前 QUIC 拥塞窗口的 3 倍调整 [Quinn 发送上限](https://docs.rs/quinn/0.11.12/quinn/struct.TransportConfig.html#method.send_window)，限制在 96 KiB 至 2 MiB。保留原有拥塞控制。慢链路限制待确认的数据，代价是高带宽、高时延线路可能无法跑满。
2. 被控端 QUIC 的丢包判定采用 12 个数据包的阈值和 1.25 倍时间阈值，控制端保持库默认值。提高乱序容忍度有助于减少误判，也可能推迟真正丢包时的重传。可对照 [RFC 9002 第 6.1 节](https://www.rfc-editor.org/rfc/rfc9002.html#section-6.1) 的推荐初值与权衡。
3. 收发各保留 3 个视频队列槽。发送队列满时只让视频分支等待，最多 350 ms，其他事件不会延长这个期限。接收队列最多等待 120 ms 消化突发帧。仍然写不进去时退出该路径，原路可用时触发回退与画面刷新。这样短时重排不必立刻中断视频，心跳和输入仍可处理。这两个时间只约束局部等待，不能当成总延迟上限。

## MP2 影响的文件与运行行为

| 既有入口或新增模块 | 改动原因及影响 |
|---|---|
| 客户端 libs/base/protos/message.proto、src/multipath/mod.rs、negotiate.rs、probe.rs、relay.rs、route.rs | 新增能力协商、已验证的辅助观测、候选上限、无配置短路和阶段计时。保留既有选路判据、主通道与回退。日志只给新增探测的候选数量、类别、轮次、耗时与阶段。 |
| 客户端 src/multipath/quality.rs、transport.rs、pipe.rs、route.rs 与 src/server/connection.rs | 限制被控端 QUIC 在途数据，调整其乱序容忍度。向两种视频传输的有界队列加入短时等待，保持控制收发与心跳可运行。 |
| 客户端 src/multipath/discovery.rs、nominate.rs、lab.rs | 分别负责同源口对照与受限扩展、双向轮换配对与提名、仅测试编译的回环 NAT 实验。 |
| 两套 libs/hbb_common/protos/rendezvous.proto 及父仓库引用 | 相同字段号承载受信目录的辅助观测能力。未互换两套依赖代码。 |
| 客户端公共库 src/config.rs、src/websocket.rs | 移除公共地址和已学习地址的隐式回填，清空后立即未就绪，补测 WebSocket 配置清空。显式设置和程序明确提供的服务器仍可使用。 |
| 客户端 src/client.rs、src/common.rs、src/ipc.rs、src/ui_interface.rs、src/flutter_ffi.rs | 无 ID 时注册、NAT、改 ID 和普通连接不走公共默认值。拒绝 `@public`，IPC 丢弃空地址。已配置 API 才使用账号接口。已有 FFI 状态对象增加 needs_server，无需重建桥接。 |
| flutter/lib/desktop/pages/connection_page.dart、mobile/pages/server_page.dart、models/server_model.dart、common/widgets/server_setup_link.dart、src/lang 下本次 54 个语言文件 | 未配置时显示普通未就绪提示和下划线链接。网页只由用户点击打开。保留就绪、服务停用和已配置后的网络错误分支。中文与英文提供文案，其余语言按原有回退。 |
| flutter/lib/common.dart、flutter/lib/main.dart、flutter/test/android_size_test.dart、flutter/test/rev_setup_test.dart | 支持链接按新名称隐藏。Android 保留原有缩放，移除接触面积为 1 时复制触点的旧兼容逻辑。覆盖单击、双触点、取消和设置链接。旧版无障碍注入和不同系统定制仍需真机复测。 |
| flutter/android/app/build.gradle、AndroidManifest.xml、flutter/linux/CMakeLists.txt、my_application.cc、flutter/windows/CMakeLists.txt、runner/Runner.rc | 独立应用 ID、启动名、协议、窗口和产品标识。保留底层库名与 Kotlin/JNI 对应关系，避免破坏原生加载。 |
| src/platform/windows.rs、src/privacy_mode/win_topmost_window.rs、libs/portable/Cargo.toml、build.rs、src/main.rs | 分离安装状态、解包路径和隐私辅助进程名，支持 Windows SDK 构建与新产品名。未增加驱动或更改授权检查。 |
| src/updater.rs、flutter/lib/desktop/pages/desktop_setting_page.dart | Windows 安装版不显示上游自动更新开关。即使存在旧的启用值，RustDeskRev 也不查询该自动更新源，避免被替换成上游产品。其余安装版和自适应线路设置逻辑不变。 |
| tools/multipath/package_linux.py、package_msi.py、qa.Dockerfile、qa.py、qa_clock.py、qa_shared.py、test-local.sh | 新增三种 Linux 包和独立 MSI。测试名称、可执行文件与配置改为 RustDeskRev，增加不同映射场景、弱网时间码和隔离实验入口，不在客户机上执行测试脚本。 |
| 服务端 src/rendezvous_server.rs、src/rendezvous_server/media.rs、tests/observer_local.py | 加入可关闭的第二个 UDP 观测点和独立挑战。真实服务端的回环脚本检查端口占用、配额、注册、禁用与强制中继。hbbr 数据转发不需改动。 |
| 服务端 deploy/mp 下的 .env.example、compose.yaml、Dockerfile 和 README.zh-CN.md | 试用栈改名、固定镜像标签、配置辅助观测与最小开放端口。二进制直接运行时辅助端口默认关，本包 Compose 默认开。 |
| 客户端 docs/multipath 下的 README、BUILD、QA、SCOPE | 补齐本版本安装、构建、测试、限制和恢复步骤。 |

## 一次桌面会话如何选路

1. 继续使用 RustDesk 原有的设备查找、直连尝试、中继配对、加密、用户确认和授权。补全 hbbs 侧的 WebRTC SDP、ICE 信令。已成功直连的会话不再叠加新的探测。
2. 处于加密 TCP 中继且通过桌面授权后，被控端在 PeerInfo 声明 media_route_v1，控制端确认本地允许后才发起协商。双方在原会话交换一次性随机值、临时证书和用于此会话的候选。原始身份验证及输入权限仍由原会话负责。
3. 从准备承载 QUIC 的 UDP 套接字访问 hbbs。经原路挑战、响应后获得限于本次会话与方向的签名端点。按前述候选预算进行双栈协商和交叉匹配，允许经探测确认的同 IP 外部端口变化。没有端口扫描、猜测端口或任意目标转发。
4. 经加密信令拿到最多 3 个中继地址。只取双方可信名单的交集，按被控端记录排除原节点，最多额外尝试 2 个。手填中继优先。存在可配对的直连时，候补中继延后 650 ms。第一条完成认证并由控制端选定的链路进入比较。每次只评估一条新链路，对比当前主通道，不长期维持全网候选，也不保证每次选到全局最低延迟的节点。
5. 约每 400 ms 采样一次。连续 3 次达到条件后执行 PREPARE/READY。直连允许比主路多 2 ms，候补中继须快过主路的 10% 且至少快 5 ms。连续退化会触发回退。持续未收到应答时按约 1.5 秒的存活期限检查。这里比较的是端到端往返和可用性，主路与控制备份共同交付时会受到先到副本的影响，不等于独立、精确的单线路测速。
6. 每个显示器先等待新路径的关键帧，避开旧链路的迟到帧。首次关键帧 1.5 秒未到则请求刷新，再等 2 秒依然没有时，在原路可用的情况下回退。只对切换时的首个关键帧设期限，允许静止桌面长期不产帧。单会话最多尝试 3 轮，失败后分别等 10 秒、30 秒，单轮协商上限 15 秒。耗尽后使用仍可用的原路，重连可重新尝试。
7. 仅当两端都收到允许备份的服务端策略且新路径已激活时，传送原有加密控制记录副本。接收端按原加密记录序号取第一份有序数据，再走既有解密和权限处理。两路全断、记录缺口、旧路径断开时备份尚未启用，或切换时队列严重拥塞，都可能需要重连。不会跳过缺失控制命令，也不会通过新通道另行登录。

## 从 MP1 和 MP1.1 继承的改动

以下记录先前阶段的基线变更。产品名、分发格式、空配置、候选数量和本次测试以本文前半部分和 [验证记录](QA.zh-CN.md) 为准。历史依赖及来源见 client/third_party/README.md。

### MP1.1 界面调整

- flutter/lib/common.dart 只对应用名 RustDeskMP 隐藏 loadPowered，影响桌面首页和手机设置顶部。保留原有标识、许可和其他自定义包的显示逻辑。
- flutter/lib/desktop/pages/desktop_setting_page.dart 与 flutter/lib/mobile/pages/settings_page.dart 复用 InfoTooltipIcon 并把选项移到 TCP 打洞之前。仅被控模式也保留此开关。配置键仍为 allow-adaptive-video，原有固定策略、保存和读取路径不变。网络页没有调整。
- flutter/lib/common/widgets/keyboard_shortcuts/page_body.dart 的 InfoTooltipIcon 单独处理鼠标点击，避免点击帮助时触发父行。作用于使用同一问号的自适应线路、Unicode 输入和快捷键设置。触摸仍由 Flutter 的 Tooltip 处理。flutter/test/option_help_test.dart 验证两种输入下点击问号与点击文字的区别。
- src/lang/cn.rs 与 src/lang/tw.rs 更新简繁中文标签。其他语言及协议均未更改。

## 客户端回归面

| 既有文件与入口 | 变更理由与边界 |
|---|---|
| src/lib.rs、libs/base/protos/message.proto、libs/base/src/config/keys.rs、libs/hbb_common | 注册 multipath，增加可选功能位 101、会话消息 1001 和开关，固定本地公共库修订。无能力位的对端不会触发协商。 |
| src/rendezvous_mediator.rs、src/server.rs | 仅给可用的中继元数据带上协商资格及实际主中继，用来过滤同节点。保留直连或未认证时的默认值。服务端角色指客户端的被控功能。 |
| src/server/connection.rs | 在授权后声明能力，处理切换信号，视频队列增加有条件出口，失败时请求关键帧。文件、终端、独立摄像头、端口转发和未授权连接不启用新路径。 |
| src/client/io_loop.rs | 主循环监听另一路视频、认证和质量事件，更新已有连接状态。原首帧、解码和显示队列入口抽为共享函数，保持两条路径处理一致。关闭开关时仍由原主流收帧。 |
| src/common.rs、src/client.rs、src/server.rs | 双栈系统用 IPv6 联系 hbbs 时保留真正可用的原生 IPv4 字面中继，保留仅 IPv6 时的原有回退。自建 ID 下 API 空值不再推导明文 HTTP 服务。APP_NAME 隔离为 RustDeskMP，配置、IPC 和日志随之区分。这些基础行为即使不开自适应也生效。 |
| src/hbbs_http/sync.rs | 将允许自适应线路加入远程心跳策略禁改清单。不能通过心跳同步替用户打开、重置这一隐私选项。 |
| src/kcp_stream.rs | 统一初始化扩展后的 FramedStream，KCP 默认无控制备份。 |
| src/platform/windows.rs、flutter/windows/runner/Runner.rc | 隔开旧版 Inno 回退键、暂存目录与程序描述。MP1 只交付整目录便携版，MP2 另提供自解包 EXE 与 MSI。 |
| flutter/android/app/build.gradle、flutter/android/app/src/main/AndroidManifest.xml、flutter/linux/CMakeLists.txt | 独立 Android applicationId、URI、应用与辅助功能名称及 Linux GTK 应用 ID。Kotlin namespace 和 JNI 入口不改。 |
| flutter/lib/consts.dart、flutter/lib/desktop/pages/desktop_setting_page.dart、flutter/lib/mobile/pages/settings_page.dart、src/lang/*.rs | 复用现有设置控件及连接状态，新增唯一开关和提示。55 个语言文件按现有表补键，简体、繁体、英语有对应文字，其他未译值沿用回退。未新增页面或改整体布局。 |
| flutter/lib/mobile/pages/remote_page.dart、flutter/lib/models/input_model.dart、src/flutter_ffi.rs | Android 快速输入实测乱序。仅该平台远控页面绑定顺序队列。原键盘转换和权限路径保留，软输入编辑与相邻的物理键在同一会话有序发送。通过原有桥接接口传输最多 16 个相邻键，关闭页面时清空。仅视图、摄像头和无键盘权限时不转发。 |
| src/client.rs、src/client/audio_playback.rs、src/client/audio_playback_tests.rs、src/client/tests/audio_state_tests.rs | ringbuf 升级后更换 trait 和非零容量取值，保留音频队列策略。音频可作为原会话控制记录的一部分被复制，没有新增独立音频编解码。 |
| Cargo.toml、Cargo.lock、libs/base/Cargo.toml | 加入 Quinn、rustls、rcgen 与 tokio-rustls，更新安全依赖和 Linux 用户查询库。用兼容现有 WebRTC 接口的本地 DTLS 依赖与精简 keepawake 清单。依赖升级影响所有构建，锁文件须和源码配套。 |
| res/vcpkg 下 aom、ffmpeg、libvpx 各自的 portfile.cmake 和 vcpkg.json，libvpx/0003-add-uwp-v142-and-v143-support.patch，.github/workflows/flutter-build.yml | 更新媒体库、校验与补丁上下文，同步上游工作流内另写的静态编解码版本。未触发工作流，未构建工作流中的其他架构。 |
| .gitattributes | 标记第三方源码，固定 Linux 测试脚本和 Dockerfile 换行。 |

新增实现集中在 src/multipath 下。negotiate/probe/relay/transport 处理候选和连接，quality/route 控制选择和切换，pipe/bounds/control 处理帧、边界和控制备份。Android 专用队列、桥接参数检查与测试另放于 flutter/lib/mobile/soft_input_queue.dart、src/flutter_ffi/android_keys.rs、flutter/test/soft_input_queue_test.dart。tools/multipath 只在独立测试时使用。新增 qa_shared.py 复核多会话隔离。qa.py 的桌面编号支持多对设备，默认编号保留原先的单会话场景。流量测试与持续输入测试共用动态画面生成和检测逻辑，新增的 active 持续输入模式需单独调用，未接入运行时。

## 客户端公共库

| 文件 | 影响 |
|---|---|
| protos/rendezvous.proto | 加入加密目录 MediaRelays、备份策略和信令字段 1001。它与桌面消息的字段 1001 分属不同 protobuf。 |
| src/tcp.rs、src/proxy.rs | 加入按需分配的加密记录合并状态，统一直接与代理构造时的空值。代理连接不参与新路径。set_raw 和两种换钥入口清掉备份，避免继承前一会话的进度。 |
| Cargo.toml | Linux 用户查询改为 uzers，与客户端 libs/base 保持一致。 |

新增 src/tcp/backup.rs 的读写、挂载、合并、重置都限定在一份 FramedStream 内。主通道已读位置与已交付位置分开记录，迟到副本丢弃，暂缺前序时只保留有界的等待项。主写超时后不再次使用可能部分写入的流。

## 服务端与其公共库

| 文件 | 影响 |
|---|---|
| libs/hbb_common 和其 protos/rendezvous.proto | 在原服务端独立基线上加入与客户端相符的 SDP 字段、ICE 候选 29、目录 1001 和控制备份开关。没有替换服务端公共库的 TCP 实现。 |
| src/rendezvous_server.rs | 接入限时 WebRTC 信令、UDP 端点证明和只经加密 TCP 返回的目录。普通 PunchHole、局域网和强制中继仍使用原有策略。ICE 只保留协商窗口需要的返回通道。 |
| src/relay_scheduler.rs、src/relay_metrics.rs | 候选排除排空、健康过期和负载达到 90% 的节点。适配 MaxMindDB 和 Axum 新 API，保留原有指标认证和主调度。静态列表没有调度器的健康判断。 |
| src/database.rs | 适配新版 SQLx 的参数化 SQLite 查询，去掉编译期数据库依赖，保留原有 peer 表和索引。用临时库验证注册、重开、换钥和并发写。 |
| src/main.rs | 增加 DISABLE_UPDATE_CHECK 环境开关，独立 Compose 默认关闭上游轮询。 |
| Cargo.toml、Cargo.lock | 升级 SQLx、Axum、MaxMindDB 等，移除未使用的依赖和默认特性，缩小服务器运行依赖。 |
| tests/ipv6_negotiation.rs | 补充双栈协商和 SDP、候选绑定、拒绝策略方面的回归。 |
| .gitattributes | 导出源码时排除历史仓库中的 .env、db_v2.sqlite3，确保容器脚本是 LF。没有删除工作树的已有数据。 |

新增 src/rendezvous_server/ice.rs、media.rs 与 deploy/mp。hbbr 仍按现有配对协议转发字节，候补中继上的双向 TLS 在两个客户端之间终止。未增加 hbbr 公网 UDP 端口。未改变生产调度、API、Web、线上数据或旧客户端配置。
