# iOS 控制端开发日志

记录 `apps/rc-ios` 和 `crates/rc-ios` 从无到有的过程：每一步做了什么、遇到什么问题、为什么这样解决。交接说明见同目录的 [HANDOFF.md](HANDOFF.md)。

## 2026-11-28

### 目标与范围

- 参照 Android 端（`apps/rc-android`），做一个 iPhone / iPad 用的控制端，用来控制运行 `remote-control.exe` 的 Windows 电脑。
- 测试设备只有 iPad，没有 Mac，也没有付费的 Apple 开发者账号。所以编译和打包都在 GitHub Actions 的 macOS 机器上做，安装靠用免费 Apple ID 侧载。
- 第一版只做核心功能：设备列表、全屏控制、触控板和直触两种触控模式、滚轮、键盘条。导播台、窗口卡片、虚拟显示器、画质档位、声音以后再做。

### 架构选择

Android 端的网络部分全部在 Rust 里（`crates/rc-android` 的 `engine.rs`、`session.rs`、`store.rs`），JNI 只是外面薄薄一层。这部分和平台无关，iOS 直接复用：

- 新增 `crates/rc-ios`，编成静态库 `librc_ios.a`，对外提供 C 接口。接口和 Android 的 `RcNative` 一一对应，对应的头文件是 `apps/rc-ios/RcCore/include/rc_core.h`。
- `crates/rc-android/src/lib.rs` 里只把 `engine`、`session` 两个模块改成 `pub`，其余没有改动。
- 握手时 iOS 端自报的平台仍是 `PLATFORM_ANDROID`。电脑端把它当成一部手机，所以现有的 exe 不用改。

另一个方案是在 Swift 里重写网络层。没有选它，因为要重新实现 iroh、QUIC 和 FEC，工作量大，还容易和 Android 的行为对不上。

### App 结构（SwiftUI + UIKit，XcodeGen）

| 目录 | 内容 |
|---|---|
| `Core/` | `RcBridge`：调用 C 接口，把回调转回主线程。视频帧直接送解码，不经主线程。`LanTargets`：读取本机 Wi‑Fi 网段 |
| `State/AppModel.swift` | 对应 Android 的 `RcViewModel`：会话状态、设备列表、偏好设置（存在 UserDefaults） |
| `Video/VideoPipeline.swift` | 把 Annex B 码流转成 AVCC 格式，交给 `AVSampleBufferDisplayLayer` 硬件解码。每帧都标记为立即显示，不做缓冲 |
| `Session/RemoteScreenView.swift` | 一个 UIView，处理全部输入：手指、Apple Pencil、iPad 触控板和鼠标、外接键盘 |
| `Session/SessionView.swift`、`KeyBar.swift` | 顶部胶囊菜单、连接中的提示卡片、键盘条、滚轮 |
| `Devices/DevicesView.swift` | 设备列表、添加连接码、设置 |
| `Logic/` | 不依赖 UIKit 的纯逻辑（坐标映射、触控板加速曲线、Annex B 解析、扫描码、JSON 模型、网段计算），单元测试只编译这部分 |

手势逻辑逐条照搬 `FullscreenScreen.kt`，包括阈值：长按 380 ms，双击间隔 260 ms，单击判定 8 pt 内，捏合阈值 18 pt。加速曲线也照搬，慢速 0.45×，快速最高 2.45×。为了让两端的手感一致，阈值没有按 iOS 的习惯重新调。

iPad 上 Android 没有的部分：外接键盘按键先由 HID usage 转成 set 1 扫描码再发给电脑；触控板和鼠标按绝对坐标移动电脑指针，支持左右键，双指滑动转成滚轮；Apple Pencil 按压感笔发送。

### 局域网发现

Android 端向子网广播地址和 `255.255.255.255` 发 UDP 查询包（端口 47821）。iOS 没有 `com.apple.developer.networking.multicast` 权限就会丢掉广播包，而这个权限要向苹果申请，只发给付费开发者账号。

解决办法：App 把同一网段内的每个主机地址都通过 `rc_set_broadcasts` 交给引擎，引擎逐个单播发查询包。单播只需要用户在系统弹窗里允许「本地网络」。网段大于 /23 时只扫本机所在的 /24。引擎代码不用改，原来的 `set_broadcast_addrs` 本来就接受任意 IPv4 地址列表。

