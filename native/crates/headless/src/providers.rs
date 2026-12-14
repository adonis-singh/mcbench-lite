//! The providers of a data folder (`server/llm.js` `resolveProvider`,
//! `settings.js` `connected`, `applyRuntimes`, `LOGINS`; `harness.js`
//! and the CLI modules' `configure`): the API providers made from the
//! settings' keys on each call, and ONE Claude Code and ONE Codex CLI
//! provider for the process (they hold the CLIs' sessions), each CLI run by
//! the program its variable names (`MCBENCH_CLAUDE_BINARY`,
//! `MCBENCH_CODEX_BINARY`), else the one on `PATH`, else the tools
//! folder's, with the CLI's own sign-in where the CLI keeps it (Claude
//! Code: `CLAUDE_CONFIG_DIR`, else the home folder's `.claude.json`;
//! Codex: `CODEX_HOME`, else `~/.codex/auth.json`). Settings never name a
//! CLI's program or folder, as today. On Linux Codex runs in its box (the
//! model's shell's root filesystem, unpacked by the sandbox into the data
//! folder's `sandbox/`, and the static relay agent [`sandbox_agent_program`]).
//!
//! Shared by the app's core (`mcbench_lite::core`) and `headless turn`
//! (`turn.rs`' `adapter::provider`), so both make the same providers the
//! same way.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use mcbench_providers::api::{self, Api, Endpoints};
use mcbench_providers::harness::antigravity::{self, AgyConfig};
use mcbench_providers::harness::claude_code::{ClaudeCode, ClaudeConfig};
use mcbench_providers::harness::codex_cli::{
    self, CodexCli, CodexConfig, Launch, SandboxFiles, SandboxSource, WslBox,
};
use mcbench_providers::harness::extras::CliExtras;
use mcbench_providers::harness::install::{self, Lookup, Pin};
use mcbench_providers::harness::{BridgeCommand, Logins};
use mcbench_providers::{CliRuntime, Provider, ProviderConfig, ProviderId};
use mcbench_sandbox::{Sandbox, wsl_codex};
use mcbench_store::{PROVIDERS, ProviderInfo, Settings, SettingsFile};
use tokio::sync::watch;

/// The sentence a chat whose provider is Cursor is refused with: Cursor is
/// left out of the native app (`native/README.md`, Decisions of stage three).
pub const CURSOR_LEFT_OUT: &str = "Cursor is not in the native app";

/// The sentence a legacy chat whose provider is `codex` (the removed direct
/// ChatGPT API) is refused with.
pub const CODEX_DIRECT_REMOVED: &str = "ChatGPT direct API was removed; use Codex CLI instead";

/// The static relay agent's program, `mcbench-sandbox-agent`: Codex's box
/// on Linux runs it as its network relay and tool bridge.
pub const SANDBOX_AGENT: &str = "mcbench-sandbox-agent";

/// The variable that names the built static agent for tests and scripts.
pub const SANDBOX_AGENT_VAR: &str = "MCBENCH_SANDBOX_AGENT_STATIC";

/// The static relay agent: the program `MCBENCH_SANDBOX_AGENT_STATIC` names
/// when it is set, otherwise `mcbench-sandbox-agent` beside the running
/// executable, where the app ships it on Linux; an error saying how to
/// build it when that file is not there (the rule of
/// `mcbench_build::child_program`).
pub fn sandbox_agent_program() -> Result<PathBuf, String> {
    let program = match std::env::var_os(SANDBOX_AGENT_VAR).filter(|v| !v.is_empty()) {
        Some(named) => PathBuf::from(named),
        None => std::env::current_exe()
            .map_err(|e| format!("this program's own path: {e}"))?
            .with_file_name(format!("{SANDBOX_AGENT}{}", std::env::consts::EXE_SUFFIX)),
    };
    if program.is_file() {
        Ok(program)
    } else {
        Err(format!(
            "The sandbox's agent {} is not there: build it with `cargo build --release -p mcbench-sandbox --bin mcbench-sandbox-agent --target x86_64-unknown-linux-musl` and put it beside the app, or name the built program with {SANDBOX_AGENT_VAR}",
            program.display()
        ))
    }
}

/// The model's shell's root filesystem as setup's shell step found it
/// (`mcbench_setup::shell::files`), for Codex's box on Linux.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ShellRootfs {
    /// The shell step has not named the files yet.
    #[default]
    Waiting,
    /// This build has none.
    Missing,
    /// Its tar.zst and its sha256.
    File(PathBuf, String),
}

/// Where the providers read [`ShellRootfs`]; whoever runs the shell step
/// writes it.
pub type RootfsSlot = Arc<Mutex<ShellRootfs>>;

/// The model's shell's sandbox, which the Antigravity CLI's box in the VM
/// waits for: the platform's sandbox once the app's core (or a headless
/// request) has made it ([`Providers::use_sandbox`]).
pub type ShellSandbox = Arc<watch::Sender<Option<Arc<dyn Sandbox>>>>;

