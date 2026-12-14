## mcbench-lite 2.1.1

Large builds open faster and the camera moves more smoothly. On Linux, the Vulkan viewer now passes frames directly to the window on the GPU. Scrolling through long chats, searching, and switching between builds also take less work.

**Before using Claude Code** — it can now read and write files and run shell commands on your computer without asking for approval. This includes existing Claude Code connections. Use an API key with the built-in agent if you want to keep model commands inside the app’s sandbox.

### What changed

You can manage connections in **Settings → Providers**. Account details stay blurred until you reveal them. The model picker shows connected providers and reads available models and reasoning levels from the CLIs.

ChatGPT subscriptions now connect through Codex CLI. If you used the direct ChatGPT connection, select Codex in Providers. Antigravity CLI is available on Linux and macOS.

In Bench, pick an effort to change the current run or choose **Also run at medium** to compare two efforts side by side. The menu shows each effort in full and hides extra runs when all eight slots are taken.

Changing several settings quickly could cause a save error. The app now saves changes in order and finishes the last save before quitting.

You can hide the key hints that appear while moving around a build in **Settings → General → Viewer controls**.

The desktop app replaces the old localhost web interface. [Download mcbench-lite for macOS, Windows, or Linux](https://adonis-singh.github.io/mcbench-lite/).

[Sandbox downloads and corresponding sources](https://github.com/adonis-singh/mcbench-lite/releases/tag/sandbox-assets-a92d6fa59b8ed800)
