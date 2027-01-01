# Rattle on Windows

[English](README.md) | 简体中文

在 Windows 上直接编写、证明和运行 [Rattle](https://github.com/anthropics/rattle) 程序，不需要 WSL、Docker 或虚拟机。

```
> rattle-win new hello
> rattle-win run hello
hello is proved, after 3.2 s
the finished program is verified, after 8.3 s
23
```

Rattle 是一门类似 Rust 的语言，编译器会检查你为代码写的证明。Anthropic 只发布了 x86-64 Linux 版，光是构建编译器就要几个小时。本项目让同一个编译器直接在 Windows 上运行。它不是移植版，也不是 Anthropic 的官方项目，Anthropic 不提供支持。

目前是早期预览版，只在一台电脑上测试过。

## 一个带证明的程序

`rattle-win new hello` 会生成这段代码：

```rust
fn larger(a: u64, b: u64) -> u64
    ensures { a ≤ result }
    ensures { b ≤ result }
{
    if a < b { b } else { a }
}
```

两行 `ensures` 是承诺：无论传入什么数，结果都不小于 `a`，也不小于 `b`。这不是测试，而是证明。把 `<` 改成 `>`，程序就编译不过。

## 开始使用

需要 64 位 Windows 11、4 GB 硬盘空间和 16 GB 内存。内存越多越好：如果 Rattle 自己能用的不到 12 GB 左右，它会跳过一部分优化，并给出提示。

1. 从 [Releases](https://github.com/kyzh99610/rattle-on-windows/releases) 下载 `rattle-win.exe` 和 `rattle-toolchain-windows.tar.zst`，放进同一个文件夹。
2. 在这个文件夹里打开终端，解压工具链，解压后占 3 GB：

   ```
   tar -xf rattle-toolchain-windows.tar.zst
   ```

3. 新建一个程序并运行：

   ```
   .\rattle-win new hello
   .\rattle-win run hello
   ```

程序没有数字签名，Windows 可能会弹出警告。你也可以[自己编译](#自己编译)。

| 命令 | 作用 |
|---|---|
| `rattle-win new 文件夹` | 新建一个可以直接上手的小项目 |
| `rattle-win check [文件夹]` | 检查所有证明 |
| `rattle-win build [文件夹]` | 检查所有证明，并生成 `target\项目名.exe` |
| `rattle-win run [文件夹] [-- 参数]` | 同上，然后运行 |
| `rattle-win rattle 参数` | 直接调用 Rattle 编译器 |
| `rattle-win 程序 [参数]` | 运行 Rattle 编译器生成的 Linux 程序 |

生成的 `.exe` 只有一个文件，大约 1 MB，不依赖工具链，也不需要安装别的东西。

一个项目就是一个文件夹，里面有 `src/main.rt`（库则是 `src/lib.rt`），需要时再加上 `specs/`、`lemmas/` 和 `proofs/`。要用别的项目，就把它们的文件夹写进 `deps.txt`，每行一个。语言本身请看 Rattle 的[官方指南](https://github.com/anthropics/rattle/blob/main/rattle/docs/GUIDE.md)（英文）。

检查证明要占用好几 GB 内存，所以各个步骤会排队执行，同时开几个命令也一样。每一步最多占用 Windows 剩余可用量的一半。把环境变量 `RATTLE_WIN_MEMORY` 设成一个数字（单位 GB）可以改变上限，我们试过的最小值是 4。

## 原理

Rattle 编译器和它生成的程序都是静态链接的 Linux 程序。`rattle-win` 把这样的程序装进内存，机器码直接在你的处理器上运行。其中有两样东西在 Windows 上含义不同，所以要在启动前改写：

- **系统调用。** 每条 `syscall` 指令都换成一次跳转，跳到这里的代码，再由它用 Windows 的功能做同样的事，例如打开文件、启动线程。
- **线程指针。** C 代码靠 `fs` 寄存器找到当前线程的数据，而 Windows 会不断重置这个寄存器。编译器里用到它的 2,231 处都换成跳转，改用 Windows 自己的线程存储。

改写后的代码不能往栈指针以下写东西，因为 Linux 程序可能在那里存着数据。出于同样的原因，所有内存都提前申请好，不会等到缺页时再分配。

设置 `RATTLE_WIN_TRACE=1` 可以打印每一次系统调用。

## 测试结果

以下结果都来自同一台 Windows 11 电脑。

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

## 自己编译

`rattle-win.exe` 只需要 [Rust](https://rustup.rs)：

```
cargo build --release
```

如果要把它或它生成的程序发给别人，请在 Git Bash 里用 `build.sh` 编译，这样程序里不会留下你电脑上的文件夹名。

工具链里有 Rattle 的编译器、标准库，以及两者已经检查过的证明。在 Linux 或 WSL 里构建好 Rattle 之后，可以用 `pack.sh` 打包一份。Releases 里的那份来自 Rattle 的提交 [`3237c1496b`](https://github.com/anthropics/rattle/commit/3237c1496bb7566637d2bacf51c67d8c984d4e56)。如果工具链放在别的文件夹，把 `RATTLE_TOOLCHAIN` 设成它的路径。

## 许可证

Apache-2.0。Rattle 版权归 Anthropic PBC 所有（Copyright 2026），使用同样的许可证。工具链包含 Rattle 的编译器和标准库，转发时请一并附上 `notices` 文件夹里的许可证。