### CI：`.github/workflows/ios.yml`

在 macos-15 上依次运行 `build-core.sh`（为真机和模拟器两个目标编 Rust，打包成 xcframework）、`xcodegen generate`、模拟器上的单元测试，最后在不签名的情况下构建并打包成 `remote-control.ipa`，作为 artifact 上传。

### 排错记录

一共 7 次推送，前 6 次失败，第 7 次通过。

| 提交 | CI 结果 | 问题 | 处理 |
|---|---|---|---|
| 469005e | 失败 | `build-core.sh: Permission denied` | 8b9f346：在 git 里给脚本加执行位，workflow 改成用 `bash` 调用 |
| 8b9f346 | 失败 | `netdev 0.46.3`：`cannot find type in6_ifreq in crate libc` | 17ed902，见下 |
| fbc7c7b | 取消 | 修了换行符和几处 SwiftUI API，没等 CI 跑完就接着推了下一个修复 | — |
| 17ed902 | 失败 | `netwatch 0.19.3`：libc 中缺少 `RTM_VERSION`、`RTAX_DST` 等 22 个常量 | 6599ae6，见下 |
| 6599ae6 | 失败 | 链接阶段找不到 `_nw_path_monitor_*` 等符号 | 782eb49：`project.yml` 里加上 `Network.framework` |
| 782eb49 | 失败 | `LogicTests.swift:13` 类型检查超时 | d607dbf：把一长串数组 `+` 拆开 |
| d607dbf | **通过** | — | run 46158194847，产出 4.8 MB 的 IPA |

**netdev（17ed902）**：iroh 依赖的 `netwatch` 用 `netdev` 读取网卡信息。`netdev` 在所有苹果平台上都会用 `libc::in6_ifreq`，但 libc 0.2.191 只在 `target_os = "macos"` 下定义这个类型。做法和仓库里已有的 `vendor/iroh` 一样：把 netdev 0.46.3 原样放进 `vendor/netdev`，iOS 下用本地定义的同布局结构体，并用编译期断言保证大小是 288 字节，最后用 `[patch.crates-io]` 指过去。详见 `vendor/netdev/PATCHES.md`。`remote-control` 和 `rc-relay` 用的是 netdev 0.45，不受影响。

**libc（6599ae6）**：libc 0.2.190 起，把 `net/route.h` 里的路由常量（`RTM_*`、`RTAX_*`、`RTF_*`）挪进了 `cfg(target_os = "macos")`，netwatch 在 iOS 上就编不过了。我下载 0.2.187 到 0.2.191 的源码逐个核对，0.2.189 是最后一个对 iOS 也提供这些常量的版本。于是在 `crates/rc-ios/Cargo.toml` 里写 `libc = "=0.2.189"`，只对 iOS 目标生效。Cargo 对同一个依赖只选一个版本，所以整个工作区的 libc 都从 0.2.191 退到了 0.2.189。

### 其他坑

- 这台 Windows 机器上，用编辑工具写出的文件是 CRLF 换行，而仓库关闭了 `core.autocrlf`，第一次提交就把 CRLF 带进了仓库。fbc7c7b 把新文件全部改回了 LF。以后在这台机器上提交前要检查换行符。
- `Character(ch.lowercased())` 在小写结果多于一个字符时会直接崩溃，改成了更稳妥的 `ch.lowercased().first ?? ch`。
- `ToolbarItemGroup(placement: .topBarTrailing)` 要 iOS 17 才有，部署目标是 iOS 16，所以改用 `.navigationBarTrailing`。
- 计时器统一改用 target/selector 写法，预防 Swift 并发检查对闭包报 actor 隔离错误（这条是预防性的，CI 没报过）。

### 截至当天的状态

- 分支 `feat/ios` 只推到了 fork Leonhart999/remote-control，原仓库没有推送，也没有提 PR。
- CI 通过，IPA 本地副本在 `D:\AI\scratch\rc-ios-ipa\remote-control.ipa`。
- **还没有在真机上运行过。** 视频解码、局域网单播发现、手势手感都要在 iPad 上验证。

## 2026-11-29 UI 美化：Liquid Glass（分支 `ios-glass-ui`，版本 0.2.0）

