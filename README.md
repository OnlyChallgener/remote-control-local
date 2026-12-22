<div align="center">
  <img src="apps/remote-control/assets/icon.svg" width="84" alt="Remote Control" />
  <h1>Remote Control</h1>
  <p><strong>简体中文</strong> · <a href="README.en.md">English</a></p>
  <p>
    <img src="https://img.shields.io/badge/Platform-Windows%2010%2F11%20%7C%20macOS%2013%2B%20(Beta)%20%7C%20Linux%20(Beta)%20%7C%20Android%2010%2B%20%7C%20iOS%2016%2B%20(Beta)-475569?style=flat-square" alt="Platform" />
    <a href="LICENSE"><img src="https://img.shields.io/badge/License-AGPL--3.0-64748b?style=flat-square" alt="License" /></a>
  </p>
  <p><strong>开源、免账号的跨平台远程桌面、终端与 AI Agent 控制工具</strong></p>
  <p>基于 Rust & iroh · Windows / macOS / Linux 三端互控 · 4K / 144 fps / 4:4:4 · 双向文件传输<br />虚拟屏 / 隐私屏 / Xbox 手柄 / 虚拟键鼠 · 支持自建中转</p>
  <p>
    <a href="https://github.com/Peteroooooooo/remote-control/releases/latest"><strong>下载最新版 (GitHub)</strong></a> ·
    <a href="https://cnb.cool/peteroooooooo/remote-control/-/releases"><strong>国内镜像 (CNB)</strong></a>
  </p>
  <p>
    <a href="https://peteroooooooo.github.io/remote-control/?lang=zh"><strong>在线预览 →</strong></a>
  </p>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/lobby-devices-dark.png" />
    <source media="(prefers-color-scheme: light)" srcset="docs/images/lobby-devices-light.png" />
    <img src="docs/images/lobby-devices.png" width="800" alt="Remote Control 大厅界面" />
  </picture>
</div>

> [!IMPORTANT]
> **更新须知**：大版本迭代**不保证向后兼容**。升级时请将**所有 Windows / macOS / Linux 电脑端、Android / iOS 端及自建中转（`rc-relay`）同时更新到最新版本**，新旧混用可能导致连不上或中途断连。

---

## 核心特性

- **高刷高清、跨平台互控**：Windows、macOS（测试版）与 Linux（测试版，支持 X11 / Wayland 及无头服务端）均可互控，最高 144 fps、4:4:4 清晰文字和无损音质（Windows / macOS 被控静音也能听声音），支持双向文件剪贴板、跨屏拉窗、自定义快捷键与一键隐藏（老板键）；Windows 被控另支持无屏建虚拟屏（60–240Hz 刷新率）、按屏独立缩放、多屏独立副窗、游戏鼠标与锁屏控制。
- **双向文件与文本传输**：Windows / macOS / Linux / Android / iOS 全端支持直传文件、文件夹与文本，支持断点续传、离线队列投递、接收确认/拒收与自定义保存目录；锁屏或撤权时实时中断保护。
- **隐私屏**：远控时一键遮住对方屏幕并锁住本地键鼠，防旁人偷看，支持连上自动开、断开自动锁屏（支持 Windows 与 macOS 被控）。
- **手机 / 平板导播台**：Android 与 iOS（测试版）都能控 Windows、macOS 与 Linux，连上就能实时预览桌面与所有窗口；支持触控板 / 直触双模式、悬浮键盘和外接键鼠；Android 另有双向剪贴板同步、虚拟屏刷新率选择、原生多点触控、虚拟手柄与虚拟键鼠（内置 FPS / MMO 预设、自定义布局编辑器、轮盘快捷键、连发、陀螺仪瞄准与分享码导入导出，见 [Android 指南](docs/guides/android.md)），iOS 另有画中画与 Apple Pencil（[iOS 指南](docs/guides/ios.md)）。
- **Xbox 手柄**：Windows 被控支持实体手柄直通与 Android 屏幕虚拟手柄（最多 4 个、带震动）。
- **原生 AI Agent 与命令行**：一键装好 Skill，Claude Code / Codex 就能跨电脑干两件事——**像人一样直接看屏幕点桌面软件**（截屏、识别按钮、点击输入，无需命令行），以及**远程跑命令、传文件**。
- **轻量免账号**：Windows 单个约 24 MB exe 双击即用，macOS 为原生 App（[macOS 指南](docs/guides/macos.md)），Linux 提供 `desktop` / `desktop-legacy`（`.deb`）与 `headless`（`.tar.gz`）三种变体，免注册登录，支持自定义主题与扫码连接。
- **弱网稳定，连不上也能用插件组网**：全程端到端加密，手机热点和跨境网络也不容易卡顿；如果两台设备直接连不上，Windows 和 Android 端可以直接在软件的**插件**里一键装好 EasyTier，填同一个房间名和密码（或扫码）就能跨网连通，也支持自建中转和一键网络诊断。

