<!-- Source: docs/quickstart.md. Change it together with the English original. -->

# 快速入门：在 Ubuntu 上使用 Verso Station

> 本页由机器翻译（machine-translated），尚未经母语者审校。如与[英文版](../../quickstart.md)不一致，以英文版为准。

一台电脑就够了。安装 Verso Station，并在同一个终端里用 Verso CLI 从视频中提取声音。
第一个任务既不需要 GPU，也不需要模型。

你需要 x86-64 或 ARM64 上的 Ubuntu 24.04 或更新版本、Linux 6.2 或更新版本，以及安装时用的 `sudo`。
在 ARM64 上，[测试](../../hardware-reports.md)只覆盖在没有 GPU 的容器中的安装和第一个任务。

## 安装

选择一种方式来安装 Verso Station 和 Verso CLI。

- 想通过 apt 更新，就运行安装脚本。它会添加 Verso 带签名的 apt 软件源。

  ```sh
  curl -fsSL https://gess32.github.io/verso/install.sh | sh
  ```

- 不想用脚本安装，就从[发布页面](https://github.com/GESS32/verso/releases)下载适合你处理器的 `.deb`，
  然后在下载目录中运行 `sudo apt install ./verso-station_*.deb`。只安装这个软件包不会添加 apt 软件源。

无论用哪种方式，都要为第一个任务安装 FFmpeg，启动服务并确认它能应答。

```sh
sudo apt install ffmpeg
systemctl --user enable --now verso-station
verso status
```

`verso status` 显示版本和状态。Verso Station 以你的用户身份运行，把数据、令牌和密钥保存在
`~/.local/share/verso`。在你[开放网络访问](#家庭网络)之前，它只监听 `127.0.0.1:8790`。

在带桌面的 Ubuntu 26.04 或更新版本上，还可以安装工作站的[窗口](../../window.md)。

## 第一个任务

新的工作站没有安装任何工具。从 `/usr/share/verso/tools` 中的[官方工具](../../../apps/station/tools/README.md)
里选一个。先用从视频中提取第一条音轨的那个。

```sh
verso tools install /usr/share/verso/tools/extract-audio
verso tools activate verso/extract-audio
```

生成一段两秒的片段并提取其中的声音。如果你已经有带声音的视频，跳过第一条命令，
把第二条命令中的 `clip.mp4` 换成你的文件。

```sh
ffmpeg -v error -f lavfi -i testsrc=d=2 -f lavfi -i sine=d=2 -shortest clip.mp4
verso run verso/extract-audio video=clip.mp4 -o out
```

Verso CLI 会上传文件、等待任务完成，并输出结果的路径。对测试片段来说，播放 `out/clip.wav`。
你应该能听到稳定的音调。

`verso tools view verso/extract-audio` 会显示各个字段和一条示例命令。`verso tools deactivate ID` 会把工具从列表中隐藏。
你也可以[编写自己的工具](../../tools.md)。

<a id="chat-comfyui-and-other-engines"></a>

## 模型的第一个回答

Verso 不自带引擎或模型。如果两者都没有，你可以在 CPU 上
[转录你的第一段录音](../../../apps/station/tools/README.md#transcribe-your-first-recording)。

如果这台电脑上已经运行着提供兼容 OpenAI 的 API 的聊天服务器，比如 llama.cpp 或 Strata，就把它的地址写进
`~/.config/verso/server.env`。目录和文件没有就新建。服务器在 8080 端口时，写入

```ini
VERSO_CHAT_URL=http://127.0.0.1:8080
```

重新启动工作站，然后提一个问题。回答会出现在你的终端里。

```sh
systemctl --user restart verso-station
verso chat "Why does a model need so much memory?"
```

## 引擎

没有驱动程序，工作站只能使用正在运行的引擎，不能启动或停止它们。如果已有 ComfyUI 服务器运行在 8188 端口，
就把 `VERSO_COMFYUI_URL=http://127.0.0.1:8188` 加进 `~/.config/verso/server.env`。

要让引擎共用一块 GPU，在这个文件里启用驱动程序。

```ini
VERSO_STATION_DRIVER=/usr/bin/verso-station-driver
```

每次修改 `server.env` 之后，都要运行 `systemctl --user restart verso-station`。`verso-station --help` 会列出这些变量。

运行 `verso station add`，看看可以添加哪些引擎。ComfyUI 在 `~/ComfyUI` 的话，运行 `verso station add comfyui`。
这样设置后，就可以不写 `VERSO_COMFYUI_URL`。[添加](../../engines.md#add-an-engine-from-a-form)你想让工作站启动、停止或更新的每个引擎。

队列会自动使用空闲的 GPU。如果一个任务会让另一种引擎停下来，Verso 会先问一声。

## 如果出现问题

| 你看到的现象 | 该怎么办 |
|---|---|
| `verso status` 无法连接 | 运行 `systemctl --user status verso-station`，再运行 `journalctl --user -u verso-station`。 |
| 启动失败，并出现隔离（isolation）错误 | 检查 Linux 6.2 或更新版本、`bubblewrap` 和用户命名空间。Ubuntu 软件包自带允许这些的 AppArmor 配置文件。请保持对脚本的沙盒为启用状态。 |
| 端口被占用 | 在 `~/.config/verso/server.env` 中设置 `VERSO_LISTEN=127.0.0.1:8791`，然后重新启动工作站。 |
| 工具不可用 | 运行 `verso tools view ID` 查看缺少什么，通常是缺少 `ffmpeg` 之类的程序。 |
| 其他设备无法连接 | 在那台设备上运行 `verso doctor`，检查地址、密钥和令牌。 |

[更多故障排除步骤](../../troubleshooting.md)

## 家庭网络

默认情况下，已配对的设备可以运行所有工具、聊天、查看工作站的负载，以及查看和取消来自
**所有设备**的任务。但它不能控制引擎。[选择设备的权限](../../cli.md#devices-and-permissions)。

请使用你信任的网络。Verso 不会改动你的防火墙。防火墙开着的话，只向家庭网络开放该端口。
不要把它转发到互联网。

1. 在工作站上，把这一行加进 `~/.config/verso/server.env`。文件没有就新建。
   把 `192.168.1.10` 换成这台电脑在你网络中的地址。

   ```ini
   VERSO_LISTEN_HTTPS=192.168.1.10:8443
   ```

   想让它在这台电脑的每个地址上应答，包括 IPv4 和 IPv6，就用 `VERSO_LISTEN_HTTPS=[::]:8443`。
   如果其他设备通过 `studio.local` 这样的名称访问工作站，就选这个。

2. 重新启动工作站，并请求一个配对码。

   ```sh
   systemctl --user restart verso-station
   verso devices pair laptop
   ```

   如果你是通过 SSH 设置工作站的，请先运行 `loginctl enable-linger`。否则你一退出登录，工作站就会停止，
   另一台电脑会收到 “Connection refused” 错误。

3. 十分钟内，在另一台电脑上用这个一次性配对码，方式二选一。

   - **[Mac 上的 Verso Deck](../../deck.md#pair-with-the-station)** —— 粘贴完整的 `verso://pair?…` 链接。
     Deck 不能只接受配对码。
   - **[Verso CLI](../../cli.md#connect)** —— 运行 `verso devices pair` 输出的两条命令。
     把两条命令中的 `NAME` 都换成同一个配置文件名，比如 `home`。第一条命令添加这个配置文件，
     包含工作站的地址和密钥指纹。第二条命令发送配对码。

设备会先核对密钥指纹，再发送配对码，并获得自己的令牌。`verso devices list` 列出已配对的设备。
`verso devices revoke DEVICE_ID` 会立即断开它的访问，并取消它未完成的任务。
[由它添加的设备](../../cli.md#devices-and-permissions)也会一并失去访问权限。

### 在家之外

专用网络（例如 Tailscale）是访问工作站的第二种方式。它只能由所有者在工作站本机上打开，使用管理员令牌：
运行 `verso station network tailscale on`，或在窗口的“设置”→“网络”里拨动开关。不需要重启，也不需要改
`server.env`。Tailscale 必须在工作站和设备上都安装并登录；Verso 既不安装它，也不替你登录。要重新关闭这个地址，
运行 `verso station network tailscale off`：工作站会立即停止在这个地址上监听，并断开它的连接。

没有家庭网络地址也可以用：在专用网络里的设备可以只通过它配对。密钥和设备令牌与在家时相同，所以已配对的设备
不必重新配对：它下一次通过已有的地址访问工作站时，就会知道新的地址。Verso Deck 会自己完成，Verso CLI 则运行
`verso profile refresh NAME`。新设备在配对码里得到这个地址，关闭网络之后也会忘掉它。端口取第一个
`VERSO_LISTEN_HTTPS` 的端口，没有就取 8443；工作站的防火墙必须在专用网络的接口上放行这个端口。

在 `VERSO_LISTEN_HTTPS` 里设置的地址，无论开关如何都保持开放；`[::]` 也覆盖专用网络。Verso 不认识的
另一种专用网络，仍照旧把它的地址写进 `server.env` 再重启工作站，例如
`VERSO_LISTEN_HTTPS=192.168.1.10:8443,100.101.102.103:8443` 会同时保留两个地址。

## 安装之后

### 保持运行

用户服务在你登录期间运行。想在退出登录后继续运行，就运行 `loginctl enable-linger`。
用 `journalctl --user -u verso-station` 查看日志。

### 更新

启用了 Verso 的 apt 软件源之后，`sudo apt upgrade` 就会更新工作站。你的队列、结果、令牌和工具都会保留。
软件包中的服务会停止从队列领取新任务，完成正在运行的任务，然后重新启动。聊天回答和下载
最多会让重启再推迟五分钟。在此之前，`verso status` 会报告版本不一致。

自定义单元需要 `RestartForceExitStatus=75` 和 `Environment=VERSO_RESTARTS=1` 才能自动重启。
如果你用其他方式启动工作站，或者[服务中还运行着其他进程](../../engines.md#worth-knowing)，
`verso status` 会提示你自己重启。

想立即重启，就运行 `systemctl --user restart verso-station`。正在运行的任务会以 `execution_interrupted` 失败。
流水线会重试被中断的那一步。

#### 从 Deck 更新，无需密码

用户服务自己不能安装软件包。如果你是从 Verso 的软件源安装的，可以让
[Verso Deck](../../deck.md#new-versions) 和 `verso station update` 无需密码就更新。请以运行工作站的用户身份运行一次：

```sh
sudo systemctl enable --now verso-station-upgrade@$USER.socket
```

此后，以该用户身份运行的任何程序都可以启动一个系统服务，这个服务只会从 Verso 的软件源更新
`verso-station`，以及已安装的窗口。它不接受任何命令。Apt 会检查签名。已配对的设备需要 `station.control`。
要关闭它，把命令中的 `enable` 换成 `disable`。用 `journalctl -u 'verso-station-upgrade@*'` 查看日志。

#### 如何得知有新版本

工作站每天向 GitHub 查询一次发布。GitHub 只能看到你的 IP 地址和工作站版本，没有别的。
`verso status`、窗口和 Deck 菜单会提示新版本。这个检查绝不会下载或安装更新。
想停止检查，就在 `~/.config/verso/server.env` 中设置 `VERSO_UPDATE_CHECK=off`，然后重新启动工作站。

### 卸载

```sh
systemctl --user disable --now verso-station
sudo apt remove verso-station
```

你的数据（包括任务结果）保留在 `~/.local/share/verso`，设置保留在 `~/.config/verso`。
只有不再需要时，才删除这些目录。

如果你用的是安装脚本，apt 软件源和密钥也会保留。要删除它们，运行

```sh
sudo rm /etc/apt/sources.list.d/verso.sources /etc/apt/keyrings/verso.gpg
sudo apt update
```

## 在中国大陆下载

Verso 的软件源、安装脚本和发布文件都托管在 GitHub 上，在中国大陆访问可能缓慢或不稳定。Verso 目前没有自己的镜像，我还没有在中国大陆测试过下载。下面列出的是由第三方维护的镜像，它们不包含 Verso 本身：

- **Ubuntu 软件包**，例如 `ffmpeg`：[清华大学 TUNA 镜像](https://mirrors.tuna.tsinghua.edu.cn/help/ubuntu/)。
- **Homebrew**：TUNA 提供 [Homebrew 本身](https://mirrors.tuna.tsinghua.edu.cn/help/homebrew/)和[预编译软件包](https://mirrors.tuna.tsinghua.edu.cn/help/homebrew-bottles/)的镜像。`gess32/tap` 仍然从 GitHub 下载。
- **Hugging Face 上的模型**：[hf-mirror.com](https://hf-mirror.com/)。对于使用 Hugging Face 工具链的下载程序，请设置 `HF_ENDPOINT=https://hf-mirror.com`。

如果安装脚本无法下载，可以在能访问 GitHub 的设备上下载 `.deb`，复制到工作站后再安装。这样安装的工作站不会通过 `apt` 自动获得新版本。

下载遇到问题，或者知道可靠的办法？请[提交 issue](https://github.com/GESS32/verso/issues/new/choose)，可以使用中文。