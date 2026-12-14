//! The Antigravity CLI in its real box on Linux (`Launch::Sandboxed`):
//! bubblewrap on the sandbox's root filesystem, the relay as pid 1, the
//! tool bridge the static agent, the allow-list proxy its only network.
//! The fake agy (`fakes/fake_agy.py`) runs a turn there and probes the box,
//! the `/proc` check of `codex_proc` runs against it, and the real agy 1.5.17
//! (installed from `MCBENCH_AGY_PACKAGE` through its pin, execute-only)
//! starts there with no sign-in. Needs the sandbox's files
//! (`MCBENCH_SANDBOX_ROOTFS`, `MCBENCH_SANDBOX_ROOTFS_SHA256`,
//! `MCBENCH_SANDBOX_AGENT_STATIC`); without `MCBENCH_SANDBOX_ROOTFS` each is
//! skipped, saying so, and the real agy's also without
//! `MCBENCH_AGY_PACKAGE`.

#[cfg(target_os = "linux")]
use mcbench_providers::harness::antigravity::{AgyCli, AgyConfig, Launch};
#[cfg(target_os = "linux")]
use mcbench_providers::harness::codex_cli::SandboxFiles;
#[cfg(target_os = "linux")]
use serde_json::{Value, json};
#[cfg(target_os = "linux")]
use tokio_util::sync::CancellationToken;

use super::agy_box_tests;
#[cfg(target_os = "linux")]
use super::{Deltas, Fake, Req, as_json, scratch};
use super::{Test, tests};

pub fn all() -> Vec<Test> {
    tests![
        agy_box_tests::an_agy_turn_in_its_box_reaches_mcbenchs_tools_and_only_the_allowed_hosts,
        agy_box_tests::the_profiles_skills_are_in_a_chats_box_and_never_in_a_rounds,
        agy_box_tests::a_command_in_agys_box_reaches_nothing_of_agy_or_the_app_through_proc,
        agy_box_tests::a_workers_command_in_agys_box_reaches_nothing_of_agy_or_the_app_through_proc,
        agy_box_tests::the_real_agy_starts_in_its_box_undumpable_answers_initialize_and_needs_a_sign_in,
    ]
}

const SKIPPED: &str = "  skipped: needs Linux and MCBENCH_SANDBOX_ROOTFS, MCBENCH_SANDBOX_ROOTFS_SHA256, MCBENCH_SANDBOX_AGENT_STATIC";

#[cfg(target_os = "linux")]
fn var(key: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| panic!("{key} is needed"))
}

/// The box's files, the root filesystem unpacked into `dir`.
#[cfg(target_os = "linux")]
fn files(dir: &std::path::Path) -> SandboxFiles {
    let unpacked = mcbench_sandbox::linux::rootfs::unpack(
        std::path::Path::new(&var("MCBENCH_SANDBOX_ROOTFS")),
        &var("MCBENCH_SANDBOX_ROOTFS_SHA256"),
        &dir.join("rootfs"),
    )
    .unwrap();
    SandboxFiles {
        rootfs: unpacked.rootfs,
        image_env: unpacked.image.env,
        relay: var("MCBENCH_SANDBOX_AGENT_STATIC").into(),
    }
}

#[cfg(target_os = "linux")]
fn boxed(data: &std::path::Path, install: &std::path::Path, files: SandboxFiles) -> AgyConfig {
    AgyConfig {
        data_dir: data.to_path_buf(),
        install: install.to_path_buf(),
        launch: Some(Launch::Sandboxed(std::sync::Arc::new(move || {
            Ok(files.clone())
        }))),
    }
}

/// A turn of the fake agy in its box: its tool call crosses the static
/// agent's bridge; the proxy admits the model API and Google's token
/// endpoint and nothing else, and logs each; there is no other route out;
/// agy runs at `/opt/agy` in `/workspace` with the profile as `HOME`, its
/// temporary folder on disk, no update check, no D-Bus, and the run's config
/// files read-only over the profile's.
pub async fn an_agy_turn_in_its_box_reaches_mcbenchs_tools_and_only_the_allowed_hosts() {
    #[cfg(target_os = "linux")]
    if std::env::var_os("MCBENCH_SANDBOX_ROOTFS").is_some() {
        in_its_box().await;
        return;
    }
    println!("{SKIPPED}");
}

