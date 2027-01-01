# Contributing · 参与

[English](#english) · [中文](#中文)

## English

**The most useful help is to try it on your PC** and [say how it went](https://github.com/kyzh99610/rattle-on-windows/issues/new?template=my-pc.yml), also if everything worked.

**Code.** These parts of Linux are missing, and each is a good place to start: signals, pipes, `epoll`, starting processes, and looking up names on a network. System calls are in `src/calls.rs`, and what they do is in `files.rs`, `memory.rs`, `net.rs` and `system.rs`. Set `RATTLE_WIN_TRACE=1` to see which calls a program makes.

- Before you send a change, run `cargo test`, and run `rattle-win new` and `rattle-win run` with your build. GitHub does the same for every pull request.
- A call that isn't supported has to fail with `ENOSYS`. It must never pretend that it worked.
- Nothing here may loosen what Rattle checks. Programs that it refuses on Linux must be refused here too.

Changes to the language or its compiler belong to [Rattle](https://github.com/anthropics/rattle), not here. Contributions are under the Apache License 2.0.

## 中文

**最有用的帮助，就是在你的电脑上试一试**，然后[告诉我们结果](https://github.com/kyzh99610/rattle-on-windows/issues/new?template=my-pc.yml)，一切正常也请说一声。

**代码。** Linux 的这些功能还没有，每一个都适合入手：信号、管道、`epoll`、启动其他进程、域名解析。系统调用的入口在 `src/calls.rs`，具体做法在 `files.rs`、`memory.rs`、`net.rs` 和 `system.rs`。设置 `RATTLE_WIN_TRACE=1` 可以看到程序用了哪些调用。

- 提交前请运行 `cargo test`，再用你编译的版本运行 `rattle-win new` 和 `rattle-win run`。GitHub 会对每个 pull request 做同样的检查。
- 不支持的调用必须返回 `ENOSYS`，绝不能假装成功。
- 不能放松 Rattle 的任何检查。在 Linux 上会被拒绝的程序，在这里也必须被拒绝。

对语言或编译器本身的改动属于 [Rattle](https://github.com/anthropics/rattle)，不在这里。提交的代码以 Apache License 2.0 发布。