---

## 与同类工具对比

| 维度                  | Remote Control                                                              | RustDesk                             | Sunshine / Apollo + Moonlight          | UU 远程                                            | ToDesk / 向日葵                             |
| --------------------- | --------------------------------------------------------------------------- | ------------------------------------ | -------------------------------------- | -------------------------------------------------- | ------------------------------------------- |
| **平台**        | Win + macOS / Linux（测试版）；Android + iOS（测试版，仅主控）              | 全平台（含网页版）                   | 全平台（Apollo 服务端仅 Win）          | 全平台                                             | 全平台                                      |
| **账号与收费**  | 免账号 · 开源免费                                                          | 免账号 · 开源（Pro 服务端收费）     | 免账号 · 开源免费                     | 需登录 · 闭源（高画质需 VIP）                     | 需注册 · 闭源（高画质需付费）              |
| **连接方式**    | 直连优先 · 内置 EasyTier 插件（Win / Android）· 可自建中转                  | 直连优先 · 有免费公共中转，也可自建 | 局域网 / 自己组网（无中转）            | 官方多线中转，开箱即用                             | 官方中转，开箱即用；向日葵有开机硬件        |
| **画质与声音**  | 最高 4K 144 fps · 4:4:4 · 高音质系统音频（无 HDR / 麦克风）               | 最高 120 fps · 4:4:4 · 支持 AV1    | 120+ fps · 4:4:4 · 支持 AV1 和真 HDR | 免费 30 fps（含麦克风）；VIP 支持 4K 144 fps / HDR | 免费 1080p 30 fps；付费支持 4K 144 Hz / HDR |
| **多屏与隐私**  | 隐私屏 + 跨屏拉窗；虚拟屏与逐屏缩放仅 Win                                   | 虚拟屏 + 隐私屏 + 多屏切换           | Apollo 自动建虚拟屏（支持 HDR）        | 免费有防窥屏；VIP 支持虚拟屏与副屏                 | 支持虚拟屏、隐私屏（多需付费）              |
| **手机操控**    | 导播台 + 触控板/直触；安卓支持虚拟手柄与自定义键鼠，iOS 支持画中画与 Pencil | 全屏 + 触控板/直触                   | 原版偏全屏；Artemis 支持触控板/直触    | 全屏 + 游戏键位（VIP 有云键位）                    | 全屏 + 触控板 / 蓝牙键鼠（部分付费）        |
| **手柄**        | Xbox 360 手柄与震动（仅 Win 被控）                                          | 不支持                               | 原生多手柄（含 PS 陀螺仪）+ 虚拟手柄   | 免费支持实体与虚拟手柄                             | 支持手柄映射（多为付费）                    |
| **AI / 命令行** | 原生 CLI（终端 / 文件 / 桌面操控），可接入 Claude Code / Codex              | 无官方 CLI（社区有第三方 MCP）       | 无                                     | 内置 `uuyc-cli`（设备管理与终端）                | 无官方 CLI                                  |

> 注：以上基于 2026 年 12 月公开信息整理，各产品更新较快，有出入欢迎提 PR 或 Issue 纠偏。

**什么情况下更建议选别的工具？**

- 需要 **手机被控 / 网页版**，或者需要**开箱即用的成熟 macOS / Linux 商业方案** → 选 **RustDesk** 或商业远控。
- 主要用来**串流 3A 游戏**（真 HDR、AV1、PS 手柄陀螺仪）→ 选 **Sunshine / Apollo + Moonlight / Artemis**。
- 想要**官方自带商业中转线路**、网游云键位、强反作弊网游兼容或硬件开机棒 → 选 **UU 远程、ToDesk 或向日葵**。

---

## 目前的局限

