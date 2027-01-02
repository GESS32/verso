<!-- Source: README.md. Change it together with the English original. -->

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../media/verso-lockup-dark.svg">
    <img src="../media/verso-lockup-light.svg" alt="Verso" width="300">
  </picture>
</p>

<h3 align="center">在自己的硬件上运行 AI。</h3>
<p align="center">就在这台电脑上，或从你的其他设备。</p>

<p align="center">
  <a href="#功能">功能</a> · <a href="#安装"><b>安装</b></a> · <a href="#硬件">硬件</a> ·
  <a href="#引擎工具和智能体">工具</a> · <a href="#帮助">帮助</a> · <a href="#支持-verso">支持</a>
</p>

<p align="center">
  <!-- Latest on GitHub is always Station; the Deck badge filters its own tags. -->
  <a href="https://github.com/GESS32/verso/releases/latest"><img src="https://img.shields.io/github/v/release/GESS32/verso?label=station&color=B03B34" alt="Verso Station 最新版本"></a>
  <a href="https://github.com/GESS32/verso/releases?q=deck-v&expanded=true"><img src="https://img.shields.io/github/v/release/GESS32/verso?filter=deck-v*&include_prereleases&label=deck&color=B03B34" alt="Verso Deck 最新版本"></a>
  <a href="../../LICENSE"><img src="https://img.shields.io/badge/license-MPL--2.0-241C1E" alt="MPL-2.0 许可证"></a>
  <a href="https://buymeacoffee.com/gess32"><img src="https://img.shields.io/badge/Buy_me_a_coffee-FFDD00?logo=buymeacoffee&logoColor=000" alt="在 Buy Me a Coffee 上支持 Verso"></a>
</p>

<p align="center"><sub><a href="../../README.md">English</a> · <a href="README.ru.md">Русский</a> · <b>简体中文</b></sub></p>

