---
outline: deep
---

# 命令行工具

CrossPaste 自带一个原生命令行客户端（`crosspaste`），与同一台机器上运行的 CrossPaste 应用通信——桌面应用，或无图形会话服务器上的 [headless 守护进程](#headless-守护进程linux-服务器)。你可以在终端和 shell 脚本里复制、粘贴、搜索和管理剪贴板历史。

CLI 是一个薄客户端：所有命令都经由本机的 CrossPaste 应用完成（macOS/Linux 通过 Unix domain socket，Windows 通过带令牌认证的本地回环 TCP 端点），因此终端看到的历史、标签、设备与 UI 完全一致；从 CLI 复制的文本也会像普通粘贴一样同步到你的其他设备。

## 安装

CLI 二进制随所有桌面安装包一起分发，各平台的差异只在于如何进入 `PATH`：

| 平台 | 终端命令 | PATH 配置 |
|---|---|---|
| macOS | `crosspaste` | 应用首次启动时会提示安装命令行工具；也可以随时在应用内 **扩展 → 命令行** 页安装或修复。安装即创建 `/usr/local/bin/crosspaste` 软链接，指向 `/Applications/CrossPaste.app/Contents/Resources/bin/crosspaste-cli`。 |
| Windows（Inno Setup 安装包） | `crosspaste-cli` | 安装向导可选勾选“将 CrossPaste CLI 添加到用户 PATH”，也可随时在应用内 **扩展 → 命令行** 页配置。 |
| Windows（微软商店） | `crosspaste` / `crosspaste-cli` | 自动。MSIX 安装包同时注册 `crosspaste.exe` 与 `crosspaste-cli.exe` 执行别名，指向 `bin\crosspaste-cli.exe`。 |
| Windows（便携版 ZIP） | `crosspaste-cli` | 手动：把解压后的 `app\bin\` 目录加入 `PATH`（其中的二进制文件名为 `crosspaste-cli.exe`）。 |
| Linux（deb / rpm） | `crosspaste` | 自动。安装包创建 `/usr/bin/crosspaste` 软链接，指向 `/usr/lib/crosspaste/bin/crosspaste`。 |
| Linux（tarball） | `crosspaste` | 在解压目录运行 `./install-user.sh` 自动将 `crosspaste`（及 `crosspaste-linux`）软链接至 `~/.local/bin/`，或手动将 `<安装目录>/bin/crosspaste` 链接进 `PATH`。 |
| Linux（AppImage） | `crosspaste` / `--cli` | 将 AppImage 软链接为 `crosspaste`（例如 `ln -s /path/to/CrossPaste.AppImage ~/.local/bin/crosspaste`），或直接运行 `./CrossPaste.AppImage --cli <参数>`。 |

## 命令

| 命令 | 说明 |
|---|---|
| `status` | 显示应用是否在运行，以及版本、设备数、粘贴条数。永不自动拉起应用。 |
| `paste [id]` | 显示最近一条粘贴，或按 ID 显示指定一条。图片粘贴在支持的终端（iTerm2、WezTerm、Kitty、Ghostty）内联显示，并始终列出存储文件路径。 |
| `history [query]` | 列出最近粘贴历史；带查询词时执行搜索。过滤参数对等搜索窗口：`--type`（可重复指定多个）、`--tag`、`--sort newest\|oldest`，另有 `--limit`、`--format`。 |
| `pick [query]` | 全屏交互选择器：输入即模糊过滤，↑/↓ 选择条目，回车经 CrossPaste 复制选中条目（任意类型）。Ctrl-E 在 `$EDITOR` 中编辑；Ctrl-T/Ctrl-G 打开类型/标签选择条，←/→ 即时切换取值；Ctrl-S 切换排序；Tab 开合预览面板（图片条目在 iTerm2/WezTerm/Kitty/Ghostty 中内联显示第一张图，显示尺寸受限不占满屏）；`?` 显示帮助；Esc 取消（退出码 130）。 |
| `copy [text]` | 通过 CrossPaste 复制文本：写入历史并同步到其他设备；仅当桌面应用（而非 headless 守护进程）在运行时才会写系统剪贴板。接管道时读取 stdin。 |
| `edit [id]` | 在 `$VISUAL`/`$EDITOR` 中打开最近一条（或指定 ID 的）粘贴，**原地更新**该条目：ID、类型、标签均保持不变。HTML/RTF 编辑其源码且保持原类型，链接编辑 URL，颜色编辑 `#RRGGBBAA` 值。保存但未修改则不更新。与在应用内编辑一致，修改不会重新同步到已收到原条目的设备。 |
| `delete <id>` | 按 ID 删除一条粘贴。 |
| `devices` | 列出已配对设备及连接状态。 |
| `devices add <host[:port]>` | 按 IPv4 地址或主机名手动添加或刷新设备（端口默认 `13129`），用于无 mDNS 网络（容器、VM/NAT、跨网段服务器、VPN）或更新已配对设备的地址。 |
| `devices remove <id>` | 解除与某设备的配对（app instance id 的唯一前缀即可），重新配对前不再同步。 |
| `devices block <id>` | 屏蔽附近某台未配对设备，不再出现在发现列表（等同设备页的屏蔽操作，唯一前缀即可）。 |
| `devices unblock <id>` | 取消屏蔽某设备，重新允许其出现在发现列表（需要提供完整的 app instance id）。 |
| `pair` | 与附近设备配对，或在无 mDNS 网络下通过 `--address <host[:port]>`（或位置参数 `<host[:port]>`）直连配对（见[在终端里配对](#在终端里配对)）。 |
| `token` | 当其他设备正在与本机配对时，显示本机的 6 位配对码——`pair` 的被配对方（acceptor）对应命令，本机运行 headless 守护进程时必需。`--wait` 阻塞等待配对请求到来（`--timeout` 秒，默认 600）。 |
| `config` | 查看配置；`config set <key> <value>` 修改配置。 |
| `tags` | 管理粘贴标签（`create`、`delete`）。 |
| `plugins` / `plugins list` | 列出已安装的本地 `process` / `service` 插件，显示插件目录、运行时、启用状态、声明能力与服务实时状态。 |
| `plugins enable <plugin>` | 审阅插件的运行时、粘贴类型、声明的网络主机与服务能力后审批启用（脚本场景可用 `--yes` / `-y` 跳过交互确认）。支持传入插件 `id` 或目录名。 |
| `plugins disable <plugin>` | 禁用已启用的插件（会优雅停止运行中的 `service` 插件）。支持传入插件 `id` 或目录名。 |
| `plugins restart <plugin>` | 重启已启用的 `service` 插件（例如授予系统权限或崩溃恢复后）。 |
| `version` | 显示 CLI 版本。 |
| `watch` | 实时流式输出新到达的粘贴（包括从其他设备同步来的条目），每条一行，直到中断。过滤：`--type`（可重复）、`--tag`；`--format line\|json\|id`。 |

最常用的命令有单字母别名：`c` = `copy`、`p` = `paste`、`h` = `history`。

全局选项：

- `--json` — 任意命令输出机器可读的 JSON。
- `--start` / `--no-start` — 应用未运行时，免询问直接拉起 / 永不拉起。默认行为：交互式终端会询问；非交互场景直接以退出码 3 快速失败（脚本绝不会卡在等待输入上）。
- `--generate-completion <shell>` — 为 `bash`、`zsh`、`fish`、`powershell` 或 `elvish` 输出补全脚本并退出。

在 Linux 上，桌面端二进制 `crosspaste-linux` 还支持 `--minimize`、`--probe-session` 和 `--trigger <action>`（例如 `crosspaste-linux --trigger show_search`），便于在 Wayland 合成器中绑定全局快捷键。

完整参考请运行 `crosspaste --help` 或 `crosspaste <command> --help`。

## 管道与脚本

CLI 为组合其他工具而设计。询问与进度信息都输出到 stderr，stdout 始终保持纯净、可安全接入管道。

从管道复制——当输入来自管道且未指定命令时，CLI 直接按 `copy` 处理，命令名可以完全省略：

```sh
git log -1 --format=%H | crosspaste
cat notes.md | crosspaste
history | grep test | crosspaste copy   # 显式写法效果相同
```

仅输出粘贴内容本体（无任何装饰），供后续管道使用。`--raw` 按存储原样输出——HTML/RTF 输出源码；`--summary` 则输出纯文本摘要：

```sh
crosspaste paste --raw | pbcopy
crosspaste paste --raw --no-newline > snippet.html
crosspaste paste --summary            # HTML/RTF 转为纯文本
```

图片粘贴的 `--raw` 输出的是存储的图片字节，任何设备上复制的截图都能直接导出成文件或接给其他工具。仅支持单图片粘贴；一条记录含多张图片时会报错并列出各图片的存储路径：

```sh
crosspaste paste --raw > screenshot.png
crosspaste paste --raw | magick - -resize 50% small.png
```

Windows 上请经 cmd 重定向——微软商店版用 `cmd /c "crosspaste paste --raw > shot.png"`，Inno Setup 安装版或便携 ZIP 版用 `cmd /c "crosspaste-cli paste --raw > shot.png"`——或使用 PowerShell 7.4+。Windows PowerShell 5.1 的 `>` 会把原生命令输出按 UTF-16 文本重编码，损坏二进制数据。

列表与批量处理：

```sh
# 一行一个粘贴 ID——配合 xargs（只读示例）
crosspaste history --format id | xargs -n1 -I{} crosspaste paste {} --summary

# 带过滤的搜索——查询词无需引号
crosspaste history TODO --type text --sort oldest

# JSON 输出——配合 jq
crosspaste history TODO --format json | jq '.items[].preview'
```

实时响应新粘贴——`watch` 流式输出每一条新条目（本机复制、`crosspaste copy` 写入、或从其他设备同步来的条目），直到中断。不回放已有历史，流从"现在"开始。默认的 `line` 格式输出每条记录的单行预览文本（`preview`：如果条目设置了自定义标题/编辑名，会优先输出标题而非原始存储内容）。脚本需要获取原始 URL 或原始内容时，请使用 `--format id` 并结合 `paste --raw` 读取。`watch` 是实时信息流而非持久队列——CLI 未运行期间到达的条目不会补发：

```sh
# 自动下载任意设备上复制的视频链接（按 ID 取原始 URL，避免传入自定义标题）
crosspaste watch --type link --format id | while IFS= read -r id; do
  url="$(crosspaste paste "$id" --raw --no-newline)"
  [ -n "$url" ] && yt-dlp -- "$url"
done

# 每行一个 JSON 对象的完整元数据
crosspaste watch --format json | jq '.preview'

# 需要精确字节时：从流中取 ID，再逐条取原始内容
crosspaste watch --format id | while read -r id; do
  crosspaste paste "$id" --raw > "paste-$id.txt"
done
```

### 退出码

脚本可以依赖以下约定：

| 退出码 | 含义 |
|---|---|
| 0 | 成功 |
| 1 | 错误（请求失败、粘贴不存在等） |
| 2 | 参数错误（未知选项、缺少参数等） |
| 3 | CrossPaste 未运行（或仍在启动中） |

例如用 `crosspaste status`（永不自动拉起应用）做健康检查：

```sh
if ! crosspaste status > /dev/null; then
  echo "CrossPaste 尚未就绪"
fi
```

## 在终端里配对

`crosspaste pair` 让这台机器不经任何 UI 就能与另一台 CrossPaste 设备配对——这是所有同步功能的前提：

1. 命令列出局域网内发现的附近未配对设备（以及已知但尚未信任的设备）。按序号选择、用 `--target <app-instance-id>` 跳过列表，或在无 mDNS 环境下用 `--address <host[:port]>`（简写：`crosspaste pair <host[:port]>`，端口默认 `13129`）按 IPv4 地址或主机名直连。
2. 目标设备会显示一个 6 位配对码——桌面和移动端显示在应用界面里，目标是 headless 守护进程时则通过 `crosspaste token` 查看；如有弹窗请在该设备上确认。
3. 在终端输入配对码（输入不回显）。成功后两台设备互相信任并开始同步。

配对本质是一次人工确认，因此 `pair` 要求交互式终端——向它管道输入会被视为参数错误。每个会话最多允许输入 5 次配对码；命令正常退出时会取消进行中的会话，被中断（Ctrl-C）遗留的会话则由服务端超时兜底回收。

如果设备列表为空，请确认对方设备上的 CrossPaste 正在运行、两台机器在同一网络，且防火墙没有拦截 multicast/mDNS 流量；或按下方说明通过地址直连。

### 无 mDNS 网络配对（容器、虚拟机、跨网段服务器、VPN）

当 multicast DNS 无法跨网络到达对端——例如 Docker 容器、处于 NAT 后的 OrbStack/虚拟机、跨网段路由的服务器或 Tailscale/WireGuard 网络——可以直接指定对端的 IPv4 地址或主机名（`<host>[:port]`，端口默认 `13129`）：

```sh
# 通过运行中的守护进程或桌面应用直接按地址发起配对：
crosspaste pair --address 10.20.0.5            # 默认端口 13129
crosspaste pair --address ubuntu.orb.local:13200
crosspaste pair 10.20.0.5:13129                # 位置参数简写

# 或先手动添加/更新设备而不立即进入交互配对
# （也可用于刷新已配对设备变更后的 IP 或端口并触发重连）：
crosspaste devices add 10.20.0.5:13129
```

请确认目标设备已开启“允许新设备发现本机”（`sync.enableDiscovery`），且 TCP 端口可达。

### 与 headless 守护进程配对

当被配对的目标设备没有屏幕——它运行的是 headless 守护进程——它的配对码不再通过弹窗显示，而是在那台机器上用 `crosspaste token` 查看：

```sh
# 在守护进程所在机器上（例如通过 SSH），配对前或配对中执行：
crosspaste token --wait

# 在另一台机器上发起配对（局域网 mDNS 发现，或在无 mDNS 网络中直连地址），
# 然后输入守护进程机器上打印出的配对码。
crosspaste pair
# 无 mDNS 环境下：
crosspaste pair --address <daemon-host>[:port]
```

配对码单独占一行输出到 stdout（脚本里可用 `CODE=$(crosspaste token)`），所有说明文字都走 stderr。不加 `--wait` 时，仅当已有配对尝试在进行中才会显示配对码，否则以退出码 1 结束。

## 在终端里管理插件

本地 `process` 与 `service` 插件（如 `crosspaste-mouse`）可以直接在终端中查看、审批启用、禁用与重启——在运行 headless 守护进程的服务器上无需打开桌面界面：

```sh
# 列出已安装插件以及插件目录路径
crosspaste plugins list

# 审阅权限（网络主机 / 服务能力）并审批启用插件
# 支持传入插件目录名或 manifest id
crosspaste plugins enable crosspaste-mouse

# 非交互脚本需在确认 manifest 后显式传入 --yes
crosspaste plugins enable com.crosspaste.mouse --yes

# 重启运行中、降级或已崩溃的 service 插件
crosspaste plugins restart crosspaste-mouse

# 禁用插件（会优雅停止运行中的 service 插件）
crosspaste plugins disable crosspaste-mouse
```

默认情况下，`plugins enable` 会将插件的运行时、粘贴类型、声明的网络主机和服务能力输出到 stderr 并要求显式确认（`[y/N]`）；若确认前磁盘上的 `manifest.json` 发生变更，守护进程会拒绝过期的审批。在非交互终端中，未传入 `--yes`（`-y`）时会直接以退出码 2 失败。所有 `plugins` 子命令均支持 `--json`。

## headless 守护进程（Linux 服务器）

CrossPaste 也能在没有图形会话的机器上运行——例如通过 SSH 访问的 Linux 服务器。只需以 `--headless` 启动自带的 `crosspaste` 二进制：完整的同步引擎、粘贴历史数据库和 CLI 端点，无需图形界面也不依赖系统剪贴板。在这样的机器上，`crosspaste copy` 直接把内容写入历史并同步到已配对设备；`crosspaste paste --raw` 取回你在其他设备上复制的内容。

### 快速开始

运行守护进程有两条互斥的路径：让 CLI 按需拉起（本节），或交给 systemd 托管（[下一节](#用-systemd-用户服务常驻)）。二选一——如果你想要守护进程被托管、开机自启，请跳过 CLI 拉起，直接配置 systemd 单元。

按需拉起路径：按[安装](#安装)一节装好 deb/rpm（或解压 tarball），然后运行任意需要守护进程的命令（唯一例外是 `status`，它刻意永不自动拉起）：

```sh
crosspaste history
```

守护进程未运行时，CLI 会询问是否拉起（也可用 `--start` 免询问；脚本场景不会弹询问，直接返回退出码 3）。然后与其他设备配对：

```sh
crosspaste pair
```

图形应用与守护进程是同一个 peer：它们共享同一数据目录和单实例锁，同一用户同一时刻只会运行其中一个。

### 用 systemd 用户服务常驻

服务器上应该让守护进程被托管、开机自启。守护进程是按用户隔离的（数据与 socket 都在用户主目录下），所以要用 systemd **用户** 单元，而不是系统单元。

如果已经有一个 CLI 拉起的（非托管）守护进程在跑，**先停掉它再启用单元**——两者是同一个单实例守护进程，否则 systemd 每次启动都会撞单实例锁退出，`Restart=on-failure` 会不停重试：

```sh
kill "$(cat ~/.local/share/.crosspaste/crosspaste.pid)"   # 优雅停机（SIGTERM）
```

创建 `~/.config/systemd/user/crosspaste.service`：

```ini
[Unit]
Description=CrossPaste headless daemon

[Service]
# deb/rpm 安装路径；tarball 用 <安装目录>/bin/crosspaste
ExecStart=/usr/lib/crosspaste/bin/crosspaste --headless
Restart=on-failure

[Install]
WantedBy=default.target
```

启用它，并允许在未登录时运行：

```sh
systemctl --user daemon-reload
systemctl --user enable --now crosspaste
sudo loginctl enable-linger "$USER"   # 开机自启，注销后继续运行
```

CLI 刻意不提供 `daemon start/stop` 子命令：`systemctl --user stop crosspaste`（或直接 SIGTERM）即可优雅停机，`crosspaste status` 查看是否在运行。

一旦交给 systemd 托管，就保持托管：单元停止时如果某个 CLI 命令询问是否拉起 CrossPaste，请拒绝（或用 `--no-start`），改用 `systemctl --user start crosspaste`，让守护进程始终处于被托管状态。

### macOS（launchd）

headless 的 macOS 机器很少见，等价方式是 LaunchAgent。只在桌面应用从不运行的 Mac 上使用：应用与守护进程是共享单实例锁的同一个 peer，图形应用在跑时 launchd 会不断把守护进程重启到锁上。创建 `~/Library/LaunchAgents/com.crosspaste.daemon.plist`：

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>com.crosspaste.daemon</string>
  <key>ProgramArguments</key>
  <array>
    <string>/Applications/CrossPaste.app/Contents/Resources/bin/crosspaste-cli</string>
    <string>--headless</string>
  </array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
</dict>
</plist>
```

然后执行 `launchctl load ~/Library/LaunchAgents/com.crosspaste.daemon.plist`。

### 排障

- `crosspaste status` 查看守护进程是否在运行；退出码 3 表示未运行。
- `crosspaste --headless` 将诊断日志输出到 `stderr`（通过 `RUST_LOG` 控制级别，默认 `info`），不会自动写入 `logs/` 文件目录：
  - 前台运行：执行 `RUST_LOG=debug crosspaste --headless` 直接在终端查看详细日志。
  - Linux `systemd --user` 服务：通过 `journalctl --user -u crosspaste` 查看日志。
  - macOS `launchd` LaunchAgent：如需落盘保存日志，可在 plist 中添加 `StandardErrorPath`。
  - 通过 CLI 按需自动拉起后台进程时，子进程的 `stderr` 会被丢弃；排查启动或同步问题时请先停掉后台进程，再改用前台运行或 systemd/launchd 收集日志。
- 第二个实例会拒绝启动（stderr 报错 + 非零退出码）——包括桌面应用运行时再启动守护进程（图形应用与守护进程是同一用户下的同一个 peer）。
- 自动设备发现依赖局域网 mDNS/multicast；`crosspaste pair` 找不到设备时（例如在容器、虚拟机或跨网段网络中），请检查防火墙，或改用 `crosspaste pair --address <host[:port]>`（及 `crosspaste devices add <host[:port]>`）直连。

## Shell 补全

CLI 可以为 `bash`、`zsh`、`fish`、`powershell` 和 `elvish` 生成补全脚本：

```sh
# bash（~/.bashrc）
source <(crosspaste --generate-completion bash)

# zsh（~/.zshrc）
source <(crosspaste --generate-completion zsh)

# fish
crosspaste --generate-completion fish > ~/.config/fish/completions/crosspaste.fish
```

```powershell
# PowerShell（$PROFILE）—— 微软商店版（`crosspaste`）
crosspaste --generate-completion powershell | Out-String | Invoke-Expression

# PowerShell（$PROFILE）—— Inno Setup 安装版 / 便携 ZIP 版（`crosspaste-cli`）
# 生成脚本默认只为 `crosspaste` 注册补全，需要将 `-CommandName` 替换为 `crosspaste-cli`：
((crosspaste-cli --generate-completion powershell | Out-String) -replace "-CommandName 'crosspaste'", "-CommandName 'crosspaste-cli'") | Invoke-Expression
```

## 颜色

人类可读输出使用少量颜色（粘贴类型、设备状态、应用状态）。输出不是终端时自动关闭颜色，并遵循 [`NO_COLOR`](https://no-color.org) 环境变量。

## 开发

无需打包发行版即可让 CLI 连上开发模式的应用或守护进程实例：

```sh
# 终端 1：启动 dev headless 守护进程（debug 构建默认使用 .dev-data/）
cargo run -p crosspaste-cli -- --headless

# 终端 2：用 debug CLI 连接它
cargo run -p crosspaste-cli -- history -n 5
```

Debug 构建默认使用仓库根目录下的 `.dev-data/` 作为用户数据目录，不会触碰已安装版本的正式数据库。显式设置 `CROSSPASTE_USER_DATA_DIR` 可指定任意目标目录——在直接运行已构建的二进制或同时测试多个本地实例时很有用：

```sh
CROSSPASTE_USER_DATA_DIR=.dev-data ./target/debug/crosspaste history
```

已加入 PATH 的 CLI 也能自动发现 dev 实例：debug 构建会在已安装应用的默认用户数据目录写入一个 `cli-endpoint.dev.json` 指针文件，当已安装应用不在运行时，CLI 会回退探测它（stderr 会提示当前连接的是 dev 实例）。已安装应用在运行时始终优先；两者同时运行时可用 `CROSSPASTE_USER_DATA_DIR` 强制指向 dev 实例。

当 stdout 不是 TTY 时，可通过 `COLUMNS` 显式传入宽度（stdout 非交互时 CLI 都会遵循它）：

```sh
COLUMNS=$(tput cols) cargo run -p crosspaste-cli -- history
```

设置了 `CROSSPASTE_USER_DATA_DIR` 后，CLI 不会再提示自动启动已安装的正式版；请自行启动目标实例。