#[cfg(target_os = "linux")]
async fn in_its_box() {
    let dir = scratch("agy-box");
    let files = files(&dir);
    let steps = json!([
        { "call": { "name": "build", "arguments": { "summary": "s" } }, "as": "r1" },
        { "reply": "r1", "prefix": "Built: " },
        { "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "\n" } } },
        { "probe": ["daily-cloudcode-pa.googleapis.com", "oauth2.googleapis.com", "accounts.google.com", "example.com"] },
        { "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "\n" } } },
        { "mounts": true },
    ]);
    let fake = Fake::agy(
        &dir.join("install"),
        &json!({ "spawns": [{ "turns": [steps] }] }),
    );
    let data = dir.join("data");
    let provider = AgyCli::new(boxed(&data, &dir.join("install/bin"), files));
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
    let chat = mcbench_providers::harness::conversation_dir(&data, "c1");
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
    let start = fake.records_in(&data.join("antigravity/fake-record"));
    assert_eq!(start["cwd"], "/workspace");
    assert_eq!(
        start["argv"],
        json!(mcbench_providers::harness::antigravity::acp_args(
            "/agy-home/.gemini",
            false
        ))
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
    // The run's temporary folder is gone with the run.
    super::until("the run ended", || provider.live_sessions() == 0).await;
    super::until("the run's temporary folder went", || {
        !std::fs::read_dir(&chat)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with("tmp-"))
    })
    .await;
}

/// The profile's skills (here `.gemini/config/skills/castle`) are in a
/// chat's box and not in a Bench round's, whose box binds an empty folder
/// over each of the profile's skill folders (the owner's rule for rounds:
/// pinned built-ins only).
pub async fn the_profiles_skills_are_in_a_chats_box_and_never_in_a_rounds() {
    #[cfg(target_os = "linux")]
    if std::env::var_os("MCBENCH_SANDBOX_ROOTFS").is_some() {
        profile_skills().await;
        return;
    }
    println!("{SKIPPED}");
}

#[cfg(target_os = "linux")]
async fn profile_skills() {
    let dir = scratch("agy-box-skills");
    let files = files(&dir);
    let look =
        "ls /agy-home/.gemini/config/skills; cat /agy-home/.gemini/config/skills/castle/SKILL.md";
    let spawn = json!({ "turns": [[{ "command": ["sh", "-c", look] }]] });
    Fake::agy(
        &dir.join("install"),
        &json!({ "spawns": [spawn.clone(), spawn] }),
    );
    let data = dir.join("data");
    let skill = data.join("antigravity/.gemini/config/skills/castle");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: castle\ndescription: Builds a castle.\n---\n",
    )
    .unwrap();
    let provider = AgyCli::new(boxed(&data, &dir.join("install/bin"), files));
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
    println!("  a chat's box:\n{chat}");
    assert!(
        chat.lines().any(|l| l == "castle") && chat.contains("name: castle"),
        "{chat}"
    );
    let round = look_as(false).await;
    println!("  a round's box:\n{round}");
    assert!(
        !round.lines().any(|l| l == "castle") && !round.contains("name: castle"),
        "{round}"
    );
    assert!(
        skill.join("SKILL.md").is_file(),
        "the round touched the profile's skill"
    );
}

/// `codex_proc`'s check in agy's box: nothing of agy's (the fake, made
/// undumpable as the execute-only install makes the real one), the relay's
/// or the bridge's opens through /proc, and nothing a command writes there
/// reaches the app; 64 MiB with no line end on agy's stdout reaches nothing.
pub async fn a_command_in_agys_box_reaches_nothing_of_agy_or_the_app_through_proc() {
    #[cfg(target_os = "linux")]
    if std::env::var_os("MCBENCH_SANDBOX_ROOTFS").is_some() {
        through_proc().await;
        return;
    }
    println!("{SKIPPED}");
}

/// The same check for a command a worker of agy's orchestrators runs (a
/// child of agy's, not dumpable): forging an event on agy's stdout, the
/// flood, and opening the app's pipes through /proc are all refused.
pub async fn a_workers_command_in_agys_box_reaches_nothing_of_agy_or_the_app_through_proc() {
    #[cfg(target_os = "linux")]
    if std::env::var_os("MCBENCH_SANDBOX_ROOTFS").is_some() {
        through_proc_of(
            "agy-box-worker-proc",
            crate::codex_proc::agy_worker_script(),
        )
        .await;
        return;
    }
    println!("{SKIPPED}");
}

#[cfg(target_os = "linux")]
async fn through_proc() {
    through_proc_of("agy-box-proc", crate::codex_proc::agy_script()).await;
}

#[cfg(target_os = "linux")]
async fn through_proc_of(name: &str, script: Value) {
    let dir = scratch(name);
    let files = files(&dir);
    Fake::agy(&dir.join("install"), &script);
    let provider = AgyCli::new(boxed(&dir.join("data"), &dir.join("install/bin"), files));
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
    super::until("the first run ended", || provider.live_sessions() == 0).await;
    let before = crate::codex_proc::peak_kib();
    let second = turn().await;
    let after = crate::codex_proc::peak_kib();
    crate::codex_proc::check(&first, &second, Some((before, after)));
}

/// The real agy 1.5.17, installed through its pin from the package
/// `MCBENCH_AGY_PACKAGE` names (served locally, checked by its sha512 and
/// sha256), execute-only, started in its box as a turn starts it, with no
/// sign-in: it answers `initialize` as 1.5.17 (taking an appended system
/// prompt), is not dumpable (its `/proc/<pid>/fd` is root's), refuses
/// `session/new` with -32000 "Authentication required", and exits when its
/// stdin ends; the provider's model list fails with that answer. Its log
/// says where it keeps secrets in the box.
pub async fn the_real_agy_starts_in_its_box_undumpable_answers_initialize_and_needs_a_sign_in() {
    #[cfg(target_os = "linux")]
    if std::env::var_os("MCBENCH_SANDBOX_ROOTFS").is_some()
        && std::env::var_os("MCBENCH_AGY_PACKAGE").is_some()
    {
        real_agy().await;
        return;
    }
    println!("{SKIPPED}, MCBENCH_AGY_PACKAGE");
}

/// The pids under `pid`, depth first.
#[cfg(target_os = "linux")]
fn tree(pid: u32) -> Vec<u32> {
    let mut out = vec![pid];
    let children =
        std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).unwrap_or_default();
    for child in children.split_whitespace() {
        out.extend(tree(child.parse().unwrap()));
    }
    out
}

