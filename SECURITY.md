# Security

mcbench-lite runs model-generated code on your machine alongside your API keys and provider sign-ins. It is designed for one user on their own computer. The native app opens no listening TCP port.

## What a model can reach

Treat every model output (build scripts, shell commands, tool arguments, titles, and chat text) as untrusted.

| Surface | Where it runs | What it can reach |
|---|---|---|
| `build` (JavaScript) | Single-use V8 child (`mcbench-build-child`) under `sandbox-exec` on macOS, bubblewrap on Linux, or bubblewrap inside the app's WSL2 distro on Windows. No network and no direct filesystem access. | The chat's world, plus files inside that chat's folder read/written by the parent process after validation. |
| `bash` (offline) | Pinned Debian root filesystem under bubblewrap: host kernel on Linux, the app's Linux VM (`Virtualization.framework`) on macOS, or the app's WSL2 distro (`mcbench-lite`) on Windows. Enforces cgroup v2 memory, PID, and CPU limits, drops capabilities, and installs a seccomp filter refusing `socket(AF_VSOCK)` and `io_uring_setup`. | That chat's `/work` folder only. No host environment variables and no network. |
| `bash` (networked one-shot) | Same sandbox, enabled for a single command when requested by the model. | Public internet over a user-space network stack that blocks loopback, RFC 1918/private ranges, link-local, and cloud metadata addresses. Can read and send files from that chat's `/work` folder (including your attachments). |
| Codex CLI (Linux and Windows) | Inside the same bubblewrap sandbox on Linux and inside the app's WSL2 distro on Windows, with seccomp refusing `AF_VSOCK` and `io_uring_setup` (fixed in 2.0.1 so commands cannot reach Windows host WSL vsock ports). Network access goes through an allow-list proxy restricted to `chatgpt.com` and `auth.openai.com`. | Codex built-ins, mcbench tools over the MCP bridge and the writable ChatGPT auth file. |
| Codex CLI (macOS) | On the macOS host inside Codex's own read-only sandbox. | Codex built-ins and mcbench tools. Codex can read files your macOS account can access. |
| Claude Code | On the host as the signed-in `claude` CLI with `bypassPermissions`. | Built-in tools can read and change files and run commands as your user without confirmation. The restrictions on mcbench’s own `bash` tool do not apply to Claude’s shell. |
| Antigravity CLI | In bubblewrap on Linux or in the app’s Linux VM on macOS. | Built-in tools, mcbench tools, the dedicated CLI profile and network access to allowed provider hosts. |
| `prompt_library` | Inside the app process. | Can read all saved prompts and add new ones (tagged with chat and model). Can edit or delete only prompts created in the same chat. |
| Transcript text | GPUI native text renderer. | Plain text and safe formatting only; no HTML or script execution. |

The app redacts provider keys in error messages. Host tools can still access files your account can read, including saved credentials. A networked `bash` command can send the chat’s attachments to a public server.

**Claude Code runs without permission prompts.** Treat prompts, attachments and tool output as potential instructions to a program running with your account’s access. To keep model commands inside the app’s sandbox, use an API key with the built-in agent.

## Updates and downloads

Self-updating installs (`install.sh`, `install.ps1`, Windows `.exe`, AppImage) check `latest.json` from GitHub Releases and verify every update archive and manifest against the project's embedded minisign public key (`native/packaging/update-key.pub`) before swapping binaries. Tampered archives, mismatched hashes, downgrades, or invalid signatures are rejected and logged.

Runtime downloads are verified by pinned SHA-256 before use:

| Download | Source | Pin / verification | When |
|---|---|---|---|
| Linux sandbox rootfs (~83 MB) and guest base (~15 to 16 MB on macOS/Windows) | `sandbox-assets-*` release on GitHub | Pinned SHA-256 in `native/sandbox-assets.lock` | First start (background setup) |
| Minecraft 1.21.10 block textures (~1 MB) | Mojang client jar via range requests | Entry hashes verified against the pinned manifest | First start |
| Claude Code 2.1.346 / Codex CLI 0.177.4 | Anthropic release bucket / `openai/codex` GitHub releases | Version, size, and SHA-256 pinned in `native/crates/setup/src/pins.rs` | When installed from Providers |
| Antigravity CLI 1.5.30 | Google | Version and package hashes in `native/crates/providers/src/harness/install.rs` | When installed from Providers |
| BlueMap 5.22 CLI jar (6.6 MB) | `BlueMap-Minecraft/BlueMap` GitHub releases | Pinned SHA-256 in `native/crates/setup/src/pins.rs` | Only on first Share publish |

## Untrusted inputs and storage limits

Malformed world files, attachments, or schematics fail their single request. `test_build` and world settles run in killable child processes (`mcbench-lite headless engine`) with tick, wall-time, and report caps so runaway builds cannot hang or OOM the app. Each chat enforces byte budgets on worlds, attachments, and sandbox storage, and keeps a free-space reserve on disk. Share checks the target git repository and refuses symlinks or submodules before writing.

## What is not defended

Any process running as your OS user account can read your data folder, chats, and API keys. Keys saved in `settings.json` are stored as plain text with user-only permissions (no OS keychain integration).

On Linux, the `bash` sandbox shares the host kernel, so a Linux kernel exploit could escape bubblewrap. On macOS it runs inside a dedicated Linux VM; on Windows it runs inside WSL2.

Share publishes the build's blocks, title, and viewer page publicly to your chosen GitHub Pages repository. Deleting a share in Settings removes its files from the latest commit, while earlier git commits remain in the repository history until you rewrite or delete the repo.

Claude Code stores session transcripts under `~/.claude/projects`, and Codex stores its auth token in `~/.codex/auth.json`. Both belong to those CLIs and remain on uninstall.

## Reporting a vulnerability

Report security issues privately through GitHub's Security tab ("Report a vulnerability") rather than a public issue. Include what an attacker controls and what they can access (especially sandbox escapes, reading files outside a chat's folder, reaching localhost/private networks, or leaking API keys).

There is no bug bounty and no guaranteed SLA; this is a single-maintainer project. Only the current release on `main` is supported.
