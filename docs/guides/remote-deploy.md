# 批量部署与远程运维

面向多台 **Windows 被控电脑**的统一装机与日常维护：主控端发一份配置或批量码，被控电脑装完自动上线入组（权限严格**单向**，被控端不能反控主控端），后续改配置、换中转、升级软件全部在主控端远程完成。

---

## 一、开启运维界面（默认隐藏）

在主控端运行以下命令开启设置页的批量部署面板和右键「远程配置」（即时生效，无需重启）：

```powershell
remote-control.exe set fleet on     # 显示运维界面
remote-control.exe set fleet off    # 隐藏界面（命令行照常可用）
```

![远程运维与批量部署设置面板](images/fleet-deploy-settings.png)

> 未开启时，依然可以在设备右键菜单点「远程升级」，或在远控里点「立即更新」。

---

## 二、批量部署新电脑

### 方式 1：导出 `deploy.toml`（发给他人双击安装）

1. 主控端打开 **设置 → 远程运维与批量部署**，按需勾选 **仅被控模式** 和 **安装后台服务**，点 **导出 `deploy.toml`**（保存在 `%LOCALAPPDATA%\remote-control\deploy-export\deploy.toml`，自动填入批量码与当前中转）。
2. 将 `remote-control.exe` 与 `deploy.toml` 放进同一文件夹发给目标电脑，双击 `remote-control.exe` 即可自动完成配置、安装服务并上线入组。
3. 生效后原 `deploy.toml` 会自动删除，同目录仅保留不含任何凭据的 `deploy.toml.applied` 完成回执（可直接删掉）。

### 方式 2：复制 PowerShell 一键命令

在主控端点击 **复制 PowerShell 命令**，到目标电脑的管理员 PowerShell（程序所在目录）粘贴执行。命令通过临时文件完成配置并在结束后自动清理，不留残留文件。

### 方式 3：命令行 / 脚本部署

**主控端**生成或作废批量码：

```powershell
remote-control.exe code --batch                               # 默认 24 小时、50 台
remote-control.exe code --batch --ttl 48 --max-devices 100    # 自定义有效期与上限
remote-control.exe code --batch --revoke                      # 随时作废（不影响已入组设备）
```

**被控端**应用配置并装服务（纯局域网可省去 `relay rcr1…`）：

```powershell
remote-control.exe set relay rcr1… public off host-only on allow <主控批量码>
remote-control.exe install-service
```

> **两条注意**：跨网部署时请带上自建中转码 `rcr1…`；使用 Ghost / Sysprep 克隆系统母盘时**不要打包 `%APPDATA%\remote-control\device.key`**，避免克隆机设备 ID 冲突。

---

## 三、日常远程运维

### 远程改配置与统一换中转

- **统一换中转**：主控端 **设置 → 自建中转** 配好新中转，点 **同步到全部在线设备**。
- **改单台配置**：设备卡片右键 → **远程配置**，可开关公网辅助、局域网发现、开机上线、锁屏控制、插电防休眠、仅被控模式，或同步本机中转。

### 更换或增删主控电脑

给已装好的被控电脑新增主控（如换新电脑、加同事协作），或移除旧主控时，在被控端本地或远程终端执行以下命令（即时生效，无需重启服务）：

```powershell
# 新增主控（推荐用新主控生成的批量码 rcb1…，被控机会主动报到，自动出现在对方列表，同网跨网通用）
remote-control.exe set allow <新主控的批量码 rcb1…>

# 移除旧主控并立即断开连接（可在旧主控端用 remote-control id 查看其 64 位 ID）
remote-control.exe set revoke <旧主控的64位ID>
```

> **为什么推荐用批量码，什么时候才用 64 位设备 ID？**
> 批量码 `rcb1…` 里打包了主控的**设备 ID、入组凭证、中转地址以及当前直连 IP/端口**，所以被控机执行后能直接找到新主控并主动报到。而 64 位设备 ID 只是纯身份标识，不含地址和入组凭证，`set allow <64位ID>` 只会在被控机本地加一条免确认白名单，**不会通知新主控**，新主控列表里也不会凭空出现这台电脑。因此绝大多数情况直接用 `rcb1…` 即可；只有在新主控**本来就能找到被控机**时（例如**同一局域网能自动发现**，或**新主控列表里已有这台电脑的记录**、只是缺免确认权限）才适合用 64 位 ID，跨网且列表里还没有这台机器时填 ID 连不上。