参照 twostraws/SwiftUI-Agent-Skill（swiftui-pro）和 heyparsadev/liquid-glass-skill 重做了界面，功能和交互逻辑不变。

- **部署目标仍是 iOS 16。** 所有玻璃 API 都收在 `UI/GlassCompat.swift` 里，用 `#available(iOS 26.0, *)` 隔开：iOS 26 及以上是 Liquid Glass，更早的系统沿用原来的 ultraThinMaterial 外观。设计常量放在 `UI/Theme.swift`，新增两个颜色资源 `Canvas`、`Surface`。
- **设备列表**（内容层，不用玻璃）：从 List 改成自适应卡片网格（iPad 横屏多列，窄窗口单列）。卡片上有状态图标块、路径、延迟、「已记住」标签，以及原来的同意、拒绝、记住和菜单操作。添加连接码改用系统 `PasteButton`，不会再弹出粘贴授权提示。iOS 26 上导航栏下方加了一行副标题，显示在线台数和本机 ID。
- **会话画面**（功能层，用玻璃）：顶部的断开、触控模式、恢复原大小、键盘、更多这几个按钮各自是一块玻璃，放在同一个 `GlassEffectContainer` 里，恢复原大小按钮出现时会从相邻按钮里长出来；键盘栏打开时，键盘按钮用强调色着色。键盘栏是一整块玻璃面板，按键按功能分组，用 SF Symbols 显示。滚轮是一个玻璃圆盘，按下的方向会高亮。连接状态卡和提示条也改成了玻璃。
- **无障碍**：图标按钮都有中文标签；滚轮支持 VoiceOver 的调节和命名动作；提示条会朗读出来；开启「减弱动态效果」时只做淡入淡出；开启「按钮形状」时玻璃按钮会显示描边。
- linter `check_glass.py --target 16.0` 报 0 个错误、0 个警告。剩下 3 条 info 都是 27.2 SDK 的改名提示，因为要兼容 iOS 16，所以没改。

## 2026-11-29 v0.5.5 引擎 + Android 功能移植（分支 `ios-v0.5.5`，版本 0.3.0）

用 triad-dev 流程完成：Claude 主写，Gemini 出第二份方案并审文案，Codex 移植手势状态机并审 PR。

- **合并上游 v0.5.5**（`6860e1d`）：只在 `Cargo.toml`（保留 iOS profile 和 netdev 补丁，加上游的 android-dist 包覆盖）和 `crates/rc-android/src/lib.rs`（`doctor`、`engine`、`session` 改成 `pub`）冲突。依赖版本除 libc 外没变，0.2.189 的锁定继续有效。
- **C 接口**：`on_cursor_shape` 加了显示尺寸 `disp_w/disp_h`（高 DPI 显示器上光标图比显示尺寸小，热点按比例缩放，同 Android `FullscreenScreen.kt`）；新增 `rc_set_primary_relay`、`rc_network_changed`、`rc_on_foreground`、`rc_on_background`、`rc_diagnose_network`。检测报告是给 Android 写的，`rc_diagnose_network` 把标题和设备行里的 Android 换成 iOS / iPadOS，上游 `doctor.rs` 不改；有 Rust 单元测试，CI 新增 `cargo test -p rc-ios`。
- **手势**：Codex 把 `TouchGestureLogic.kt`（739 行）和 22 个测试 1:1 移植成 Swift，阈值、回调顺序、单精度中间值都照搬。`RemoteScreenView` 只负责收集触点、定时器和回调实现，旧的内联状态机、惯性甩尾和蓝色拖拽圈删掉。直触 + 虚拟显示器时最多 10 指原样作为 Windows 触控发出（同 Android）。虚拟显示器只在客户端发 `Msg::VirtualDisplay` 时由电脑创建，Android 界面没有发它的入口，iOS 也没加。
- **导播台**：连上后先进导播台，布局规则移植自 `HubLayout.kt`（并排或上下，看哪种预览更大）。预览和全屏共用一个 `AVSampleBufferDisplayLayer`，哪个视图显示就把层接过去。窗口卡片、Dock 置顶某个应用、显示器切换、点卡片聚焦窗口、再点进全屏；导播台预览固定 720p / 15 fps / 1.5 Mbps，全屏用用户选的画质。
- **键盘**：打开键盘栏不再自动弹系统键盘；「系统键盘」「电脑键盘」两个开关；完整电脑键盘行布局同 Android，方向键、退格、Delete 按住连发（400 ms 后每 45 ms）。修饰键改成 Android 的粘滞逻辑：点一下按下并在下一个键后松开，380 ms 内连点两次锁定（`Logic/ModifierLatch.swift`，有单测）。
- **其他**：放大后左下角移动轮盘（6% 死区、1.4 次方响应，同 Android）；首选中转；网络检测（`NWPathMonitor` 取网络类型，`getifaddrs` 取地址，VPN 用 `CFNetworkCopySystemProxySettings` 的 `__SCOPED__` 判断，避免把系统自带的 utun 当成 VPN）；网络变化去抖 1 秒后通知引擎；⟳ 锁定方向。
- **后台**：只在 `.background` 暂停画面（`.inactive` 也包括分屏、控制中心，画面还在屏幕上）。申请约 30 秒后台时间；回来时如果实际离开超过 3 分钟就断开，因为引擎的计时器在挂起期间可能不走。
- **声音**：Android 端也没有，没做。
- **CI**：第一次推送（`160c96e`，run 46263685434）全部通过。