/// The box of the CLI `cli` (`Codex CLI`, `Antigravity CLI`) on Linux,
/// asked at each launch: the root filesystem `shell` holds (its file and
/// sha256), as the sandbox unpacked it under `root`
/// (`mcbench_sandbox::linux::rootfs::unpack`'s `.rootfs-<sha256>`), and the
/// static agent.
fn cli_box(root: PathBuf, shell: RootfsSlot, cli: &'static str) -> SandboxSource {
    Arc::new(move || {
        let not_yet = format!(
            "The {cli} runs in the model's shell on Linux, which setup has not prepared yet"
        );
        let sha256 = match &*shell.lock().expect("the shell's slot") {
            ShellRootfs::Waiting => return Err(not_yet),
            ShellRootfs::Missing => {
                return Err(format!(
                    "The {cli} runs in the model's shell on Linux, and no root filesystem is named (MCBENCH_SANDBOX_ROOTFS and MCBENCH_SANDBOX_ROOTFS_SHA256)"
                ));
            }
            ShellRootfs::File(_, sha256) => sha256.clone(),
        };
        let dir = root.join(format!(".rootfs-{sha256}"));
        if !dir.join(".complete").is_file() {
            return Err(not_yet);
        }
        let unpacked = mcbench_sandbox::linux::rootfs::check(&dir)?;
        Ok(SandboxFiles {
            rootfs: unpacked.rootfs,
            image_env: unpacked.image.env,
            relay: sandbox_agent_program()?,
        })
    })
}

/// Codex's box in the app's WSL distro (Windows): the agent there reached
/// as root with `wsl.exe --exec`, with the person's Codex login folder
/// `login`, the tools folder and the data folder's `harness` as its three
/// mounts, and `install` (the install's folder in the distro and its
/// program in the box). A turn is refused with a person's sentence until
/// setup has the distro and the root filesystem; the box's root filesystem
/// is the one the distro's agent unpacked (`/var/mcbench/.rootfs-<sha256>`).
fn codex_wsl(
    data: &std::path::Path,
    tools: &std::path::Path,
    login: &std::path::Path,
    install: (String, String),
    shell: RootfsSlot,
) -> WslBox {
    let harness = data.join("harness");
    let windows = |path: &std::path::Path| {
        path.to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_owned()
    };
    let (uid, gid) = mcbench_sandbox::windows::GUEST_USER;
    let mut agent: Vec<String> = [
        "--distribution",
        &codex_distro(),
        "--user",
        "root",
        "--cd",
        "/",
        "--exec",
        wsl_codex::AGENT,
        "codex",
    ]
    .map(String::from)
    .into();
    agent.extend([
        windows(login),
        windows(tools),
        windows(&harness),
        format!("{uid}:{gid}"),
    ]);
    let shares = [login.to_path_buf(), tools.to_path_buf(), harness.clone()];
    // drvfs mounts folders that exist; Codex makes the login folder itself
    // at its first sign-in, which runs in the distro.
    if cfg!(windows) {
        for share in &shares {
            std::fs::create_dir_all(share)
                .unwrap_or_else(|e| panic!("mkdir {}: {e}", share.display()));
        }
    }
    WslBox {
        program: codex_wsl_program(),
        agent,
        harness,
        install,
        ids: (uid, gid),
        rootfs: Arc::new(move || {
            codex_wsl_ready()?;
            for share in &shares {
                mcbench_sandbox::windows::drvfs_path(share)
                    .map_err(|why| format!("{}: {why}", wsl_codex::WSL_UNAVAILABLE))?;
            }
            match &*shell.lock().expect("the shell's slot") {
                ShellRootfs::File(_, sha256) => Ok(format!("/var/mcbench/.rootfs-{sha256}/rootfs")),
                ShellRootfs::Waiting | ShellRootfs::Missing => Err(wsl_codex::NOT_YET.to_owned()),
            }
        }),
    }
}

/// What a person reads when the VM's agent answered but this process's
/// socket for the Antigravity CLI's streams did not open
/// (`mcbench_sandbox::macos::gateway`).
pub const AGY_NO_GATEWAY: &str =
    "The Antigravity CLI cannot reach the model's shell's virtual machine: its socket did not open";

/// The Antigravity CLI's box in the app's VM (macOS): the guest agent
/// reached through this process's VM's socket (`gateway`), with `program
/// sandbox-agent` as the stream's program, the data folder's `harness` and
/// the tools folder as the VM's shares, and the root filesystem the agent
/// unpacked (`mcbench_sandbox::vm_cli::rootfs`). A turn or sign-in waits,
/// as `bash`'s calls do, until the `sandbox` is made and prepared (the VM's
/// agent answered, the root filesystem unpacked); it is refused with what
/// `bash` answers when the shell cannot be had (no files, or a VM that did
/// not boot).
fn agy_vm(
    data: &std::path::Path,
    tools: &std::path::Path,
    program: &std::path::Path,
    shell: RootfsSlot,
    sandbox: ShellSandbox,
    gateway: fn() -> Option<PathBuf>,
) -> antigravity::VmBox {
    antigravity::VmBox {
        helper: vec![program.as_os_str().to_owned(), "sandbox-agent".into()],
        harness: data.join("harness"),
        tools: tools.to_path_buf(),
        ready: Arc::new(move || {
            let (mut made, shell) = (sandbox.subscribe(), Arc::clone(&shell));
            Box::pin(async move {
                let sandbox = Arc::clone(
                    made.wait_for(Option::is_some)
                        .await
                        .expect("the providers hold the sender")
                        .as_ref()
                        .expect("waited for it"),
                );
                sandbox.prepare().await.map_err(|e| e.to_string())?;
                let gateway = gateway().ok_or_else(|| AGY_NO_GATEWAY.to_owned())?;
                let sha256 = match &*shell.lock().expect("the shell's slot") {
                    ShellRootfs::File(_, sha256) => sha256.clone(),
                    other => panic!("a made sandbox is made of the shell's files, not {other:?}"),
                };
                Ok((gateway, mcbench_sandbox::vm_cli::rootfs(&sha256)))
            })
        }),
    }
}

