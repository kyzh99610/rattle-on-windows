# Contributing · 参与

[English](#english) · [中文](#中文)

## English

**The most useful help is to try it on your PC** and [say how it went](https://github.com/kyzh99610/rattle-on-windows/issues/new?template=my-pc.yml), also if everything worked.

**Code.** Good places to start are what Linux programs still miss: message queues (`mq_open`), the semaphores of System V (`semget`), and sound from a microphone. System calls are in `src/calls.rs`, and what they do is in the other files: `family.rs` starts programs, `terminal.rs` has the keyboard, `display.rs` and its folder show windows, `sound.rs` plays sound, `graphics.rs` passes calls on to the graphics cards, `tree.rs` is the folder with a Linux system, `image.rs` and `rewrite.rs` load programs and change their code, and the others are what they're called. Set `RATTLE_WIN_TRACE=1` to see which calls a program makes.

- Before you send a change, run `cargo test`, and run `rattle-win new` and `rattle-win run` with your build. GitHub does the same for every pull request.
- Linux decides what is right. If you change what a system call does, add it to `tests/random_calls.c` or to a program in `tests/c` or `tests/shared`. `tests/record.sh` runs them all on Linux, and `tests/compare.sh` compares that on Windows.
- If you change windows or sound, run `tests/windows.sh`. It uses programs of Alpine Linux on desktops that nobody sees. For graphics cards there is `tests/graphics.sh`, which needs a card, so GitHub can't run it.
- `rules/src/lib.rt` is proved. If you change it, run `rattle-win check rules`. More of the loader's arithmetic can move there.
- A call that isn't supported has to fail with `ENOSYS`. It must never pretend that it worked.
- Nothing here may loosen what Rattle checks. Programs that it refuses on Linux must be refused here too.

Changes to the language or its compiler belong to [Rattle](https://github.com/anthropics/rattle), not here. Contributions are under the Apache License 2.0.

## 中文

**最有用的帮助，就是在你的电脑上试一试**，然后[告诉我们结果](https://github.com/kyzh99610/rattle-on-windows/issues/new?template=my-pc.yml)，一切正常也请说一声。

**代码。** Linux 程序还缺这些功能，每一个都适合入手：消息队列（`mq_open`）、System V 信号量（`semget`）、麦克风录音。系统调用的入口在 `src/calls.rs`，具体做法在别的文件里：`family.rs` 负责启动程序，`terminal.rs` 负责键盘，`display.rs` 和同名文件夹负责窗口，`sound.rs` 负责声音，`graphics.rs` 把调用转交给显卡，`tree.rs` 管的是装着 Linux 系统的文件夹，`image.rs` 和 `rewrite.rs` 负责装入程序并改写代码，其余的看名字就知道。设置 `RATTLE_WIN_TRACE=1` 可以看到程序用了哪些调用。

- 提交前请运行 `cargo test`，再用你编译的版本运行 `rattle-win new` 和 `rattle-win run`。GitHub 会对每个 pull request 做同样的检查。
- 对不对由 Linux 说了算。改了系统调用的做法，就把它加进 `tests/random_calls.c`，或者 `tests/c`、`tests/shared` 里的某个程序。`tests/record.sh` 在 Linux 上运行全部测试，`tests/compare.sh` 在 Windows 上对比结果。
- 改了窗口或声音，请运行 `tests/windows.sh`。它会在看不见的桌面上操作 Alpine Linux 的程序。显卡用的是 `tests/graphics.sh`，它需要一块显卡，所以 GitHub 跑不了。
- `rules/src/lib.rt` 是证明过的。改了它，请运行 `rattle-win check rules`。加载器里还有别的计算可以搬过去。
- 不支持的调用必须返回 `ENOSYS`，绝不能假装成功。
- 不能放松 Rattle 的任何检查。在 Linux 上会被拒绝的程序，在这里也必须被拒绝。

对语言或编译器本身的改动属于 [Rattle](https://github.com/anthropics/rattle)，不在这里。提交的代码以 Apache License 2.0 发布。
