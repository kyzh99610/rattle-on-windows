<h1><img src="docs/banner-zh.png" alt="Rattle on Windows。让程序自带证明。不用 WSL，不用 Docker，也不用虚拟机。"></h1>

[English](README.md) · 简体中文 &nbsp; [![Release](https://img.shields.io/github/v/release/kyzh99610/rattle-on-windows?label=release&color=1f7338)](https://github.com/kyzh99610/rattle-on-windows/releases/latest) [![Checks](https://img.shields.io/github/actions/workflow/status/kyzh99610/rattle-on-windows/check.yml?branch=main&label=proves%20%26%20runs)](https://github.com/kyzh99610/rattle-on-windows/actions/workflows/check.yml) [![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-1f7338)](LICENSE)

[Rattle](https://github.com/anthropics/rattle) 是一门类似 Rust 的语言，编译器会检查你为代码写的证明。Anthropic 只发布了 Linux 版，光是构建编译器就要四到六个小时。**在这里，只要下载 500 MB。我们从开始下载到第一个经过证明的程序在 Windows 上跑起来，用了 31 秒。**

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/demo-dark-zh.svg">
  <img src="docs/demo-light-zh.svg" width="880" alt="运行两次 rattle-win run hello。函数 larger 承诺结果不小于 a，也不小于 b。用小于号时，证明和验证都通过，打印 23。把小于号改成大于号，编译器就拒绝编译，还给出了让承诺不成立的数。">
</picture>

两次都是真实运行的结果，输出有删节。第二次，编译器不只是拒绝，还找到了让承诺落空的数：`a` = 1、`b` = 0 时，结果会是 0。没有人为此写过测试。

## 试一试

在一个空文件夹里打开 PowerShell，粘贴下面几行：

```powershell
curl.exe -LO https://github.com/kyzh99610/rattle-on-windows/releases/latest/download/rattle-win.exe
curl.exe -LO https://github.com/kyzh99610/rattle-on-windows/releases/latest/download/rattle-toolchain-windows.tar.zst
tar -xf rattle-toolchain-windows.tar.zst
.\rattle-win new hello
.\rattle-win run hello
```

31 秒是在[一台快电脑](#测试结果)、快网络上测的，你那里可能要几分钟。解压后占 3 GB。需要 64 位 Windows 11 和 16 GB 内存。内存越多越好：如果 Rattle 自己能用的不到 12 GB 左右，它会跳过一部分优化，并给出提示。

然后打开 `hello\src\main.rt`，改点什么，再运行一次。语言本身请看 Rattle 的[官方指南](https://github.com/anthropics/rattle/blob/main/rattle/docs/GUIDE.md)（英文）。

想用浏览器下载的话，两个文件都在[最新版本](https://github.com/kyzh99610/rattle-on-windows/releases/latest)里。程序没有数字签名，Windows 可能会弹出警告。它是 GitHub 用本仓库的代码编译的，可以用 `gh attestation verify rattle-win.exe -R kyzh99610/rattle-on-windows` 核对。工具链是在我们自己的电脑上用未经改动的 Rattle 构建的。

> [!IMPORTANT]
> 这是一个早期的非官方项目，不是 Anthropic 做的，Anthropic 也不提供支持。Rattle 本身是研究预览版，没有经过安全审计，请不要用它来验证你不信任的代码。

## 和 Linux 上有什么不同

| | Linux 上的 Rattle | Windows 上的 Rattle |
|---|---|---|
| 写第一个程序之前 | 构建编译器：12 核、32 GB 内存，4 到 6 小时 | 下载就行 |
| 编译器、标准库和证明检查器 | Rattle 自己的 | 同样的文件 |
| 得到什么 | Linux 程序 | 大约 1 MB 的 `.exe`，不依赖别的东西 |
| `-O3`、外部代码、测试、增量检查 | 支持 | [还不支持](#做不到的事) |

## 命令

| 命令 | 作用 |
|---|---|
| `rattle-win new 文件夹` | 新建一个可以直接上手的小项目 |
| `rattle-win check [文件夹]` | 检查所有证明 |
| `rattle-win build [文件夹]` | 检查所有证明，并生成 `target\项目名.exe` |
| `rattle-win run [文件夹] [-- 参数]` | 同上，然后运行 |
| `rattle-win rattle 参数` | 直接调用 Rattle 编译器 |
| `rattle-win 程序 [参数]` | 运行 Rattle 编译器生成的 Linux 程序 |

一个项目就是一个文件夹，里面有 `src/main.rt`（库则是 `src/lib.rt`），需要时再加上 `specs/`、`lemmas/` 和 `proofs/`。要用别的项目，就把它们的文件夹写进 `deps.txt`，每行一个。

检查证明要占用好几 GB 内存，所以各个步骤会排队执行，同时开几个命令也一样。每一步最多占用 Windows 剩余可用量的一半。把环境变量 `RATTLE_WIN_MEMORY` 设成一个数字（单位 GB）可以改变上限，我们试过的最小值是 4。

## 原理

Rattle 编译器和它生成的程序都是静态链接的 Linux 程序。`rattle-win` 把这样的程序装进内存，机器码直接在你的处理器上运行。其中有两样东西在 Windows 上含义不同，所以要在启动前改写：

- **系统调用。** 每条 `syscall` 指令都换成一次跳转，跳到这里的代码，再由它用 Windows 的功能做同样的事，例如打开文件、启动线程。
- **线程指针。** C 代码靠 `fs` 寄存器找到当前线程的数据，而 Windows 会不断重置这个寄存器。编译器里用到它的 2,231 处都换成跳转，改用 Windows 自己的线程存储。

改写后的代码不能往栈指针以下写东西，因为 Linux 程序可能在那里存着数据。出于同样的原因，所有内存都提前申请好。如果等到出异常时再由加载器补上，Windows 会先把异常信息写到那个位置。

设置 `RATTLE_WIN_TRACE=1` 可以打印每一次系统调用。

## 测试结果

每次改动之后，GitHub 都会在一台 Windows Server 2025、16 GB 内存的电脑上重新编译本项目，证明并运行本页开头的程序，再[确认写错的那个会被拒绝](https://github.com/kyzh99610/rattle-on-windows/actions/workflows/check.yml)。其余结果和本页的时间都来自同一台电脑：Ryzen 9 9950X、128 GB DDR5-5600 内存、十铨 T-FORCE NVMe 固态硬盘、Windows 11 Pro。不需要这么高的配置，显卡也完全用不上。

- **证明相同。** 我们拿一个由两个 crate 组成的程序，分别在 Windows 和 Linux 上运行 `contracts`、`theorem`、`typing` 和 `verdict` 这些步骤，五个结果逐字节相同。两边都只给 4 GB 或 8 GB 内存时，最后生成的程序也完全相同。
- **拒绝也相同。** 把这个程序里的一个 `==` 改成 `!=`，两边都拒绝编译，报错信息一样。标准库的一个证明文件在复制时损坏了，也被查了出来。
- **Rattle 自带的示例。** `tests/first_programs` 里的 26 个程序，我们全部完成了证明、编译和运行，输出和退出码都符合 Rattle 的预期。
- **在 Linux 上编译好的程序。** Rattle 的 `tests/programs` 里有 86 个程序，其中 83 个的输出和退出码与 Linux 上一致。剩下三个里，有一个用多个线程打印，顺序在 Linux 上也会变；另外两个需要信号或管道，这里还不支持。还有三个用到网络的程序没有算在内。

## 做不到的事

- **不能证明它自己。** Rattle 的证明针对的是一个 Linux 模型。这里由加载器和 Windows 代替了 Linux，而没有任何东西证明它们的行为和那个模型一致。所以，一个程序的可信范围只到系统调用为止。
- **不是每个程序都能运行。** 还不支持信号、管道、`epoll`、启动其他进程和域名解析。遇到这样的调用会返回 `ENOSYS`。
- **不能运行别的 Linux 程序。** 它只为 Rattle 编译器和它生成的程序而写。
- **不能代替 Bazel。** `rattle-win` 不支持测试、`-O3`、外部代码，也不能从网上下载 crate。代码一有改动，它就重新检查整个 crate，而 Rattle 的增量模式只检查改动的部分。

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

工具链里有 Rattle 的编译器、标准库，以及两者已经检查过的证明。在 Linux 或 WSL 里构建好 Rattle 之后，可以用 `pack.sh` 打包一份。Releases 里的那份来自 Rattle 的提交 [`3237c1496b`](https://github.com/anthropics/rattle/commit/3237c1496bb7566637d2bacf51c67d8c984d4e56)。如果工具链放在别的文件夹，把 `RATTLE_TOOLCHAIN` 设成它的路径。

## 许可证

Apache-2.0。Rattle 版权归 Anthropic PBC 所有（Copyright 2026），使用同样的许可证。工具链包含 Rattle 的编译器和标准库，转发时请一并附上 `notices` 文件夹里的许可证。