/// This process's VM's socket.
#[cfg(target_os = "macos")]
fn vm_gateway() -> Option<PathBuf> {
    mcbench_sandbox::macos::gateway()
}

/// The VM is macOS's.
#[cfg(not(target_os = "macos"))]
fn vm_gateway() -> Option<PathBuf> {
    None
}

/// The distro's name.
#[cfg(windows)]
fn codex_distro() -> String {
    mcbench_sandbox::windows::wsl::distro()
}

/// WSL is Windows': elsewhere the box is never launched.
#[cfg(not(windows))]
fn codex_distro() -> String {
    String::new()
}

/// `wsl.exe` in Windows' system folder.
#[cfg(windows)]
fn codex_wsl_program() -> OsString {
    mcbench_sandbox::windows::wsl::program()
        .expect("Windows names its system folder")
        .into_os_string()
}

/// WSL is Windows': elsewhere the box is never launched.
#[cfg(not(windows))]
fn codex_wsl_program() -> OsString {
    OsString::from("wsl.exe")
}

/// What setup's shell step found of the distro.
#[cfg(windows)]
fn codex_wsl_ready() -> Result<(), String> {
    wsl_codex::ready()
}

/// WSL is Windows'.
#[cfg(not(windows))]
fn codex_wsl_ready() -> Result<(), String> {
    Err(wsl_codex::NOT_YET.to_owned())
}

/// `settings.js` `LOGIN_CLI`: the CLI whose login and program a
/// `cli-login` provider uses.
fn login_cli(id: &str) -> Option<&'static str> {
    match id {
        "codex-cli" => Some("codex-cli"),
        "claude-code" => Some("claude-code"),
        "antigravity" => Some("antigravity"),
        _ => None,
    }
}

/// `settings.PROVIDERS[id]`.
pub fn info(id: &str) -> Option<&'static ProviderInfo> {
    PROVIDERS.iter().find(|p| p.id == id)
}

fn provider_id(key: &str) -> Option<ProviderId> {
    serde_json::from_value(serde_json::Value::String(key.into())).ok()
}

/// The providers of one data folder.
pub struct Providers {
    data: PathBuf,
    settings: Arc<SettingsFile>,
    tools_dir: PathBuf,
    lookup: Lookup,
    bridge: BridgeCommand,
    shell: RootfsSlot,
    sandbox: ShellSandbox,
    api: Arc<Api>,
    claude: Mutex<Option<Arc<ClaudeCode>>>,
    codex: Mutex<Option<Arc<CodexCli>>>,
    antigravity: Mutex<Option<Arc<antigravity::AgyCli>>>,
}

impl Providers {
    /// The providers of `data` with its settings, the CLIs installed in
    /// `tools_dir`, this process's `PATH` and CLI variables, `program` (the
    /// app's own binary) as the CLIs' tool bridge, and `shell` (the model's
    /// shell's root filesystem, as the shell step writes it) as Codex's box
    /// on Linux.
    pub fn new(
        data: PathBuf,
        settings: Arc<SettingsFile>,
        tools_dir: PathBuf,
        program: PathBuf,
        shell: RootfsSlot,
    ) -> Providers {
        Providers {
            data,
            settings,
            tools_dir,
            lookup: Lookup::from_env(),
            bridge: BridgeCommand { program },
            shell,
            sandbox: Arc::new(watch::channel(None).0),
            api: Api::new(Endpoints::today()),
            claude: Mutex::default(),
            codex: Mutex::default(),
            antigravity: Mutex::default(),
        }
    }

    /// The model's shell's root filesystem as Codex's box reads it.
    pub fn shell(&self) -> &RootfsSlot {
        &self.shell
    }

    /// The model's shell's sandbox, which the Antigravity CLI's box in the
    /// VM waits for: the app's, or a headless request's.
    pub fn use_sandbox(&self, sandbox: Arc<dyn Sandbox>) {
        self.sandbox.send_replace(Some(sandbox));
    }

    /// What the API providers share (the catalog, the HTTP client).
    pub fn api(&self) -> &Arc<Api> {
        &self.api
    }

    /// The settings as saved.
    pub fn settings(&self) -> Settings {
        self.settings.get()
    }

    /// The settings file.
    pub fn settings_file(&self) -> &Arc<SettingsFile> {
        &self.settings
    }

    /// The tools folder the CLIs are installed into.
    pub fn tools_dir(&self) -> &PathBuf {
        &self.tools_dir
    }

    /// The CLI lookups of this process's environment.
    pub fn lookup(&self) -> &Lookup {
        &self.lookup
    }

    fn pin(name: &str) -> Pin {
        install::pins()
            .into_iter()
            .find(|p| p.name == name)
            .unwrap_or_else(|| panic!("no pin for the {name} CLI"))
    }

    /// `process.env[binaryEnv] || tools.cliProgram(binary)`.
    pub fn cli_program(&self, name: &str) -> OsString {
        match self.lookup.named(name) {
            Some(named) => OsString::from(named),
            None => install::cli_program(
                &Self::pin(name),
                &self.tools_dir,
                &install::platform(),
                &self.lookup,
            )
            .into_os_string(),
        }
    }

    /// `tools.cliInstalled(binary, binaryEnv)`.
    pub fn cli_installed(&self, name: &str) -> bool {
        install::cli_installed(
            &Self::pin(name),
            &self.tools_dir,
            &install::platform(),
            &self.lookup,
        )
    }

    /// Claude Code's configuration as `claude-code.js` `configure` leaves it.
    pub fn claude_config(&self) -> ClaudeConfig {
        ClaudeConfig {
            data_dir: self.data.clone(),
            binary: self.cli_program("claude"),
            home: None,
            bridge: self.bridge.clone(),
        }
    }

