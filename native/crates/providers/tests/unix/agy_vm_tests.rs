//! The Antigravity CLI in its box in the app's VM on macOS (`Launch::Vm`,
//! `mcbench_sandbox::vm_cli`): a VM booted for each test from the guest
//! base and the root filesystem (`MCBENCH_SANDBOX_GUEST`,
//! `MCBENCH_SANDBOX_GUEST_SHA256`, `MCBENCH_SANDBOX_ROOTFS`,
//! `MCBENCH_SANDBOX_ROOTFS_SHA256`, its sandbox folder
//! `MCBENCH_SANDBOX_SCRATCH`), sharing the test's data folder's `harness`,
//! its profile and the install's folder; the test binary signed with the
//! virtualization entitlement. They run with `--ignored` only
//! (`native/check.sh --macos-vm`, the macOS VM step).
//!
//! The fake agy's events, permission answers and tool steps, stop, resume
//! and sign-in (`agy_tests` on [`On::Vm`]); a turn that probes the box (the
//! tool bridge, the allow-list proxy, the mounts, the variables);
//! `codex_proc`'s /proc check in the box; and the real agy 1.5.17 for Linux
//! arm64 (`MCBENCH_AGY_PACKAGE`, installed through its pin) started in its
//! box with no sign-in.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mcbench_providers::harness::antigravity::{self, AgyCli, AgyConfig, FAILED, Launch, VmBox};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::agy_tests::{On, Rig};
use super::agy_vm_tests;
use super::{Deltas, Req, Test, as_json, scratch, tests, until};

pub fn all() -> Vec<Test> {
    tests![
        agy_vm_tests::a_turn_in_the_vm_streams_its_events_and_reaches_mcbenchs_tools,
        agy_vm_tests::in_the_vm_a_step_outside_mcbenchs_tools_is_denied_or_ends_the_turn,
        agy_vm_tests::in_the_vm_a_stopped_turn_cancels_agys_session_and_its_process_ends,
        agy_vm_tests::in_the_vm_a_follow_up_turn_loads_the_chats_session,
        agy_vm_tests::in_the_vm_the_sign_in_takes_only_its_code_and_signs_out_by_emptying_the_profile,
        agy_vm_tests::an_agy_turn_in_its_vm_box_reaches_mcbenchs_tools_and_only_the_allowed_hosts,
        agy_vm_tests::a_command_in_agys_vm_box_reaches_nothing_of_agy_or_the_app_through_proc,
        agy_vm_tests::in_the_vm_the_profiles_skills_are_in_a_chats_box_and_never_in_a_rounds,
        agy_vm_tests::the_real_agy_starts_in_its_vm_box_undumpable_answers_initialize_and_needs_a_sign_in,
    ]
}

fn var(key: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| panic!("{key} is needed"))
}

/// A VM booted for one test, sharing `data`'s `harness` and profile and
/// the tools folder `tools`.
pub struct Vm {
    _vm: Machine,
    gateway: PathBuf,
    harness: PathBuf,
    tools: PathBuf,
}

#[cfg(target_os = "macos")]
type Machine = mcbench_sandbox::macos::VirtualMachine;
#[cfg(not(target_os = "macos"))]
type Machine = ();

/// The VM, its shell prepared (the root filesystem unpacked on its disk).
#[cfg(target_os = "macos")]
async fn machine(data: &Path, tools: &Path) -> Machine {
    use mcbench_sandbox::Sandbox;
    let root = PathBuf::from(var("MCBENCH_SANDBOX_SCRATCH"));
    std::fs::create_dir_all(&root).unwrap();
    let vm = mcbench_sandbox::macos::VirtualMachine::start(mcbench_sandbox::Config {
        root: root.clone(),
        rootfs: (
            var("MCBENCH_SANDBOX_ROOTFS").into(),
            var("MCBENCH_SANDBOX_ROOTFS_SHA256"),
        ),
        helper: Vec::new(),
        budget: Arc::new(mcbench_sandbox::testing::TestBudget::new(root, 1 << 30)),
        guest: mcbench_sandbox::GuestBase {
            asset: var("MCBENCH_SANDBOX_GUEST").into(),
            sha256: var("MCBENCH_SANDBOX_GUEST_SHA256"),
        },
        cli: mcbench_sandbox::macos::CliFolders {
            harness: data.join("harness"),
            profile: data.join(antigravity::NAME),
            tools: tools.to_path_buf(),
        },
    });
    vm.prepare().await.unwrap();
    vm
}