> 本页由机器翻译（machine-translated），尚未经母语者审校。如与[英文版](../../README.md)不一致，以英文版为准。发现错误？
> 欢迎[提交 issue](https://github.com/GESS32/verso/issues/new/choose)，可以使用中文。

Verso 把本地 AI 和其他工具的任务排进队列，让它们共用一块 GPU 和处理器。

假设你正在和本地模型聊天，又想生成几张图片。如果两者用同一块 GPU，Verso 会把同一引擎的任务一个接一个地运行，
这样重新加载模型的次数就更少。如果聊天引擎需要停下，Verso 会先问一声。
在你于终端、工作站窗口或 Verso Deck 中允许之前，任务会一直等待。

**一台电脑就够了。** Verso Station 自带 Verso CLI。在那台电脑的终端里运行 `verso`，或者让 AI 智能体使用同样的工具。
你也可以用 Verso Deck 从 Mac 连接。

**任务在工作站上运行。** 你可以关掉终端，稍后再取结果，换一台设备也行。
不需要 GPU 的任务，比如网页搜索或提取音频，会与使用 GPU 的任务并行运行。

## 现在能做什么

Verso Station 运行在 Ubuntu 24.04 或更新版本上。我测试过一块 GPU：AMD Radeon RX 9070 XT。
NVIDIA 还没测过。引擎和模型需要你自己安装。

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../media/how-it-works-dark.svg">
    <img src="../media/how-it-works-light.svg" width="880" alt="在 Ubuntu 上，Verso CLI 和智能体可以与 Verso Station 一起运行。Mac 可以通过家庭网络或 Tailscale 连接。">
  </picture>
</p>

除[快速入门](zh-CN/quickstart.md)外，详细指南和图片中的文字目前只有英文。

## 功能

<table>
  <tr>
    <td width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="../media/gpu-sharing-dark.svg">
        <img src="../media/gpu-sharing-light.svg" alt="在 RX 9070 XT 上，六个任务启动引擎六次用了 118 秒；用 Verso 队列只启动两次，用了 49 秒。">
      </picture>
      <p><b>共用一块 GPU。</b>Verso 会安排队列，减少引擎切换：同一引擎的任务连续运行。如果一个任务需要让另一个引擎停下，它会等你的同意。
      在 AMD Radeon RX 9070 XT 上，六个混合任务（三张 0.5 MP 图片和三个聊天问题）用队列运行共 49 秒，
      逐个运行共 118 秒，均为三次测试的中位数。<a href="../hardware-reports.md#six-jobs-with-the-queue-and-without">测试方法</a>。</p>
    </td>
    <td width="50%">
      <img src="../media/deck-run.gif" alt="Verso Deck：选择工具，选取文件，查看进度，打开结果">
      <p><b>从你的 Mac 运行任务。</b>在菜单栏选择工具和文件。在 Verso Deck 中跟踪任务，完成后打开结果。</p>
    </td>
  </tr>
  <tr>
    <td width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="../media/window-overview-dark.png">
        <img src="../media/window-overview-light.png" alt="Verso Station 窗口的概览页：一个任务在等待允许切换引擎，聊天模型正在运行，下方是队列以及 GPU、显存和处理器的负载。">
      </picture>
      <p><b>在窗口中查看工作站。</b>在 Ubuntu 26.04 或更新版本上，<a href="../window.md">窗口</a>会显示正在运行的内容、
      等你答复的任务和电脑的负载。你可以启动和停止引擎、启用工具，并连接其他设备。</p>
    </td>
    <td width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="../media/window-files-dark.png">
        <img src="../media/window-files-light.png" alt="Verso Station 窗口的文件页：工作站生成的水槽、钟、锤子和铁砧的图片。">
      </picture>
      <p><b>所有结果都在一处。</b>查看图片、视频、声音和文字，下载或删除它们，并决定工作站保留多久。</p>
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="../media/manifest-to-form.png" alt="左边是工具清单，右边是 Verso Deck 根据它生成的表单">
      <p><b>编写工具。</b>用 <code>verso.json</code> 描述一个脚本、一个 HTTP 服务或一个 ComfyUI 工作流。
      客户端会根据这个文件生成表单。Verso Station 默认在沙盒中运行脚本。</p>
    </td>
    <td width="50%">
      <img src="../media/agents.gif" alt="终端里的编程智能体通过工作站搜索网页">
      <p><b>给智能体配上工具。</b>通过 MCP 把 Claude Code、Codex、OpenCode 或 pi 接入工作站。
      智能体可以继续用它自己的模型。也可以安装 <a href="../coding-agents.md#the-skill"><code>verso</code> 技能（skill）</a>，
      教智能体在终端里使用工作站。</p>
    </td>
  </tr>
</table>

要把一个工具的结果交给下一个工具，可以搭建一条[流水线](../pipelines.md)。启动时只需授权一次，工作站就会自行切换引擎并完成所有步骤。
在这次运行中，一行文字变成了一组游戏素材：

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../media/game-assets-dark.svg">
    <img src="../media/game-assets-light.svg" width="880" alt="一行文字在 13.5 分钟内变成了四件游戏物品：22 个步骤，引擎启动六次，启动后无需任何手动操作。每件物品都有图片、3D 模型和卡片。本该画风箱，结果画成了一口钟。">
  </picture>
</p>

[工作原理、出错的地方以及如何自己搭建](../game-assets.md)（英文）。Verso 目前还没有官方的 3D 工具：这里的模型由[我自己编写的工具](../tools.md)生成。

<p align="center">
  <img src="../media/notch.gif" width="640" alt="MacBook 刘海中显示的工作站状态和负载">
  <br><sub>借助 <a href="https://github.com/Ebullioscopic/Atoll">Atoll</a>，Deck 会在 MacBook 的刘海中显示工作站的负载。</sub>
</p>

## 安装

### Verso Station

在 Ubuntu 24.04 或更新版本（x86-64 或 [ARM64](#硬件)）上打开一个终端。需要 Linux 6.2 或更新版本，以及 `sudo`。
安装脚本会添加带签名的 apt 软件源，并安装 Verso Station 和 Verso CLI。
启动服务，确认 `verso status` 输出了版本和状态。

```sh
curl -fsSL https://gess32.github.io/verso/install.sh | sh   # 添加带签名的 apt 软件源并安装 verso-station
systemctl --user enable --now verso-station
verso status
```

如果还想要工作站的[窗口](../window.md)，再运行 `sudo apt install verso-desktop`。它需要 Ubuntu 26.04 或更新版本：
更早的版本没有它所用的那个版本的系统库 libadwaita。工作站和 `verso` 不需要这个库。

<details>
<summary>不使用脚本</summary>

```sh
sudo install -d -m 0755 /etc/apt/keyrings
curl -fsSL https://gess32.github.io/verso/apt/verso.gpg | sudo tee /etc/apt/keyrings/verso.gpg >/dev/null
printf 'Types: deb\nURIs: https://gess32.github.io/verso/apt\nSuites: stable\nComponents: main\nSigned-By: /etc/apt/keyrings/verso.gpg\n' \
  | sudo tee /etc/apt/sources.list.d/verso.sources >/dev/null
sudo apt update && sudo apt install verso-station ffmpeg
```

也可以从[最新版本](https://github.com/GESS32/verso/releases/latest)下载 `.deb`，在下载文件夹中运行
`sudo apt install ./verso-station_*.deb`。独立安装包不会添加软件源。只有配置了该软件源的系统，
才能通过 `sudo apt upgrade` 收到[更新](zh-CN/quickstart.md#更新)。

无论用哪种方式，安装后都要运行上面的 `systemctl` 和 `verso status` 命令。

</details>

### 第一个任务

从一段两秒的片段中提取声音。不需要 GPU，也不需要模型。在一个空文件夹中运行这些命令。

```sh
sudo apt install ffmpeg
verso tools install /usr/share/verso/tools/extract-audio
verso tools activate verso/extract-audio
ffmpeg -v error -f lavfi -i testsrc=d=2 -f lavfi -i sine=d=2 -shortest clip.mp4
verso run verso/extract-audio video=clip.mp4 -o out
```

最后一条命令会输出 `out/` 中 WAV 文件的路径。
想稍后再取结果，先用 `verso runs list` 找到任务，再运行 `verso runs download RUN_ID`。

[接入聊天模型](zh-CN/quickstart.md#模型的第一个回答)后，运行 `verso chat "你的问题"`，回答会直接显示在终端里。

[卸载](zh-CN/quickstart.md#卸载)

<details>
<summary><b>用 Claude Code 或 Codex 安装</b></summary>

```text
请参照 https://github.com/GESS32/verso/blob/main/docs/quickstart.md
帮我在这台电脑上安装 Verso Station。
先检查操作系统、架构、前提条件，以及是否已经安装过。
用中文说明你的计划。使用支持我的平台的发布版本，
如有校验和请进行验证，并按照快速入门操作。
保留现有的设置和数据。在执行需要管理员权限的更改、替换文件、
停止服务、开放网络访问或下载大型模型之前，先征求我的同意。
绝不要让我把机密信息粘贴到聊天中，也不要关闭安全防护。
如果不支持这个平台，说明有哪些选择，然后停止。
用示例数据运行文档中的例子，确认从示例视频中提取出了 WAV 文件。
如果某一步失败，请找出原因，并说明还有什么阻碍。
告诉我改动了什么、如何再次运行示例，以及如何撤销安装。
```

</details>

### 从其他设备（可选）

默认情况下，只有这台电脑能访问 Verso Station。[开放家庭网络访问](zh-CN/quickstart.md#家庭网络)
并在工作站上运行 `verso devices pair laptop`。从下面两个客户端中选一个。

不在家时，可以[通过 Tailscale 访问工作站](zh-CN/quickstart.md#在家之外)。请先在工作站上开启这项访问，
并在两台设备上都登录 Tailscale。

**Mac 版 Verso Deck** 面向 macOS 13 或更新版本。我只在 Apple silicon 上测试过。

```sh
brew install gess32/tap/verso-deck && verso-deck
```

运行 `brew upgrade` 之后，退出 Deck 再重新打开。没有 Homebrew 的话，[下载 DMG](https://github.com/GESS32/verso/releases?q=deck-v&expanded=true)。
它没有签名。首次启动时，前往**系统设置 → 隐私与安全性 → 仍要打开**。

工作站会输出一次性配对码和一个以 `verso://pair?` 开头的链接。
在 Deck 中选择**工作站 → 与工作站配对…**，粘贴整个链接，而不只是配对码。

**Verso CLI。** 在 Mac 上运行 `brew install gess32/tap/verso`。
其他系统请参阅[安装 CLI](../cli.md#install)。运行 `verso devices pair` 输出的两条命令。

## 硬件

| Verso Station | 已测试 |
| --- | --- |
| Ubuntu 26.04，x86-64 | 在 AMD Radeon RX 9070 XT 上测试了队列、引擎和沙盒 |
| Ubuntu 24.04 和 26.04，ARM64 | 仅在没有 GPU 的容器中测试了安装和第一个任务 |

[硬件报告](../hardware-reports.md) · [提交报告](https://github.com/GESS32/verso/issues/new?template=install-report.yml)

## 引擎、工具和智能体

**引擎。** 聊天用 Strata 或兼容 OpenAI 的服务器，图片用 ComfyUI。
[设置驱动](../engines.md)，这样 Verso 就能在引擎共用 GPU 时启动和停止它们。
因其他任务而停下的聊天引擎[不一定会自动重新启动](../engines.md#the-queue)。

**[官方工具](../../apps/station/tools/README.md)** 可以转录录音、放大图片或搜索网页。
新工作站上没有工具，需要哪些由你自己安装。有些工具还需要模型或 FFmpeg 之类的程序。[编写工具](../tools.md)。

**[编程智能体](../coding-agents.md)** 可以通过 MCP 使用工作站的工具，同时照常用自己的模型。
如果也想用工作站的模型，就把智能体运行在工作站上，或通过 Mac 上的 Verso Deck 连接。
引擎必须支持智能体的 API 格式。Claude Code 需要 Anthropic 格式。

## 帮助

[全部指南](../README.md) · [故障排除](../troubleshooting.md) ·
[报告问题](https://github.com/GESS32/verso/issues/new?template=bug.yml) · [路线图](../roadmap.md) ·
[工作原理](../architecture.md) · [参与贡献](../../CONTRIBUTING.md)

## 支持 Verso

Verso 是免费的开源项目。[路线图](../roadmap.md)中有两步需要新的硬件。

1. **第二台工作站。** 开发 [Verso Orbit](../roadmap.md#verso-orbit-several-stations-as-one) 需要它。Orbit 会让多台电脑共用一个队列，并在它们之间分配任务，让全部工作尽快完成：优先选择 GPU 空闲、所需引擎已在运行的电脑。
2. **一台 KVM 设备，比如 [PiKVM](https://pikvm.org)。** 我想让 Verso 能[远程开启工作站，并原生支持远程控制](../roadmap.md#turning-on-and-controlling-a-station-remotely)：在 Verso 应用里直接看到它的屏幕，使用它的键盘和鼠标。

你可以通过 [Buy Me a Coffee](https://buymeacoffee.com/gess32) 帮忙购置硬件，也可以[报告问题](https://github.com/GESS32/verso/issues/new?template=bug.yml)，
或[告诉我 Verso 在你的硬件上运行得怎么样](../hardware-reports.md#send-a-report)。
安装失败的情况，告诉我也有帮助。任何帮助，我都很感谢。

<a href="https://buymeacoffee.com/gess32"><img src="https://img.shields.io/badge/Buy_me_a_coffee-FFDD00?style=for-the-badge&logo=buymeacoffee&logoColor=000" alt="在 Buy Me a Coffee 上支持 Verso" height="40"></a>

## 许可证

[MPL-2.0](../../LICENSE)。Verso 的名称和标志：[TRADEMARKS.md](../../TRADEMARKS.md)。

## 致谢

感谢这些项目背后的开发者。

[Strata](https://github.com/Niko1221/Strata) · [ComfyUI](https://github.com/Comfy-Org/ComfyUI) ·
[FFmpeg](https://ffmpeg.org) · [Atoll](https://github.com/Ebullioscopic/Atoll) ·
[bubblewrap](https://github.com/containers/bubblewrap).