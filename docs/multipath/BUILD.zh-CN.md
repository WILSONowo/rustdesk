# RustDeskRev 1.0.5 构建与复核

以下命令以解压后的 RustDeskRev-Source 为根目录。每个平台使用独立工作目录及 vcpkg 安装根。构建时使用已按锁文件准备好的离线依赖。下面也给出在线准备依赖的常规入口。时间、编译路径、工作区换行和签名会改变二进制哈希。Windows 导出源码归档时使用 git -c core.autocrlf=false -c core.eol=lf archive。Go 的 API 从整个 ./cmd 包构建，保持与发行构建相同的包路径。

## 源码与依赖

本仓库包含原生桥接文件。使用父仓库锁定的子模块。以下多仓命令假定工作目录名为 client、server、web 和 api。客户端和服务端需要不同的公共库提交。构建后记录新的文件哈希，避免将原始交付清单用于重新构建的包。

### 原生 Flutter 桥接

本轮没有运行桥接生成器。使用 [RustDesk 构建 51869223335](https://github.com/rustdesk/rustdesk/actions/runs/51869223335) 的 bridge-artifact 17879914832，所属提交 `8fb3cfc846f36ec0c4d9b42a0208fd3a007eb36c`。下载归档的 SHA-256 为 `8b260ea16a5763195b5f1c2ab40d6da59bee803804eee8fa3b9d2a5f1e43a8ac`。去掉当前基线不存在的 MCP 和 agent_control 对应桥接段，校对 wire 函数，Android 键盘批次复用 session_set_common。四个文件随交付源码提供，三个构建目录内容一致。它们受上游 .gitignore 管理，用 Git 恢复源码时须从本次源码包按相对路径复制。无需再访问可能过期的构建产物。

| client 内的路径 | SHA-256 |
|---|---|
| src/bridge_generated.rs | 6019a863cae2bd85e12993de1e926313454a668f935894c4bfa71a4e2c3f4c39 |
| src/bridge_generated.io.rs | 61e8c642cfa9db645007e9a03a3139c4992a8affabc8733eea4cb154d96b0ae6 |
| flutter/lib/generated_bridge.dart | b68ea66847d48179fd3db828c516619c28d60853147d9ff99d83d9ce19951d8b |
| flutter/lib/generated_bridge.freezed.dart | c7e9daac122dffffc62b7cbbe6ad4f5013fbc332de3878aa7acb321b13ab9cad |

## 工具与环境

客户端实际使用 Rust 1.90.0，服务端 Rust 1.95.0。Flutter stable 3.24.5，框架 `dec2ee5c1f98f8e84a7d5380c05eb8a3d0a81668`。vcpkg 对齐 client/vcpkg.json 中的 `9e593bb18ea69cc5095e012465dcd675a822ed0d`，使用仓库 res/vcpkg 与 res/vcpkg-triplets 的覆盖项。请不要沿用编解码库更新前的缓存。主要工具版本见本节。依赖版本见 checks/rust-dependencies.csv 和 checks/flutter-lock.csv。

Linux 的 Rust、原生插件和 Flutter 在 Debian 12 amd64 用户空间构建。准备编译器、rustup、Git、Flutter、vcpkg、Clang 和 libclang、LLVM、CMake、Ninja、NASM、pkg-config、autoconf、automake、libtool、make、Perl、Python 3、unzip、zip、curl。还需相应的开发包，包括 OpenSSL、GTK 3、GStreamer 及 base plugins、ALSA、PulseAudio、PAM、libva、libdrm、libvdpau、libxcb-randr、libxcb-shape、libxcb-xfixes、libxdo、libxtst、libxfixes、libxkbcommon、libayatana-appindicator3、libunwind。可按 client/.github/workflows/flutter-build.yml 对应平台的依赖步骤补全。请将 vcpkg 和 Flutter 放到源码目录之外。

在每个 Linux 构建终端选择正确的工具链。客户端和服务端 Release 均使用下述编译选项。使用外部 CARGO_TARGET_DIR 时，启动 Flutter 构建前还要把原生库复制到工程 target/release，命令以下按默认目录写。

~~~bash
export CARGO_PROFILE_RELEASE_LTO=thin
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS=8
export VCPKG_MAX_CONCURRENCY=8
export CARGO_BUILD_JOBS=6
~~~

## Linux 服务端

~~~bash
cd server
cargo +1.95.0 test --locked -p hbbs -- --test-threads=1
cargo +1.95.0 build --locked --release --bins
mkdir -p deploy/mp/bin
install -m755 target/release/{hbbs,hbbr,rustdesk-utils} deploy/mp/bin/
docker build -t rustdeskrev/server:1.1.16-beta7-mp5.1 deploy/mp
~~~

打包时将 server/LICENSE 和 server/examples/relay-scheduler.json 复制到 deploy/mp/LICENSE 和 deploy/mp/examples/relay-scheduler.json。Compose 版本需要支持 start_interval。用 `docker save rustdeskrev/server:1.1.16-beta7-mp5.1 | gzip -1 > rustdeskrev-server-1.1.16-beta7-mp5.1-docker-amd64.tar.gz` 导出镜像。首次启动和密钥持久化见 server/deploy/mp/README.zh-CN.md。构建不使用已有 db_v2.sqlite3 或 .env。

### 给已有服务器的静态版

从干净的 server 源码目录运行。主机需要 musl-gcc，Rust 1.95.0 需要安装 x86_64-unknown-linux-musl 标准库。为原位升级和新建容器分别保留静态与 GNU 两套文件，旧容器内可能没有动态加载器。原位切换不要使用新建容器的空数据卷。

~~~bash
export CC_x86_64_unknown_linux_musl=musl-gcc
export AR_x86_64_unknown_linux_musl=ar
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=musl-gcc
target=x86_64-unknown-linux-musl
cargo +1.95.0 build --release --locked --target "$target"
cargo +1.95.0 test --release --locked --target "$target" -- --test-threads=1
mkdir -p deploy/mp/bin-static
install -m555 "target/$target/release/"{hbbs,hbbr,rustdesk-utils} deploy/mp/bin-static/
for d in deploy/mp/bin deploy/mp/bin-static; do
  (cd "$d" && sha256sum hbbr hbbs rustdesk-utils > SHA256SUMS)
done
for f in deploy/mp/bin-static/{hbbs,hbbr,rustdesk-utils}; do
  file "$f"
  if readelf -l -d "$f" | grep -E 'INTERP|NEEDED'; then exit 1; fi
done
(cd deploy/production && python3 -B -m unittest -v test_migrate)
~~~

在独立的发行暂存目录内合并 deploy/mp 内容和 deploy/production 整个目录，后者命名为 production。不要复制任何实际运行数据。安装程序依赖角色清单中的哈希，静态版和 GNU 版分别校验。在目标环境先检查 DNS、架构和容器挂载权限。

## Linux 客户端

在以下命令前导出 VCPKG_ROOT，指向已引导的独立 vcpkg 根目录。让 Flutter 和 rustup 在 PATH 中可用。

~~~bash
cd client
export RUSTUP_TOOLCHAIN=1.90.0
"$VCPKG_ROOT/vcpkg" install --triplet x64-linux --x-install-root="$VCPKG_ROOT/installed"
(cd flutter && flutter pub get --enforce-lockfile)
cargo build --locked --release --lib --features flutter,hwcodec,unix-file-copy-paste
(cd flutter && flutter build linux --release --no-pub)
cd flutter/build/linux/x64/release/bundle
./rustdeskrev --version
~~~

更新 vcpkg、libvpx 或工具链时请使用新目标目录，确认 release 下本次 scrap 生成的 vpx_ffi.rs 对应实际链接库。本次 Linux x64 的 libvpx 1.17.0 需要 `VPX_ENCODER_ABI_VERSION = 39`。MP3 增加头文件、库和 vcpkg 元数据的重新生成触发条件。发布前用下方原生测试的 `software_keyframes_survive_the_media_wire_format` 对编解码往返做实际检查。

分发完整 bundle，保留 data 和 lib。打包脚本补入 LICENSE。CMake 会把 liblibrustdesk.so 安装为 lib/librustdesk.so。当前交付包对原生库作了 strip。本次重新构建了 Flutter 界面与原生库。

## Android ARM64

JDK 17、Android SDK 36、Build Tools 35.0.0、NDK r28c（28.2.13676358）、cargo-ndk 3.1.2。另有 SDK 31 至 34 供旧插件使用。Gradle 8.11.1、Android Gradle Plugin 8.10.1。设置 JAVA_HOME、ANDROID_HOME、ANDROID_NDK_HOME、ANDROID_NDK_ROOT 和单独的 VCPKG_ROOT。Flutter 可部署标准 Gradle wrapper。签名时只在本机构建副本的 flutter/android/key.properties 设置 storeFile、storePassword、keyAlias 和 keyPassword，使用受限权限，勿加入 Git。需要覆盖安装本次 RustDeskRev APK 时必须沿用签名私钥，并在后续发行递增版本号。

~~~bash
cd client
export RUSTUP_TOOLCHAIN=1.90.0
export ANDROID_NDK_ROOT="$ANDROID_NDK_HOME"
rustup target add aarch64-linux-android
cargo install cargo-ndk --version 3.1.2 --locked
"$VCPKG_ROOT/vcpkg" install --triplet arm64-android --x-install-root="$VCPKG_ROOT/installed"
(cd flutter && flutter pub get --enforce-lockfile)
cargo ndk --platform 21 --target aarch64-linux-android --bindgen build --locked --release --features flutter,hwcodec --lib
jni=flutter/android/app/src/main/jniLibs/arm64-v8a
mkdir -p "$jni"
cp target/aarch64-linux-android/release/liblibrustdesk.so "$jni/librustdesk.so"
cp "$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/sysroot/usr/lib/aarch64-linux-android/libc++_shared.so" "$jni/"
cd flutter
flutter build apk --no-pub --release --target-platform android-arm64 --split-per-abi --build-name=1.0.5 --build-number=89
apk=build/app/outputs/flutter-apk/app-arm64-v8a-release.apk
"$ANDROID_HOME/build-tools/35.0.0/apksigner" verify --verbose --print-certs "$apk"
"$ANDROID_HOME/build-tools/35.0.0/zipalign" -c -P 16 4 "$apk"
~~~

用于交付的证书 SHA-256 为 `2a35dd321cef278da0128db8d38f9b5638a3457a4de9cff09741eeae25f7be09`。这只是公开指纹。源码版本 1.0.5+89，按 ABI 拆分后的 ARM64 versionCode 为 2089，包名为 top.nekoarc.rustdesk.rev。

## Windows x64

在编译原生库前指定一次 `SOURCE_DATE_EPOCH`，两个离线 EXE 与 MSI 打包时必须沿用同一值。本次发行使用 `1798444800`，对应 `2026-12-28T08:00:00Z`。新构建可用 `[DateTimeOffset]::UtcNow.ToUnixTimeSeconds().ToString()` 取值并记录。打包脚本会检查 DLL 中的时间，缺失或不一致会终止打包。

标准环境可用带 C++ 桌面开发负载的 Visual Studio、x64 MSVC、Windows SDK、ATL、LLVM/libclang、NASM、Ninja、Flutter、Rust MSVC 和已引导的 vcpkg。配置 VCPKG_ROOT、LIBCLANG_PATH 与 PATH。在开发者 PowerShell 中进入独立的 client 目录后执行。确保 Flutter 插件链接可创建。

~~~powershell
$env:RUSTUP_TOOLCHAIN = '1.90.0-x86_64-pc-windows-msvc'
$env:SOURCE_DATE_EPOCH = '1798444800'
$env:CARGO_PROFILE_RELEASE_LTO = 'thin'
$env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = '8'
$env:VCPKG_HOST_TRIPLET = 'x64-windows-static'
& "$env:VCPKG_ROOT\vcpkg.exe" install --triplet x64-windows-static --host-triplet x64-windows-static "--x-install-root=$env:VCPKG_ROOT\installed"
Push-Location flutter
flutter pub get --enforce-lockfile
Pop-Location
cargo build --locked --release --lib --features flutter,hwcodec,vram
cargo build --locked --release -p dylib_virtual_display
Push-Location flutter
flutter build windows --release --no-pub
Pop-Location
~~~

从 Flutter 的 Release 输出取完整目录，保留 librustdesk.dll、所有插件和 data。加入 target/release/deps/dylib_virtual_display.dll 和 client/LICENCE。CMake 直接输出 RustDeskRev.exe。比对 Windows 构建目录时，将编译器参数 `/wd"4100"` 与 `/wd4100` 视为等价，忽略换行差异。插件、主程序和 data 必须处在同一个安装根目录下。

MP5.1 重新构建了 Windows Flutter 界面、启动程序与原生库。上游协议版本与应用显示版本分开。构建机器没有使用完整 VS 安装。实际用便携 MSVC 14.44.35207、SDK 10.0.22621.0、CMake 与 Ninja，在临时构建目录把 /wd"4100" 等价写为 /wd4100，以 junction 代替 Flutter 插件符号链接，使用插件注册文件和 Flutter 的 CMake 安装步骤。libvpx 1.17.0 按所生成的项目清单由 MSVC 和 NASM 编译。上面的标准 VS 流程供另一台开发机复现，未经第二套独立 VS 环境验证。

## 打包

Windows x64 的虚拟显示驱动 USB Mobile Monitor IDD 由 Amyuni Technologies Inc. 提供（Copyright 2014-2021）。发行包保留原始文件和 `usbmmidd_v2/License.txt`。按许可说明，使用时可能出现广告页面。

构建 Windows 包时先从 [上游发行附件](https://github.com/rustdesk-org/rdev/releases/download/usbmmidd_v2/usbmmidd_v2.zip) 下载 usbmmidd_v2.zip。原始 ZIP 的 SHA-256 为 `629b51e9944762bae73948171c65d09a79595cf4c771a82ebc003fbba5b24f51`。在 client 根目录运行下列命令，暂存目录应尚未包含 usbmmidd_v2。脚本核验压缩包和五个文件，仅提取 x64 驱动、说明和许可。

```powershell
python -B tools/multipath/stage_amyuni.py usbmmidd_v2.zip "$env:WIN_STAGE"
```

Windows 两个离线 EXE 使用同一份校验后的程序文件。原生安装器由 libs/portable 的 rev-installer 模式打包，使用 Python Brotli 和锁定的离线 Cargo 依赖。迁移工具仍使用 ZIP。准备 Go 1.26.12、Python 3、Windows SDK 的 rc.exe、MSVC cvtres.exe 和 objcopy。工具在系统临时目录构建。WIN_STAGE 指向完整的 Windows 发行目录，包含 DLL、Flutter data、虚拟显示组件和 LICENCE。ZIP 将同一目录以 rustdeskrev-1.0.5-x86_64 为顶层目录打包。不要把配置、恢复点或安装程序放入 WIN_STAGE。

~~~powershell
$env:SOURCE_DATE_EPOCH = '1798444800'
Push-Location tools/release
go test -mod=readonly -count=1 ./...
go test -mod=readonly -count=1 -tags migration ./...
go test -mod=readonly -count=1 -tags nativeguard ./...
go test -mod=readonly -count=1 -tags msirecovery ./...
go vet -mod=readonly ./...
go vet -mod=readonly -tags migration ./...
Pop-Location
python -B tools/release/package.py "$env:WIN_STAGE" dist
python -B tools/release/package.py "$env:WIN_STAGE" dist --migration
~~~

最后一条只用于一次性迁移。普通安装器在临时工作区生成 Brotli 数据、SHA256 文件清单和仅负责备份恢复与就绪检查的 nativeguard。使用原生 Flutter 安装页与 Rust 文件安装命令。发布名与旧版查新接口一致。对两个 EXE 用 `--verify` 检查内嵌载荷，再逐文件比对 ZIP、MSI 提取结果。Windows 未签名。首次从 1.0.0 手动升级。后续版本按[更新说明](../../tools/release/UPDATES.zh-CN.md)验证和分发。使用相同通道覆盖，保留服务状态和路径。

在 Linux x64 构建首发迁移程序。Go 测试使用一次性目录，CLI 回归在普通用户的隔离容器内进行。此工具仅用于从原版迁移。后续在原 Linux 包管理器更新。

~~~bash
cd client/tools/release
CGO_ENABLED=0 go test -mod=readonly -tags migration -count=1 ./...
CGO_ENABLED=0 go build -mod=readonly -tags migration -buildvcs=false -trimpath -ldflags="-s -w -X main.version=1.0.5" -o /tmp/rustdeskrev-migrate .
python3 -B test_linux.py /tmp/rustdeskrev-migrate
~~~

Linux 发行包与 Windows MSI 都在 Debian 12 的干净打包环境内生成。依赖 dpkg、file、Python 3、rpm、rpm2cpio、cpio、wixl、msitools、cabextract、squashfs-tools、binutils、desktop-file-utils。准备 [AppImage type-2 runtime](https://github.com/AppImage/type2-runtime/releases/tag/continuous) 的 runtime-x86_64，实测版本对应 `fedfad51acc2860b2916a1eef32ba4a500ff31ef`。continuous 标签会变化，脚本只接受下列 SHA-256。完整交付包现有 AppImage 的前 944632 字节也是这份运行时，若要复现可用 `head -c 944632` 提取并校验。

在 client 根目录执行以下命令。RUNTIME、BUNDLE、WIN_STAGE 分别指向已核实的运行时文件、完整 Linux bundle、可在 Debian 内访问的完整 Windows 暂存目录。输出目录中不能已有同名文件。

~~~bash
printf '%s  %s\n' 617aa77314d57c8b8e4fae9c3f0b35af7b30d5529cb69e98f64f92510ed98a46 "$RUNTIME" | sha256sum -c -
python3 -B tools/multipath/test_release_payload.py
python3 tools/multipath/package_linux.py "$BUNDLE" "$RUNTIME" dist
export SOURCE_DATE_EPOCH=1798444800
(cd tools/release && GOOS=windows GOARCH=amd64 CGO_ENABLED=0 go build -mod=readonly -tags msirecovery -trimpath -buildvcs=false -ldflags "-s -w -H windowsgui -X main.version=1.0.5" -o ../../resume.exe .)
python3 tools/multipath/package_msi.py "$WIN_STAGE" dist --recovery resume.exe
~~~

MSI 采用安装产品版本 2.0.5，以便从 1.5.12 等试用包升级。应用名与界面仍显示 1.0.5。Debian 和 RPM 包的 Epoch 均为 1。后续 MSI 必须继续提高产品版本并同步调整文件标识。MSI 用独立的 UpgradeCode、64 位组件、安装状态、协议和服务。保留 R2 的默认目录方式，配置 REINSTALLMODE=amus，要求完整重写本应用的文件，使用内嵌的固定恢复助手执行事务内服务检查，按原会话恢复界面。验证阶段检查安装表并用 msiextract 比对原文件。DEB、RPM 的系统服务单元默认不启用。AppImage 不安装服务。后续发布同步更新不带末尾换行的 PRODUCT_VERSION、Flutter 版本和构建号、Windows 资源、诊断接收版本列表、文件摘要与分发说明。后端先放行新版本。保留已有版本用于升级和回退测试。

## 管理前端和账号 API

从解压源码的根目录执行。使用与锁文件兼容的现代 Node.js、npm 和 Go 1.26.12。Linux amd64 API 的 SQLite 驱动使用 CGO，静态编译要求 GCC 静态库。下列 api-out 应从空目录开始。只打包发行资源和仓库内的模板，不带开发服务器环境、用户数据库或日志。Node 测试和生产构建分别执行。

~~~bash
set -eu
(cd web && npm ci && node --test tests/diagnostics.test.mjs && npm run build)
mkdir api-out
cp -R api/conf api/resources api-out/
cp -R web/dist api-out/resources/admin
cp api/deploy/Dockerfile.mp51 api-out/Dockerfile
cp api/deploy/nginx.edgeone.conf.example api-out/
cp api/deploy/MP5.1.zh-CN.md api-out/README.zh-CN.md
cp api/LICENSE api-out/LICENSE
cp web/LICENSE api-out/LICENSE-web
(cd api && CGO_ENABLED=1 go build -mod=readonly -buildvcs=false -trimpath \
  -tags "netgo osusergo timetzdata sqlite_omit_load_extension" \
  -ldflags='-s -w -linkmode external -extldflags -static' -o ../api-out/apimain ./cmd)
(cd api && go test -race -count=1 ./service/diagnostics ./http/controller/diagnostics ./http/router)
docker build -t rustdeskrev/api:2.7-beta6-mp5.1 api-out
docker save rustdeskrev/api:2.7-beta6-mp5.1 | gzip -1 > rustdeskrev-api-2.7-beta6-mp5.1-docker-amd64.tar.gz
~~~

运行 API 全套测试需要在隔离环境中提供本地 Redis，使用空的临时数据库和合成账号。请勿将测试连接到现有账号库。离线镜像的已有账号保护会拒绝空白部署。首次测试一个独立账号站时，先按 API 源码说明准备隔离环境。

## 复核

以下命令从 client 根目录运行。在 Linux Docker 中使用隔离的双栈网段。测试容器需要 NET_ADMIN 来模拟延迟、丢包和 NAT，宿主需要可用的 netem 与 NAT 模块。不要挂载真实桌面、用户配置、数据库或 Docker 控制套接字。不要在生产机器上复用测试地址。BUNDLE 指向 Linux 客户端可执行文件所在目录，SERVER_DIR 指向已解压的服务器包，两者使用绝对路径。

~~~bash
docker build -t rustdeskrev/qa:local - < tools/multipath/qa.Dockerfile
for mode in v6-quic v6-kcp v6-mtu v6-tun v6-delay v6-block v6-recover; do
  python3 -B tools/multipath/qa.py "$BUNDLE" "$SERVER_DIR" --mode "$mode" --congestion bbr
done
python3 -B tools/multipath/qa.py "$BUNDLE" "$SERVER_DIR" --mode all --congestion bbr
python3 -B tools/multipath/qa.py "$BUNDLE" "$SERVER_DIR" --mode v6-parallel --condition lossy --sample defaults --congestion bbr
python3 -B tools/multipath/qa.py "$BUNDLE" "$SERVER_DIR" --mode v6-load --condition lossy --sample isolated --congestion bbr
python3 -B tools/multipath/qa.py "$BUNDLE" "$SERVER_DIR" --mode active
python3 -B tools/multipath/qa.py "$BUNDLE" "$SERVER_DIR" --mode queue
python3 -B tools/multipath/qa.py "$BUNDLE" "$SERVER_DIR" --mode stress --congestion bbr
python3 -B tools/multipath/qa.py "$BUNDLE" "$SERVER_DIR" --mode queue --condition lossy --congestion bbr --frames Y
python3 -B tools/multipath/qa.py "$BUNDLE" "$SERVER_DIR" --mode quic-load --condition narrow --congestion bbr --input-timing
python3 -B tools/multipath/qa.py "$BUNDLE" "$SERVER_DIR" --mode tcp-load --condition narrow
python3 -B tools/multipath/qa_shared.py "$BUNDLE" "$SERVER_DIR" --udp-relay
python3 -B tools/multipath/qa_shared.py "$BUNDLE" "$SERVER_DIR"
cargo test --locked --release --lib --features flutter,hwcodec,unix-file-copy-paste --no-run
(cd flutter && flutter test --no-pub)
~~~

all 包含 22 种单会话场景。模式 sequential、sequence-off、sequence-relay 验证顺序映射、对照及中继后的直连。queue、stress、tcp-load 和 quic-load 将测试端编码器固定为 VP9 并核验。比较拥塞控制时保持相同 condition，改变 --congestion bbr 或 cubic，并用 --frames N 对照单流。若只复现双出口对照的 MP2 部分，把 `--mode all` 改为 `--mode multi-exit`。active 另外测试约四分钟的持续输入。qa_shared.py 启动八个 X11 客户端和一个共用服务容器。queue 在约一分钟内核对 600 个字符，并从合成画面中读取时间码。stress 结合弱网、连续输入与两次断路。时间码测试的两端需共用同一内核的单调时钟。可在 queue、stress、tcp-load 和 quic-load 下加 --input-timing 逐次记录合成按键从发起到达测试终端的时间。结果包含 xdotool 进程与桌面事件处理开销，单独与同样方式运行的对照组比较。各模式串行执行，先确认测试网段与现网不冲突。需要支持 isolated 网关与双栈网络的 Docker Engine。测试记录只包含合成输入的统计和状态。

将 Cargo 输出的 librustdesk-哈希 测试程序复制到单独目录并命名为 desktop-test。TEST_DIR 指向该目录。先用普通模式跑传输与选路，再单独开启回环 NAT 对照实验。服务端脚本独立测试端口与限流规则。

~~~bash
for lab in 0 1 2; do
  docker run --rm --network none --cap-drop ALL --security-opt no-new-privileges \
    -e RDMP_NAT_LAB="$lab" -v "$TEST_DIR:/test:ro" -v "$PWD/tools/multipath:/tools:ro" \
    -v "$SERVER_DIR/bin:/server:ro" rustdeskrev/qa:local \
    bash /tools/test-local.sh /server/hbbs /test/desktop-test
done
docker run --rm --network none --cap-drop ALL --security-opt no-new-privileges \
  -v "$PWD/../server/tests:/tests:ro" -v "$SERVER_DIR/bin:/server:ro" \
  rustdeskrev/qa:local python3 -B /tests/observer_local.py /server/hbbs
~~~

回环脚本会创建一次性身份并在退出时清理。图形、真实网络接口和常规 WebRTC 测试需要相应的隔离运行环境。模式 2 用同一台 hbbs 验证两种步长、组合及不规则端口对照。实测结果及边界见 [1.0.0 验收报告](MP5.1.zh-CN.md)。

### 生成 MP3 性能报表

在新的实验目录保存合成测试的标准输出，用 Python 3.10 或更新版本汇总。下例在 client 下执行，实验目录应为空。BUNDLE 和 SERVER_DIR 仍分别指向解压的图形客户端与服务端。首帧测试仅计时从发出控制端启动命令到检测到首帧日志，随后清理，无需等待整分钟。

~~~bash
QA=tools/multipath
mkdir -p .cache/mp3
python3 -B "$QA/qa.py" "$BUNDLE" "$SERVER_DIR" --mode tcp-load --condition narrow --first-frame-only
python3 -B "$QA/qa.py" "$BUNDLE" "$SERVER_DIR" --mode queue --condition lossy --congestion cubic --frames N >.cache/mp3/mp3-demo-ab1-cubic-lossy.log
python3 -B "$QA/qa.py" "$BUNDLE" "$SERVER_DIR" --mode queue --condition lossy --congestion bbr --frames N >.cache/mp3/mp3-demo-ab2-bbr-lossy.log
python3 -B "$QA/qa.py" "$BUNDLE" "$SERVER_DIR" --mode queue --condition lossy --congestion bbr --frames Y >.cache/mp3/mp3-demo-ab3-new-lossy.log
python3 -B "$QA/qa_summary.py" --output .cache/mp3/report .cache/mp3/mp3-demo-ab*.log
~~~

日志名遵循 `mp3-组名-ab序号-版本-条件.log`。组名使用小写字母开头的英文和数字，组内序号唯一。版本 old 使用单独重建的 MP2.1 客户端、MP2.1 服务端，传 `--frames N` 且省略拥塞参数。new 为 MP3 BBR 按帧，bbr 和 cubic 为 MP3 单流，tcp 和 quic 分别使用 `--mode tcp-load`、`--mode quic-load` 与 `--congestion bbr`。条件取 standard、lossy 或 narrow。计时输入单独分组。报告目录必须尚不存在。工具会核对运行参数、成功标记、输入和样本统计，不会自动识别运行版本。请先按 SHA256SUMS 确认交付物。

每组每个条件至少三个完整对照，轮换版本运行顺序。打印出的报告含逐轮数据、各时间点样本与分组结果。单独保存失败轮次和补跑序号，勿在原日志上重跑。只给该工具合成测试的输出，避免导入个人桌面或应用日志。