### 远程升级

- **主控端推送**：单台在线设备右键 → **远程升级**；批量升级在 **设置 → 远程运维与批量部署 → 升级旧版设备**（仅手动触发、不弹窗打扰，升级失败自动回滚）。
- **远控中更新**：在被控电脑的 **设置 → 关于 → 检查更新 → 立即更新**，重启后自动重连（最长等待 45 秒）。
- **旧版（0.57 / 1.0.4 等）首次升级**：在远程终端执行 `& "C:\路径\remote-control.exe" update -y`，升完后即可走界面操作。
- **UAC 说明**：程序放在 `C:\Program Files` 等受保护目录时建议安装后台服务，否则远控中无法点击 UAC 弹窗。

---

## 四、参考与速查

### 连接相关的 4 种标识

| 名称 | 格式 | 用途 | 有效期与限制 |
| --- | --- | --- | --- |
| **中转码** | `rcr1…` | 加入自建中转 | 长期有效，所有设备共用 |
| **连接码** | `rc1…` | 临时连接单台电脑（`remote-control code`） | 1 小时，单次有效 |
| **批量码** | `rcb1…` | 主控端批量装机自动入组（`code --batch`） | 默认 24 小时 / 50 台，可随时作废 |
| **设备 ID** | 64 位字母数字 | 电脑永久身份，用于 `revoke` 或命令行指定目标 | 永久不变 |

### `deploy.toml` 配置示例

```toml
# 显示名称，留空默认用计算机名
name = "Lab-PC-01"

# 推荐填批量码（rcb1…），上线后自动入组；64 位设备 ID 仅开启本机免确认（仅同局域网自动发现或主控已有该设备记录时可用）
allow = [
  "rcb1..."
]

# 自建中转（跨网部署时保留）
relays = [
  "rcr1..."
]
relay_primary = true

# 开关项（省略按默认）
public_relays = false
lan_visible = true
boot_online = true
lock_control = true
stay_awake = true
host_only = true
ai_admin = true

# 部署动作
install_service = true
open_lobby = false
```

### 运维命令速查

```powershell
# 身份与连接码
remote-control.exe id
remote-control.exe code [--json]
remote-control.exe code --batch [--ttl 24] [--max-devices 50] [--json]
remote-control.exe code --batch --revoke

# 部署与配置
remote-control.exe deploy --config .\deploy.toml [--no-service]
remote-control.exe set relay rcr1… public off host-only on allow <rcb1…>
remote-control.exe set revoke <旧主控ID>
remote-control.exe set fleet on

# 后台服务与升级
remote-control.exe install-service / uninstall-service / service-status
remote-control.exe update --check
remote-control.exe update -y

# 远程管理（脚本批量调用）
remote-control.exe ctl admin-get-config <目标设备ID>
remote-control.exe ctl admin-set-config <目标设备ID> "host_only=1\nstay_awake=0"
remote-control.exe ctl admin-check-update <目标设备ID>
remote-control.exe ctl admin-trigger-update <目标设备ID>
```

### 常见问题

| 问题 | 原因 | 处理方式 |
| :--- | :--- | :--- |
| 部署后主控列表没出现该电脑 | 批量码过期/满额/已作废，或跨网漏填 `rcr1…` 中转码 | 主控重新生成批量码，并确认配置含自建中转码 |
| 远程升级或改配置提示「无权限」 | 对方未将本机设为「我的设备」 | 在对方设为「我的设备」，或重新用 `deploy.toml` / `set allow` 授权 |
| 克隆后的电脑互相顶下线 | 系统母盘打包了 `device.key` | 删除 `%APPDATA%\remote-control\device.key` 后重启服务 |
| 在线但无版本号、远程管理超时 | 对方仍为旧版本 | 在远程终端执行一次 `remote-control.exe update -y` |
| 本机隔离测试不想影响现有服务 | 默认共用 `%APPDATA%\remote-control\device.key` | 加 `--key C:\Temp\test\device.key`（部署加 `--no-service`，大厅加 `--own-node`） |