#[cfg(target_os = "linux")]
async fn real_agy() {
    use mcbench_providers::harness::antigravity::{self, FAILED};
    use mcbench_providers::harness::install;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let dir = scratch("agy-real");
    let files = files(&dir);
    let mut pin = install::pins()
        .into_iter()
        .find(|p| p.name == "agy")
        .unwrap();
    for (_, asset) in &mut pin.platforms {
        asset.url = super::box_tests::serve_once(var("MCBENCH_AGY_PACKAGE").into());
    }
    let program = install::install(&pin, &dir.join("tools"), "linux-x64", &|_| {})
        .await
        .unwrap();
    let mode = std::fs::metadata(&program).unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode, 0o111, "installed execute-only");
    let install_folder = program.parent().unwrap().to_path_buf();
    let data = dir.join("data");
    let config = boxed(&data, &install_folder, files.clone());
    // The box as a turn has it, driven by hand to read agy's state.
    let profile = config.profile();
    let run_dir = dir.join("run");
    for sub in ["config", "workspace", "tmp", "sock"] {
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
    let mut command = vec![antigravity::PROGRAM.to_owned()];
    command.extend(antigravity::acp_args(antigravity::GEMINI_DIR, false));
    let run = mcbench_sandbox::proxy::agy_command(&mcbench_sandbox::proxy::AgyRun {
        rootfs: files.rootfs.clone(),
        image_env: files.image_env.clone(),
        relay: files.relay.clone(),
        install: install_folder.clone(),
        profile: profile.clone(),
        config: run_dir.join("config"),
        workspace: run_dir.join("workspace"),
        tmp: run_dir.join("tmp"),
        sock_dir: run_dir.join("sock"),
        allowed_hosts: Vec::new(),
        proxy_log: run_dir.join("egress.ndjson"),
        command,
        no_person_skills: None,
    })
    .unwrap();
    let mut child = tokio::process::Command::new(&run.command)
        .args(&run.args)
        .env_clear()
        .envs(run.env.iter().cloned())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = tokio::io::BufReader::new(child.stdout.take().unwrap()).lines();
    let initialize = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": 1, "clientCapabilities": { "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false },
        "clientInfo": { "name": "mcbench-lite", "version": "test" } } });
    stdin
        .write_all(format!("{initialize}\n").as_bytes())
        .await
        .unwrap();
    let answer: Value = serde_json::from_str(
        &tokio::time::timeout(std::time::Duration::from_secs(120), lines.next_line())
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
    let pids = tree(child.id().unwrap());
    let agy = pids
        .iter()
        .copied()
        .find(|p| {
            std::fs::read_to_string(format!("/proc/{p}/comm"))
                .is_ok_and(|c| c.trim() == "antigravity")
        })
        .expect("agy among the box's processes");
    let owner = std::fs::metadata(format!("/proc/{agy}/fd")).unwrap().uid();
    let names: Vec<String> = pids
        .iter()
        .map(|p| {
            let comm = std::fs::read_to_string(format!("/proc/{p}/comm")).unwrap_or_default();
            let owner = std::fs::metadata(format!("/proc/{p}/fd"))
                .map(|m| m.uid().to_string())
                .unwrap_or_else(|e| e.to_string());
            format!("{p} {} fd-owner {owner}", comm.trim())
        })
        .collect();
    println!("  the box's processes: {names:?}");
    assert_eq!(owner, 0, "agy (pid {agy}) is not dumpable");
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
    (run.close_proxy)().unwrap();
    let tmp: u64 = walk(&run_dir.join("tmp"));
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
#[cfg(target_os = "linux")]
fn walk(dir: &std::path::Path) -> u64 {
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
