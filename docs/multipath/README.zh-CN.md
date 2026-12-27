# RustDeskRev 1.0.0 · MP5.1 R3

本地交付包，包含 Windows x64、Linux x64、Android ARM64 客户端，Linux x64 信令、中继、账号 API 与管理前端，另附源码、许可材料、测试记录和回滚工具。R3 更新首次诊断提示、设置页说明和客户端安装包，产品版本保持 1.0.0。服务器和账号站沿用 MP5.1，尚未部署。

**已经装好 Rev 的 Windows 用户**请沿用原安装渠道。通过首次迁移工具或常规 EXE 安装的用户运行 `RustDeskRev-Setup.exe`，无需再次迁移。MSI 用户继续用 MSI。本次与之前的候选版本都显示 1.0.0，请用交付包的 SHA-256 区分。

**原版桌面用户先读迁移节。正式线路切换前请继续使用现有程序。** 管理员需先取得独立控制台或 SSH 入口，备好旧程序、镜像、配置和数据库恢复点。请勿在唯一的远控会话上更新被控端。切换期间会中断会话，本次按两端均为 1.0.0 验收。

- [测试结果和交付边界](MP5.1.zh-CN.md)
- [正式线路切换与回滚](../../../server/deploy/production/README.zh-CN.md)
- [账号与诊断后台](../../../api/deploy/MP5.1.zh-CN.md)
- [独立空白环境试用](../../../server/deploy/mp/README.zh-CN.md)
- [构建说明](BUILD.zh-CN.md)

## 选包

| 用途 | 文件 | 运行方式 |
|---|---|---|
| Windows 原版首次迁移 | `RustDeskRev-Migration.exe` | 内含完整程序。只用一次，无须预装 Setup |
| Windows 全新安装或 Rev 的 EXE 更新 | `RustDeskRev-Setup.exe` | 内含相同程序。保留现有 Rev 目录与配置 |
| Windows MSI 管理 | `rustdeskrev-1.0.0-x86_64.msi` | 使用系统默认路径。原来用 MSI 的 Rev 继续走 MSI |
| Windows ZIP | `rustdeskrev-1.0.0-x86_64.zip` | 完整解压，同目录保留 data 和全部 DLL |
| Linux 原版配置迁移 | `rustdeskrev-migrate` | 仅用户配置和可选服务切换。先准备桌面程序 |
| Linux 客户端 | 同名的 `.deb`、`.rpm`、`.AppImage` | 按原格式更新。AppImage 需执行权限，无系统服务 |
| Android | `rustdeskrev-1.0.0-aarch64-signed.apk` | ARM64。原版并行安装，Rev 更新时需相同签名 |
| 信令与中继 | `rustdeskrev-server-1.1.16-beta7-mp5.1-*.tar.gz` | 现网原位升级选 linux 包下的 production 和 bin-static。docker 包供独立新环境 |
| 账号与分析后台 | `rustdeskrev-api-2.7-beta6-mp5.1-*.tar.gz` | Linux 程序包和离线镜像均已带管理前端 |
| 源码与许可 | `RustDeskRev-Source.tar.gz`、`RustDeskRev-Notices.tar.gz` | 源码展开两个不同的 hbb_common 和四个已有桥接文件 |

先用独立渠道确认交付物来源，核对完整 ZIP 的外部 SHA256，再在解压根目录执行 `sha256sum -c SHA256SUMS`。Windows 可在 PowerShell 执行 `Get-FileHash .\RustDeskRev-Migration.exe -Algorithm SHA256` 与清单比对。Windows 文件未做 Authenticode 签名。摘要校验能发现内容变化，发布者身份需要独立核实。

## 正式线路怎样保留

先按 [切换说明](../../../server/deploy/production/README.zh-CN.md) 确认原有配置、Key、账号库、DNS、调度、中继列表和各端口。每个服务先 plan，切换时先升级账号站，再逐个更新中继和信令，之后在受控设备上迁移两端。服务原有的密钥、数据库、工作目录、调度和端口继续生效。新建环境的 Compose 会产生新身份，请避免在正式主线路误用。