/// The VM is macOS's.
#[cfg(not(target_os = "macos"))]
async fn machine(_: &Path, _: &Path) -> Machine {
    panic!("the Antigravity CLI's VM is macOS's")
}

/// This process's VM's socket.
#[cfg(target_os = "macos")]
fn gateway() -> PathBuf {
    mcbench_sandbox::macos::gateway().expect("the VM's agent answered: its socket")
}

/// The VM is macOS's.
#[cfg(not(target_os = "macos"))]
fn gateway() -> PathBuf {
    panic!("the Antigravity CLI's VM is macOS's")
}

impl Vm {
    /// Boots it and prepares its shell.
    pub async fn boot(data: &Path, tools: &Path) -> Vm {
        let vm = machine(data, tools).await;
        Vm {
            _vm: vm,
            gateway: gateway(),
            harness: data.join("harness"),
            tools: tools.to_path_buf(),
        }
    }

    /// The launch a turn of the app has: this test binary's
    /// `sandbox-agent vm-stream` as the stream's program.
    pub fn launch(&self) -> Launch {
        let gateway = self.gateway.clone();
        let rootfs = mcbench_sandbox::vm_cli::rootfs(&var("MCBENCH_SANDBOX_ROOTFS_SHA256"));
        Launch::Vm(VmBox {
            helper: vec![
                std::env::current_exe().unwrap().into_os_string(),
                OsString::from("sandbox-agent"),
            ],
            harness: self.harness.clone(),
            tools: self.tools.clone(),
            ready: Arc::new(move || {
                Box::pin(std::future::ready(Ok((gateway.clone(), rootfs.clone()))))
            }),
        })
    }
}

pub async fn a_turn_in_the_vm_streams_its_events_and_reaches_mcbenchs_tools() {
    super::agy_tests::turn(On::Vm).await
}

pub async fn in_the_vm_a_step_outside_mcbenchs_tools_is_denied_or_ends_the_turn() {
    super::agy_tests::outside(On::Vm).await
}

pub async fn in_the_vm_a_stopped_turn_cancels_agys_session_and_its_process_ends() {
    super::agy_tests::stop(On::Vm).await
}

pub async fn in_the_vm_a_follow_up_turn_loads_the_chats_session() {
    super::agy_tests::resume(On::Vm).await
}

pub async fn in_the_vm_the_sign_in_takes_only_its_code_and_signs_out_by_emptying_the_profile() {
    super::agy_tests::sign_in(On::Vm).await
}

/// `agy_box_tests`' turn in the VM: the fake's tool call crosses the
/// static agent's bridge and the run's bridge stream to the app's; the
/// proxy in the VM admits the model API and Google's token endpoint and
/// nothing else, and logs each to the chat's folder; there is no other
/// route out; agy runs at `/opt/agy` in `/workspace` with the profile as
/// `HOME`, its temporary folder on disk, no update check, no D-Bus, and the
/// run's config files read-only over the profile's. The run's folders on
/// the Mac go with the run.
/// The profile's skills (here `.gemini/config/skills/castle`) are in a
/// chat's box in the VM and not in a Bench round's, whose box binds an
/// empty folder over each of the profile's skill folders, as on Linux
/// (`agy_box_tests::the_profiles_skills_are_in_a_chats_box_and_never_in_a_rounds`).
pub async fn in_the_vm_the_profiles_skills_are_in_a_chats_box_and_never_in_a_rounds() {
    let dir = scratch("agy-vm-skills");
    let look =
        "ls /agy-home/.gemini/config/skills; cat /agy-home/.gemini/config/skills/castle/SKILL.md";
    let spawn = json!({ "turns": [[{ "command": ["sh", "-c", look] }]] });
    let rig = Rig::new(On::Vm, &dir, &json!({ "spawns": [spawn.clone(), spawn] })).await;
    let skill = rig.data.join("antigravity/.gemini/config/skills/castle");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: castle\ndescription: Builds a castle.\n---\n",
    )
    .unwrap();
    let provider = rig.agy();
    let look_as = |chat: bool| {
        let mut req = Req::new(json!([{ "role": "user", "content": "Look." }]));
        req.chat = chat;
        let provider = &provider;
        async move {
            as_json(
                &super::agy_tests::complete_agy(
                    provider,
                    &req.build(),
                    &Deltas::default(),
                    &CancellationToken::new(),
                )
                .await
                .unwrap_or_else(|e| panic!("{}", e.message)),
            )["content"]
                .as_str()
                .unwrap()
                .to_owned()
        }
    };
    let chat = look_as(true).await;
    println!("  a chat's box in the VM:\n{chat}");
    assert!(
        chat.lines().any(|l| l == "castle") && chat.contains("name: castle"),
        "{chat}"
    );
    let round = look_as(false).await;
    println!("  a round's box in the VM:\n{round}");
    assert!(
        !round.lines().any(|l| l == "castle") && !round.contains("name: castle"),
        "{round}"
    );
    assert!(
        skill.join("SKILL.md").is_file(),
        "the round touched the profile's skill"
    );
}