    /// Codex's configuration as `codex-cli.js` `configure` leaves it, with
    /// this platform's launch (`Launch::for_this_platform`): in its box on
    /// Linux (`cli_box`: today's server runs it in a Docker container
    /// there), on the host in Codex's read-only sandbox on macOS, in the same
    /// box in the app's WSL distro on Windows (`codex_wsl`), where every
    /// Codex command runs through `wsl.exe` and the program is the tools
    /// folder's Linux install.
    pub fn codex_config(&self) -> CodexConfig {
        let launch = Launch::for_this_platform(
            cli_box(self.data.join("sandbox"), self.shell.clone(), "Codex CLI"),
            || self.codex_wsl().0,
        );
        let (binary, prefix) = if cfg!(windows) {
            let (wsl, program) = self.codex_wsl();
            let mut prefix = wsl.agent;
            prefix.extend(["cli".to_owned(), program]);
            (wsl.program, prefix)
        } else {
            (self.cli_program("codex"), Vec::new())
        };
        CodexConfig {
            data_dir: self.data.clone(),
            binary,
            prefix,
            home: None,
            bridge: self.bridge.clone(),
            launch,
        }
    }

    /// Codex's box in the WSL distro, and the program of the tools folder's
    /// Linux install there.
    fn codex_wsl(&self) -> (WslBox, String) {
        let pin = Self::pin("codex");
        let bin = pin
            .asset(&install::platform_of("codex", &install::platform()))
            .map(|a| a.bin.clone())
            .expect("Codex is pinned for this platform's box");
        let version = pin
            .managed_version(
                &self.tools_dir,
                &install::platform_of("codex", &install::platform()),
            )
            .unwrap_or(pin.version);
        let folder = format!("{}/{}-{}", wsl_codex::TOOLS, pin.name, version);
        let wsl = codex_wsl(
            &self.data,
            &self.tools_dir,
            &codex_cli::default_home(),
            (folder.clone(), format!("/opt/codex/{bin}")),
            self.shell.clone(),
        );
        (wsl, format!("{folder}/{bin}"))
    }

    /// The Antigravity CLI's configuration: the tools folder's install (the
    /// Linux build of this processor, `install::platform_of`), run in the
    /// model's box on Linux, the box Codex's is (`cli_box`), and in the same
    /// box in the model's shell's VM on macOS (`agy_vm`); Windows has it
    /// not yet.
    pub fn antigravity_config(&self) -> AgyConfig {
        let install = Self::pin("agy").active_folder(
            &self.tools_dir,
            &install::platform_of("agy", &install::platform()),
        );
        let launch = if cfg!(target_os = "linux") {
            Some(antigravity::Launch::Sandboxed(cli_box(
                self.data.join("sandbox"),
                self.shell.clone(),
                "Antigravity CLI",
            )))
        } else if cfg!(target_os = "macos") {
            Some(antigravity::Launch::Vm(agy_vm(
                &self.data,
                &self.tools_dir,
                &self.bridge.program,
                self.shell.clone(),
                Arc::clone(&self.sandbox),
                vm_gateway,
            )))
        } else {
            None
        };
        AgyConfig {
            data_dir: self.data.clone(),
            install,
            launch,
        }
    }

    /// The CLIs' sign-in commands (`provider-login.js`).
    pub fn logins(&self) -> Logins {
        Logins {
            claude: self.claude_config(),
            codex: self.codex_config(),
            antigravity: self.antigravity_config(),
        }
    }

    /// `LOGINS[id]()`: whether the provider's CLI login is stored. Cursor
    /// has none in the native app.
    pub fn stored_login(&self, id: &str) -> Result<bool, String> {
        match id {
            "codex-cli" => Ok(self.codex_config().stored_login()),
            "claude-code" => self.claude_config().stored_login(),
            "antigravity" => Ok(self.antigravity_config().stored_login()),
            _ => Ok(false),
        }
    }

