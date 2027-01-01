<h1><img src="docs/banner.png" alt="Rattle on Windows. Programs that carry their own proof. No WSL, no Docker, no virtual machine."></h1>

English · [简体中文](README.zh-CN.md) &nbsp; [![Release](https://img.shields.io/github/v/release/kyzh99610/rattle-on-windows?label=release&color=1f7338)](https://github.com/kyzh99610/rattle-on-windows/releases/latest) [![Checks](https://img.shields.io/github/actions/workflow/status/kyzh99610/rattle-on-windows/check.yml?branch=main&label=proves%20%26%20runs)](https://github.com/kyzh99610/rattle-on-windows/actions/workflows/check.yml) [![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-1f7338)](LICENSE)

[Rattle](https://github.com/anthropics/rattle) is a language like Rust whose compiler checks proofs about your code. Anthropic released it for Linux, where building the compiler takes four to six hours. **Here it's a 350 MB download, and 24 seconds after we started it, our first proven program was running on Windows.**

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/demo-dark.svg">
  <img src="docs/demo-light.svg" width="880" alt="Two runs of rattle-win run hello. The function larger promises that its result is at least a and at least b. With a less-than b it is proved, verified, and prints 23. With the sign turned around, the compiler refuses it, and names values for which the promise fails.">
</picture>

Both runs are real, and their output is shortened. In the second one the compiler didn't only refuse. It also found numbers that break the promise: for `a` = 1 and `b` = 0, the result would be 0. No test had to think of them.

- **Write, prove, test and run** without Linux. Each time you save, you see within seconds whether the proof still holds.
- **Get one `.exe`** of about 1.6 MB that needs nothing else.
- **Call C, C++ and Rust.** Even the whole SQLite database fits into a Rattle program.
- **Start other programs** from a proved one, Windows' and Linux'.
- **Run Linux tools** such as BusyBox, jq and ripgrep, if they are static.
- **Check proofs on GitHub** with a ready-made action. A small crate takes 25 seconds.

[Try it](#try-it) · [C, C++ and Rust](#call-c-c-and-rust) · [Linux programs](#run-other-linux-programs) · [GitHub action](#check-proofs-on-github) · [Commands](#commands) · [How it works](#how-it-works) · [What we tested](#what-we-tested) · [What it doesn't do](#what-it-doesnt-do)

## Try it

Open PowerShell in an empty folder and paste this:

```powershell
curl.exe -LO https://github.com/kyzh99610/rattle-on-windows/releases/latest/download/rattle-win.exe
.\rattle-win setup
.\rattle-win new hello
.\rattle-win run hello
```

The 24 seconds were on [a fast PC](#what-we-tested) with a fast connection, so it may take you a few minutes. Unpacked, it takes 3 GB. You need 64-bit Windows 11 and 16 GB of memory.

Then run `.\rattle-win watch hello`, open `hello\src\main.rt` and change something. Each time you save, it tells you within seconds whether the proof still holds. Rattle's [guide](https://github.com/anthropics/rattle/blob/main/rattle/docs/GUIDE.md) explains the language.

The program isn't signed, so Windows may warn you about it. GitHub built it from the code in this repository.

<details>
<summary>What <code>setup</code> downloads, and how to check it</summary>

`setup` downloads Rattle's compiler and library into a folder beside the program, and refuses any file but the one that this version was tested with. If you'd rather download it with your browser, get [this file](https://github.com/kyzh99610/rattle-on-windows/releases/download/v0.2.0/rattle-toolchain-windows.tar.zst) and run `rattle-win setup FILE`. To check that GitHub built `rattle-win.exe` from this repository, run `gh attestation verify rattle-win.exe -R kyzh99610/rattle-on-windows`. The toolchain is from our own PC, where we built Rattle without changes.

</details>

> [!IMPORTANT]
> This is an early, unofficial project. Anthropic doesn't make or support it. Rattle itself is a research preview that isn't security audited, so don't use it to verify code that you don't trust.

## A proved program at work

[![A sunlit reading corner: a leather armchair before a brick wall, a potted tree at the window and shelves full of books](docs/room.jpg)](examples/ray-tracer.ps1)

This is the ray tracer from [Rattle's examples](https://github.com/anthropics/rattle/tree/main/rattle/examples/ray_tracer), and the scene is theirs too. Its proof says that the picture follows a mathematical description of how light moves. We checked that proof on Windows with `rattle-win build --release`, and the program that came out drew this from 5.9 million shapes in 8 seconds. In WSL on the same PC it took 9 seconds and gave the same picture, pixel for pixel.

To draw it on your PC, run [`examples/ray-tracer.ps1`](examples/ray-tracer.ps1). It downloads Rattle's source, and the proofs take a few minutes.

## Call C, C++ and Rust

Put C and C++ files in a folder `c` of your crate, and run `rattle-win setup zig` once. Your program can then call them, and no Linux is needed for that either:

```rust
unsafe extern "C" {
    safe fn half(x: u32) -> u32
        ensures { result ≡ x / 2 };
}
```

Proofs can't look into C code. So `check` and `build` refuse such a program until a file `axioms.txt` in its folder names the functions whose promises you believe, such as `calls_c::half`. They then list everything that the proof took on trust. [`examples/calls_c`](examples/calls_c) is a whole crate like that.

Options for the C compiler go in `c/options.txt`, one on each line. To call Rust functions, list their crates in `rust-deps.toml`, written like Cargo's `[dependencies]`. That needs [Rust](https://rustup.rs) and its target `x86_64-unknown-linux-musl`.

[`examples/sqlite.ps1`](examples/sqlite.ps1) builds the whole SQLite database into a Rattle program and writes 100,000 rows with it. We also let eight such programs add to one counter in the same database at the same time, 1,000 times each. It ended at 8,000.

## Start other programs

Rattle's library can't start programs, on Linux either. The crate [`examples/commands`](examples/commands) can, with a little C code behind safe functions. Name its folder in `deps.txt`, and a proved program can do this:

```rust
let mut find = Command::new("where.exe");
find.arg("cmd.exe");
let found = find.output();
println!("where.exe ended with {} and printed {} bytes", found.status, found.text.len());
```

This prints `where.exe ended with 0 and printed 29 bytes`. It finds Windows' programs and Linux programs. [`examples/starts_programs`](examples/starts_programs) is the whole example. What the other program does is outside of every proof, of course.

## Run other Linux programs

`rattle-win` also runs Linux programs that Rattle had no part in, if they are static, which means that they bring all their libraries along. Many tools are published that way. For example, this gets a Linux shell and 400 small tools with it, in one file of 1 MB:

```powershell
curl.exe -LO https://busybox.net/downloads/binaries/1.35.0-x86_64-linux-musl/busybox
mkdir bin
.\rattle-win busybox --install bin
$env:PATH = "$PWD\bin;$env:PATH"
.\rattle-win busybox sh
```

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/shell-dark.svg">
  <img src="docs/shell-light.svg" width="880" alt="A session in BusyBox's shell on Windows. uname -sm prints Linux x86_64, cmd.exe /c ver prints the version of Windows, the numbers from 1 to 1000 add up to 500500, and where.exe finds cmd.exe.">
</picture>

In that shell, Linux and Windows programs work together, as in `cmd.exe /c ver | tail -n 1`. Line editing, Ctrl+C, `vi` and `less` work too.

We also tried jq, ripgrep, fd, fzf, hyperfine and Task, so programs in C, Rust and Go. To start a program takes about 6 ms. This is a side effect of what Rattle's C code needed, and not a replacement for WSL: programs that need shared libraries don't run, and [some things are missing](#what-it-doesnt-do).

## Check proofs on GitHub

Rattle's compiler takes four to six hours to build on 12 cores. GitHub's free runners have 4, and stop a job after six hours. With the action in this repository, a small crate was checked there after 25 seconds, download included. To check every push and pull request, put this in `.github/workflows/proofs.yml`:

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

Each line under `run` is a command as above, without the `rattle-win`. Your repository needs a `.gitattributes` with `* text=auto eol=lf`, or Git on Windows changes the line ends and the proof checker refuses the files.

## Commands

| Command | What it does |
|---|---|
| `rattle-win setup` | Downloads Rattle's compiler and library, once |
| `rattle-win setup zig` | Downloads [Zig](https://ziglang.org), whose C compiler builds the C code of crates that have some |
| `rattle-win new FOLDER` | Makes a small crate to start from |
| `rattle-win check [FOLDER]` | Checks every proof |
| `rattle-win build [FOLDER]` | Checks every proof, and writes `target\NAME.exe` |
| `rattle-win run [FOLDER] [-- ARGS]` | The same, and runs it |
| `rattle-win test [FOLDER] [-- WORD]` | Proves the `#[test]` functions and runs them, or only those with WORD in their name |
| `rattle-win watch [FOLDER]` | Checks again each time that you save a file |
| `rattle-win rattle ARGS` | Runs Rattle's compiler itself |
| `rattle-win PROGRAM [ARGS]` | Runs a Linux program: one that Rattle's compiler made, or [any other static one](#run-other-linux-programs) |
| `rattle-win kill PID [SIGNAL]` | Sends `TERM` or another signal to a running program that waits for it |

Two options change what you get:

- `--release`, with `build` and `run`, optimizes fully, as Rattle's `-O3 --whole-program` does. The result is still proved. It made the ray tracer about twice as fast.
- `--unproved`, with `build`, `run`, `test` and `watch`, only compiles. That takes a fraction of a second for a small program, which helps while you try things out. It checks no proof, so its programs go in a folder `target\unproved`.

<details>
<summary>Crates, line ends, memory and stack</summary>

A crate is a folder with `src/main.rt`, or `src/lib.rt` for a library, and with `specs/`, `lemmas/` and `proofs/` if it needs them. To use other crates, list their folders in a file `deps.txt`, one on each line. For one that comes with Rattle and isn't used by default, such as `access`, its name is enough. Those that only its tests use go in `test-deps.txt`.

Rattle's proof checker refuses files with Windows line ends. `rattle-win new` adds a `.gitattributes` that keeps Git from making them. For other repositories, run `git config --global core.autocrlf input` before you clone.

Checking a proof needs several GB, so steps take turns, even those of separate commands. One step may reserve half of what Windows has left. Set `RATTLE_WIN_MEMORY` to a number of GB to change that. 4 is the least that we tried. If the optimizer's tables don't fit, they go into temporary files. They are mostly empty, and Windows deletes them afterwards.

A program's stack may grow to 8 MB, as is usual on Linux. Set `RATTLE_WIN_STACK` to another number of MB if it needs more.

</details>

## What's different from Linux

| | Rattle on Linux | Rattle on Windows |
|---|---|---|
| Before your first program | Build the compiler: 4 to 6 hours on 12 cores with 32 GB of memory | Download it |
| Compiler, library and proof checker | Rattle's | The same files |
| What you get | A Linux program | An `.exe` of about 1.6 MB that needs nothing else |
| Tests, `-O3`, quick checks while you edit | Yes | Yes |
| Pipes, signals, `epoll`, sockets, name lookup | Yes | Yes |
| Calling C, C++ and Rust | Yes | Yes |
| Starting other programs from a proved one | Not in Rattle's library | With [a small crate](#start-other-programs) |

## How it works

Rattle's compiler, and every program that it makes, is a static Linux program. `rattle-win` puts such a program in memory, and its machine code then runs directly on your processor. Two things in it mean something else on Windows, so they are rewritten before it starts:

- **System calls.** Each `syscall` instruction becomes a jump to code here that does the same with Windows, such as opening a file or starting a thread.
- **The thread pointer.** C code finds its thread's data through the `fs` register, which Windows resets all the time. Each of the compiler's 2,231 uses of it becomes a jump to a few instructions that use Windows' own thread storage.

<details>
<summary>The stack, C code and <code>fork</code></summary>

The code that they jump to may not write below the stack pointer, as Linux code can keep data there. For the same reason, all memory is committed in advance. If the loader had to add some in an exception handler, Windows would first write the exception's details right there.

C code goes the same way. Rattle's compiler writes down which functions it needs, Zig builds those with a C library for Linux, and Rattle links its own program to that.

Windows has no `fork`, which makes a copy of a running program. Here it's a new process, to which the loader gives the same memory at the same addresses, the same open files and the same place in the code. Most programs only call it to start another one right away, and then nothing is copied.

</details>

Set `RATTLE_WIN_TRACE=1` to print each system call.

## What we tested

After every change, GitHub builds this project on a PC with Windows Server 2025 and 16 GB of memory. There it proves and runs the program from the top of this page, one that calls C and one that starts others, makes [Rattle's 26 first programs](https://github.com/anthropics/rattle/tree/main/rattle/tests/first_programs), and [checks that a wrong program is refused](https://github.com/kyzh99610/rattle-on-windows/actions/workflows/check.yml). The other results, and the times on this page, are from one PC: Ryzen 9 9950X, 128 GB of DDR5-5600 memory, a T-FORCE NVMe SSD and Windows 11 Pro. You don't need one like it, and graphics cards play no part.

| Compared with Linux, or with what Rattle expects | Result |
|---|---|
| 280 random sequences of system calls, after every change | All 56,000 answers the same |
| Six C programs with two C libraries, and a script of BusyBox's shell, after every change | Every line the same |
| The steps of a proof, and the finished ray tracer | The same, byte for byte |
| Rattle's first programs | 26 of 26 |
| Programs from Rattle's tests that were compiled on Linux | 87 of 87 |
| Rattle's programs with foreign code | 23 of 25 |

<details>
<summary>How we tested, and where it differs</summary>

- **The same answers as Linux.** [A test program](tests/random_calls.c) makes random system calls about files, folders, pipes, memory, locks, timers and signals, and writes down each answer. After every change, GitHub runs 280 such sequences on Linux and here, and all 56,000 answers have to be the same. We ran over 6,000 more, also with sockets. There, and in a few rare cases with files, some answers differ: Windows won't shorten a file that is mapped into memory, for example, or rename a folder with open files in it.
- **The same words as Linux.** [Six C programs](tests/c) start programs, copy themselves, send each other signals and switch between contexts, and print what happens. GitHub builds each with two C libraries, glibc and musl, runs it on Linux and here, and every line has to be the same. So does what [a script of BusyBox's shell](tests/busybox.sh) prints, which is 243 lines.
- **The same proofs.** For a program with two crates, we ran the steps `contracts`, `theorem`, `typing` and `verdict` here and on Linux. All five results were the same, byte for byte. So was the finished ray tracer, with `--release` and without, even when Windows had only 4 GB for it.
- **The same refusals.** When we turned an `==` in that program into `!=`, both refused it, with the same message. A proof file of the library that was damaged while copying was refused too.
- **Rattle's examples.** We made the 26 programs in its `tests/first_programs` in three ways: proved, proved with `--release`, and with `--unproved`. Each time, all 26 gave the output and the exit code that Rattle expects.
- **Tests.** Rattle comes with crates that test its own test runner. For the three with an expected report (passing, failing, panicking and endless tests), `rattle-win test --unproved` gave the same one, line for line. Five more were proved and passed.
- **Programs that were compiled on Linux.** All 87 programs that we took from Rattle's `tests/programs` gave the same output and exit code as on Linux. One prints from several threads, in an order that changes on Linux too. We left out two that use the network.
- **Foreign code.** Of 25 programs in Rattle's `tests/ffi`, 23 end as Rattle expects. Another one hands over a value of 2.2 GB, which Clang, the compiler in Zig, reads from the wrong place. With code from GCC it ends as expected too. The last one counts on C code running out of stack after 2,100 pages. Here it has 1 MB more, and after 2,400 pages it's stopped as on Linux.

</details>

## What it doesn't do

- **Prove much about itself.** Rattle proves things about a model of Linux. Here this loader and Windows take Linux's place, and nothing proves that they behave like that model. Only [a small part of the loader](rules/src/lib.rt) is proved, with Rattle: how it keeps track of memory and of locks on files, and how it rounds sizes and times. When it picks a place for new memory, for example, nothing there is in use. That is about 100 of 10,000 lines. So treat a program as verified down to its system calls, and no further. For the rest, we [compare it with Linux](#what-we-tested), again and again.
- **Prove anything about C code or other programs.** It runs them, and a proof has to take their word.
- **Run every Linux program.** Those that need shared libraries don't run, and that's most of what comes with a Linux distribution. Ctrl+Z doesn't pause a program, `/proc` has only a few files, and a copy that `fork` makes doesn't share `flock` locks. A system call that is missing fails with `ENOSYS`, and `RATTLE_WIN_TRACE=1` shows which.
- **Replace Bazel.** `rattle-win` has no Rattle crates from the network and no special settings for a crate. `check` and `build` prove a whole crate again after any change to it. Only `watch` skips what hasn't changed, as Rattle's own `.dev` targets do.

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

The toolchain holds Rattle's compiler, its library and the checked proofs of both. `pack.sh` makes one from a finished build of Rattle, on Linux or in WSL, and `src/setup.rs` has the SHA-256 of the one that `setup` accepts. That one is from Rattle's commit [`3237c1496b`](https://github.com/anthropics/rattle/commit/3237c1496bb7566637d2bacf51c67d8c984d4e56). If the toolchain is in another folder, set `RATTLE_TOOLCHAIN` to it.

## License

Apache-2.0. Rattle is Copyright 2026 Anthropic PBC and under the same license. A toolchain holds Rattle's compiler and library, so if you pass one on, pass on the licenses in its `notices` folder too. A program with C code also holds parts of [musl](https://musl.libc.org), which is under the MIT license.