pub async fn an_agy_turn_in_its_vm_box_reaches_mcbenchs_tools_and_only_the_allowed_hosts() {
    let dir = scratch("agy-vm-box");
    let steps = json!([
        { "call": { "name": "build", "arguments": { "summary": "s" } }, "as": "r1" },
        { "reply": "r1", "prefix": "Built: " },
        { "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "\n" } } },
        { "probe": ["daily-cloudcode-pa.googleapis.com", "oauth2.googleapis.com", "accounts.google.com", "example.com"] },
        { "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "\n" } } },
        { "mounts": true },
    ]);
    let rig = Rig::new(On::Vm, &dir, &json!({ "spawns": [{ "turns": [steps] }] })).await;
    let provider = rig.agy();
    let mut req = Req::new(json!([{ "role": "user", "content": "Build a hut." }]));
    req.conversation = Some(("c1".to_owned(), None));
    let cancel = CancellationToken::new();
    let first = as_json(
        &super::agy_tests::complete_agy(&provider, &req.build(), &Deltas::default(), &cancel)
            .await
            .unwrap_or_else(|e| panic!("{}", e.message)),
    );
    assert_eq!(first["tool_calls"][0]["function"]["name"], "build");
    let mut messages = req.messages.as_array().unwrap().clone();
    messages.push(json!({ "role": "assistant", "content": "", "tool_calls": first["tool_calls"] }));
    messages.push(json!({ "role": "tool", "tool_call_id": first["tool_calls"][0]["id"], "content": "built in the box" }));
    let next = Req {
        messages: Value::Array(messages),
        ..req
    };
    let last = as_json(
        &super::agy_tests::complete_agy(&provider, &next.build(), &Deltas::default(), &cancel)
            .await
            .unwrap_or_else(|e| panic!("{}", e.message)),
    );
    let text = last["content"].as_str().unwrap().to_owned();
    println!("  inside the box:\n{text}");
    let lines: Vec<&str> = text.lines().filter(|l| !l.is_empty()).collect();
    assert_eq!(
        lines[0], "Built: built in the box",
        "the tool's answer crossed the bridge"
    );
    assert_eq!(
        lines[1..7],
        [
            "daily-cloudcode-pa.googleapis.com HTTP/1.1 200 Connection Established",
            "oauth2.googleapis.com HTTP/1.1 200 Connection Established",
            "accounts.google.com HTTP/1.1 403 Forbidden",
            "example.com HTTP/1.1 403 Forbidden",
            "direct 1.1.1.1 refused",
            "direct example.com refused",
        ]
    );
    let mounts: Vec<&str> = lines
        .iter()
        .filter_map(|l| l.strip_prefix("mount "))
        .collect();
    for point in [
        "/opt/agy",
        "/agy-home",
        "/agy-home/.gemini/config/mcp_config.json",
        "/agy-home/.gemini/config/hooks.json",
        "/agy-home/.gemini/config/mcbench-pre-tool-use.py",
        "/workspace",
        "/agy-tmp",
        "/run/mcbench",
        "/run/mcbench-relay",
    ] {
        assert!(mounts.contains(&point), "{point} in {mounts:?}");
    }
    for name in ["mcp_config.json", "hooks.json", "mcbench-pre-tool-use.py"] {
        assert!(
            lines.contains(&format!("config {name} Read-only file system").as_str()),
            "{name} is read-only in the box"
        );
    }
    let chat = mcbench_providers::harness::conversation_dir(&rig.data, "c1");
    let log = std::fs::read_to_string(chat.join("egress.ndjson")).unwrap();
    let targets: Vec<(String, bool)> = log
        .lines()
        .map(|l| {
            let v: Value = serde_json::from_str(l).unwrap();
            (
                v["target"].as_str().unwrap().to_owned(),
                v["allowed"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        targets,
        [
            ("daily-cloudcode-pa.googleapis.com:443".to_owned(), true),
            ("oauth2.googleapis.com:443".to_owned(), true),
            ("accounts.google.com:443".to_owned(), false),
            ("example.com:443".to_owned(), false),
        ]
    );
    let start = rig.fake.last_start();
    assert_eq!(start["cwd"], "/workspace");
    assert_eq!(
        start["argv"],
        json!(antigravity::acp_args("/agy-home/.gemini", false))
    );
    let env = &start["env"];
    assert_eq!(env["HOME"], "/agy-home");
    assert_eq!(env["TMPDIR"], "/agy-tmp");
    assert_eq!(env["AGY_CLI_DISABLE_AUTO_UPDATE"], "true");
    assert_eq!(env["HTTPS_PROXY"], "http://127.0.0.1:3128");
    for absent in [
        "DBUS_SESSION_BUS_ADDRESS",
        "XDG_RUNTIME_DIR",
        "SSH_CONNECTION",
        "GEMINI_HOME",
        "DISPLAY",
    ] {
        assert!(env.get(absent).is_none(), "{absent} in the box");
    }
    let mcp: Value =
        serde_json::from_str(start["config"]["mcp_config.json"].as_str().unwrap()).unwrap();
    assert_eq!(
        mcp["mcpServers"]["mcbench"]["command"],
        "/run/mcbench-relay"
    );
    assert_eq!(
        mcp["mcpServers"]["mcbench"]["args"],
        json!(["tool-bridge", "/run/mcbench/mcp.sock"])
    );
    // The run's temporary folder and its config files' copy go with it.
    until("the run ended", || provider.live_sessions() == 0).await;
    until("the run's folders went", || {
        !std::fs::read_dir(&chat).unwrap().flatten().any(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.starts_with("tmp-") || name.starts_with("config-")
        })
    })
    .await;
}

/// `codex_proc`'s check in agy's box in the VM: nothing of agy's (the fake,
/// undumpable as the execute-only copy makes the real one), the relay's or
/// the bridge's opens through /proc, and nothing a command writes there
/// reaches the app; 64 MiB with no line end on agy's stdout reaches
/// nothing.
pub async fn a_command_in_agys_vm_box_reaches_nothing_of_agy_or_the_app_through_proc() {
    let dir = scratch("agy-vm-proc");
    let rig = Rig::new(On::Vm, &dir, &crate::codex_proc::agy_script()).await;
    let provider = rig.agy();
    let mut req = Req::new(json!([{ "role": "user", "content": "Look around." }]));
    req.conversation = Some(("c1".to_owned(), None));
    let cancel = CancellationToken::new();
    let turn = || async {
        super::agy_tests::complete_agy(&provider, &req.build(), &Deltas::default(), &cancel)
            .await
            .map(|m| {
                as_json(&m)["content"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned()
            })
            .map_err(|e| e.message)
    };
    let first = turn().await;
    until("the first run ended", || provider.live_sessions() == 0).await;
    let before = peak_kib();
    let second = turn().await;
    let after = peak_kib();
    crate::codex_proc::check(&first, &second, Some((before, after)));
}

#[cfg(target_os = "macos")]
fn peak_kib() -> u64 {
    crate::codex_proc::peak_kib()
}

#[cfg(not(target_os = "macos"))]
fn peak_kib() -> u64 {
    panic!("the Antigravity CLI's VM is macOS's")
}

/// The box's command for the real agy: agy itself on the box's stdin and
/// stdout, and, once it runs, the owner of its `/proc/<pid>/fd` and what
/// listing that folder answers, on stderr, as a command in the box reads
/// them (a process that is not dumpable has its /proc files owned by root
/// outside the box's user namespace, the overflow user 65534 inside it).
const WATCH: &str = r#"exec 3<&0
"$@" <&3 3<&- &
agy=$!
exec 3<&-
while [ "$(cat /proc/$agy/comm 2>/dev/null)" != antigravity ]; do sleep 0.1; done
echo "fd-owner $(stat -c %u /proc/$agy/fd)" >&2
echo "fd-list $(ls /proc/$agy/fd 2>&1 >/dev/null)" >&2
wait $agy"#;

/// The real agy 1.5.17 for Linux arm64, installed through its pin from the
/// package `MCBENCH_AGY_PACKAGE` names (served locally, checked by its
/// sha512 and sha256; on the Mac its modes kept), started in its box in the
/// VM as a turn starts it (the VM's copy of the install execute-only), with
/// no sign-in: it answers `initialize` as 1.5.17 (taking an appended system
/// prompt), is not dumpable as a command in its box sees it, refuses
/// `session/new` with -32000 "Authentication required", and exits when its
/// stdin ends; the provider's model list fails with that answer. Its log
/// says where it keeps secrets in the box.
pub async fn the_real_agy_starts_in_its_vm_box_undumpable_answers_initialize_and_needs_a_sign_in() {
    use mcbench_providers::harness::install;
    use mcbench_sandbox::vm_cli;
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let dir = scratch("agy-vm-real");
    let mut pin = install::pins()
        .into_iter()
        .find(|p| p.name == "agy")
        .unwrap();
    for (_, asset) in &mut pin.platforms {
        asset.url = super::box_tests::serve_once(var("MCBENCH_AGY_PACKAGE").into());
    }
    let program = install::install(&pin, &dir.join("tools"), "linux-arm64", &|_| {})
        .await
        .unwrap();
    let mode = std::fs::metadata(&program).unwrap().permissions().mode() & 0o7777;
    println!("  installed on the Mac with mode {mode:o}");
    assert_ne!(mode, 0o111, "on the Mac the install keeps its modes");
    let install_folder = program.parent().unwrap().to_path_buf();
    let data = dir.join("data");
    let vm = Vm::boot(&data, &dir.join("tools")).await;
    let config = AgyConfig {
        data_dir: data.clone(),
        install: install_folder.clone(),
        launch: Some(vm.launch()),
    };
    // The box as a turn has it, driven by hand to read agy's state.
    let profile = config.profile();
    let run_dir = data.join("harness/real-run");
    for sub in ["config", "workspace", "tmp"] {
        std::fs::create_dir_all(run_dir.join(sub)).unwrap();
    }
    let gemini_config = profile.join(".gemini/config");
    std::fs::create_dir_all(&gemini_config).unwrap();
    for name in mcbench_sandbox::proxy::AGY_CONFIG_FILES {
        std::fs::write(gemini_config.join(name), "").unwrap();
    }
    std::fs::write(
        run_dir.join("config/mcp_config.json"),
        "{\"mcpServers\": {}}",
    )
    .unwrap();
    std::fs::write(run_dir.join("config/hooks.json"), antigravity::hooks_json()).unwrap();
    std::fs::write(
        run_dir.join("config/mcbench-pre-tool-use.py"),
        antigravity::pre_tool_use(&[]),
    )
    .unwrap();
    let mut command: Vec<String> = ["/bin/sh", "-c", WATCH, "sh", antigravity::PROGRAM]
        .map(String::from)
        .into();
    command.extend(antigravity::acp_args(antigravity::GEMINI_DIR, false));
    let in_harness = |sub: &str| PathBuf::from(format!("{}/real-run/{sub}", vm_cli::HARNESS));
    let run = "mcb-real01";
    let spec = mcbench_sandbox::proxy::AgyRun {
        rootfs: vm_cli::rootfs(&var("MCBENCH_SANDBOX_ROOTFS_SHA256")).into(),
        image_env: Vec::new(),
        relay: vm_cli::AGENT.into(),
        install: format!("{}/agy-1.5.17", vm_cli::TOOLS).into(),
        profile: vm_cli::PROFILE.into(),
        config: in_harness("config"),
        workspace: in_harness("workspace"),
        tmp: in_harness("tmp"),
        sock_dir: vm_cli::sock_dir(run).into(),
        allowed_hosts: Vec::new(),
        proxy_log: in_harness("egress.ndjson"),
        command,
        no_person_skills: None,
    };
    let mut args: Vec<String> = [
        "sandbox-agent",
        "vm-stream",
        &vm.gateway.to_string_lossy(),
        "agy",
        "box",
        run,
        &spec.proxy_log.to_string_lossy(),
        "",
        "--",
    ]
    .map(String::from)
    .into();
    args.extend(mcbench_sandbox::proxy::agy_box_args(
        &spec,
        mcbench_sandbox::macos::GUEST_USER,
    ));
    let mut child = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args(&args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = tokio::io::BufReader::new(child.stdout.take().unwrap()).lines();
    let mut said = tokio::io::BufReader::new(child.stderr.take().unwrap()).lines();
    let initialize = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": 1, "clientCapabilities": { "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false },
        "clientInfo": { "name": "mcbench-lite", "version": "test" } } });
    stdin
        .write_all(format!("{initialize}\n").as_bytes())
        .await
        .unwrap();
    let answer: Value = serde_json::from_str(
        &tokio::time::timeout(std::time::Duration::from_secs(180), lines.next_line())
            .await
            .expect("agy answers initialize")
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    println!("  initialize: {answer}");
    assert_eq!(answer["result"]["agentInfo"]["version"], "1.5.17");
    assert_eq!(
        answer["result"]["agentCapabilities"]["_meta"]["antigravity"]["systemPrompt"]["append"],
        true
    );
    let mut watched = Vec::new();
    while watched.len() < 2 {
        let line = tokio::time::timeout(std::time::Duration::from_secs(60), said.next_line())
            .await
            .expect("the box's watch says what it read")
            .unwrap()
            .expect("a line of the box's stderr");
        println!("  the box's stderr: {line}");
        if line.starts_with("fd-owner ") || line.starts_with("fd-list ") {
            watched.push(line);
        }
    }
    assert_eq!(
        watched[0], "fd-owner 65534",
        "agy's /proc/<pid>/fd is root's outside the box: agy is not dumpable"
    );
    assert!(
        watched[1].contains("Permission denied"),
        "a command in the box cannot list agy's descriptors: {}",
        watched[1]
    );
    let new = json!({ "jsonrpc": "2.0", "id": 2, "method": "session/new", "params": { "cwd": "/workspace", "mcpServers": [] } });
    stdin
        .write_all(format!("{new}\n").as_bytes())
        .await
        .unwrap();
    let answer: Value = loop {
        let line = tokio::time::timeout(std::time::Duration::from_secs(120), lines.next_line())
            .await
            .expect("agy answers session/new")
            .unwrap()
            .unwrap();
        let message: Value = serde_json::from_str(&line).unwrap();
        if message["id"] == 2 {
            break message;
        }
    };
    println!("  session/new: {answer}");
    assert_eq!(
        answer["error"],
        json!({ "code": -32000, "message": "Authentication required" })
    );
    drop(stdin);
    let status = tokio::time::timeout(std::time::Duration::from_secs(60), child.wait())
        .await
        .expect("agy ends with its stdin")
        .unwrap();
    println!("  agy exited: {status}");
    assert!(status.success(), "{status}");
    let tmp = walk(&run_dir.join("tmp"));
    println!("  its temporary folder holds {tmp} bytes");
    let log_dir = profile.join(".gemini/antigravity-acp/log");
    for entry in std::fs::read_dir(&log_dir).unwrap().flatten() {
        let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
        for line in text.lines().filter(|l| {
            l.contains("secret storage") || l.contains("keyring") || l.contains("Auth mode")
        }) {
            println!("  agy's log: {line}");
        }
    }
    // The provider's model list, through the same box.
    let provider = AgyCli::new(config);
    assert_eq!(
        provider.list_models().await.unwrap_err(),
        format!("{FAILED}Authentication required")
    );
}

/// The bytes of the files under `dir`.
fn walk(dir: &Path) -> u64 {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| match e.file_type() {
                    Ok(t) if t.is_dir() => walk(&e.path()),
                    _ => e.metadata().map(|m| m.len()).unwrap_or(0),
                })
                .sum()
        })
        .unwrap_or(0)
}
