# mcbench-lite

A native desktop app for macOS, Windows, and Linux where AI models build in Minecraft 1.21.10. You chat with a model, it builds in a 3D Minecraft world beside the chat, and follow-ups edit the same world. Bench mode sends one prompt to several models at once so you can compare their builds and vote on them.

Install from the download page: https://adonis-singh.github.io/mcbench-lite/

![The app: the chat on the left, the model's build in a 3D Minecraft world on the right](native/site/screenshot.jpg)

## How it differs from MC-Bench

In [MC-Bench](https://github.com/mc-bench) a model gets a prompt and writes one program in a single response, and the result is what people vote on. Here the model works as an agent. I have given it tools, and it uses them in a loop until it decides the build is done.

| Tool | Utility |
|---|---|
| `build` | Runs a JavaScript program against the world |
| `see_build` | Takes screenshots of the build and looks at them |
| `test_build` | Runs the build in a Minecraft engine to check redstone and other behaviour |
| `bash` | Runs scripts and calculations in a sandboxed shell |

It also runs on your own machine, with the models and harnesses you connect.

## Why an agent?

A single response shows what a model can write without seeing the result. Models are now, by far, mainly used as agents. They can act, look at what happened and correct it. A build has to be looked at to be judged, so here the model can look at it too, and test it. I've found this reflects model capability much more realistically.

## Install

Get the installer for your platform at https://adonis-singh.github.io/mcbench-lite/ or from [GitHub Releases](https://github.com/adonis-singh/mcbench-lite/releases).

| Platform | Command |
|---|---|
| macOS (Apple silicon and Intel) | `curl -fsSL https://adonis-singh.github.io/mcbench-lite/install.sh \| sh` |
| Windows (x64) | `irm https://adonis-singh.github.io/mcbench-lite/install.ps1 \| iex` |
| Ubuntu / Debian | `f=$(mktemp --suffix=.deb) && wget -qO "$f" https://github.com/adonis-singh/mcbench-lite/releases/latest/download/mcbench-lite_$(dpkg --print-architecture).deb && sudo apt install -y "$f"; rm -f "$f"` |
| Fedora | `sudo dnf install -y https://github.com/adonis-singh/mcbench-lite/releases/latest/download/mcbench-lite.$(uname -m).rpm` |
| Arch and other Linux (glibc, x86_64 or aarch64) | `curl -fsSL https://adonis-singh.github.io/mcbench-lite/install.sh \| sh` or the AppImage from Releases |

You do not need Node.js, Java, Python, or Docker installed to run the native app.

On Linux, install `bubblewrap` for the model's `bash` and `build` sandboxes. On Ubuntu 23.10 and later, install the `.deb` package (it includes the AppArmor profile for `bwrap`), or let `install.sh` install Ubuntu's `bwrap-userns-restrict` profile. On x86_64 Linux without a GPU, the app includes a SwiftShader Vulkan driver for software rendering. ARM Linux requires a GPU driver.

On Windows, the model's `bash` shell and `build` sandbox run inside a dedicated WSL2 distribution named `mcbench-lite`. If WSL is not installed yet, the app shows an **Install WSL** button on first launch and asks for administrator permission once (usually followed by a restart).

Installations from `install.sh`, `install.ps1`, the Windows `.exe` installer, and the AppImage check for updates in the background, verify the minisign signature, and apply the new version on the next launch. Package manager installs (`apt`, `dnf`) update through your system package manager.

When a verified app release is ready or a managed CLI has an update, a circled arrow appears opposite **Settings**. Click it to compare installed and available versions. **Update** installs the listed CLIs first, then restarts mcbench-lite if the app itself is updating. A restart stops running builds and keeps their progress in the chats. Closing the dialog during a download lets the CLIs finish and leaves the app update for the next launch.

## First start and Minecraft data

On first start, the app unpacks its bundled Minecraft 1.21.10 block, item, loot, and geometry tables, downloads Minecraft block textures from Mojang's client jar (about 1 MB fetched via range requests), and downloads the pinned Linux root filesystem (about 83 MB, plus a 15 to 16 MB guest base on macOS and Windows) for the model's `bash` sandbox. Setup takes a few seconds and runs once.

The repository and release binaries contain no Minecraft textures, sounds, jars, source code, or mappings. The native app bundles derived block and geometry tables extracted from Minecraft 1.21.10 at release time. By running the app and downloading textures from Mojang, you agree to the Minecraft EULA (https://www.minecraft.net/eula).

Data folders by platform:

| Platform | Data folder |
|---|---|
| macOS | `~/Library/Application Support/mcbench-lite` |
| Windows | `%LOCALAPPDATA%\mcbench-lite` |
| Linux | `$XDG_DATA_HOME/mcbench-lite` (default `~/.local/share/mcbench-lite`) |

## Connecting an AI

Open **Settings → Providers → Add provider**, then pick a model in the composer.

When this release includes a newer version of an app-managed CLI, choose **Update** next to its version in **Settings → Providers**. The app verifies the download and refreshes the model list. If you installed Claude Code or Codex separately and the app uses that copy, update it with its own installer and click **Checked** to refresh.

**Claude Code can read and write files and run commands on your computer without asking for approval.** This applies to existing connections too. To keep model commands in the app’s sandbox, use the built-in agent with an API key.

| Provider | How to connect |
|---|---|
| OpenRouter, OpenAI, Anthropic, Groq, Google, QwenCloud | Paste an API key in Settings, or set `OPENROUTER_API_KEY`, `OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, `GROQ_API_KEY`, `GOOGLE_API_KEY`, or `QWENCLOUD_API_KEY` in your environment |
| Claude Code (Claude subscription or Anthropic Console) | Sign in from Settings; uses your existing `claude` binary or installs pinned Claude Code 2.1.346 (299 to 328 MB) into the app's tools folder |
| Codex CLI (ChatGPT subscription, Codex agent) | Sign in from Settings; uses your existing `codex` binary or installs pinned Codex CLI 0.177.4 (171 to 194 MB) into the app's tools folder |
| Antigravity CLI (Linux and macOS) | Sign in with Google from Settings. The app installs Antigravity CLI 1.5.30 (111 to 121 MB) in its Linux sandbox. |

API keys are stored in `settings.json` inside the data folder and are billed by your provider. Claude Code and Codex sign-ins use your existing subscription and stay in `~/.claude` and `~/.codex`.

## Using the app

The app has two modes: **Build** (Cmd/Ctrl+1) and **Bench** (Cmd/Ctrl+2).

In **Build**, you chat with a model and watch the world update in the 3D viewer beside the chat. You can pause, step ticks, switch between day and night, fly around, switch to creative player mode, and click interactive blocks (levers, buttons, doors, trapdoors, fence gates, repeaters, comparators, note blocks, daylight detectors, redstone dust, and decorated pots). Follow-ups edit the same world, and **Edit and branch** lets you fork from any earlier message. Press `Alt+S` to select blocks in the viewer and reference them in your next prompt. You can attach up to 8 files per message; images are sent to vision models and all attached files appear in `/work/attachments` in the model's shell.

In **Bench**, you send one prompt to 2 to 8 models (or the same model at different reasoning efforts) and view their builds side by side. With **Blind** on, builds are labeled A, B, C until you vote and reveal the models. Blind votes feed a local Elo leaderboard (starting at 1000, K = 24).

The **prompt library** stores reusable prompts with tags and `{{fill-ins}}`, and includes **Improve with AI**. The **resolution** picker asks models for larger builds: Standard (1x), High (2x), Very high (5x), or Maximum (10x).

**Share** publishes a chat or bench as a static 3D viewer page to a GitHub Pages repository you choose in Settings (requires `git` and `gh`, and downloads BlueMap 5.22's 6.6 MB CLI jar on first publish for the viewer assets). You can also export any build as a WorldEdit `.schem` file or a full Minecraft world folder from the viewer toolbar. Press `Cmd/Ctrl+K` to search chats and benches.

## The engine

`core/` is a Rust reimplementation of Minecraft 1.21.10's block update engine: redstone, pistons, hoppers, water and lava, light, and TNT. On 82 community builds and 700 random worlds, every reply and saved world matches a Java reference built from Minecraft's own server classes byte for byte, and test reports match a Paper server. Anything unported fails with `unported: ...` rather than approximating. Mobs, random ticks, weather, and the day cycle are off.

## Security and sandboxes

There is no hosted backend and no telemetry. The app only contacts the AI providers you connect, OpenRouter's public model list, GitHub (for releases, updates, and optional Share), and Mojang (for block textures on first start).

| Tool | Sandbox | What it can access |
|---|---|---|
| `build` (JavaScript in V8) | Single-use `mcbench-build-child` process under `sandbox-exec` (macOS), bubblewrap (Linux), or bubblewrap inside the app's WSL2 distro (Windows); no filesystem or network access | The chat's world and files in that chat's folder via checked parent IPC |
| `bash` | Pinned Linux root filesystem under bubblewrap (host kernel on Linux, dedicated Virtualization.framework VM on macOS, dedicated WSL2 distro on Windows), with cgroup limits and seccomp blocking `vsock` and `io_uring` | That chat's `/work` folder only; offline by default, with optional one-shot public internet commands that block loopback, private, and metadata ranges |
| Claude Code | Runs on the host without permission prompts | Built-in file and shell tools have your account’s access |
| Codex CLI | Runs under bubblewrap on Linux and Windows WSL2, or in Codex’s read-only sandbox on macOS | Built-in tools and mcbench tools. On macOS, Codex can read files your account can access |
| Antigravity CLI | Runs under bubblewrap on Linux or inside the app’s Linux VM on macOS | Built-in tools and mcbench tools, with network access limited to provider hosts |

See [SECURITY.md](SECURITY.md) for the full threat model and known limitations.

## Development

The app is built from the Rust workspace in [native/](native/). The old localhost interface was removed in 2.1. See [the build instructions](native/packaging/README.md) and [Minecraft data extraction](native/tools/extract/README.md).

## Licence

mcbench-lite's source code is under the MIT licence ([LICENSE](LICENSE)). [NOTICE.md](NOTICE.md) covers third-party components and Minecraft data.

Not an official Minecraft product. Not approved by or associated with Mojang or Microsoft.