    /// `keySource(id)`: `saved`, `env` or none.
    pub fn key_source(&self, settings: &Settings, id: &str) -> Option<&'static str> {
        let info = info(id)?;
        if settings.api_key(id).is_some_and(|key| !key.is_empty()) {
            return Some("saved");
        }
        let from_env = info
            .env_key
            .and_then(|name| std::env::var(name).ok())
            .is_some_and(|value| !mcbench_providers::api::js::trim(&value).is_empty());
        from_env.then_some("env")
    }

    /// `connected(id)`.
    pub fn connected(&self, settings: &Settings, id: &str) -> Result<bool, String> {
        let info = info(id).ok_or_else(|| format!("Unknown provider: {id}"))?;
        if info.auth == Some("cli-login") {
            let cli = login_cli(id).expect("a cli-login provider has a CLI");
            // The Antigravity CLI has no host runtime: only its pinned
            // install in the tools folder counts.
            let binary = match cli {
                "antigravity" => "agy",
                cli => info_runtime(cli).0,
            };
            return Ok(self.stored_login(id)? && self.cli_installed(binary));
        }
        Ok(self.key_source(settings, id).is_some()
            || (info.auth == Some("api-key-or-login") && self.stored_login(id)?))
    }

    /// The CLI runtime a provider's login or catalogue reads.
    fn cli_runtime(&self, id: ProviderId) -> Option<CliRuntime> {
        let strings = |env: Vec<(OsString, OsString)>| {
            env.into_iter()
                .map(|(k, v)| {
                    (
                        k.to_string_lossy().into_owned(),
                        v.to_string_lossy().into_owned(),
                    )
                })
                .collect()
        };
        match id {
            ProviderId::CodexCli => {
                let config = self.codex_config();
                Some(CliRuntime {
                    program: config.binary.to_string_lossy().into_owned(),
                    args: config.prefix.clone(),
                    home: config.codex_home(),
                    env: strings(config.host_env(None)),
                })
            }
            ProviderId::ClaudeCode => {
                let config = self.claude_config();
                Some(CliRuntime {
                    program: config.binary.to_string_lossy().into_owned(),
                    args: Vec::new(),
                    home: config.config_dir(),
                    env: strings(config.env()),
                })
            }
            _ => None,
        }
    }

    /// The provider's key, switch, connection and CLI as the settings stand
    /// now (`resolveProvider`'s inputs).
    pub fn config(&self, key: &str) -> Result<ProviderConfig, String> {
        let id = provider_id(key).ok_or_else(|| format!("Unknown provider: {key}"))?;
        let info = info(key).ok_or_else(|| format!("Unknown provider: {key}"))?;
        let settings = self.settings();
        let saved = settings.api_key(key).unwrap_or_default().to_string();
        let api_key = if saved.is_empty() {
            info.env_key
                .and_then(|name| std::env::var(name).ok())
                .map(|value| mcbench_providers::api::js::trim(&value).to_string())
                .unwrap_or_default()
        } else {
            saved
        };
        Ok(ProviderConfig {
            id,
            connected: self.connected(&settings, key)?,
            enabled: settings.enabled(key),
            api_key,
            cli: self.cli_runtime(id),
        })
    }

    fn cached_claude(&self) -> Option<Arc<ClaudeCode>> {
        self.claude.lock().unwrap().clone()
    }

    /// New turns use the newly installed program. A turn in progress keeps
    /// its own Arc and the versioned folder it started from.
    pub fn cli_installed_now(&self, name: &str) {
        match name {
            "claude" => *self.claude.lock().unwrap() = None,
            "codex" => *self.codex.lock().unwrap() = None,
            "agy" => *self.antigravity.lock().unwrap() = None,
            _ => unreachable!("unknown CLI {name}"),
        }
    }

    /// The process's Claude Code provider.
    pub fn claude(&self) -> Result<Arc<ClaudeCode>, String> {
        Ok(Arc::clone(self.claude.lock().unwrap().get_or_insert_with(
            || Arc::new(ClaudeCode::new(self.claude_config())),
        )))
    }

    /// Clears Claude Code's cached model list so the next read re-probes the CLI.
    pub fn forget_claude_models(&self) {
        if let Some(claude) = self.cached_claude() {
            claude.forget_models();
        }
    }

    /// Clears Antigravity's cached model list so the next read re-probes the CLI.
    pub fn forget_antigravity_models(&self) {
        if let Some(agy) = self.antigravity.lock().unwrap().as_ref() {
            agy.forget_models();
        }
    }

    /// Clears all cached provider and harness model lists so subsequent reads
    /// fetch fresh models and per-model capabilities.
    pub fn forget_models(&self) {
        self.api.catalog.forget_lists();
        self.api.catalog.codex.forget();
        self.forget_claude_models();
        self.forget_antigravity_models();
    }

    /// The process's Antigravity CLI provider.
    pub fn antigravity(&self) -> Arc<antigravity::AgyCli> {
        Arc::clone(
            self.antigravity.lock().unwrap().get_or_insert_with(|| {
                Arc::new(antigravity::AgyCli::new(self.antigravity_config()))
            }),
        )
    }

    /// The process's Codex CLI provider.
    pub fn codex(&self) -> Arc<CodexCli> {
        Arc::clone(self.codex.lock().unwrap().get_or_insert_with(|| {
            Arc::new(CodexCli::new(
                self.codex_config(),
                Arc::clone(&self.api.catalog.codex),
            ))
        }))
    }

    /// A CLI provider's own commands and skills for the chat `chat`
    /// (`Command::ReadCliExtras`); a provider that is no CLI is refused.
    pub async fn extras(&self, key: &str, chat: Option<&str>) -> Result<CliExtras, String> {
        match provider_id(key).ok_or_else(|| format!("Unknown provider: {key}"))? {
            ProviderId::ClaudeCode => self.claude()?.extras().await,
            ProviderId::CodexCli => self.codex().extras(chat),
            ProviderId::Antigravity => self.antigravity().extras(chat).await,
            _ => Err(format!(
                "{key} is not a CLI, so it has no commands or skills of its own"
            )),
        }
    }

    /// `resolveProvider(key)` and the provider it resolves to: refused when
    /// unknown, off in Settings or not connected, with today's sentences.
    pub fn provider(&self, key: &str) -> Result<Arc<dyn Provider>, String> {
        if key == "codex" {
            return Err(CODEX_DIRECT_REMOVED.into());
        }
        let config = self.config(key)?;
        if config.id == ProviderId::Cursor {
            return Err(CURSOR_LEFT_OUT.into());
        }
        api::resolve(&config).map_err(|e| e.message)?;
        Ok(match config.id {
            ProviderId::ClaudeCode => self.claude()?,
            ProviderId::CodexCli => self.codex(),
            ProviderId::Antigravity => self.antigravity(),
            _ => self.api.provider(config),
        })
    }

    /// `listModels(provider)`: resolved first, as today; Claude Code's from
    /// its `initialize` probe, Antigravity's from ACP, the Codex CLI's from
    /// `codex debug models`.
    pub async fn models(&self, key: &str) -> Result<Vec<mcbench_providers::ModelInfo>, String> {
        if key == "codex" {
            return Err(CODEX_DIRECT_REMOVED.into());
        }
        let config = self.config(key)?;
        match config.id {
            ProviderId::Cursor => Err(CURSOR_LEFT_OUT.into()),
            ProviderId::ClaudeCode => {
                api::resolve(&config).map_err(|e| e.message)?;
                self.claude()?.list_models().await
            }
            ProviderId::Antigravity => {
                api::resolve(&config).map_err(|e| e.message)?;
                self.antigravity().list_models().await
            }
            ProviderId::CodexCli => {
                api::resolve(&config).map_err(|e| e.message)?;
                self.api
                    .catalog
                    .codex
                    .list(config.cli.as_ref().expect("the Codex CLI's runtime"))
                    .await
                    .map_err(|e| e.message)
            }
            _ => self
                .api
                .catalog
                .list_models(&self.api, &config)
                .await
                .map_err(|e| e.message),
        }
    }

    /// `modelInfo(provider, model)`.
    pub async fn model_info(
        &self,
        key: &str,
        model: &str,
    ) -> Result<mcbench_providers::ModelFacts, String> {
        if key == "codex" {
            return Err(CODEX_DIRECT_REMOVED.into());
        }
        let config = self.config(key)?;
        match config.id {
            ProviderId::Cursor => Err(CURSOR_LEFT_OUT.into()),
            ProviderId::ClaudeCode => self
                .claude()?
                .model_info(model)
                .await
                .map_err(|e| e.message),
            ProviderId::Antigravity => self
                .antigravity()
                .model_info(model)
                .await
                .map_err(|e| e.message),
            _ => self
                .api
                .catalog
                .model_info(&self.api, &config, model)
                .await
                .map_err(|e| e.message),
        }
    }

    /// `harness.shutdownHarnesses()`: every CLI process ends.
    pub async fn shutdown(&self) {
        // A Codex run lives only within its turn, and the turns have ended.
        if let Some(claude) = self.cached_claude() {
            claude.shutdown().await;
        }
        self.api.catalog.stop();
    }

    /// `harness.destroy(id)`: a chat removed for good leaves no CLI process,
    /// session record or `harness/<id>` folder.
    pub async fn chat_removed(&self, id: &str) {
        if let Some(claude) = self.cached_claude()
            && let Err(error) = claude.destroy(id).await
        {
            eprintln!("[harness] {error}");
        }
        self.codex().destroy(id);
    }
}

