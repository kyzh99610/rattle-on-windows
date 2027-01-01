# Rattle on Windows

English | [简体中文](README.zh-CN.md)

Write, prove and run [Rattle](https://github.com/anthropics/rattle) programs on Windows, without WSL, Docker or a virtual machine.

```
> rattle-win new hello
> rattle-win run hello
hello is proved, after 3.2 s
the finished program is verified, after 8.3 s
23
```

Rattle is a language like Rust in which the compiler checks proofs about your code. Anthropic released it for x86-64 Linux, where building the compiler takes hours. This project runs that same compiler on Windows. It isn't a port of it, and it isn't made or supported by Anthropic.

This is an early preview, tested on one PC.

## A program with a proof

`rattle-win new hello` writes this:

```rust
fn larger(a: u64, b: u64) -> u64
    ensures { a ≤ result }
    ensures { b ≤ result }
{
    if a < b { b } else { a }
}
```

The two `ensures` are promises: whatever the numbers are, the result is at least `a` and at least `b`. That isn't tested, it's proven. Turn the `<` into `>`, and the program no longer compiles.

## Getting started

You need 64-bit Windows 11, 4 GB of disk space and 16 GB of memory. More is better: with less than about 12 GB for itself, Rattle skips some optimizations and says so.

1. Download `rattle-win.exe` and `rattle-toolchain-windows.tar.zst` from the [releases](https://github.com/kyzh99610/rattle-on-windows/releases) into one folder.
2. Open a terminal in that folder and unpack the toolchain. It takes 3 GB:

   ```
   tar -xf rattle-toolchain-windows.tar.zst
   ```

3. Make a program and run it:

   ```
   .\rattle-win new hello
   .\rattle-win run hello
   ```

The program isn't signed, so Windows may warn you about it. You can also build it yourself, see [below](#building-it-yourself).

| Command | What it does |
|---|---|
| `rattle-win new FOLDER` | Makes a small crate to start from |
| `rattle-win check [FOLDER]` | Checks every proof |
| `rattle-win build [FOLDER]` | Checks every proof, and writes `target\NAME.exe` |
| `rattle-win run [FOLDER] [-- ARGS]` | The same, and runs it |
| `rattle-win rattle ARGS` | Runs Rattle's compiler itself |
| `rattle-win PROGRAM [ARGS]` | Runs a Linux program that Rattle's compiler made |

The `.exe` is a single file of about 1 MB. It needs neither the toolchain nor anything else installed.

A crate is a folder with `src/main.rt`, or `src/lib.rt` for a library, and with `specs/`, `lemmas/` and `proofs/` if it needs them. To use other crates, list their folders in a file `deps.txt`, one on each line. Rattle's own [guide](https://github.com/anthropics/rattle/blob/main/rattle/docs/GUIDE.md) explains the language.

Checking a proof needs several GB, so steps take turns, even those of separate commands. One step may reserve half of what Windows has left. Set `RATTLE_WIN_MEMORY` to a number of GB to change that. 4 is the least that we tried.

## How it works

Rattle's compiler, and every program that it makes, is a static Linux program. `rattle-win` puts such a program in memory, and its machine code then runs directly on your processor. Two things in it mean something else on Windows, so they are rewritten before it starts:

- **System calls.** Each `syscall` instruction becomes a jump to code here that does the same with Windows, such as opening a file or starting a thread.
- **The thread pointer.** C code finds its thread's data through the `fs` register, which Windows resets all the time. Each of the compiler's 2,231 uses of it becomes a jump to a few instructions that use Windows' own thread storage.

Neither of them may write below the stack pointer, as Linux code can keep data there. For the same reason, all memory is claimed in advance and nothing waits for a page fault.

Set `RATTLE_WIN_TRACE=1` to print each system call.

## What we tested

All of this is from one PC with Windows 11.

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

## Building it yourself

`rattle-win.exe` needs [Rust](https://rustup.rs) and nothing else:

```
cargo build --release
```

If you pass it on, or programs that it made, build it with `build.sh` in Git Bash. That keeps the names of your folders out of them.

The toolchain holds Rattle's compiler, its library and the checked proofs of both. `pack.sh` makes one from a finished build of Rattle, on Linux or in WSL. The one in the releases is from Rattle's commit [`3237c1496b`](https://github.com/anthropics/rattle/commit/3237c1496bb7566637d2bacf51c67d8c984d4e56). If the toolchain is in another folder, set `RATTLE_TOOLCHAIN` to it.

## License

Apache-2.0. Rattle is Copyright 2026 Anthropic PBC and under the same license. A toolchain holds Rattle's compiler and library, so if you pass one on, pass on the licenses in its `notices` folder too.