## 2026-11-30 – 2026-12-01 v0.4.0–0.4.3 与 0.4.4 全量审查修复

- **0.4.0–0.4.3**：合入上游 v0.5.6 引擎（`dfac93e`）；补齐网络状态（`unreachable`/`public`）、可折叠网络检测、手动检查 GitHub `ios-v*` 更新、导播台记住请求横幅、返回二次确认、全屏自动淡出工具栏、键盘栏视图抬升、UIKit 草稿框、Apple Pencil 倾角与双击橡皮擦、主线程串行化 `displayLayer`、旋转布局修复、实时统计读数与持久化外观设置（跟随系统 / 浅色 / 深色）。
- **0.4.4 全量审查修复（分支 `ios-v0.4.4`）**：对 0.4.3 做全量静态审查后集中修复：
  - **后端 / 共享引擎（兼容已发布 v0.5.6 主机）**：修复 `Engine::on_foreground` 未进入 Tokio 运行时导致只走中转回前台直接 abort 的严重崩溃；为全部 37 个 `rc_*` 导出加 `catch_unwind`；移植上游帧队列满丢 P 帧请求关键帧与传输层修复（恢复关键帧分片补发、loss 衰减与去重、BBRv3）；`Msg::Monitors` 解码同时兼容 v0.5.6 与上游扩展格式；新增 `Msg::WatchWindows`（全屏停抓窗口缩略图）；`store.json` 原子写盘与损坏备份；修复 `Cargo.lock` 中 `rc-ios` 版本漂移并为 `RcCallbacks` 加编译期大小断言与字段偏移单测；新增可选的 48 kHz Opus→PCM16 声音流（纯 Rust `rusty-opus`，默认关闭）。
  - **输入与视频**：修复 `paused` 状态清掉本地粘滞修饰键、`ScrollWheel` 手势取消不停滚动、外接键盘 Cmd→Win 泄露与按住不连发、草稿框失焦后硬件键丢失、电脑键盘展开时顶部 ⌫ 删隐藏草稿、拼音组字修饰键组合、Apple Pencil 手掌误触/240 Hz 合并采样/取消发 phase 4/悬停隔离、外接鼠标中侧键映射与缩放贴边平移、触控板系统指针隐藏与备用箭头、窗口卡片进全屏自动缩放；视频管线加在途帧背压、`AVSampleBufferDisplayLayer` 失败通知监听、1.5 s 关键帧定时重试、单调时钟节流与解码失败提示。
  - **界面、无障碍与构建**：修复 0.4.3 浅色外观下白色写死控件、全屏状态卡按钮误导与无首帧拦截盲点、窗口卡片稳定排序、设备列表全局 toast 与本地网络权限检测引导、设置改名下滑保存、Network Doctor iOS 措辞适配、中文本地化、VoiceOver 页面与状态播报、智能反转豁免、`AudioPlayer`（`AVAudioEngine`）播放电脑声音；CI 固定 Rust 1.100.1 与 XcodeGen 2.42.0、独立逻辑测试 scheme、自动选配 SDK 模拟器并输出 IPA 元数据摘要。

