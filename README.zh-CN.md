<h1><img src="docs/banner-zh.png" alt="Rattle on Windows。让程序自带证明。不用 WSL，不用 Docker，也不用虚拟机。"></h1>

[English](README.md) · 简体中文 &nbsp; [![Release](https://img.shields.io/github/v/release/kyzh99610/rattle-on-windows?label=release&color=1f7338)](https://github.com/kyzh99610/rattle-on-windows/releases/latest) [![Checks](https://img.shields.io/github/actions/workflow/status/kyzh99610/rattle-on-windows/check.yml?branch=main&label=proves%20%26%20runs)](https://github.com/kyzh99610/rattle-on-windows/actions/workflows/check.yml) [![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-1f7338)](LICENSE)

[Rattle](https://github.com/anthropics/rattle) 是一门类似 Rust 的语言，编译器会检查你为代码写的证明。Anthropic 只发布了 Linux 版，光是构建编译器就要四到六个小时。**在这里，只要下载 350 MB。我们从开始下载到第一个经过证明的程序在 Windows 上跑起来，用了 24 秒。**

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/demo-dark-zh.svg">
  <img src="docs/demo-light-zh.svg" width="880" alt="运行两次 rattle-win run hello。函数 larger 承诺结果不小于 a，也不小于 b。用小于号时，证明和验证都通过，打印 23。把小于号改成大于号，编译器就拒绝编译，还给出了让承诺不成立的数。">
</picture>

两次都是真实运行的结果，输出有删节。第二次，编译器不只是拒绝，还找到了让承诺落空的数：`a` = 1、`b` = 0 时，结果会是 0。没有人为此写过测试。

- **编写、证明、测试、运行**，全程不需要 Linux。每次保存后，几秒钟就知道证明还成不成立。
- **只得到一个 `.exe`**，大约 2 MB，不依赖别的东西。
- **调用 C、C++ 和 Rust。** 整个 SQLite 数据库都能编进 Rattle 程序。
- **启动其他程序。** 证明过的程序可以启动 Windows 程序，也可以启动 Linux 程序。
- **运行普通的 Linux 程序**，可以直接装 Alpine Linux 或 Ubuntu 的软件包：Python、GCC、Node.js、tmux、PostgreSQL 等等。
- **使用带窗口的 Linux 程序**，例如 Firefox 和 GIMP，它们就是桌面上普通的窗口，也有声音。
- **让 Linux 程序用上显卡。** Blender 可以用它画图，PyTorch 可以用 CUDA 在它上面计算。
- **在 GitHub 上检查证明。** 有现成的 action，小项目只要 25 秒。

[试一试](#试一试) · [C、C++ 和 Rust](#调用-cc-和-rust) · [Linux 程序](#运行别的-linux-程序) · [窗口和声音](#带窗口的-linux-程序) · [显卡](#显卡) · [GitHub action](#在-github-上检查证明) · [命令](#命令) · [原理](#原理) · [测试结果](#测试结果) · [做不到的事](#做不到的事)

## 试一试

在一个空文件夹里打开 PowerShell，粘贴下面几行：

```powershell
curl.exe -LO https://github.com/kyzh99610/rattle-on-windows/releases/latest/download/rattle-win.exe
.\rattle-win setup
.\rattle-win new hello
.\rattle-win run hello
```

24 秒是在[一台快电脑](#测试结果)、快网络上测的，你那里可能要几分钟。解压后占 3 GB。需要 64 位 Windows 11 和 16 GB 内存。

然后运行 `.\rattle-win watch hello`，打开 `hello\src\main.rt` 改点什么。每次保存后，几秒钟就能知道证明还成不成立。语言本身请看 Rattle 的[官方指南](https://github.com/anthropics/rattle/blob/main/rattle/docs/GUIDE.md)（英文）。

程序没有数字签名，Windows 可能会弹出警告。它是 GitHub 用本仓库的代码编译的。

<details>
<summary><code>setup</code> 下载什么，怎样核对</summary>

`setup` 会把 Rattle 的编译器和标准库下载到程序旁边的文件夹里，而且只接受这个版本测试过的那个文件。下载慢的话，可以用浏览器、下载工具或镜像站拿到[这个文件](https://github.com/kyzh99610/rattle-on-windows/releases/download/v0.2.0/rattle-toolchain-windows.tar.zst)，再运行 `rattle-win setup 文件名`。文件从哪里来都行，内容不对会被拒绝。想确认 `rattle-win.exe` 确实是 GitHub 用本仓库的代码编译的，可以运行 `gh attestation verify rattle-win.exe -R kyzh99610/rattle-on-windows`。工具链是在我们自己的电脑上用未经改动的 Rattle 构建的。

</details>

> [!IMPORTANT]
> 这是一个早期的非官方项目，不是 Anthropic 做的，Anthropic 也不提供支持。Rattle 本身是研究预览版，没有经过安全审计，请不要用它来验证你不信任的代码。

## 经过证明的程序能做什么

[![阳光照进来的读书角：砖墙前一把皮扶手椅，窗边一棵盆栽，旁边是摆满书的书架](docs/room.jpg)](examples/ray-tracer.ps1)

画出这张图的是 [Rattle 示例](https://github.com/anthropics/rattle/tree/main/rattle/examples/ray_tracer)里的光线追踪器，场景也是他们做的。它的证明说的是：画面符合一套描述光如何传播的数学定义。我们在 Windows 上用 `rattle-win build --release` 检查了这份证明，生成的程序用 8 秒画完了这个由 590 万个形状组成的场景。在同一台电脑的 WSL 里要 9 秒，两张图每个像素都相同。

想在自己的电脑上画一张，就运行 [`examples/ray-tracer.ps1`](examples/ray-tracer.ps1)。它会下载 Rattle 的源代码，检查证明要花几分钟。

## 调用 C、C++ 和 Rust

把 C 和 C++ 文件放进项目的 `c` 文件夹，再运行一次 `rattle-win setup zig`，程序就能调用它们，同样不需要 Linux：

```rust
unsafe extern "C" {
    safe fn half(x: u32) -> u32
        ensures { result ≡ x / 2 };
}
```

证明管不到 C 代码内部。所以，在项目文件夹里用 `axioms.txt` 写明你相信哪些函数的承诺（例如 `calls_c::half`）之前，`check` 和 `build` 会拒绝这样的程序。写明之后，它们会列出这份证明没有检查、只是相信的全部内容。[`examples/calls_c`](examples/calls_c) 就是一个完整的例子。

C 编译器的选项写在 `c/options.txt` 里，每行一个。要调用 Rust 函数，就把用到的 crate 写进 `rust-deps.toml`，写法和 Cargo 的 `[dependencies]` 一样。这需要安装 [Rust](https://rustup.rs) 和它的 `x86_64-unknown-linux-musl` 目标。

[`examples/sqlite.ps1`](examples/sqlite.ps1) 会把整个 SQLite 数据库编进一个 Rattle 程序，再用它写入 10 万行数据。我们还让八个这样的程序同时给同一个数据库里的计数器加数，每个加 1,000 次，最后正好是 8,000。

## 启动其他程序

Rattle 的标准库不能启动程序，在 Linux 上也一样。[`examples/commands`](examples/commands) 这个 crate 可以，它用少量 C 代码实现，对外只提供安全的函数。在 `deps.txt` 里写上它的文件夹，证明过的程序就能这样写：

```rust
let mut find = Command::new("where.exe");
find.arg("cmd.exe");
let found = find.output();
println!("where.exe ended with {} and printed {} bytes", found.status, found.text.len());
```

这段代码会打印 `where.exe ended with 0 and printed 29 bytes`。Windows 程序和 Linux 程序它都找得到。完整的例子在 [`examples/starts_programs`](examples/starts_programs)。当然，被启动的程序做了什么，不在任何证明的范围内。

## 运行别的 Linux 程序

和 Rattle 无关的 Linux 程序，`rattle-win` 也能运行。它可以带上一个小型 Linux 系统，里面有包管理器，大多数程序一条命令就能装好。不用虚拟机，也不用装 WSL。先用 Alpine Linux 试试，只要下载 4 MB：

```powershell
.\rattle-win setup alpine
.\rattle-win alpine
```

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/shell-dark-zh.svg">
  <img src="docs/shell-light-zh.svg" width="880" alt="在 Windows 上使用 Alpine Linux。/etc/alpine-release 显示 3.25.1，apk add 装好 Python，用它把 1 到 1000 相加得 500500，cmd.exe /c ver 显示 Windows 的版本，where.exe 找到了 cmd.exe。">
</picture>

想用 Ubuntu，就把 `alpine` 换成 `ubuntu`，装软件包用 `apt-get update` 和 `apt-get install`。也可以不进 shell，直接运行一个程序：`rattle-win ubuntu python3 script.py`。

下面这些我们都试过：

| | |
|---|---|
| **语言** | Python（含 NumPy）、Node.js、Java、PHP、Perl、GCC、Rust 和 Cargo |
| **工具** | Git、Make、FFmpeg、ripgrep、tmux、htop、vi |
| **服务器** | PostgreSQL 和 Redis |

- **你的文件**在 `/c`、`/d` 等目录下，shell 打开时就在你当前的文件夹里。`cmd.exe` 这样的 Windows 程序在里面照样能用。
- **终端**和平时一样：命令行编辑、Ctrl+C、Ctrl+Z 配合 `fg` 和 `bg`，占满整个窗口的程序也没问题。tmux 里的程序在窗口关掉之后还会继续运行。
- **开发服务器**（例如 Vite）能立刻发现你保存了文件，不管是 Linux 程序还是 Windows 程序保存的。`tail -f` 和 `inotifywait` 也一样。
- **速度**就是你处理器的速度。启动一个小程序，在 Alpine 里大约 16 毫秒，在 Ubuntu 里大约 19 毫秒，而 Windows 自己的 `hostname.exe` 是 17 毫秒。要连续启动几千个程序的事情会慢一些：装 Python，在 Alpine 里用了 3 秒，在 Ubuntu 里用了 47 秒。
- **不想要了**，删掉就行。每个系统都是 `rattle-win.exe` 旁边的一个普通文件夹，删掉文件夹就什么都不剩。

> [!WARNING]
> 这不是沙盒。Linux 程序以为自己是 root，实际拿到的是你在 Windows 上的权限，能读也能改你的所有文件。只运行你在 Windows 上也敢运行的东西。

静态链接的程序自带全部依赖库，连 Linux 系统都不用装，例如 `rattle-win jq` 会直接运行当前文件夹里的 `jq`。我们试过 BusyBox、jq、ripgrep、fd、fzf、hyperfine 和 Task，有用 C 写的，有用 Rust 写的，也有用 Go 写的。

WSL 里运行的是真正的 Linux，这里不是，所以[还有些事情做不到](#做不到的事)。

## 带窗口的 Linux 程序

![Windows 上的两个 Linux 程序：Firefox 打开了本项目的 GitHub 页面，前面的 GIMP 打开了那张读书角的图片](docs/windows.jpg)

图里是 Alpine Linux 的 Firefox 和 GIMP，直接运行在 Windows 11 上。它们的每个窗口都是普通的 Windows 窗口，也不用另外安装 X 服务器。运行过 `setup alpine` 之后，只要两行：

```powershell
.\rattle-win alpine apk add firefox font-dejavu libpulse
.\rattle-win alpine firefox
```

在一个空的 Alpine 里，这样装了 161 个软件包，用了 11 秒，占 700 MB。要显示中文，再装一个 `font-noto-cjk`。

- **能用的：** 键盘（按你的键盘布局）、鼠标、和 Windows 程序互相复制粘贴、把文件拖进窗口，高分辨率屏幕上文字也清晰。
- **声音**从 Windows 当前使用的扬声器放出来。程序通过 PulseAudio 的库 `libpulse` 找到它，只认 ALSA 的程序要先 `apk add alsa-plugins-pulse`。不能录音，因为没有接麦克风。
- **只支持 X11 的老程序**，要先装一次 `apk add xwayland xwayland-satellite mesa-egl`，之后和别的程序一样启动。Ubuntu 没有 `xwayland-satellite` 这个软件包，所以这类程序在 Ubuntu 里用不了。
- **画面全靠处理器来画。** 上面这类程序没有问题。Ubuntu 里的程序还可以[改用显卡](#显卡)。

我们在 Alpine 里试过 Firefox、GIMP、mpv、编辑器 Mousepad、终端 foot 和 xterm，还有 GNOME 和 KDE 的计算器。在 Ubuntu 里，如果没有接上显卡，mpv 要加上 `--gpu-sw` 选项。Ubuntu 的 Firefox 是 snap 包，在这里用不了。

## 显卡

![Windows 上的 Linux 版 Blender，画面里是深色地面上的六十个彩色小球](docs/blender.jpg)

图里是 Ubuntu 的 Blender，运行在 Windows 上，由一块 Intel Arc B580 来画。NVIDIA 和 AMD 的显卡也可以。运行一次 `setup graphics`，Ubuntu 里的程序就能用上显卡，同样不需要 WSL：

```powershell
.\rattle-win setup ubuntu
.\rattle-win setup graphics
.\rattle-win ubuntu apt-get update
.\rattle-win ubuntu apt-get install -y blender libwayland-cursor0 libwayland-egl1
.\rattle-win ubuntu blender
```

Blender 会带上 340 个软件包，我们装了四分钟。

- **OpenGL 4.6**：Intel、NVIDIA 和 AMD 的显卡都能用，程序有没有窗口都可以。如果有好几块显卡，把 `MESA_D3D12_DEFAULT_ADAPTER_NAME` 设成显卡名字的一部分，例如 `NVIDIA`，就能指定用哪一块。
- **CUDA**：NVIDIA 显卡装着平时用的 Windows 驱动就行。PyTorch 只要在 Python 虚拟环境里 `pip install torch`。两个 1500 × 1500 的矩阵相乘，我们的 RTX 4060 Ti 用了 0.6 毫秒，处理器用了大约 100 毫秒。
- **OpenCL**：Intel 显卡先 `apt-get install intel-opencl-icd` 就能用。
- **Vulkan** 目前还是靠处理器。

能快多少要看程序。下面是 glmark2 里两项测试每秒画出的帧数，窗口大小 1280 × 720：

| | 简单的场景 | 大片地形 |
|---|---|---|
| 处理器，16 核 | 430 | 31 |
| 同一个处理器里的 AMD 核显 | 437 | 123 |
| Intel Arc B580 | 185 | 145 |
| NVIDIA RTX 4060 Ti | 281 | 197 |

每一帧画好以后，都要先从显卡搬回普通内存，再由 Windows 显示出来，每次要花几毫秒。所以本来就很好画的画面不会变快。想让处理器来画，就设置 `GALLIUM_DRIVER=llvmpipe`。

显卡厂商只为使用 glibc 的系统（例如 Ubuntu）提供驱动，所以在 Alpine 里用不了。

## 在 GitHub 上检查证明

构建 Rattle 的编译器，12 个核心也要四到六个小时，而 GitHub 的免费机器只有 4 个核心，任务跑满六个小时就会被停掉。用本仓库的 action，在那里从下载到检查完一个小项目只用了 25 秒。想让每次推送和每个 pull request 都自动检查，就把这段存成 `.github/workflows/proofs.yml`：

```yaml
name: Proofs
on: [push, pull_request]
jobs:
  check:
    runs-on: windows-latest
    steps:
      - uses: actions/checkout@v7
      - uses: kyzh99610/rattle-on-windows@v0
        with:
          run: |
            check my-crate
            test my-crate
```

`run` 下面每行写一条[命令](#命令)，只是不用写 `rattle-win`。仓库里要有一个 `.gitattributes`，内容是 `* text=auto eol=lf`，不然 Git 在 Windows 上会改掉换行符，证明检查器就不收这些文件了。

## 命令

| 命令 | 作用 |
|---|---|
| `rattle-win setup` | 下载 Rattle 的编译器和标准库，只需一次 |
| `rattle-win setup zig` | 下载 [Zig](https://ziglang.org)，用它自带的 C 编译器来编译项目里的 C 代码 |
| `rattle-win new 文件夹` | 新建一个可以直接上手的小项目 |
| `rattle-win check [文件夹]` | 检查所有证明 |
| `rattle-win build [文件夹]` | 检查所有证明，并生成 `target\项目名.exe` |
| `rattle-win run [文件夹] [-- 参数]` | 同上，然后运行 |
| `rattle-win test [文件夹] [-- 关键词]` | 证明并运行 `#[test]` 函数，写了关键词就只运行名字里有它的 |
| `rattle-win watch [文件夹]` | 每次保存文件后自动重新检查 |
| `rattle-win rattle 参数` | 直接调用 Rattle 编译器 |
| `rattle-win 程序 [参数]` | 运行 Linux 程序：Rattle 编译器生成的，或者[别的程序](#运行别的-linux-程序) |
| `rattle-win setup alpine`（或 `ubuntu`） | 下载一个小型 Linux 系统 |
| `rattle-win alpine [程序 参数]`（或 `ubuntu`） | 运行其中的程序，不写程序就打开 shell |
| `rattle-win setup graphics [文件夹]` | 让 `ubuntu`（或者另一个类似的系统）里的程序能用显卡 |
| `rattle-win unpack 压缩包 文件夹` | 从 `.tar.gz` 解压别的 Linux 系统 |
| `rattle-win in 文件夹 [程序 参数]` | 和 `alpine` 一样，用的是那个文件夹里的系统 |
| `rattle-win kill 进程号 [信号]` | 给正在等信号的程序发送 `TERM` 或别的信号 |

还有两个选项：

- `--release` 用在 `build` 和 `run` 上，做完整的优化，相当于 Rattle 的 `-O3 --whole-program`。结果照样经过证明。上面的光线追踪器因此快了大约一倍。
- `--unproved` 用在 `build`、`run`、`test` 和 `watch` 上，只编译，小程序不到一秒就好，适合随手试东西。它不检查任何证明，所以生成的程序单独放在 `target\unproved` 里。

<details>
<summary>项目结构、换行符、内存和栈</summary>

一个项目就是一个文件夹，里面有 `src/main.rt`（库则是 `src/lib.rt`），需要时再加上 `specs/`、`lemmas/` 和 `proofs/`。要用别的项目，就把它们的文件夹写进 `deps.txt`，每行一个。Rattle 自带但默认不用的 crate 只写名字，例如 `access`。只有测试才用到的写进 `test-deps.txt`。

Rattle 的证明检查器不接受 Windows 换行符。`rattle-win new` 会加一个 `.gitattributes`，防止 Git 改换行符。克隆别的仓库之前，先运行 `git config --global core.autocrlf input`。

检查证明要占用好几 GB 内存，所以各个步骤会排队执行，同时开几个命令也一样。每一步最多占用 Windows 剩余可用量的一半。把环境变量 `RATTLE_WIN_MEMORY` 设成一个数字（单位 GB）可以改变上限，我们试过的最小值是 4。如果优化器的表放不下，就会放进临时文件。这些表大部分是空的，用完后 Windows 会自动删除。

程序的栈最多能长到 8 MB，和 Linux 上通常的上限一样。不够用的话，把 `RATTLE_WIN_STACK` 设成别的数字，单位是 MB。

</details>

## 和 Linux 上有什么不同

| | Linux 上的 Rattle | Windows 上的 Rattle |
|---|---|---|
| 写第一个程序之前 | 构建编译器：12 核、32 GB 内存，4 到 6 小时 | 下载就行 |
| 编译器、标准库和证明检查器 | Rattle 自己的 | 同样的文件 |
| 得到什么 | Linux 程序 | 大约 2 MB 的 `.exe`，不依赖别的东西 |
| 测试、`-O3`、边改边查 | 支持 | 支持 |
| 管道、信号、`epoll`、套接字、域名解析 | 支持 | 支持 |
| 调用 C、C++ 和 Rust | 支持 | 支持 |
| 从证明过的程序里启动其他程序 | 标准库没有 | 用[一个小 crate](#启动其他程序) |

## 原理

Rattle 编译器和它生成的程序都是静态链接的 Linux 程序。`rattle-win` 把这样的程序装进内存，机器码直接在你的处理器上运行。其中有两样东西在 Windows 上含义不同，所以要在启动前改写：

- **系统调用。** 每条 `syscall` 指令都换成一次跳转，跳到这里的代码，再由它用 Windows 的功能做同样的事，例如打开文件、启动线程。
- **线程指针。** C 代码靠 `fs` 寄存器找到当前线程的数据，而 Windows 会不断重置这个寄存器。编译器里用到它的 2,231 处都换成跳转，改用 Windows 自己的线程存储。

<details>
<summary>栈、C 代码、<code>fork</code> 和动态库</summary>

跳过去执行的代码不能往栈指针以下写东西，因为 Linux 程序可能在那里存着数据。出于同样的原因，所有内存都提前申请好。如果等到出异常时再由加载器补上，Windows 会先把异常信息写到那个位置。

C 代码走的是同一条路：Rattle 编译器写明需要哪些函数，Zig 把它们和一个 Linux 的 C 标准库编译在一起，再由 Rattle 把自己的程序链接进去。

Linux 的 `fork` 能把正在运行的程序复制一份，Windows 没有这个功能。这里的做法是新建一个进程，由加载器给它同样地址上的同样内存、同样的已打开文件，再让它从同一个位置接着运行。大多数程序调用 `fork` 只是为了马上启动另一个程序，这种情况什么都不用复制。

依赖动态库的程序，和在 Linux 上一样，由系统里的 `ld.so` 拼装起来。它每装入一个库，里面的代码就按同样的办法改写一遍。光是 Ubuntu 的 C 标准库就有 5,191 处要改，所以较大的库改写一次后会把结果存下来，下次启动直接用。结果放在临时文件夹的 `rattle-win-code` 里，最多占 256 MB，随时可以删掉。

</details>

<details>
<summary>窗口和声音</summary>

Linux 程序要显示窗口，是先把画面画进共享内存，再用一种叫 Wayland 的协议告诉显示服务器。在这里，这个服务器就是程序自己里面的一个线程，由它把画面显示在一个 Windows 窗口里。声音也是这样：程序连接的 PulseAudio 服务器是它自己里面的另一个线程，由它把声音交给 Windows。

</details>

<details>
<summary>显卡</summary>

Windows 里有 Linux 版的 Direct3D，显卡厂商的驱动里也有 Linux 版的驱动和 CUDA。它们本来是给 WSL 用的，都通过同一个设备 `/dev/dxg` 工作。在 WSL 里，由 Linux 内核把每个调用转交给 Windows。在这里，转交的是加载器。每个调用在 Windows 里都有一个对应的函数，用的数据结构连每个字段都一样，所以大多数调用可以直接交过去。OpenGL 来自 Mesa，它有一个用 Direct3D 来画图的驱动。

如果没有装 WSL，`setup graphics` 会从微软的 WSL 安装包里下载其中的 2 MB，也就是 Direct3D 的三个库。它还会让 `apt` 避开 Mesa 26.2.4，因为那一版的这个驱动可能会把自己锁死。

</details>

设置 `RATTLE_WIN_TRACE=1` 可以打印每一次系统调用。设成 `2`，每次调用开始时也会打印，能看出是哪一个一直没有返回。设成 `main`，就只打印每个程序第一个线程的调用。无论设成哪个，程序崩溃时都会列出是哪些函数一路调用到那里的。

## 测试结果

每次改动之后，GitHub 都会在一台 Windows Server 2025、16 GB 内存的电脑上重新编译本项目，证明并运行本页开头的程序、一个调用 C 的程序和一个启动其他程序的程序，编译并运行 [Rattle 的 26 个入门程序](https://github.com/anthropics/rattle/tree/main/rattle/tests/first_programs)，安装并运行 Alpine Linux 和 Ubuntu 里的程序，在三个程序的窗口里打字，检查两个程序放出来的声音，再[确认写错的程序会被拒绝](https://github.com/kyzh99610/rattle-on-windows/actions/workflows/check.yml)。其余结果和本页的时间都来自同一台电脑：Ryzen 9 9950X、128 GB DDR5-5600 内存、十铨 T-FORCE NVMe 固态硬盘（PCIe 5.0）、Windows 11 Pro。如果硬盘慢一些，第一次运行这类要读写很多文件的操作，可能会多花几秒。不需要这么高的配置。只有和[显卡](#显卡)有关的结果用到了它的显卡：16 GB 的 NVIDIA RTX 4060 Ti、12 GB 的 Intel Arc B580，以及处理器里的 AMD 核显。

| 和 Linux 或 Rattle 的预期对比 | 结果 |
|---|---|
| 280 组随机系统调用，每次改动后都跑 | 56,000 个回答全部相同 |
| 18 个 C 和 C++ 程序（两种 C 标准库）和一段 BusyBox shell 脚本，每次改动后都跑 | 每一行都相同 |
| 证明的各个步骤，以及生成的光线追踪器 | 逐字节相同 |
| Rattle 的入门程序 | 26 个全部符合 |
| Rattle 测试里在 Linux 上编译好的程序 | 87 个全部相同 |
| Rattle 里调用外部代码的程序 | 25 个里有 23 个符合 |

<details>
<summary>测试方法，以及和 Linux 不一样的地方</summary>

- **回答和 Linux 相同。** 我们写了[一个测试程序](tests/random_calls.c)，随机调用和文件、文件夹、管道、内存、锁、定时器、信号有关的系统调用，并记下每个回答。每次改动之后，GitHub 都会在 Linux 和这里各跑 280 组，56,000 个回答必须全部相同。我们自己另外跑了六千多组，也包括套接字。套接字和少数文件操作的回答会有差别，例如 Windows 不允许把映射到内存里的文件截短，也不允许给里面有文件开着的文件夹改名。
- **输出和 Linux 相同。** [六个 C 程序](tests/c)会启动别的程序、复制自己、互相发信号、在多个上下文之间切换，并打印出经过。[另外十二个](tests/shared)检查动态库、文件和权限、文件变动通知、文件锁、终端、任务控制、共享内存、程序刚启动时收到的信号，以及带窗口的程序要用到的功能。GitHub 用 glibc 和 musl 两种 C 标准库各编译一遍（其中用 C++ 写的那个只用 glibc），在 Linux 和这里分别运行，每一行都必须相同。[一段 BusyBox shell 脚本](tests/busybox.sh)打印的 243 行也一样。
- **软件包里的程序。** 在 Alpine 3.25 和 Ubuntu 26.04 里，我们都编译并运行了 C++ 和 Rust 程序，运行了 Java、带 worker 的 Node.js、PHP、Perl、Git、Make 和 FFmpeg，还有 Python 的 NumPy、`asyncio` 和 `multiprocessing` 的三种启动方式。在 Alpine 里，Vite 开发服务器能发现 Linux 程序和 Windows 程序保存的文件。在 Ubuntu 里，PostgreSQL 18 用并行进程完成了查询，它自带的压力测试 `pgbench` 没有一个事务失败；Redis 每秒回答大约 7 万个请求。当然，没试过的程序我们不能保证。
- **窗口和声音。** 每次改动之后，[一个脚本](tests/windows.sh)会在终端窗口里打字、复制、粘贴、把窗口拉大，在一个 X11 程序里打字，再在编辑器里写中文并保存。它还会把[一段声音](tests/sound.c)放进文件，检查音量、音高和长度。我们把 Firefox 连续启动了 83 次，每次都正常打开。还没有试过的是：亲手用中文或日文输入法打字，以及播放途中换一个扬声器。
- **显卡。** GitHub 的电脑没有显卡，所以[这些测试](tests/graphics.sh)在我们自己的电脑上跑。在每块显卡上，程序会往显存里写数据再读回来，在不断收到信号的同时等显卡完成工作，和另一个进程共用显存，再用 OpenGL 画图；在 NVIDIA 显卡上还会用 CUDA 计算。其中 Direct3D 和 OpenGL 的程序，我们每次同时开四个，一共跑了 74 次，没有一次出错。我们还用过 Blender、游戏 SuperTuxKart、mpv 和 GTK 的演示程序，用 PyTorch 训练了一个小网络，也用 OpenCL 算过。大模型和长时间运行都还没有试过。
- **证明相同。** 我们拿一个由两个 crate 组成的程序，分别在 Windows 和 Linux 上运行 `contracts`、`theorem`、`typing` 和 `verdict` 这些步骤，五个结果逐字节相同。上面那个光线追踪程序，加不加 `--release`，两边生成的文件也都逐字节相同，Windows 上只给 4 GB 内存时也一样。
- **拒绝也相同。** 把这个程序里的一个 `==` 改成 `!=`，两边都拒绝编译，报错信息一样。标准库的一个证明文件在复制时损坏了，也被查了出来。
- **Rattle 自带的示例。** `tests/first_programs` 里的 26 个程序，我们用三种方式各做了一遍：带证明、带证明加 `--release`、`--unproved`。每一遍 26 个程序的输出和退出码都符合 Rattle 的预期。
- **测试功能。** Rattle 有一些专门检验测试运行器的项目。其中三个附有标准报告，覆盖通过、失败、panic 和永不结束的测试，`rattle-win test --unproved` 给出的报告与之逐行相同。另外五个完成了证明，测试也都通过。
- **在 Linux 上编译好的程序。** 我们从 Rattle 的 `tests/programs` 里拿了 87 个程序，输出和退出码全部与 Linux 上一致。其中一个用多个线程打印，顺序在 Linux 上也会变。还有两个用到网络的程序没有算在内。
- **外部代码。** Rattle 的 `tests/ffi` 里有 25 个程序，其中 23 个的结果符合 Rattle 的预期。另有一个要传递一个 2.2 GB 的值，Zig 里的 Clang 编译器会从错误的位置读它，换成 GCC 编译的代码，结果就符合预期了。最后一个要等 C 代码用掉 2,100 页栈之后溢出，而这里的栈多出 1 MB，改成 2,400 页，它就和在 Linux 上一样被终止。

</details>

## 做不到的事

- **自身只有很小一部分经过证明。** Rattle 的证明针对的是一个 Linux 模型。这里由加载器和 Windows 代替了 Linux，而没有任何东西证明它们的行为和那个模型一致。只有[加载器的一小部分](rules/src/lib.rt)用 Rattle 证明过：怎样记录内存和文件锁的占用情况，怎样对大小和时间取整。例如，它为新内存挑选的位置，一定没有正在使用。这大约是 22,000 行代码里的 100 行。所以，一个程序的可信范围只到系统调用为止。其余部分，我们靠[反复和 Linux 对比](#测试结果)。
- **不能证明 C 代码或其他程序。** 它能运行它们，但证明里只能相信它们的承诺。
- **不是完整的 Linux。** 这里没有 Linux 内核，所以容器和 `gdb` 这样的调试器都用不了。程序可以显示[窗口](#带窗口的-linux-程序)、播放声音、使用[显卡](#显卡)，但用不了麦克风，Vulkan 也只能靠处理器。文件变动时程序能收到通知（`inotify`），但如果只是有人打开或读取文件，就收不到。程序用到还没做的系统调用时会得到错误 `ENOSYS`，设置 `RATTLE_WIN_TRACE=1` 可以看到是哪一个。
- **不能把用户隔开。** 这里的 Linux 系统会记住文件的所有者和权限，但不会真的拦人。运行的所有程序都拥有你的权限。
- **不能代替 Bazel。** `rattle-win` 不能从网上下载 Rattle 的 crate，也不支持给某个 crate 单独设置选项。代码一有改动，`check` 和 `build` 就重新证明整个 crate。只有 `watch` 会跳过没改动的部分，做法和 Rattle 自己的 `.dev` 目标一样。

程序监听网络端口时，Windows 会询问是否允许其他设备连接。选择拒绝也没关系，在本机上照常能用。

## 反馈和帮助

在你的电脑上跑通了吗？请[告诉我们](https://github.com/kyzh99610/rattle-on-windows/issues/new?template=my-pc.yml)，一切正常也请说一声，这是现在最有用的帮助。也可以[报告问题](https://github.com/kyzh99610/rattle-on-windows/issues/new/choose)、[提问](https://github.com/kyzh99610/rattle-on-windows/discussions)，或者[补上缺少的 Linux 功能](CONTRIBUTING.md#中文)。

如果你希望 Rattle 在 Windows 上走得更远，点一个 star 能让更多人看到它。

## 自己编译

编译 `rattle-win.exe` 需要 [Rust](https://rustup.rs) 和微软的 C++ 生成工具，安装 Rust 时会提示你装：

```
cargo build --release
```

如果要把它或它生成的程序发给别人，请在 Git Bash 里用 `build.sh` 编译，这样程序里不会留下你电脑上的文件夹名。

工具链里有 Rattle 的编译器、标准库，以及两者已经检查过的证明。在 Linux 或 WSL 里构建好 Rattle 之后，可以用 `pack.sh` 打包一份。`setup` 只认 `src/setup.rs` 里写明 SHA-256 的那一份，它来自 Rattle 的提交 [`3237c1496b`](https://github.com/anthropics/rattle/commit/3237c1496bb7566637d2bacf51c67d8c984d4e56)。如果工具链放在别的文件夹，把 `RATTLE_TOOLCHAIN` 设成它的路径。

## 许可证

Apache-2.0。Rattle 版权归 Anthropic PBC 所有（Copyright 2026），使用同样的许可证。工具链包含 Rattle 的编译器和标准库，转发时请一并附上 `notices` 文件夹里的许可证。带有 C 代码的程序还包含 [musl](https://musl.libc.org) 的一部分，它使用 MIT 许可证。`setup` 为显卡或 Linux 系统下载的东西，使用各自作者的许可证。