- **平台与测试版**：暂不支持 Windows ARM64 和网页版；手机只能控电脑，不能被控。macOS、Linux 和 iOS 目前是测试版——macOS 与 Linux 暂不支持虚拟屏、手柄与自动更新（Linux 桌面端暂不支持隐私屏，且需系统 FFmpeg / PipeWire 或 X11 运行库），iOS 需要自己签名安装。
- **没有官方免费中转服务器**：默认靠两台设备直连或打洞。如果公司、校园网环境太严直连不上，Windows / Android 端直接在**插件**里一键装好 [EasyTier](https://github.com/EasyTier/EasyTier) 插件就能跨网连通；macOS / Linux / iOS 可手动用 EasyTier 组网，或者自己搭一台 `rc-relay` 中转。
- **画质与外设**：不支持真 HDR、AV1 编码，也没有 USB / 打印机转发；手柄只支持在 Windows 端模拟 Xbox 360，不含 PS 陀螺仪，无官方网游云键位（Android 端支持本地自定义与分享码虚拟键鼠）；仅使用系统原生用户态输入，不安装内核键鼠驱动，部分强反作弊网游可能拦截输入。
- **声音与连接**：只能听对方电脑的声音，不能传本机麦克风；同一时间只允许一台设备控制，不支持远程开机。

---

## 网络能力与自建中转

| 网络环境                                 | 连接方式                                                                   |
| ---------------------------------------- | -------------------------------------------------------------------------- |
| 同一局域网 / Wi-Fi                       | 局域网直连（1~5 ms）                                                       |
| 普通家用宽带 / 有 IPv6 或公网 IP         | 直连 / 自动打洞直连                                                        |
| 公司、校园网等连不上的复杂网络           | **先开软件内置的 EasyTier 插件**（Win / Android），其他平台可手动组网      |
| 仍不通、防火墙封死 UDP，或追求最稳线路   | **自建 `rc-relay` 中转**（UDP 被封自动切 TCP）                             |

> [!TIP]
> **跨网连不上怎么办？按这个顺序来：直接连 → 开 EasyTier 插件 → 自建中转**
>
> - **默认没有免费中转**：公共节点只帮设备“牵线搭桥”，画面、声音和键鼠数据绝不经过它。
> - **最省事的办法（Windows / Android）**：打开软件里的 **「插件 → EasyTier」** 一键安装，把要互联的设备填成**同一个房间名和密码**（或者直接扫房间二维码），就能跨网自动发现并连上——优先直连，实在不通会自动走公共或自建节点转发，不用自己去下载配置第三方软件。
> - **追求更低延迟 / 全平台通用**：自己搭一台 `rc-relay` 中转服务器（见[第 5 节](#5-部署自建中转无法直连时必需)），独享带宽更稳，macOS / Linux / iOS 也能一起用。

桌面端常驻节点默认监听 `47820/UDP`，方便已配对的设备在固定局域网或 VPN 地址上重连。端口被占用时自动改用系统分配的端口；这不固定路由器的公网映射。

- **弱网与跨境优化**：全链路基于 QUIC，结合拥塞控制与动态 FEC 抗丢包，手机热点和跨境网络下更稳、不攒延迟。
- **UDP 快速通道 + 多中转切换**：`rc-relay` 优先走 `7843/UDP`（被封自动回退 TCP），支持同时连多台自建中转按延迟自动择优与故障切换。
- **网络诊断**：在 **「设置 → 网络诊断」** 或运行 `remote-control doctor` 一键检查 IPv6、防火墙与中转连通性。

---

## 快速上手

### 1. 远程桌面（Windows / macOS / Linux）

- **Windows**：从 [GitHub Releases](https://github.com/Peteroooooooo/remote-control/releases/latest) 或 [CNB 国内镜像](https://cnb.cool/peteroooooooo/remote-control/-/releases) 下载 `remote-control.exe` 直接运行。双击以普通用户权限运行；如需点击控制管理员窗口（任务管理器、安装程序等）、查看 UAC 弹窗、发送 `Ctrl+Alt+Del` 或锁屏解锁，请安装后台服务（见[第 3 节](#3-后台服务与常驻)）。
- **macOS（测试版，macOS 13+）**：从 [GitHub Releases](https://github.com/Peteroooooooo/remote-control/releases) 下载 `arm64` 或 `x86_64` 压缩包，拖入「应用程序」运行；未公证放行、系统权限与键位说明见 [macOS 使用指南](docs/guides/macos.md)。
- **Linux（测试版，amd64 / arm64）**：从 [GitHub Releases](https://github.com/Peteroooooooo/remote-control/releases) 下载 `desktop`（`.deb`，Ubuntu 24.04，X11 + Wayland Portal）、`desktop-legacy`（`.deb`，glibc 2.28+，Debian 11/12 & Ubuntu 20.04+，X11）或 `headless`（`.tar.gz`，glibc 2.28+，AlmaLinux 8 / Debian 11-12 / Ubuntu 20.04+，纯终端 / `exec` / `cp` 无头服务），详见 [Linux 打包与选型说明](apps/remote-control/src/linux/PACKAGING.md)。

局域网内自动发现对方，点「控制」即连；跨网络复制连接码（或扫码），主控端直接 `Ctrl+V` / `⌘V` 粘贴。常用电脑点「记住」并设为「我的设备」后可免确认直连；虚拟屏（支持 60–240Hz 刷新率）、按屏缩放、独立副窗（仅 Windows 被控）、跨屏拉窗与隐私屏均在工具栏菜单一键开启，Windows / macOS 被控端静音时主控仍可正常听声音，并可在设置中自定义快捷键与一键隐藏（老板键）。

### 2. 手机 / 平板控制电脑（Android & iOS 测试版）

双端均支持控制 **Windows、macOS 与 Linux**（连接 Mac 自动切换 Mac 键位与快捷键），并支持与电脑双向互传文件、相册图片与文本：

- **Android**：下载 `remote-control.apk`（约 7.4 MB，Android 10+，arm64），支持局域网发现、离线扫码、电脑导播台、双向剪贴板同步、虚拟屏刷新率选择、触控板 / 直触双模式、外接键鼠与游戏鼠标、虚拟手柄与虚拟键鼠（内置 FPS / MMO 预设、自定义布局编辑器、轮盘快捷键、连发、陀螺仪瞄准、分享码导入导出），详见 [Android 使用指南](docs/guides/android.md)。
- **iOS / iPadOS（测试版，iOS 16+）**：从 GitHub Actions 获取未签名 IPA 自签安装，支持导播台、画中画（PiP）、Apple Pencil 与 iPad 外接键鼠，详见 [iOS 使用指南](docs/guides/ios.md)。

> [!TIP]
> **Android 外接键鼠 & 游戏鼠标**：插上或蓝牙配对键鼠即可像电脑一样直接操作。3D 游戏视角与游戏内菜单默认**自动切换**；若个别游戏视角转不动，在控制中心点 **「游戏鼠标」** 或按 `Ctrl+Alt+Shift+G` 手动接管；短按 `Esc` 正常传给电脑（开菜单 / 取消），**长按 `Esc` 1 秒**强制释放鼠标指针。

<p align="center">
  <img src="docs/images/android-hub.png" width="760" alt="Android 电脑导播台" />
</p>

<p align="center">
  <img src="docs/images/android-gamepad.png" width="376" alt="Android 屏幕虚拟手柄" />
   
  <img src="docs/images/android-kbm.png" width="376" alt="Android 虚拟键鼠" />
  <br />
  <sub>左：屏幕虚拟手柄（Xbox 360，支持震动与自定义布局） · 右：虚拟键鼠（FPS / MMO 预设、轮盘、连发、陀螺仪与分享码）</sub>
</p>

### 3. 后台服务与常驻

- **Windows**：在 **「设置 → 后台服务 → 安装」** 启用（需管理员），支持开机自启、关窗后台常驻，以及管理员窗口 / 锁屏 / 登录界面 / UAC 控制（锁屏控制仅对「我的设备」生效），配置保存在 `%APPDATA%\remote-control`。
- **macOS（测试版）**：无系统服务，在设置开启 **「登录后自动上线」** 会写入用户级 LaunchAgent 并在菜单栏隐藏常驻，数据目录位于 `~/Library/Application Support/remote-control`；不支持开机首次登录前、注销登录界面以及锁屏画面采集。
- **Linux（测试版）**：支持 `remote-control host` 无窗口常驻，也可通过 `systemd --user` 托管后台运行；无头服务器可直接安装 `headless` 包提供远程终端与文件传输。

### 4. AI Agent 与 CLI

主控端打开 **「设置 → AI 集成 → 配置 AI Skills → 安装」**，Claude Code / Codex 就能直接跨电脑干活（「我的设备」免确认），主要分两块：

- **直接操控桌面软件（不靠命令行，Windows 被控）**：AI 能远程看屏幕、识别窗口里的按钮和输入框，直接**点击、打字、滚轮、切窗口**——用来操作微信、浏览器、客户端这类没有命令行的图形软件，锁屏或没接显示器也能后台跑。
- **远程命令行与传文件（Win / macOS / Linux 通用）**：直接连对方终端、跑命令、双向传文件或文件夹。

安全上默认只用普通用户权限，所有调用都会记本地日志；需要管理员权限必须显式加 `--admin`（也可运行 `remote-control set ai-admin off` 彻底禁用）。

常用命令（Windows 需写 `remote-control.exe` 完整路径）：

```powershell
# 1. 直接操控桌面界面（Windows 被控）
remote-control shot laptop                              # 截屏看画面
remote-control windows laptop --filter 记事本 --wait 5   # 找窗口
remote-control ui tree laptop --hwnd 12345              # 读窗口里的按钮和控件，配合 click / type 直接操作

# 2. 远程命令行与传文件（Win / macOS / Linux 通用）
remote-control devices                                  # 看在线设备
remote-control shell laptop                             # 开远程终端
remote-control exec laptop "git status"                 # 远程跑命令
remote-control cp .\src laptop:Desktop --exclude target # 传文件或文件夹（参数对调即下载）
```

<details>
<summary>查看全部 CLI 命令</summary>

| 命令                                        | 作用                                                                                                                               |
| ------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------- |
| `remote-control`                          | 打开大厅窗口                                                                                                                       |
| `devices`                                 | 列出设备及在线状态（支持 `--json`）                                                                                              |
| `view <设备>`                             | 直接打开指定设备的远程桌面会话窗口                                                                                                 |
| `code`                                    | 生成一次性连接码 `rc1…`（`--json` 看详情）；主控加 `--batch` 生成批量装机码（`--ttl` / `--max-devices` / `--revoke`） |
| `shell <设备>`                            | 进入远程交互式终端（Windows 为 PowerShell，macOS 为 zsh，Linux 为登录 shell）                                                      |
| `exec <设备> "<命令>"`                    | 远程执行命令（支持 `--shell`、`--stdin`、`-f`、`--timeout`、`--detach`；`--admin` 仅限 Windows）                       |
| `cp <源> <目标>`                          | 传文件或文件夹（支持 `--exclude`、`--max-size`，远程侧写 `设备:路径`）                                                       |
| `windows <设备>`                          | 列出远程窗口（支持 `--filter`、`--wait`、`--json`）                                                                          |
| `shot <设备> [输出路径]`                  | 远程截屏（仅 Windows 被控，默认 JPEG，支持 `--hwnd`、`--monitor`、`--region`、`--vdisplay`、`--format`）                 |
| `ui <子命令> <设备>`                      | 远程操控界面（仅 Windows 被控，`tree` / `invoke` / `set-value` / `click` / `type` / `key` / `scroll` / `focus`）   |
| `vdisplay <子命令>`                       | 管理本机虚拟屏与驱动（仅 Windows，`status` / `install` / `uninstall` / `add` / `list` / `close`）                      |
| `deploy --config <文件>`                  | 按 `deploy.toml` 一键初始化配置并安装服务（仅 Windows）                                                                          |
| `set <设置> <值> …`                      | 修改本机设置，见[第 6 节](#6-命令行配置与批量部署仅-windows-被控端)                                                                 |
| `install-service` / `uninstall-service` | 安装 / 卸载后台服务（仅 Windows，需管理员）                                                                                        |
| `service-status`                          | 查看后台服务状态（仅 Windows）                                                                                                     |
| `doctor`                                  | 网络诊断（IPv6 / 防火墙 / 中转）                                                                                                   |
| `update`                                  | 检查并安装更新（`--check` / `-y`，仅 Windows 自动替换）                                                                        |
| `id` / `host`                           | 显示本机 64 位设备 ID / 无窗口后台在线                                                                                             |

</details>

### 5. 部署自建中转（无法直连时必需）

```yaml
services:
  rc-relay:
    image: ghcr.io/peteroooooooo/rc-relay:latest
    container_name: rc-relay
    restart: unless-stopped
    network_mode: host
    volumes:
      - rc-relay:/var/lib/rc-relay

volumes:
  rc-relay:
```

1. 防火墙与安全组放行 `7843/TCP`、`7843/UDP`（中转与 UDP 快速通道）和 `7842/UDP`（NAT 打洞）。
2. 从 `docker logs rc-relay` 或 `docker exec -it rc-relay ui` 复制中转码 `rcr1…`，粘贴到各端 **「设置 → 自建中转」**（批量部署时直接填进 `deploy.toml` 或 `set relay`）。
3. 家宽 / 树莓派部署见 [家宽自建中转说明](docs/guides/home-relay.md)，自定义域名与证书见 [apps/rc-relay/README.md](apps/rc-relay/README.md)。

   <img src="docs/images/relay-tui.png" alt="自建中转 TUI" />

### 6. 命令行配置与批量部署（仅 Windows 被控端）

面向多台 Windows 被控电脑的**零确认批量装机、远程改配置/换中转与一键批量升级**，完整指南见 [批量部署与远程运维](docs/guides/remote-deploy.md)。

- **图形界面（发给他人双击安装）**：主控端运行 `remote-control set fleet on` 开启设置页「远程运维与批量部署」，点击 **导出 `deploy.toml`**（或 **复制 PowerShell 命令**），发给目标电脑执行即可自动装服务并加入主控列表，双端免确认。
- **命令行部署**：

```powershell
# 主控端：生成批量码 rcb1…（默认 24 小时 / 50 台，随时 --revoke 作废）
remote-control code --batch

# 被控端：配置并安装后台服务（纯局域网可省略 relay rcr1…）
remote-control set relay rcr1… public off host-only on allow <主控批量码>
remote-control install-service
```

> 批量加入为**单向授权**（主控可免确认控制、改配置和升级，被控不能反控主控）；制作系统克隆母盘时请勿打包 `%APPDATA%\remote-control\device.key`。

<details>
<summary>查看 <code>set</code> 参数速查与 <code>.bat</code> 模板</summary>

| 设置                            | 值                                | 说明                                                                                                                                |
| ------------------------------- | --------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------- |
| `relay`                       | `rcr1…`                        | 加入自建中转（可重复填写多个，自动择优）                                                                                            |
| `allow`                       | `rcb1…` / `rc1…` / 64 位 ID | 推荐填批量码 `rcb1…`（自动加入主控列表，同网跨网通用）；填设备 ID 仅开启本机免确认，仅适合同局域网自动发现或主控已有该设备记录时 |
| `revoke`                      | 64 位 ID 或 `rc1…`             | 撤销该主控权限并立即断开连接                                                                                                        |
| `public` / `lan`            | `on` / `off`                  | 公网辅助连接 / 局域网发现                                                                                                           |
| `name`                        | 名称（`""` 用计算机名）         | 设备名称                                                                                                                            |
| `language`                    | `auto` / `zh` / `en`        | 界面语言                                                                                                                            |
| `boot` / `lock` / `awake` | `on` / `off`                  | 开机自启 / 锁屏控制 / 插电防休眠（需后台服务）                                                                                      |
| `host-only`                   | `on` / `off`                  | 仅被控模式（隐藏主控入口）                                                                                                          |
| `fleet`                       | `on` / `off`                  | 显示 / 隐藏设置页「远程运维与批量部署」及右键「远程配置」                                                                           |
| `ai-admin`                    | `on` / `off`                  | 允许 AI / CLI 使用 `--admin` 提权（默认开启，需后台服务）                                                                         |

将 `部署.bat` 与 `remote-control.exe` 放在同一文件夹，右键「以管理员身份运行」：

```bat
@echo off
"%~dp0remote-control.exe" set relay rcr1… public off host-only on allow <主控批量码>
"%~dp0remote-control.exe" install-service
pause
```

</details>

---

## 更新与许可

- **Windows 与 Android**：在 **「设置 → 检查更新」** 或运行 `remote-control update` 手动升级（GitHub + CNB 双源）。
- **macOS、Linux 与 iOS（测试版）**：macOS 与 Linux 暂未支持自动更新与 CNB 同步，需从 [GitHub Releases](https://github.com/Peteroooooooo/remote-control/releases) 手动下载升级（Linux `.deb` 可通过包管理器覆盖安装）；iOS 需重新自签安装。
- AGPL-3.0 许可证，见 [LICENSE](LICENSE)。社区交流：[GitHub Discussions](https://github.com/Peteroooooooo/remote-control/discussions) · [QQ 群](https://qm.qq.com/q/lFZXQWzKuW) · [Telegram 群](https://t.me/+ajbWIp_ct8kwNzc0) · [LINUX DO 讨论帖](https://linux.do/t/topic/3382510)。

## 代码签名政策（Code signing policy）

Free code signing provided by [SignPath.io](https://about.signpath.io), certificate by [SignPath Foundation](https://signpath.org).

- **Committers and reviewers**: [Peteroooooooo](https://github.com/Peteroooooooo)
- **Approvers**: [Peteroooooooo](https://github.com/Peteroooooooo)
- **Privacy policy**: This program will not transfer any information to other networked systems unless specifically requested by the user or the person installing or operating it. (本程序不会向任何其他网络系统传输信息，除非由用户或安装/操作者明确发起连接、中转或检查更新。)