// Resolve the program at sign-in time too, including after an in-app update.
#[async_trait::async_trait]
impl mcbench_providers::login::LoginPrograms for Providers {
    async fn login(
        &self,
        login: mcbench_providers::login::Login,
        method: Option<&str>,
        end: &tokio_util::sync::CancellationToken,
    ) -> Result<
        (
            mcbench_providers::login::Command,
            mcbench_providers::login::Release,
        ),
        String,
    > {
        self.logins().login(login, method, end).await
    }

    fn logout(&self, login: mcbench_providers::login::Login) -> mcbench_providers::login::Logout {
        self.logins().logout(login)
    }

    fn stored(&self, login: mcbench_providers::login::Login) -> Result<bool, String> {
        self.logins().stored(login)
    }
}

/// `PROVIDERS[id].runtime`'s `(binary, binaryEnv, homeEnv, home)`.
pub fn info_runtime(id: &str) -> (&'static str, &'static str, &'static str, &'static str) {
    info(id)
        .and_then(|info| info.runtime)
        .unwrap_or_else(|| panic!("{id} has no CLI runtime"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder unpacked as `rootfs::unpack` leaves it, with empty files.
    fn unpacked(root: &std::path::Path, sha256: &str) {
        let dir = root.join(format!(".rootfs-{sha256}"));
        for program in mcbench_sandbox::linux::rootfs::REQUIRED {
            let file = dir.join("rootfs").join(program);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "").unwrap();
        }
        std::fs::write(dir.join("pasta"), "").unwrap();
        std::fs::write(
            dir.join("image.json"),
            r#"{"env":["PATH=/usr/bin","LANG=C.UTF-8"]}"#,
        )
        .unwrap();
        std::fs::write(dir.join(".complete"), sha256).unwrap();
    }

    #[test]
    fn the_cli_box_is_refused_until_the_shell_is_unpacked_then_names_its_files() {
        let root = std::env::temp_dir().join(format!("mcbench-codex-box-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let agent = root.join("agent");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(&agent, "").unwrap();
        // SAFETY: no other test of this crate reads or sets this variable.
        unsafe { std::env::set_var(SANDBOX_AGENT_VAR, &agent) };
        let slot = RootfsSlot::default();
        let source = cli_box(root.clone(), Arc::clone(&slot), "Codex CLI");
        let not_yet =
            "The Codex CLI runs in the model's shell on Linux, which setup has not prepared yet";
        assert_eq!(source().unwrap_err(), not_yet);
        *slot.lock().unwrap() = ShellRootfs::Missing;
        assert_eq!(
            source().unwrap_err(),
            "The Codex CLI runs in the model's shell on Linux, and no root filesystem is named (MCBENCH_SANDBOX_ROOTFS and MCBENCH_SANDBOX_ROOTFS_SHA256)"
        );
        *slot.lock().unwrap() = ShellRootfs::File(root.join("r.tar.zst"), "ab12".into());
        assert_eq!(source().unwrap_err(), not_yet);
        unpacked(&root, "ab12");
        let files = source().unwrap();
        assert_eq!(files.rootfs, root.join(".rootfs-ab12").join("rootfs"));
        assert_eq!(files.image_env, ["PATH=/usr/bin", "LANG=C.UTF-8"]);
        assert_eq!(files.relay, agent);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A sandbox that is being made: its `prepare` (the VM's agent
    /// answering) waits until `booted` is true.
    #[cfg(unix)]
    struct Booting(watch::Receiver<bool>);

    #[cfg(unix)]
    #[async_trait::async_trait]
    impl Sandbox for Booting {
        async fn prepare(&self) -> Result<(), mcbench_sandbox::SandboxError> {
            let mut booted = self.0.clone();
            booted
                .wait_for(|b| *b)
                .await
                .expect("the test holds the sender");
            Ok(())
        }
        async fn exec(
            &self,
            _: &mcbench_sandbox::Workspace,
            _: &mcbench_sandbox::BashCommand,
            _: &tokio_util::sync::CancellationToken,
        ) -> Result<mcbench_sandbox::BashRun, mcbench_sandbox::SandboxError> {
            unreachable!("agy's box only waits for the sandbox")
        }
        async fn view_image(
            &self,
            _: &mcbench_sandbox::Workspace,
            _: &str,
        ) -> Result<Vec<u8>, mcbench_sandbox::SandboxError> {
            unreachable!("agy's box only waits for the sandbox")
        }
        async fn remove_work_files(
            &self,
            _: &mcbench_sandbox::Workspace,
            _: &[String],
        ) -> Result<(), mcbench_sandbox::SandboxError> {
            unreachable!("agy's box only waits for the sandbox")
        }
        async fn reset(&self, _: &str) {
            unreachable!("agy's box only waits for the sandbox")
        }
        async fn destroy(
            &self,
            _: &mcbench_sandbox::Workspace,
        ) -> Result<(), mcbench_sandbox::SandboxError> {
            unreachable!("agy's box only waits for the sandbox")
        }
        async fn shutdown(&self) {
            unreachable!("agy's box only waits for the sandbox")
        }
        fn network_access(&self) -> bool {
            unreachable!("agy's box only waits for the sandbox")
        }
        fn disable_network(&self) {
            unreachable!("agy's box only waits for the sandbox")
        }
    }

    /// The VM's socket in these tests.
    #[cfg(unix)]
    fn test_gateway() -> Option<PathBuf> {
        Some(PathBuf::from("/vm/gateway.sock"))
    }

    /// The Antigravity CLI's VM route of a data folder under `root`: its
    /// sign-ins, its configuration, the shell's slot and sandbox, and the
    /// file where the stand-in for the VM's stream program writes its
    /// arguments. The stand-in signs in as agy does (the profile's mark)
    /// and ends well.
    #[cfg(unix)]
    struct AgyVm {
        sign_ins: mcbench_providers::login::SignIns,
        config: AgyConfig,
        slot: RootfsSlot,
        sandbox: ShellSandbox,
        args: PathBuf,
    }

    #[cfg(unix)]
    fn agy_vm_route(root: &std::path::Path) -> AgyVm {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::remove_dir_all(root);
        let (data, tools) = (root.join("data"), root.join("tools"));
        let install = tools.join("agy-1.5.17");
        std::fs::create_dir_all(&install).unwrap();
        std::fs::write(install.join("antigravity"), "").unwrap();
        let args = root.join("stream-args");
        let stream = root.join("mcbench-lite");
        std::fs::write(
            &stream,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n: > '{}'\n",
                args.display(),
                data.join(antigravity::NAME)
                    .join(antigravity::SIGNED_IN)
                    .display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&stream, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        let file = data.join("settings.json");
        std::fs::write(&file, "{}").unwrap();
        let settings = Arc::new(SettingsFile::open(file).unwrap());
        let providers = Providers::new(
            data.clone(),
            settings,
            tools.clone(),
            stream.clone(),
            RootfsSlot::default(),
        );
        let (slot, sandbox) = (RootfsSlot::default(), Arc::new(watch::channel(None).0));
        let config = AgyConfig {
            data_dir: data.clone(),
            install,
            launch: Some(antigravity::Launch::Vm(agy_vm(
                &data,
                &tools,
                &stream,
                Arc::clone(&slot),
                Arc::clone(&sandbox),
                test_gateway,
            ))),
        };
        let mut logins = providers.logins();
        logins.antigravity = config.clone();
        AgyVm {
            sign_ins: mcbench_providers::login::SignIns::new(Arc::new(logins)),
            config,
            slot,
            sandbox,
            args,
        }
    }

    /// The sign-in's view once it has ended.
    #[cfg(unix)]
    async fn ended(
        sign_ins: &mcbench_providers::login::SignIns,
    ) -> mcbench_providers::login::SignInView {
        for _ in 0..3000 {
            let view = sign_ins.state(ProviderId::Antigravity).unwrap().unwrap();
            if !matches!(
                view.state,
                mcbench_providers::login::State::Starting
                    | mcbench_providers::login::State::Waiting
            ) {
                return view;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("the sign-in did not end")
    }

    // On macOS a sign-in and a turn started while setup's shell step still
    // fetches the files or boots the VM wait for the shell, as `bash` does,
    // and go on once its sandbox is made and its agent answers: the sign-in
    // runs the VM's stream of agy's box through the VM's socket, on the
    // root filesystem the shell step named, and ends signed in.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_agy_sign_in_and_turn_started_while_the_vm_is_made_go_on_once_it_answers() {
        let root = std::env::temp_dir().join(format!("mcbench-agy-vm-wait-{}", std::process::id()));
        let route = agy_vm_route(&root);
        let view = route.sign_ins.start(ProviderId::Antigravity, None).unwrap();
        assert_eq!(view.state, mcbench_providers::login::State::Starting);
        let Some(antigravity::Launch::Vm(vm)) = &route.config.launch else {
            unreachable!("the VM's route")
        };
        // A turn's launch waits on the same readiness first.
        let turn = tokio::spawn((vm.ready)());
        let still = || async {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            let view = route
                .sign_ins
                .state(ProviderId::Antigravity)
                .unwrap()
                .unwrap();
            assert_eq!(view.state, mcbench_providers::login::State::Starting);
            assert!(!turn.is_finished());
            assert!(!route.args.exists());
        };
        // The files are fetched: no sandbox yet.
        still().await;
        // The sandbox is made and its VM boots.
        *route.slot.lock().unwrap() = ShellRootfs::File(root.join("r.tar.zst"), "ab12".into());
        let (booted, booting) = watch::channel(false);
        route.sandbox.send_replace(Some(Arc::new(Booting(booting))));
        still().await;
        // The VM's agent answers.
        booted.send_replace(true);
        let view = ended(&route.sign_ins).await;
        assert_eq!(
            view.state,
            mcbench_providers::login::State::Done,
            "{view:?}"
        );
        let args = std::fs::read_to_string(&route.args).unwrap();
        let args: Vec<&str> = args.lines().collect();
        assert_eq!(
            args[..5],
            [
                "sandbox-agent",
                "vm-stream",
                "/vm/gateway.sock",
                "agy",
                "box"
            ]
        );
        assert!(
            args.contains(&"/var/mcbench/.rootfs-ab12/rootfs"),
            "{args:?}"
        );
        assert_eq!(
            turn.await.unwrap().unwrap(),
            (
                PathBuf::from("/vm/gateway.sock"),
                "/var/mcbench/.rootfs-ab12/rootfs".to_owned()
            )
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    // With no shell files (a build without the model's shell) an agy
    // sign-in started while setup runs fails, once the shell step has
    // found none, with the sentence a model's `bash` reads then.
    #[cfg(unix)]
    #[tokio::test]
    async fn with_no_shell_files_an_agy_sign_in_fails_with_the_shells_own_sentence() {
        let root = std::env::temp_dir().join(format!("mcbench-agy-vm-none-{}", std::process::id()));
        let route = agy_vm_route(&root);
        let view = route.sign_ins.start(ProviderId::Antigravity, None).unwrap();
        assert_eq!(view.state, mcbench_providers::login::State::Starting);
        let folder = root.join("data/sandbox");
        let sandbox = Arc::new(crate::shell::PlatformSandbox::new(
            folder.clone(),
            &root.join("mcbench-lite"),
            Arc::new(mcbench_sandbox::testing::TestBudget::new(folder, 1 << 30)),
        ));
        route
            .sandbox
            .send_replace(Some(Arc::clone(&sandbox) as Arc<dyn Sandbox>));
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(
            route
                .sign_ins
                .state(ProviderId::Antigravity)
                .unwrap()
                .unwrap()
                .state,
            mcbench_providers::login::State::Starting
        );
        let none = || {
            Err(mcbench_setup::StepError::Unavailable(
                mcbench_setup::shell::NOT_INCLUDED.into(),
            ))
        };
        crate::shell::write_rootfs(&route.slot, &none());
        assert!(sandbox.make(none()).is_err());
        let view = ended(&route.sign_ins).await;
        assert_eq!(view.state, mcbench_providers::login::State::Failed);
        let bash_reads = if cfg!(target_os = "macos") {
            format!(
                "{}: {}",
                mcbench_sandbox::macos::VM_UNAVAILABLE,
                mcbench_setup::shell::NOT_INCLUDED
            )
        } else {
            mcbench_setup::shell::NOT_INCLUDED.to_owned()
        };
        assert_eq!(view.error.as_deref(), Some(bash_reads.as_str()));
        assert!(!route.args.exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    // An Antigravity turn and its models go to the harness, not to the API
    // factory, which refuses every harness: unsigned it answers the sign-in
    // sentence, signed in and installed it is the harness itself. Linux only:
    // its pin and its box are Linux's until the macOS and WSL routes land.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_antigravity_cli_is_its_harness_once_signed_in() {
        let root = std::env::temp_dir().join(format!("mcbench-agy-route-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let data = root.join("data");
        let tools = root.join("tools");
        std::fs::create_dir_all(&data).unwrap();
        let file = data.join("settings.json");
        std::fs::write(&file, r#"{"providers":{"antigravity":{"enabled":true}}}"#).unwrap();
        let settings = Arc::new(SettingsFile::open(file).unwrap());
        let providers = Providers::new(
            data.clone(),
            settings,
            tools.clone(),
            root.join("mcbench-lite"),
            RootfsSlot::default(),
        );
        let refused = match providers.provider("antigravity") {
            Err(message) => message,
            Ok(_) => panic!("an Antigravity CLI that is not signed in was given a provider"),
        };
        assert_eq!(
            refused,
            "Antigravity CLI is not signed in: sign in to it in Settings"
        );
        let profile = providers.antigravity_config().profile();
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(profile.join(antigravity::SIGNED_IN), "").unwrap();
        let (_, program) = Providers::pin("agy").installed(&tools, &install::platform());
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        std::fs::write(&program, "").unwrap();
        let provider = providers.provider("antigravity").unwrap();
        assert_eq!(provider.id(), ProviderId::Antigravity);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