迁移以每台设备原版的自建 ID 服务器和 Key 为准。原来中继留空时继续留空，交由信令服务调度。固定中继、指定 API 和备用线路配置按原值保留。检测到缺失的必要身份、自建 ID 服务器、Key 或已知试验域名时中止。工具无法鉴别任意第三方域名是否属于你的正式线路，迁移前后都应核对。全新安装没有内置公共中继。手机和新用户在 [账号网站](https://remote.neko-arc.top/) 取得本次正式配置，在设置的网络页导入，核对服务和公钥后保存。

桌面复制范围包括原版设备身份和密钥对、原有凭据及偏好、权限、历史设备、收藏、登录与地址簿缓存等已识别文件。保留原版原件。Rev 预览版与原版冲突时，以原版为准。预览版独有的历史只带显示信息，不混入它的密码和信任材料。保留已明确拒绝的诊断选择。凭证按原格式在本机处理，登录令牌过期或依赖系统加密时仍可能要求重新登录。不要把恢复目录上传、复制给另一台机器或提交到 Git。

## Windows

1. 适用于标准 x64 EXE 安装的 RustDesk 1.4.x、1.5.x，支持已有 Rev EXE 预览版。原版便携目录、原版 MSI、Rev MSI、重叠目录和非标准服务需分别确认，迁移工具不会替你卸载 MSI。避免用 ZIP 覆盖已安装目录。
2. 从安装目录外运行，保存工作、退出双方客户端窗口和托盘，准备同一账户的管理员权限。`--verify` 只确认内嵌载荷。`--dry-run` 在普通权限下显示 LIMITED，只检查程序与路径。**管理员终端下的同一参数**还会检查恢复状态、服务、适用的系统及当前用户配置、目标历史、安装目录和注册表。它不创建恢复目录或发起连接。在 PowerShell 中可按以下方式等待图形子系统的检查工具退出并查看结果。

~~~powershell
$tool = (Resolve-Path -LiteralPath '.\RustDeskRev-Migration.exe').Path
$log = Join-Path $env:TEMP ("rev-check-{0}" -f [guid]::NewGuid())
$p = Start-Process -FilePath $tool -ArgumentList '--dry-run' -Wait -PassThru `
    -RedirectStandardOutput "$log.txt" -RedirectStandardError "$log.err"
Get-Content -LiteralPath "$log.txt", "$log.err"
if ($p.ExitCode -ne 0) { throw '预检失败，请先排查' }
~~~

3. 维护窗口内双击迁移工具，看清目标和服务状态后确认。已有 Rev 沿用其路径。没有 Rev 时安装到原版同一父目录下的 RustDeskRev 目录，例如 `D:\Program Files\RustDeskRev`。原版程序保留，原服务停用，Rev 继承其服务状态。必要的启动项和快捷方式一起切换。工具会检查导入身份和服务器设置。原本服务在运行时还检查本地 IPC 和 ID 注册。请勿为绕过外部连接失败而在正式迁移使用 `--allow-offline`。
4. 从开始菜单打开 Rev，核对 ID、服务器、Key、固定密码可用性、无人值守权限、地址簿、设备历史和服务自启动。用另一台已迁移设备确认连接、输入、画面和重连。切换后不要手动再启动原版服务。
5. 启动失败时工具会尝试恢复。中断或需要回退时用执行本次变更的同一份工具和同一账户运行 `--rollback` 并确认。主动回退已完成的更新只恢复最近一次，不能重复执行来逐级降级。工具保留受限的 `%ProgramFiles%\RustDeskRev Recovery` 和原目录旁带标识的恢复副本。摘要不一致或恢复目录被更改时请保留现场并人工核对，避免手动覆盖。

首次切换完成后只分发常规 Setup。其构建不包含原版配置读取代码，更新不导入旧身份或重置用户开关。首次普通安装可指定 `--install-dir` 和独立的受保护目录，已安装时使用原目录。自动化调用 `--apply` 须从管理员终端执行，会跳过界面确认。Windows 客户端按产品版本判断是否需要更新，同版本重新打包不会显示低版本提示。请手动使用已核验的离线包，更新后从原快捷方式重新打开客户端。

## Linux

用原桌面用户执行，配置根目录遵循 XDG_CONFIG_HOME，通常是 `~/.config`。先安装与系统匹配的 Rev 软件包或准备 AppImage，保留原程序和原安装包。关闭两端桌面进程。不要用 sudo 启动迁移工具。普通用户的配置与 systemd 服务状态分开处理。

~~~bash
chmod u+x rustdeskrev-migrate
./rustdeskrev-migrate --dry-run
# 不需要系统服务时
./rustdeskrev-migrate --apply
# 或者，需要切换已有 systemd 服务且已安装 Rev 服务单元时，只执行这一种
./rustdeskrev-migrate --apply --switch-service
# 必要时，关闭程序后用同一用户回退
./rustdeskrev-migrate --rollback
~~~

服务切换通过系统的权限机制申请授权。使用服务的设备要单独核对登录前和登录后的 ID 及权限。迁移只处理本用户的 rustdesk 和 rustdeskrev 配置，不批量处理其他用户。恢复记录和原件在配置根目录内的 rustdeskrev-migration 及相邻目录。普通升级请沿用已有软件包渠道。应用回退要配合保留的旧包。工具保留配置和服务回退状态，无法替代系统包的降级操作。

## 设置与诊断

- 首次安装和原版迁移默认开启自适应线路、TCP 打洞、UDP 打洞、IPv6 P2P、QUIC 中继、备用连接。WebRTC P2P 默认关闭。普通 Rev 更新保留显式选择。网络代理、强制中继、禁用 UDP、固定中继和管理策略仍然可能限制实际可用通道。现有 OSS 信令需要 UDP 注册。
- Android 仅按应用初始化，无需迁移旧身份与服务器信息。Rev 升级安装使用原包名和签名，保留用户已选项。降级可能需要卸载并清除应用数据，先准备好重新配置的资料。
- 首次打开「诊断与改进」时，可通过问号了解诊断范围，并选择「不上传」或「允许上传」。只有确认允许后才会发送，升级时保留原选择。桌面端可在快捷键栏下方的「诊断与改进」查看「允许上传匿名诊断数据」旁的问号或更改选择，手机端在设置页。关闭后清除待发队列，已送达的记录遵循后台留存。
- 只向固定 HTTPS 接口发送限长结构化指标。使用单次连接标识关联两端。内容不带设备 ID、账号、凭据、真实地址、任意日志文本或远控内容。网络及代理层可以看到来源 IP。管理员登录后经「系统 → 服务器 → 运行诊断」或 `/_admin/#/diagnostics` 查看。拒绝诊断不影响连接。
- 版本、网络类型、打洞、首帧各阶段、线路变化、视频、回退和错误类别用于排查体验。接收服务独立存储，明细 14 天、按日汇总 90 天。需要在部署阶段单独核实反代与 CDN 不缓存、不留请求正文和诊断路径访问记录。
