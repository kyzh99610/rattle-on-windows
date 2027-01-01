# Contributing · 参与

[English](#english) · [中文](#中文)

## English

**The most useful help is to try it on your PC** and [say how it went](https://github.com/kyzh99610/rattle-on-windows/issues/new?template=my-pc.yml), also if everything worked.

**Code.** Good places to start are what Linux programs still miss: pausing a program with Ctrl+Z, `flock` locks that go over to a copy made by `fork`, and programs with shared libraries. System calls are in `src/calls.rs`, and what they do is in the other files: `family.rs` starts programs, `terminal.rs` has the keyboard, and `events.rs`, `files.rs`, `locks.rs`, `memory.rs`, `net.rs`, `pipes.rs`, `signals.rs` and `system.rs` are what they're called. Set `RATTLE_WIN_TRACE=1` to see which calls a program makes.

- Before you send a change, run `cargo test`, and run `rattle-win new` and `rattle-win run` with your build. GitHub does the same for every pull request.
- Linux decides what is right. If you change what a system call does, add it to `tests/random_calls.c` or to a program in `tests/c`. `tests/record.sh` runs them all on Linux, and `tests/compare.sh` compares that on Windows.
- `rules/src/lib.rt` is proved. If you change it, run `rattle-win check rules`. More of the loader's arithmetic can move there.
- A call that isn't supported has to fail with `ENOSYS`. It must never pretend that it worked.
- Nothing here may loosen what Rattle checks. Programs that it refuses on Linux must be refused here too.

Changes to the language or its compiler belong to [Rattle](https://github.com/anthropics/rattle), not here. Contributions are under the Apache License 2.0.

## 中文

**最有用的帮助，就是在你的电脑上试一试**，然后[告诉我们结果](https://github.com/kyzh99610/rattle-on-windows/issues/new?template=my-pc.yml)，一切正常也请说一声。

**代码。** Linux 程序还缺这些功能，每一个都适合入手：用 Ctrl+Z 暂停程序、让 `fork` 出来的副本共享 `flock` 锁、支持动态库。系统调用的入口在 `src/calls.rs`，具体做法在别的文件里：`family.rs` 负责启动程序，`terminal.rs` 负责键盘，`events.rs`、`files.rs`、`locks.rs`、`memory.rs`、`net.rs`、`pipes.rs`、`signals.rs` 和 `system.rs` 看名字就知道。设置 `RATTLE_WIN_TRACE=1` 可以看到程序用了哪些调用。

- 提交前请运行 `cargo test`，再用你编译的版本运行 `rattle-win new` 和 `rattle-win run`。GitHub 会对每个 pull request 做同样的检查。
- 对不对由 Linux 说了算。改了系统调用的做法，就把它加进 `tests/random_calls.c` 或者 `tests/c` 里的某个程序。`tests/record.sh` 在 Linux 上运行全部测试，`tests/compare.sh` 在 Windows 上对比结果。
- `rules/src/lib.rt` 是证明过的。改了它，请运行 `rattle-win check rules`。加载器里还有别的计算可以搬过去。
- 不支持的调用必须返回 `ENOSYS`，绝不能假装成功。
- 不能放松 Rattle 的任何检查。在 Linux 上会被拒绝的程序，在这里也必须被拒绝。

对语言或编译器本身的改动属于 [Rattle](https://github.com/anthropics/rattle)，不在这里。提交的代码以 Apache License 2.0 发布。
