# RustDeskRev MP5 串流与验收记录

客户端 1.5.5-mp5，服务端 1.1.16-beta7-mp5。限同版试用，保留 MP4.2 安装包、源码和历史。本次未修改 UI 布局、账户服务、默认服务器、直连打洞候选或中继调度。首次 QUIC 直连建立后不保留待机中继，整条连接断开时仍可能需要重连。

## 参考与取舍

- [Sunshine 采集和编码](https://github.com/LizardByte/Sunshine/blob/c3b0557a244d398f4d3254bf086e66da9083f7ae/src/video.cpp#L2805) 在请求关键帧时避免无意义地等待下一张图。[发送侧](https://github.com/LizardByte/Sunshine/blob/c3b0557a244d398f4d3254bf086e66da9083f7ae/src/stream.cpp#L1690) 区分帧处理与发送耗时。本版把本地配置预热、捕获起步和计时拆开，保留授权、隐私模式和显示切换顺序，不跨会话缓存桌面图像。
- [Moonlight Common](https://github.com/moonlight-stream/moonlight-common-c/blob/b9260364ceec3cdf41cd617aab11a7a0bdbdbc6c/src/VideoDepacketizer.c#L138) 在丢帧时保护预测依赖。[Moonlight Qt](https://github.com/moonlight-stream/moonlight-qt/blob/15b25fa0d88ac56a11e81993f94edf4684930073/app/streaming/video/ffmpeg-renderers/pacer/pacer.cpp#L233) 对已解码帧使用短队列和持续积压判定。MP5 在编码数据一侧限制排队，按显示器等待恢复帧，避免任意丢弃预测帧。没有引入 GameStream、RTP/FEC、虚拟显示驱动或上游源文件。
- 网易 UU 远程仅作独立安装包清单研究，无商业软件代码或文件进入本项目。未进行同条件 UU 性能比较。

## 连接与回退

1. MP4.2 的首次 QUIC/IPv6、KCP、原生直连和 TCP 中继仍参与原有连接流程。首次 QUIC 的主双向流以优先级 8 发送，包括输入、音频、权限、剪贴板等。首批视频可沿原主流发送。
2. 只有加密桌面登录完成、两端都识别首次 QUIC 时才协商。被控端在 PeerInfo 声明能力，控制端在已加密的主流返回与本连接关联的证明。双方分别验证角色不同的 TLS exporter 值。主流确认标记之前的帧仍按主流顺序处理。未确认时不发放视频单向流额度。分流不新增端口，不单独授权。
3. 分流后按编码顺序收取单向流，每帧一流。发送、接收各排两帧，QUIC 额度最多 32，单帧限 8 MiB，最多 64 个显示器编号，读写有超时。关键帧优先级 3，普通帧 0。仅同屏新关键帧可替换过期的在途数据，丢失参考时等待对应画面的关键帧。传输仍有共享拥塞窗口和视频帧间的顺序等待。
4. 发送窗口与拥塞窗口联动，区间 96 KiB 至 2 MiB。一次延迟采样间隔内若至少两帧非关键帧写入各受阻 60 ms 或以上，向原视频 QoS 提供 150 ms 附加排队信号，每次采样清零。界面仍报告真实控制延迟。该信号也适用于原有自适应分帧路径。
5. 分流失效时双方停用本轮分流，回原连接并刷新画面，避免反复协商。登录后从 TCP 中继升级的原有路径仍可按设置复查、切换和使用控制备份。共享一个 QUIC 连接无法抵御整条网络路径中断。
6. Windows 和 Linux 桌面端在连接阶段预热现有本地编解码配置。被控显示器服务仅在前 150 ms 且编码器尚未输出时将轮询间隔上限设为 16 ms，Windows DXGI 普通无帧回退保留至少 80 ms 的观察时间。不会强制改变编码器或绕过隐私权限。

## 核验日志

- `Desktop peer info after`、`Received first video frame after` 分别记录开始连接到收到设备信息、收到首个编码帧。两者都可能包含人工批准等待。被控端 `First encoded packet after` 从采集服务启动算起，按日志节流。均不等同于显示器实际呈现时间。
- 两端的 `primary QUIC frame streams active` 证明已激活分流。还要看到实际画面与输入。仅出现候选或握手行不足以证明媒体已经过该路径。

## 修改范围

| 文件 | 变更及原因 |
|---|---|
| client/libs/hbb_common/src/tcp.rs、src/multipath/first_quic.rs | 为已加密的首连流获取具体传输类型，设置控制优先级。其他类型不会被识别为 QUIC。 |
| libs/base/protos/message.proto、src/multipath/mod.rs、primary_frames.rs、route.rs | 可选能力与一次性协商，执行视频任务、主流边界及失败恢复。 |
| src/client/io_loop.rs、src/server/connection.rs | 接入登录响应、媒体协商和计时，将拥塞反馈传给原有 QoS。 |
| src/multipath/frames.rs、src/client.rs、src/server/video_service.rs | 发送窗口及积压检测，预热解码配置并限制首次采集等待。 |
| src/multipath/probe.rs、tools/multipath/qa.py | 仅暴露测试用回环候选，验证两端分流和真实桌面。 |
| tools/multipath/package_linux.py、package_msi.py、server/deploy/mp | 更新安装版本、打包名、镜像及独立卷项目标识。服务端程序源码沿用 MP4.2。 |

## 同版验收

- 在隔离 Linux X11 桌面、受控网关和本地 hbbs/hbbr 上运行 50 类场景。逐项数据在 `checks/mp5-scenarios.csv`，每类日志摘要见同目录的 `mp5-*.txt`。覆盖首次 QUIC/IPv6、模拟 TUN 源地址选择、MTU 限制、KCP、跨地址族、端口映射、强制中继、升降级、UDP 禁用以及四对桌面共享中继。禁用 UDP 的预期是保持离线，不把拒绝注册计作接通。四对场景检查不同会话之间的画面和输入隔离。
- Linux 45 个多路径测试、2 个 NAT 实验、25 个视频与 QoS 测试。Windows 每轮 39 个多路径测试通过，重复 3 轮，8 个需要独立 hbbs 或 NAT 实验条件的用例在 Windows 跳过并在 Linux 验证。另有 15 次独立候选选择复测、25 个视频与 QoS 测试、6 个便携包测试通过。服务端 56 个测试、6 个观测器配置检查。分流测试覆盖未加密连接、篡改证明、角色反射、重复信令、实际 QUIC 帧收发和回退后的分屏关键帧等待。
- 安装校验见 `checks/builds.txt`。Windows EXE、ZIP、MSI 分别比对 92 个文件，未签名，未覆盖安装到日用机器。Linux 三种包均在隔离 X11 环境启动。Android ARM64 签名与 MP4.2 一致，Android 15 模拟器使用 ARM 翻译覆盖升级 2080 至 2081 并打开主界面。尚未验证 Android 真机、Windows 实际安装升级、硬件编解码、4K 或公网长会话。没有在现有服务上测试。

## 串流实测

在同一台宿主机上使用新旧两组 Linux x64 构建及各自的服务端。仅使用合成画面和输入。版本内配对，不跨版本连接。原始统计在 `checks/mp5-comparison.csv`。样本量有限，分位数采用各轮数据计算，不把多轮分位数当成合并统计。

### 首帧

模拟 TUN 的 IPv6 源地址选择与 STUN 假地址，两端均通过首次 QUIC/IPv6 直连。按旧新、新旧、旧新顺序测试。由 QA 发起连接到轮询发现首个编码帧，MP4.2 为 900、892、891 ms，MP5 为 923、968、856 ms。中位数 892 与 923 ms。轮询间隔约 400 ms，还含启动客户端和容器命令开销，未证明 MP5 首帧变快。该测试没有加载真实代理内核。

另按新旧、旧新、新旧顺序单独做三组首帧计时。仅采集控制端日志时间，代替本组后续按键步骤。从 `offering signed IPv6` 到收到首个编码帧，中位数由 163.95 ms 变为 165.04 ms。从 `used to establish QUIC/IPv6 connection` 到 `Received first video frame`，中位数由 31.34 ms 变为 33.96 ms。MP5 设备信息到首帧的中位数为 22.54 ms。详见 `checks/mp5-first-frame.csv`。本场景不涉及 Windows DXGI 路径。

### 弱网

两端出口分别模拟延迟 45 ms、抖动 7 ms、随机丢包 2%、限速 8 Mbit/s、队列 96 包。通过首次 QUIC/IPv6 直连后停止 hbbr，在动态 VP9 画面中每轮输入 600 个字符。按键时间包含事件注入与终端处理。画面时间为抓屏开始时读到的合成时间码年龄，含捕获和呈现链路，不能当作网络 RTT。前两组并行测试每版只采集到 10 和 14 次画面，低于 15 次下限，均标为未通过并单列，不进入性能对比。随后串行按旧新、新旧重测。

| 版本与轮次 | 首帧轮询 ms | 输入中位数 / P95 / 最大 ms | 画面中位数 / P95 ms | 画面样本 | 被控端发送字节 |
|---|---:|---:|---:|---:|---:|
| MP4.2 第一轮 | 1850 | 50.99 / 76.90 / 235.33 | 141 / 210 | 29 | 6,069,154 |
| MP5 第一轮 | 2607 | 52.26 / 65.91 / 179.52 | 165 / 215 | 27 | 5,986,407 |
| MP5 第二轮 | 1773 | 50.83 / 59.61 / 165.50 | 150 / 197 | 29 | 6,029,383 |
| MP4.2 第二轮 | 3398 | 51.21 / 59.18 / 164.98 | 146 / 209 | 29 | 5,987,932 |

两轮各版均按序收到全部输入。MP5 两端均确认分流且未回退。第一轮 MP5 与另一组四对桌面共享中继测试使用了同一宿主机，负载可能有影响。第一轮按键 P95 下降约 11 ms，第二轮相差不到 1 ms。画面 P95 第一轮上升 5 ms，第二轮下降 12 ms，两轮画面中位数均较旧版高。当前证据能说明分流可靠工作，未证实画面延迟或首帧有稳定改善。建议下一轮在同一物理设备上分别记录采集、编码、接收、解码和呈现时刻，区分硬件路径及网络波动。

复测命令使用对应交付版本的 `tools/multipath/qa.py` 及各自的客户端和服务端目录，按 BUILD 准备测试镜像后依次执行。

```bash
python3 -B "$QA/qa.py" "$BUNDLE" "$SERVER_DIR" --mode v6-tun
python3 -B "$QA/qa.py" "$BUNDLE" "$SERVER_DIR" --mode v6-load --condition lossy --input-timing --congestion bbr
python3 -B "$QA/qa.py" "$BUNDLE" "$SERVER_DIR" --mode stress --condition lossy --input-timing --congestion bbr
```

### 故障演练

独立的 `stress` 场景从中继登录后升级到直连。阻断直连后 1.86 秒观察到主路恢复，随后恢复直连并停止中继进程，控制备份继续工作。约 257 秒内顺序收到 2,400 个字符，检测到一次视频回退，会话没有重建。按键中位数 69.58 ms、P95 为 147.29 ms、最大 871.60 ms。画面时间码 23 个有效样本，中位数 259 ms、P95 为 532 ms。测试与其他任务有重叠，不能据此定位最长一次延迟的原因。该测试不代表首连直连断开时也能接管。

## 安全与分发边界

锁文件相对 MP4.2 未变。RustSec 数据库版本、目标和依赖清单见 `checks/rust-audit.csv` 与 `checks/rust-advisories.csv`。客户端完整锁文件仍包含 [time 0.1.45](https://rustsec.org/advisories/RUSTSEC-2020-0071.html) 告警，三个交付目标的常规依赖均未匹配此项。Linux 常规依赖仍有 [glib 0.18.5](https://rustsec.org/advisories/RUSTSEC-2024-0429.html) 的 VariantStrIter 问题。服务端完整锁文件有 7 条警告。未在本次串流改动中跨版本升级这些依赖。依赖扫描不覆盖所有原生库，也不能代替安全审计。公开发布前还应完成 `checks/license-followup.csv` 中 33 条许可复核并解决签名问题。
