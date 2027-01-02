<h1><img src="docs/banner.png" alt="Rattle on Windows. Programs that carry their own proof. No WSL, no Docker, no virtual machine."></h1>

English · [简体中文](README.zh-CN.md) &nbsp; [![Release](https://img.shields.io/github/v/release/kyzh99610/rattle-on-windows?label=release&color=1f7338)](https://github.com/kyzh99610/rattle-on-windows/releases/latest) [![Checks](https://img.shields.io/github/actions/workflow/status/kyzh99610/rattle-on-windows/check.yml?branch=main&label=proves%20%26%20runs)](https://github.com/kyzh99610/rattle-on-windows/actions/workflows/check.yml) [![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-1f7338)](LICENSE)

[Rattle](https://github.com/anthropics/rattle) is a language like Rust whose compiler checks proofs about your code. Anthropic released it for Linux, where building the compiler takes four to six hours. **Here it's a 350 MB download, and 24 seconds after we started it, our first proven program was running on Windows.**

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/demo-dark.svg">
  <img src="docs/demo-light.svg" width="880" alt="Two runs of rattle-win run hello. The function larger promises that its result is at least a and at least b. With a less-than b it is proved, verified, and prints 23. With the sign turned around, the compiler refuses it, and names values for which the promise fails.">
</picture>

Both runs are real, and their output is shortened. In the second one the compiler didn't only refuse. It also found numbers that break the promise: for `a` = 1 and `b` = 0, the result would be 0. No test had to think of them.

- **Write, prove, test and run** without Linux. Each time you save, you see within seconds whether the proof still holds.
- **Get one `.exe`** of about 2 MB that needs nothing else.
- **Call C, C++ and Rust.** Even the whole SQLite database fits into a Rattle program.
- **Start other programs** from a proved one, Windows' and Linux'.
- **Run ordinary Linux programs**, with the packages of Alpine Linux or Ubuntu: Python, GCC, Node.js, tmux, PostgreSQL and many more.
- **Use Linux programs with windows**, such as Firefox and GIMP, as ordinary windows on your desktop, with sound.
- **Use your graphics card** in Linux programs. Blender draws with it, and PyTorch calculates on it with CUDA.
- **Check proofs on GitHub** with a ready-made action. A small crate takes 25 seconds.

[Try it](#try-it) · [C, C++ and Rust](#call-c-c-and-rust) · [Linux programs](#run-other-linux-programs) · [Windows and sound](#linux-programs-with-windows) · [Graphics cards](#graphics-cards) · [GitHub action](#check-proofs-on-github) · [Commands](#commands) · [How it works](#how-it-works) · [What we tested](#what-we-tested) · [What it doesn't do](#what-it-doesnt-do)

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

`rattle-win` also runs Linux programs that Rattle had no part in. It brings a small Linux system with a package manager, so you get most of them with one command. There is no virtual machine, and WSL needn't be installed. Try it with Alpine Linux, which is a download of 4 MB:

```powershell
.\rattle-win setup alpine
.\rattle-win alpine
```

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/shell-dark.svg">
  <img src="docs/shell-light.svg" width="880" alt="A session in Alpine Linux on Windows. /etc/alpine-release says 3.25.1, apk add installs Python, which adds the numbers up to 1000 to 500500, cmd.exe /c ver prints the version of Windows, and where.exe finds cmd.exe.">
</picture>

For Ubuntu, write `ubuntu` instead of `alpine`. There you install packages with `apt-get update` and `apt-get install`. One program works without the shell too: `rattle-win ubuntu python3 script.py`.

These are some that we tried:

| | |
|---|---|
| **Languages** | Python with NumPy, Node.js, Java, PHP, Perl, GCC, Rust with Cargo |
| **Tools** | Git, Make, FFmpeg, ripgrep, tmux, htop, vi |
| **Servers** | PostgreSQL and Redis |

- **Your files** are under `/c`, `/d` and so on, and the shell starts in the folder that you're in. Windows programs such as `cmd.exe` work in there as well.
- **The terminal** works as you know it: line editing, Ctrl+C, Ctrl+Z with `fg` and `bg`, and programs that fill the window. What runs in tmux goes on after you close the window.
- **Development servers** such as Vite notice at once when you save a file, whether a Linux or a Windows program saves it. So do `tail -f` and `inotifywait`.
- **The speed** is that of your processor. A small program starts in about 16 ms in Alpine and 19 ms in Ubuntu, and Windows' own `hostname.exe` took 17 ms. What starts thousands of them takes its time: installing Python took 3 seconds in Alpine and 47 in Ubuntu.
- **Removing it** is easy. Each system is an ordinary folder beside `rattle-win.exe`, and deleting that removes everything.

> [!WARNING]
> This isn't a sandbox. Linux programs believe that they are root, but they have your rights on Windows, and can read and change all your files. Only run what you would run on Windows.

Programs that are static bring all their libraries along, and need no Linux system at all. So `rattle-win jq` runs the file `jq` from this folder. That works with BusyBox, jq, ripgrep, fd, fzf, hyperfine and Task, for example, which are in C, Rust and Go.

WSL runs a real Linux, and this doesn't. So [some things are missing](#what-it-doesnt-do).

## Linux programs with windows

![Two Linux programs on Windows: Firefox shows this project's page on GitHub, and in front of it GIMP has the picture of the reading corner open](docs/windows.jpg)

These are Firefox and GIMP from Alpine Linux, running on Windows 11. Each of their windows is one of Windows' own, and there is no X server to install. After `setup alpine`, this is all it takes:

```powershell
.\rattle-win alpine apk add firefox font-dejavu libpulse
.\rattle-win alpine firefox
```

In an empty Alpine, that installed 161 packages in 11 seconds. They take 700 MB.

- **What works:** the keyboard with your layout, the mouse, copy and paste with Windows programs in both directions, dropping files into a window, and sharp text on screens with a high resolution.
- **Sound** goes to the loudspeakers that Windows uses. Programs find it through PulseAudio's library, `libpulse`. Those that only know ALSA need `apk add alsa-plugins-pulse`. Nothing can record: there is no microphone.
- **Older programs** that only know X11 need `apk add xwayland xwayland-satellite mesa-egl` once. After that, they start like all others. Ubuntu has no package of `xwayland-satellite`, so there they don't work.
- **Your processor draws everything.** That's fine for programs like these. For Ubuntu's, you can [use your graphics card](#graphics-cards) instead.

We tried Firefox, GIMP, mpv, the editor Mousepad, the terminals foot and xterm, and the calculators of GNOME and KDE in Alpine. In Ubuntu, mpv needs the option `--gpu-sw` as long as it can't use a graphics card. Ubuntu's Firefox is a snap, which doesn't work here.

## Graphics cards

![Blender for Linux on Windows, with sixty coloured balls on a dark floor](docs/blender.jpg)

This is Ubuntu's Blender on Windows, and an Intel Arc B580 draws it. Cards from NVIDIA and AMD work too. `setup graphics` lets the programs in Ubuntu use them, and needs no WSL either:

```powershell
.\rattle-win setup ubuntu
.\rattle-win setup graphics
.\rattle-win ubuntu apt-get update
.\rattle-win ubuntu apt-get install -y blender libwayland-cursor0 libwayland-egl1
.\rattle-win ubuntu blender
```

Blender brings 340 packages along, which took four minutes.

- **OpenGL 4.6** works on cards from Intel, NVIDIA and AMD, for programs with and without windows. If you have more than one card, set `MESA_D3D12_DEFAULT_ADAPTER_NAME` to a part of its name, such as `NVIDIA`.
- **CUDA** works on NVIDIA's cards with your usual driver for Windows. PyTorch needs nothing but `pip install torch` in a virtual environment of Python. Our RTX 4060 Ti multiplied two matrices of 1500 × 1500 numbers in 0.6 ms, and the processor took about 100.
- **OpenCL** works on Intel's cards after `apt-get install intel-opencl-icd`.
- **Vulkan** still runs on your processor.

How much you gain depends on the program. These are pictures per second in a window of 1280 × 720, from two tests of glmark2:

| | A simple scene | A large landscape |
|---|---|---|
| Processor, 16 cores | 430 | 31 |
| Graphics inside the same processor (AMD) | 437 | 123 |
| Intel Arc B580 | 185 | 145 |
| NVIDIA RTX 4060 Ti | 281 | 197 |

Each finished picture goes from the card back to ordinary memory before Windows shows it. That costs a few milliseconds every time, so what is easy to draw gains nothing. To let the processor draw, set `GALLIUM_DRIVER=llvmpipe`.

The makers only offer their drivers for systems with the C library glibc, such as Ubuntu. So this doesn't work in Alpine.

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

Each line under `run` is one of the [commands](#commands), without the `rattle-win`. Your repository needs a `.gitattributes` with `* text=auto eol=lf`, or Git on Windows changes the line ends and the proof checker refuses the files.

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
| `rattle-win PROGRAM [ARGS]` | Runs a Linux program: one that Rattle's compiler made, or [any other](#run-other-linux-programs) |
| `rattle-win setup alpine`, or `ubuntu` | Downloads a small Linux system |
| `rattle-win alpine [PROGRAM ARGS]`, or `ubuntu` | Runs a program in it, or its shell |
| `rattle-win setup graphics [FOLDER]` | Lets the programs in `ubuntu`, or in another system like it, use the graphics cards |
| `rattle-win unpack ARCHIVE FOLDER` | Unpacks another Linux system from a `.tar.gz` |
| `rattle-win in FOLDER [PROGRAM ARGS]` | The same as `alpine`, for the system in that folder |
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
| What you get | A Linux program | An `.exe` of about 2 MB that needs nothing else |
| Tests, `-O3`, quick checks while you edit | Yes | Yes |
| Pipes, signals, `epoll`, sockets, name lookup | Yes | Yes |
| Calling C, C++ and Rust | Yes | Yes |
| Starting other programs from a proved one | Not in Rattle's library | With [a small crate](#start-other-programs) |

## How it works

Rattle's compiler, and every program that it makes, is a static Linux program. `rattle-win` puts such a program in memory, and its machine code then runs directly on your processor. Two things in it mean something else on Windows, so they are rewritten before it starts:

- **System calls.** Each `syscall` instruction becomes a jump to code here that does the same with Windows, such as opening a file or starting a thread.
- **The thread pointer.** C code finds its thread's data through the `fs` register, which Windows resets all the time. Each of the compiler's 2,231 uses of it becomes a jump to a few instructions that use Windows' own thread storage.

<details>
<summary>The stack, C code, <code>fork</code> and shared libraries</summary>

The code that they jump to may not write below the stack pointer, as Linux code can keep data there. For the same reason, all memory is committed in advance. If the loader had to add some in an exception handler, Windows would first write the exception's details right there.

C code goes the same way. Rattle's compiler writes down which functions it needs, Zig builds those with a C library for Linux, and Rattle links its own program to that.

Windows has no `fork`, which makes a copy of a running program. Here it's a new process, to which the loader gives the same memory at the same addresses, the same open files and the same place in the code. Most programs only call it to start another one right away, and then nothing is copied.

Programs with shared libraries are put together by a part of the Linux system, `ld.so`, as on Linux. Each time it puts a library into memory, its code is rewritten in the same way. Ubuntu's C library has 5,191 such places, so what was found in large ones is kept for the next start, in `rattle-win-code` in your folder for temporary files. That takes 256 MB at most, and you can delete it at any time.

</details>

<details>
<summary>Windows and sound</summary>

A Linux program shows a window by drawing into shared memory and telling a display server about it, in a protocol called Wayland. Here that server is a thread in the program itself, which shows the picture in a window of Windows. Sound goes the same way: the program talks to a PulseAudio server, which is another thread in it and hands the sound to Windows.

</details>

<details>
<summary>Graphics cards</summary>

Windows has Linux versions of Direct3D, and the makers' drivers bring Linux versions of theirs and of CUDA. They are for WSL, and they all talk to one device, `/dev/dxg`. In WSL, Linux's kernel passes each of those calls on to Windows. Here the loader does that. Every call has a function in Windows that takes the same structure, field by field, so most of them go straight on. OpenGL comes from Mesa, which has a driver that draws with Direct3D.

If WSL isn't installed, `setup graphics` downloads 2 MB out of Microsoft's package of it, which are the three libraries of Direct3D. It also keeps `apt` from taking Mesa 26.2.4, whose driver for this can lock itself out.

</details>

Set `RATTLE_WIN_TRACE=1` to print each system call. With `2` it also prints when each one begins, which shows the one that never ends. With `main` it prints only those of each program's first thread. With each of them, a program that crashes also says which functions led there.

## What we tested

After every change, GitHub builds this project on a PC with Windows Server 2025 and 16 GB of memory. There it proves and runs the program from the top of this page, one that calls C and one that starts others, makes [Rattle's 26 first programs](https://github.com/anthropics/rattle/tree/main/rattle/tests/first_programs), installs and runs programs of Alpine Linux and Ubuntu, types into windows of three programs and listens to what two play, and [checks that a wrong program is refused](https://github.com/kyzh99610/rattle-on-windows/actions/workflows/check.yml). The other results, and the times on this page, are from one PC: Ryzen 9 9950X, 128 GB of DDR5-5600 memory, a T-FORCE NVMe SSD with PCIe 5.0 and Windows 11 Pro. With a slower drive, what reads or writes many files, such as the first run, can take some seconds more. You don't need one like it. Only the results about [graphics](#graphics-cards) have to do with its cards: an NVIDIA RTX 4060 Ti with 16 GB, an Intel Arc B580 with 12 GB and the AMD graphics in the processor.

| Compared with Linux, or with what Rattle expects | Result |
|---|---|
| 280 random sequences of system calls, after every change | All 56,000 answers the same |
| 18 C and C++ programs with two C libraries, and a script of BusyBox's shell, after every change | Every line the same |
| The steps of a proof, and the finished ray tracer | The same, byte for byte |
| Rattle's first programs | 26 of 26 |
| Programs from Rattle's tests that were compiled on Linux | 87 of 87 |
| Rattle's programs with foreign code | 23 of 25 |

<details>
<summary>How we tested, and where it differs</summary>

- **The same answers as Linux.** [A test program](tests/random_calls.c) makes random system calls about files, folders, pipes, memory, locks, timers and signals, and writes down each answer. After every change, GitHub runs 280 such sequences on Linux and here, and all 56,000 answers have to be the same. We ran over 6,000 more, also with sockets. There, and in a few rare cases with files, some answers differ: Windows won't shorten a file that is mapped into memory, for example, or rename a folder with open files in it.
- **The same words as Linux.** [Six C programs](tests/c) start programs, copy themselves, send each other signals and switch between contexts, and print what happens. [Twelve more](tests/shared) are about shared libraries, files and their permissions, hearing of changed files, locks, terminals, job control, shared memory, signals that come early, and what programs with windows need. GitHub builds them with two C libraries, glibc and musl, runs them on Linux and here, and every line has to be the same. Only the one in C++ is just for glibc. So does what [a script of BusyBox's shell](tests/busybox.sh) prints, which is 243 lines.
- **Programs from packages.** In both Alpine 3.25 and Ubuntu 26.04, we compiled and ran programs in C++ and Rust, and ran Java, Node.js with workers, PHP, Perl, Git, Make and FFmpeg, and Python with NumPy, `asyncio` and all three ways of `multiprocessing`. In Alpine, a Vite development server noticed files that Linux and Windows programs saved. In Ubuntu, PostgreSQL 18 answered queries with parallel workers, and no transaction of its benchmark `pgbench` failed. Redis answered about 70,000 requests in a second. Only what we looked at is known to work, of course.
- **Windows and sound.** After every change, [a script](tests/windows.sh) types into a terminal, copies, pastes, makes the window larger, types into an X11 program, writes Chinese into an editor and saves it. It also [plays sound](tests/sound.c) into a file, and checks how loud, how high and how long it is. We started Firefox 83 times in a row, and it came up each time. We haven't yet tried an input method for Chinese or Japanese by hand, or switching to other loudspeakers while something plays.
- **Graphics cards.** GitHub's PCs have none, so we run [these tests](tests/graphics.sh) on ours. On each card, programs fill memory and read it back, wait for the card while signals arrive, share its memory with another process, and draw with OpenGL. On NVIDIA's, one also calculates with CUDA. We ran those for Direct3D and OpenGL 74 times, four at once, and none failed. We also used Blender, the game SuperTuxKart, mpv and GTK's demo, trained a small network with PyTorch, and calculated with OpenCL. We tried no large models and no long sessions.
- **The same proofs.** For a program with two crates, we ran the steps `contracts`, `theorem`, `typing` and `verdict` here and on Linux. All five results were the same, byte for byte. So was the finished ray tracer, with `--release` and without, even when Windows had only 4 GB for it.
- **The same refusals.** When we turned an `==` in that program into `!=`, both refused it, with the same message. A proof file of the library that was damaged while copying was refused too.
- **Rattle's examples.** We made the 26 programs in its `tests/first_programs` in three ways: proved, proved with `--release`, and with `--unproved`. Each time, all 26 gave the output and the exit code that Rattle expects.
- **Tests.** Rattle comes with crates that test its own test runner. For the three with an expected report (passing, failing, panicking and endless tests), `rattle-win test --unproved` gave the same one, line for line. Five more were proved and passed.
- **Programs that were compiled on Linux.** All 87 programs that we took from Rattle's `tests/programs` gave the same output and exit code as on Linux. One prints from several threads, in an order that changes on Linux too. We left out two that use the network.
- **Foreign code.** Of 25 programs in Rattle's `tests/ffi`, 23 end as Rattle expects. Another one hands over a value of 2.2 GB, which Clang, the compiler in Zig, reads from the wrong place. With code from GCC it ends as expected too. The last one counts on C code running out of stack after 2,100 pages. Here it has 1 MB more, and after 2,400 pages it's stopped as on Linux.

</details>

## What it doesn't do

- **Prove much about itself.** Rattle proves things about a model of Linux. Here this loader and Windows take Linux's place, and nothing proves that they behave like that model. Only [a small part of the loader](rules/src/lib.rt) is proved, with Rattle: how it keeps track of memory and of locks on files, and how it rounds sizes and times. When it picks a place for new memory, for example, nothing there is in use. That is about 100 of 22,000 lines. So treat a program as verified down to its system calls, and no further. For the rest, we [compare it with Linux](#what-we-tested), again and again.
- **Prove anything about C code or other programs.** It runs them, and a proof has to take their word.
- **Be a whole Linux.** There is no Linux kernel here, so containers and debuggers such as `gdb` don't work. Programs can show [windows](#linux-programs-with-windows), play sound and use [graphics cards](#graphics-cards), but there is no microphone, and Vulkan runs on the processor. They hear when a file changes (`inotify`), but not when somebody only opens or reads one. A system call that is missing fails with `ENOSYS`, and `RATTLE_WIN_TRACE=1` shows which.
- **Keep users apart.** The Linux systems here remember owners and permissions, but don't enforce them. Everything that runs has your rights.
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

Apache-2.0. Rattle is Copyright 2026 Anthropic PBC and under the same license. A toolchain holds Rattle's compiler and library, so if you pass one on, pass on the licenses in its `notices` folder too. What `setup` downloads for the graphics cards or for a Linux system is under the licenses of those who made it. A program with C code also holds parts of [musl](https://musl.libc.org), which is under the MIT license.
