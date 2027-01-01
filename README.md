<h1><img src="docs/banner.png" alt="Rattle on Windows. Programs that carry their own proof. No WSL, no Docker, no virtual machine."></h1>

English · [简体中文](README.zh-CN.md) &nbsp; [![Release](https://img.shields.io/github/v/release/kyzh99610/rattle-on-windows?label=release&color=1f7338)](https://github.com/kyzh99610/rattle-on-windows/releases/latest) [![Checks](https://img.shields.io/github/actions/workflow/status/kyzh99610/rattle-on-windows/check.yml?branch=main&label=proves%20%26%20runs)](https://github.com/kyzh99610/rattle-on-windows/actions/workflows/check.yml) [![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-1f7338)](LICENSE)

[Rattle](https://github.com/anthropics/rattle) is a language like Rust whose compiler checks proofs about your code. Anthropic released it for Linux, where building the compiler takes four to six hours. **Here it's a 500 MB download, and 31 seconds after we started it, our first proven program was running on Windows.**

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/demo-dark.svg">
  <img src="docs/demo-light.svg" width="880" alt="Two runs of rattle-win run hello. The function larger promises that its result is at least a and at least b. With a less-than b it is proved, verified, and prints 23. With the sign turned around, the compiler refuses it, and names values for which the promise fails.">
</picture>

Both runs are real, and their output is shortened. In the second one the compiler didn't only refuse. It also found numbers that break the promise: for `a` = 1 and `b` = 0, the result would be 0. No test had to think of them.

## Try it

Open PowerShell in an empty folder and paste this:

```powershell
curl.exe -LO https://github.com/kyzh99610/rattle-on-windows/releases/latest/download/rattle-win.exe
curl.exe -LO https://github.com/kyzh99610/rattle-on-windows/releases/latest/download/rattle-toolchain-windows.tar.zst
tar -xf rattle-toolchain-windows.tar.zst
.\rattle-win new hello
.\rattle-win run hello
```

The 31 seconds were on [a fast PC](#what-we-tested) with a fast connection, so it may take you a few minutes. Unpacked, it takes 3 GB. You need 64-bit Windows 11 and 16 GB of memory. More is better: with less than about 12 GB for itself, Rattle skips some optimizations and says so.

Then open `hello\src\main.rt`, change something, and run it again. Rattle's [guide](https://github.com/anthropics/rattle/blob/main/rattle/docs/GUIDE.md) explains the language.

If you'd rather download with your browser, both files are in the [latest release](https://github.com/kyzh99610/rattle-on-windows/releases/latest). The program isn't signed, so Windows may warn you about it. GitHub built it from the code in this repository, and `gh attestation verify rattle-win.exe -R kyzh99610/rattle-on-windows` checks that. The toolchain is from our own PC, where we built Rattle without changes.

> [!IMPORTANT]
> This is an early, unofficial project. Anthropic doesn't make or support it. Rattle itself is a research preview that isn't security audited, so don't use it to verify code that you don't trust.

## What's different from Linux

| | Rattle on Linux | Rattle on Windows |
|---|---|---|
| Before your first program | Build the compiler: 4 to 6 hours on 12 cores with 32 GB of memory | Download it |
| Compiler, library and proof checker | Rattle's | The same files |
| What you get | A Linux program | An `.exe` of about 1 MB that needs nothing else |
| `-O3`, foreign code, tests, incremental checks | Yes | [Not yet](#what-it-doesnt-do) |

## Commands

| Command | What it does |
|---|---|
| `rattle-win new FOLDER` | Makes a small crate to start from |
| `rattle-win check [FOLDER]` | Checks every proof |
| `rattle-win build [FOLDER]` | Checks every proof, and writes `target\NAME.exe` |
| `rattle-win run [FOLDER] [-- ARGS]` | The same, and runs it |
| `rattle-win rattle ARGS` | Runs Rattle's compiler itself |
| `rattle-win PROGRAM [ARGS]` | Runs a Linux program that Rattle's compiler made |

A crate is a folder with `src/main.rt`, or `src/lib.rt` for a library, and with `specs/`, `lemmas/` and `proofs/` if it needs them. To use other crates, list their folders in a file `deps.txt`, one on each line.

Checking a proof needs several GB, so steps take turns, even those of separate commands. One step may reserve half of what Windows has left. Set `RATTLE_WIN_MEMORY` to a number of GB to change that. 4 is the least that we tried.

## How it works

Rattle's compiler, and every program that it makes, is a static Linux program. `rattle-win` puts such a program in memory, and its machine code then runs directly on your processor. Two things in it mean something else on Windows, so they are rewritten before it starts:

- **System calls.** Each `syscall` instruction becomes a jump to code here that does the same with Windows, such as opening a file or starting a thread.
- **The thread pointer.** C code finds its thread's data through the `fs` register, which Windows resets all the time. Each of the compiler's 2,231 uses of it becomes a jump to a few instructions that use Windows' own thread storage.

Neither of them may write below the stack pointer, as Linux code can keep data there. For the same reason, all memory is committed in advance. If the loader had to add some in an exception handler, Windows would first write the exception's details right there.

Set `RATTLE_WIN_TRACE=1` to print each system call.

## What we tested

After every change, GitHub builds this project on a PC with Windows Server 2025 and 16 GB of memory. There it proves and runs the program from the top of this page, and [checks that the wrong one is refused](https://github.com/kyzh99610/rattle-on-windows/actions/workflows/check.yml). The other results, and the times on this page, are from one PC: Ryzen 9 9950X, 128 GB of DDR5-5600 memory, a T-FORCE NVMe SSD and Windows 11 Pro. You don't need one like it, and graphics cards play no part.

- **The same proofs.** For a program with two crates, we ran the steps `contracts`, `theorem`, `typing` and `verdict` here and on Linux. All five results were the same, byte for byte. So was the finished program when both had only 4 or 8 GB.
- **The same refusals.** When we turned an `==` in that program into `!=`, both refused it, with the same message. A proof file of the library that was damaged while copying was refused too.
- **Rattle's examples.** We proved, built and ran the 26 programs in its `tests/first_programs`. All 26 gave the output and the exit code that Rattle expects.
- **Programs that were compiled on Linux.** Of 86 programs in Rattle's `tests/programs`, 83 gave the same output and exit code as on Linux. One of the others prints from several threads, in an order that changes on Linux too. The other two need signals or pipes, which are missing here. We left out three that use the network.

## What it doesn't do

- **Prove anything about itself.** Rattle proves things about a model of Linux. Here this loader and Windows take Linux's place, and nothing proves that they behave like that model. So treat a program as verified down to its system calls, and no further.
- **Run every program.** Signals, pipes, `epoll`, starting processes and looking up names on a network are missing. Such a call fails with `ENOSYS`.
- **Run other Linux programs.** It was made for what Rattle's compiler writes, and for the compiler itself.
- **Replace Bazel.** `rattle-win` has no tests, no `-O3`, no foreign code and no crates from the network. It checks a crate again after any change, where Rattle's incremental mode only checks the part that changed.

Programs that listen on a network port make Windows ask whether to let others connect. You can refuse, and they still work on your own computer.

## Help and feedback

Did it work on your PC? [Tell us](https://github.com/kyzh99610/rattle-on-windows/issues/new?template=my-pc.yml), also if everything went well. For now that is the most useful help. You can also [report a problem](https://github.com/kyzh99610/rattle-on-windows/issues/new/choose), [ask a question](https://github.com/kyzh99610/rattle-on-windows/discussions), or [add a missing part of Linux](CONTRIBUTING.md).

If you'd like to see Rattle grow on Windows, a star helps other people find this.

## Building it yourself

For `rattle-win.exe` you need [Rust](https://rustup.rs) and the Microsoft C++ build tools, which Rust's installer offers you:

```
cargo build --release
```

If you pass it on, or programs that it made, build it with `build.sh` in Git Bash. That keeps the names of your folders out of them.

The toolchain holds Rattle's compiler, its library and the checked proofs of both. `pack.sh` makes one from a finished build of Rattle, on Linux or in WSL. The one in the releases is from Rattle's commit [`3237c1496b`](https://github.com/anthropics/rattle/commit/3237c1496bb7566637d2bacf51c67d8c984d4e56). If the toolchain is in another folder, set `RATTLE_TOOLCHAIN` to it.

## License

Apache-2.0. Rattle is Copyright 2026 Anthropic PBC and under the same license. A toolchain holds Rattle's compiler and library, so if you pass one on, pass on the licenses in its `notices` folder too.
