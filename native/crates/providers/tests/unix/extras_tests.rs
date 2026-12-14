//! Each CLI's own commands and skills end to end, against the fakes: what
//! the read finds (Claude's probe, Codex's folders, agy's probe session),
//! what reaches the CLI when a message types one, the refusals, the
//! person's folders a run gets, and a turn that reports another list.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use mcbench_providers::harness::claude_code::{self, ClaudeCode, ClaudeConfig, chat_cwd, cwd};
use mcbench_providers::harness::codex_cli::{CodexCli, CodexConfig, Launch};
use mcbench_providers::harness::extras::{CliCommand, SkillSource};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::agy_tests::{agy, complete_agy, launch};
use super::extras_tests;
use super::{
    Deltas, Fake, Req, Test, as_json, bridge, complete_claude, complete_codex, flag, scratch, tests,
};

/// The tests `--ignored` runs: the pinned Claude Code's, which check.sh's
/// Linux step runs with the program it fetched.
pub fn ignored() -> Vec<Test> {
    tests![extras_tests::the_pinned_claude_code_sends_a_guarded_slash_to_the_model_as_text]
}

pub fn all() -> Vec<Test> {
    tests![
        extras_tests::claudes_extras_are_its_initialize_answer_split_by_the_persons_skills,
        extras_tests::claude_gets_a_typed_skill_or_command_as_its_last_text_block_and_a_built_in_is_refused,
        extras_tests::a_claude_turn_whose_commands_differ_from_the_last_read_wakes_the_watch,
        extras_tests::a_codex_run_links_the_persons_skills_into_its_codex_home_and_the_read_lists_them,
        extras_tests::agys_extras_are_its_probe_sessions_kept_commands_and_its_folders_skills,
        extras_tests::agy_gets_a_typed_command_first_and_a_command_mcbench_never_runs_is_refused,
        extras_tests::agys_orchestrators_run_in_the_turns_session_and_a_worker_keeps_to_mcbenchs_tools,
        extras_tests::a_claude_round_has_the_pinned_built_ins_and_none_of_the_persons_extras,
        extras_tests::a_codex_round_gets_none_of_the_persons_skills,
        extras_tests::an_agy_rounds_box_hides_the_profiles_skills_and_a_chats_does_not,
    ]
}

fn write_skill(dir: &Path, text: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let file = dir.join("SKILL.md");
    std::fs::write(&file, text).unwrap();
    file
}

fn claude_with(data: &Path, program: &Path, home: &Path) -> ClaudeCode {
    ClaudeCode::new(ClaudeConfig {
        data_dir: data.to_path_buf(),
        binary: program.into(),
        home: Some(home.to_path_buf()),
        bridge: bridge(),
    })
}

/// The person's Claude folder: a skill, a skill only the model starts, and
/// a command.
fn claude_home(dir: &Path) -> PathBuf {
    let home = dir.join("claude-home");
    write_skill(
        &home.join("skills/castle"),
        "---\ndescription: Builds a castle.\n---\nBuild one.\n",
    );
    write_skill(
        &home.join("skills/interrogate"),
        "---\ndescription: Asks first.\ndisable-model-invocation: true\n---\nAsk.\n",
    );
    std::fs::create_dir_all(home.join("commands")).unwrap();
    std::fs::write(home.join("commands/tidy.md"), "Tidy the site.\n").unwrap();
    home
}

/// The probe lists what the initialize answer lists, as commands, less
/// the built-ins and the bundled skills that need Claude Code's tools;
/// nothing of the person's folders is scanned or linked (the chat's folder
/// holds no `.claude`), and the probe runs with a chat's loading arguments
/// and no prompt.
pub async fn claudes_extras_are_its_initialize_answer_split_by_the_persons_skills() {
    let dir = scratch("extras-claude-read");
    let home = claude_home(&dir);
    let commands = json!([
        { "name": "clear", "description": "Clear conversation history" },
        { "name": "compact", "description": "Compact", "argumentHint": "<optional instructions>" },
        { "name": "castle", "description": "Builds a castle. (project)" },
        { "name": "interrogate", "description": "Asks first. (project)" },
        { "name": "tidy", "description": "Tidy the site. (project)" },
        { "name": "dataviz", "description": "Review changed code" },
        { "name": "verify", "description": "Needs tools" },
        { "name": "model", "description": "Set the model" },
    ]);
    let fake = Fake::new(
        &dir.join("fake"),
        "claude",
        &json!({ "mode": "claude", "spawns": [{ "commands": commands, "turns": [] }] }),
    );
    let provider = claude_with(&dir.join("data"), &fake.program, &home);
    let extras = provider.extras().await.unwrap();
    println!("  extras: {extras:?}");
    assert_eq!(extras.provider, "claude-code");
    assert_eq!(
        extras.commands,
        [
            CliCommand {
                name: "castle".into(),
                description: Some("Builds a castle. (project)".into()),
                argument_hint: None
            },
            CliCommand {
                name: "interrogate".into(),
                description: Some("Asks first. (project)".into()),
                argument_hint: None
            },
            CliCommand {
                name: "tidy".into(),
                description: Some("Tidy the site. (project)".into()),
                argument_hint: None
            },
            CliCommand {
                name: "dataviz".into(),
                description: Some("Review changed code".into()),
                argument_hint: None
            },
        ]
    );
    assert!(extras.skills.is_empty(), "{:?}", extras.skills);
    assert!(
        std::fs::symlink_metadata(chat_cwd().join(".claude")).is_err(),
        "the chat's folder holds a .claude"
    );
    let args = fake.args();
    assert_eq!(args, claude_code::probe_args());
    assert_eq!(flag(&args, "--setting-sources"), Some(""));
    assert_eq!(
        serde_json::from_str::<Value>(flag(&args, "--settings").unwrap()).unwrap(),
        settings()
    );
    assert!(!args.iter().any(|a| a == "--disable-slash-commands"));
    let stdin: Vec<Value> = fake
        .records()
        .into_iter()
        .filter_map(|r| r.get("stdin").cloned())
        .collect();
    assert_eq!(
        stdin,
        [json!(
            r#"{"type":"control_request","request_id":"mcbench-extras","request":{"subtype":"initialize"}}"#
        )]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A turn's init and its result, the init listing `slash_commands`.
fn claude_turn(commands: &[&str]) -> Value {
    json!([
        { "emit": { "type": "system", "subtype": "init", "tools": ["mcp__mcbench__build"], "mcp_servers": [{ "name": "mcbench", "status": "connected" }], "session_id": "sess-x", "slash_commands": commands } },
        { "emit": { "type": "stream_event", "event": { "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "Done" } } } },
        { "emit": { "type": "assistant", "message": { "content": [{ "type": "text", "text": "Done" }], "usage": { "input_tokens": 1, "output_tokens": 1 } } } },
        { "emit": { "type": "result", "subtype": "success", "is_error": false, "session_id": "sess-x", "result": "Done", "usage": { "input_tokens": 1, "output_tokens": 1 } } },
    ])
}

/// What a turn typed, as the fake read it: its text blocks.
fn blocks(fake: &Fake) -> Vec<String> {
    fake.input()["message"]["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["text"].as_str().unwrap().to_owned())
        .collect()
}

/// A run with no conversation: a chat's (`chat`) or any other's.
async fn claude_run(provider: &ClaudeCode, text: &str, chat: bool) -> Result<String, String> {
    let mut req = Req::new(json!([{ "role": "user", "content": text }]));
    req.chat = chat;
    complete_claude(
        provider,
        &req.build(),
        &Deltas::default(),
        &CancellationToken::new(),
    )
    .await
    .map(|m| {
        as_json(&m)["content"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    })
    .map_err(|e| e.message)
}

/// A typed `$name` of the person's skill reaches Claude as the text typed
/// (no skill of the person's loads); a typed command the read listed is
/// the last block as typed; any other leading
/// slash (`/build a house`, Claude's own `/clear`, a bundled skill that
/// needs its tools) reaches the model as the text typed, guarded so Claude
/// Code does not take it for a command (the owner's "Guard it").
pub async fn claude_gets_a_typed_skill_or_command_as_its_last_text_block_and_a_built_in_is_refused()
{
    let dir = scratch("extras-claude-typed");
    let home = claude_home(&dir);
    let turns: Vec<Value> = (0..3).map(|_| claude_turn(&["castle", "tidy"])).collect();
    let fake = Fake::new(
        &dir.join("fake"),
        "claude",
        &json!({ "mode": "claude", "spawns": [
            { "commands": [{ "name": "castle" }, { "name": "interrogate" }, { "name": "tidy" }, { "name": "clear" }], "turns": [] },
            { "mcp": true, "turns": turns },
        ] }),
    );
    let provider = claude_with(&dir.join("data"), &fake.program, &home);
    provider.extras().await.unwrap();
    assert_eq!(
        claude_run(
            &provider,
            "first $interrogate then $castle on the hill",
            true
        )
        .await,
        Ok("Done".into())
    );
    assert_eq!(
        blocks(&fake),
        ["first $interrogate then $castle on the hill"]
    );
    assert_eq!(
        claude_run(&provider, "/tidy the plaza", true).await,
        Ok("Done".into())
    );
    assert_eq!(blocks(&fake), ["/tidy the plaza"]);
    assert_eq!(
        claude_run(&provider, "pay $20 for a $unknown hut", true).await,
        Ok("Done".into())
    );
    assert_eq!(blocks(&fake), ["pay $20 for a $unknown hut"]);
    for typed in ["/build a house", "/clear", "/loop 5m check"] {
        assert_eq!(
            claude_run(&provider, typed, true).await,
            Ok("Done".into()),
            "{typed}"
        );
        assert_eq!(blocks(&fake), [format!("\u{200b}{typed}")], "{typed}");
    }
    let _ = std::fs::remove_dir_all(chat_cwd().join(".claude"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// After a read, a turn whose init lists other commands wakes the watch
/// the core rescans on; the same list does not.
pub async fn a_claude_turn_whose_commands_differ_from_the_last_read_wakes_the_watch() {
    let dir = scratch("extras-claude-watch");
    let home = claude_home(&dir);
    let fake = Fake::new(
        &dir.join("fake"),
        "claude",
        &json!({ "mode": "claude", "spawns": [
            { "commands": [{ "name": "castle" }, { "name": "tidy" }], "turns": [] },
            { "mcp": true, "turns": [claude_turn(&["tidy", "castle"])] },
            { "mcp": true, "turns": [claude_turn(&["castle", "tidy", "new-one"])] },
        ] }),
    );
    let provider = claude_with(&dir.join("data"), &fake.program, &home);
    provider.extras().await.unwrap();
    let watch = provider.extras_watch();
    assert_eq!(
        claude_run(&provider, "Build.", true).await,
        Ok("Done".into())
    );
    let woken = tokio::time::timeout(std::time::Duration::from_millis(100), watch.changed()).await;
    assert!(woken.is_err(), "the same list woke the watch");
    assert_eq!(
        claude_run(&provider, "Build.", true).await,
        Ok("Done".into())
    );
    tokio::time::timeout(std::time::Duration::from_secs(5), watch.changed())
        .await
        .expect("another list wakes the watch");
    let _ = std::fs::remove_dir_all(chat_cwd().join(".claude"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The host run's `CODEX_HOME/skills` links each of the person's skills (of
/// the login folder's `skills` and `~/.agents/skills`) by its folder, and
/// drops a link of an earlier run; Codex's own `.system` stays. The read
/// lists the person's skills, the bundled ones but skill-creator and
/// skill-installer, and the workspace's; Codex has no commands.
pub async fn a_codex_run_links_the_persons_skills_into_its_codex_home_and_the_read_lists_them() {
    let dir = scratch("extras-codex");
    let person = PathBuf::from(std::env::var_os("HOME").unwrap());
    let login = dir.join("login");
    std::fs::create_dir_all(&login).unwrap();
    std::fs::write(login.join("auth.json"), "{}").unwrap();
    write_skill(
        &login.join("skills/castle"),
        "---\nname: castle\ndescription: Builds a castle.\n---\n",
    );
    let tower = person.join(".agents/skills/tower");
    write_skill(
        &tower,
        "---\nname: tower\ndescription: Builds a tower.\n---\n",
    );
    let install = dir.join("install");
    let fake = Fake::new(
        &install,
        "codex",
        &json!({ "mode": "codex", "spawns": [{ "turns": [[
            { "emit": { "type": "thread.started", "thread_id": "01a1f500-0000-7000-8000-0000000000e9" } },
            { "emit": { "type": "item.completed", "item": { "id": "item_1", "type": "agent_message", "text": "Done" } } },
        ]] }] }),
    );
    std::fs::write(
        install.join("codex-package.json"),
        r#"{"layoutVersion":1,"version":"0.169.0","variant":"codex","entrypoint":"bin/codex"}"#,
    )
    .unwrap();
    let data = dir.join("data");
    let skills = data.join("harness/c1/codex-home/skills");
    std::fs::create_dir_all(skills.join(".system/imagegen")).unwrap();
    std::os::unix::fs::symlink(dir.join("gone"), skills.join("old")).unwrap();
    let provider = CodexCli::new(
        CodexConfig {
            data_dir: data.clone(),
            binary: fake.program.clone().into(),
            prefix: Vec::new(),
            home: Some(login.clone()),
            bridge: bridge(),
            launch: Some(Launch::Host),
        },
        Arc::new(mcbench_providers::catalog::CodexModels::default()),
    );
    let mut req = Req::new(json!([{ "role": "user", "content": "Build $castle." }]))
        .chat("c1", Some(json!([{ "id": "u1", "role": "user" }])));
    req.model = "gpt-6-astra".to_owned();
    req.chat = true;
    let reply = complete_codex(
        &provider,
        &req.build(),
        &Deltas::default(),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(as_json(&reply)["content"], "Done");
    // The skill reaches Codex as typed.
    let stdin = fake
        .records()
        .into_iter()
        .find_map(|r| r.get("stdin").cloned())
        .unwrap();
    assert!(
        stdin.as_str().unwrap().ends_with("Build $castle."),
        "{stdin}"
    );
    let args: Vec<String> = serde_json::from_value(fake.last_start()["argv"].clone()).unwrap();
    assert!(
        !args.iter().any(|a| a.contains("skills.config")),
        "{args:?}"
    );
    let mut names: Vec<String> = std::fs::read_dir(&skills)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, [".system", "castle", "tower"]);
    assert_eq!(
        std::fs::read_link(skills.join("castle")).ok(),
        Some(login.join("skills/castle"))
    );
    assert_eq!(
        std::fs::read_link(skills.join("tower")).ok(),
        Some(tower.clone())
    );
    for name in [
        "imagegen",
        "openai-docs",
        "skill-creator",
        "skill-installer",
    ] {
        write_skill(
            &skills.join(".system").join(name),
            &format!("---\nname: {name}\ndescription: Bundled.\n---\n"),
        );
    }
    write_skill(
        &data.join("harness/c1/workspace/.agents/skills/wall"),
        "---\nname: wall\ndescription: Walls.\n---\n",
    );
    let extras = provider.extras(Some("c1")).unwrap();
    assert!(extras.commands.is_empty());
    assert_eq!(
        extras
            .skills
            .iter()
            .map(|s| (s.name.as_str(), s.source))
            .collect::<Vec<_>>(),
        [
            ("castle", SkillSource::Personal),
            ("imagegen", SkillSource::System),
            ("openai-docs", SkillSource::System),
            ("tower", SkillSource::Personal),
            ("wall", SkillSource::Project),
        ]
    );
    assert_eq!(
        provider
            .extras(None)
            .unwrap()
            .skills
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>(),
        ["castle", "tower"]
    );
    let _ = std::fs::remove_dir_all(person.join(".agents"));
    let _ = std::fs::remove_dir_all(&dir);
}

fn agy_commands() -> Value {
    json!([
        { "name": "plan", "description": "Plan before acting", "input": { "hint": "<goal>" } },
        { "name": "logout", "description": "Sign out" },
        { "name": "swarm", "description": "Run workers" },
        { "name": "something-new", "description": "Not offered" },
        { "name": "review", "description": "A skill too" },
    ])
}

/// The read is one probe session: its `available_commands_update` gives
/// the commands mcbench keeps, the profile's and the workspace's folders
/// the skills.
pub async fn agys_extras_are_its_probe_sessions_kept_commands_and_its_folders_skills() {
    let dir = scratch("extras-agy-read");
    let fake = Fake::agy(
        &dir.join("install"),
        &json!({ "spawns": [{ "commands": agy_commands() }] }),
    );
    let data = dir.join("data");
    write_skill(
        &data.join("antigravity/.gemini/config/skills/review"),
        "---\nname: review\ndescription: Reviews.\n---\n",
    );
    write_skill(
        &data.join("harness/c1/workspace/.agents/skills/wall"),
        "---\nname: wall\ndescription: Walls.\n---\n",
    );
    let provider = agy(&data, launch(&fake));
    let extras = provider.extras(Some("c1")).await.unwrap();
    println!("  extras: {extras:?}");
    assert_eq!(extras.provider, "antigravity");
    assert_eq!(
        extras.commands,
        [
            CliCommand {
                name: "plan".into(),
                description: Some("Plan before acting".into()),
                argument_hint: Some("<goal>".into())
            },
            CliCommand {
                name: "swarm".into(),
                description: Some("Run workers".into()),
                argument_hint: None
            },
        ]
    );
    assert_eq!(
        extras
            .skills
            .iter()
            .map(|s| (s.name.as_str(), s.source))
            .collect::<Vec<_>>(),
        [
            ("review", SkillSource::Personal),
            ("wall", SkillSource::Project)
        ]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A typed command opens agy's prompt text, before the notes; a skill is
/// sent as typed; agy's own `/logout` is refused before agy starts; a turn
/// that lists other commands wakes the watch.
pub async fn agy_gets_a_typed_command_first_and_a_command_mcbench_never_runs_is_refused() {
    let dir = scratch("extras-agy-typed");
    let listed = json!({ "update": { "sessionUpdate": "available_commands_update", "availableCommands": [{ "name": "plan" }, { "name": "new-one" }] } });
    let reply = json!({ "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Done" } } });
    let fake = Fake::agy(
        &dir.join("install"),
        &json!({ "spawns": [
            { "commands": [{ "name": "plan" }] },
            { "turns": [[reply.clone()]] },
            { "turns": [[listed, reply]] },
        ] }),
    );
    let provider = agy(&dir.join("data"), launch(&fake));
    provider.extras(None).await.unwrap();
    let watch = provider.extras_watch();
    let turn = |text: &str| {
        let mut req = Req::new(
            json!([{ "role": "system", "content": "You build." }, { "role": "user", "content": text }]),
        );
        req.chat = true;
        let provider = &provider;
        async move {
            complete_agy(
                provider,
                &req.build(),
                &Deltas::default(),
                &CancellationToken::new(),
            )
            .await
            .map(|m| {
                as_json(&m)["content"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned()
            })
            .map_err(|e| e.message)
        }
    };
    assert_eq!(turn("/plan a tower").await, Ok("Done".into()));
    let prompt: Vec<Value> = fake
        .records()
        .into_iter()
        .filter_map(|r| r.get("in").cloned())
        .filter(|m| m.get("method") == Some(&json!("session/prompt")))
        .collect();
    assert_eq!(
        prompt.last().unwrap()["params"]["prompt"][0]["text"],
        "/plan a tower"
    );
    assert_eq!(turn("Build $wall now.").await, Ok("Done".into()));
    let woken = tokio::time::timeout(std::time::Duration::from_secs(5), watch.changed()).await;
    assert!(
        woken.is_ok(),
        "a turn's other commands did not wake the watch"
    );
    let spawns = fake.spawns();
    assert_eq!(
        turn("/logout").await,
        Err("/logout is one of the Antigravity CLI's own commands, which mcbench does not run in a chat".to_owned())
    );
    assert_eq!(fake.spawns(), spawns, "a refused message started agy");
    let _ = std::fs::remove_dir_all(&dir);
}

/// agy's orchestrators: in the turn's own session `Run swarm` is a step
/// that passes and its permission is allowed; in a worker's session the
/// same permission is denied with a notice, mcbench's tools pass, and any
/// other step ends the turn.
pub async fn agys_orchestrators_run_in_the_turns_session_and_a_worker_keeps_to_mcbenchs_tools() {
    let dir = scratch("extras-agy-swarm");
    let worker = "9a1b2c3d-0000-4000-8000-00000000aaaa";
    let options = json!([
        { "optionId": "allow-1", "kind": "allow_once" },
        { "optionId": "reject-1", "kind": "reject_once" },
    ]);
    let ask = |title: &str, session: Option<&str>, as_: &str| {
        let mut step = json!({ "permission": { "toolCall": { "toolCallId": as_, "title": title, "kind": "other", "rawInput": {} }, "options": options }, "as": as_ });
        if let Some(session) = session {
            step["session"] = json!(session);
        }
        step
    };
    let reply = json!({ "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Done" } } });
    let first = json!([
        { "update": { "sessionUpdate": "tool_call", "toolCallId": "s1", "title": "Run swarm", "kind": "other", "rawInput": { "tasks": 2 } } },
        ask("Run swarm", None, "p1"),
        ask("Run swarm", Some(worker), "p2"),
        ask("Run mcp_mcbench_build", Some(worker), "p3"),
        { "session": worker, "update": { "sessionUpdate": "tool_call", "toolCallId": "w1", "title": "Run mcp_mcbench_build", "kind": "other", "rawInput": {} } },
        { "session": worker, "update": { "sessionUpdate": "tool_call_update", "toolCallId": "w1", "status": "completed" } },
        { "session": worker, "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "a worker's words" } } },
        reply,
    ]);
    let second = json!([
        { "session": worker, "update": { "sessionUpdate": "tool_call", "toolCallId": "w2", "title": "Run run_command", "kind": "execute", "rawInput": { "CommandLine": "id" } } },
        { "sleep": 2000 },
    ]);
    let third = json!([
        { "session": worker, "update": { "sessionUpdate": "tool_call", "toolCallId": "w3", "title": "Run invoke_subagent", "kind": "other", "rawInput": {} } },
        { "sleep": 2000 },
    ]);
    let fake = Fake::agy(
        &dir.join("install"),
        &json!({ "spawns": [{ "turns": [first] }, { "turns": [second] }, { "turns": [third] }] }),
    );
    let provider = agy(&dir.join("data"), launch(&fake));
    let deltas = Deltas::default();
    let turn = |deltas: &Deltas| {
        let mut req = Req::new(json!([{ "role": "user", "content": "/swarm build a town" }]));
        req.chat = true;
        let (provider, deltas) = (&provider, deltas.clone());
        async move {
            complete_agy(provider, &req.build(), &deltas, &CancellationToken::new())
                .await
                .map(|m| {
                    as_json(&m)["content"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned()
                })
                .map_err(|e| e.message)
        }
    };
    assert_eq!(turn(&deltas).await, Ok("Done".into()));
    let answers: Vec<Value> = fake
        .records()
        .into_iter()
        .filter_map(|r| r.get("permission_answer").cloned())
        .map(|a| a["result"]["outcome"].clone())
        .collect();
    assert_eq!(
        answers,
        [
            json!({ "outcome": "selected", "optionId": "allow-1" }),
            json!({ "outcome": "selected", "optionId": "reject-1" }),
            json!({ "outcome": "selected", "optionId": "allow-1" }),
        ]
    );
    let notices: Vec<Value> = deltas
        .take()
        .into_iter()
        .filter(|d| d.get("notice").is_some())
        .collect();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].to_string().contains("Run swarm"), "{notices:?}");
    assert_eq!(
        turn(&Deltas::default()).await,
        Err(format!(
            "{}Run run_command",
            mcbench_providers::harness::antigravity::OUTSIDE
        ))
    );
    assert_eq!(
        turn(&Deltas::default()).await,
        Err(format!(
            "{}Run invoke_subagent",
            mcbench_providers::harness::antigravity::OUTSIDE
        ))
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A Codex round links none of the person's skills into its
/// `CODEX_HOME/skills`; its command is the host run's as before and its
/// environment holds no path of the person's skills.
pub async fn a_codex_round_gets_none_of_the_persons_skills() {
    let dir = scratch("extras-codex-round");
    let person = PathBuf::from(std::env::var_os("HOME").unwrap());
    let login = dir.join("login");
    std::fs::create_dir_all(&login).unwrap();
    std::fs::write(login.join("auth.json"), "{}").unwrap();
    write_skill(
        &login.join("skills/castle"),
        "---\nname: castle\ndescription: Builds a castle.\n---\n",
    );
    write_skill(
        &person.join(".agents/skills/tower"),
        "---\nname: tower\ndescription: Builds a tower.\n---\n",
    );
    let install = dir.join("install");
    let fake = Fake::new(
        &install,
        "codex",
        &json!({ "mode": "codex", "spawns": [{ "turns": [[
            { "emit": { "type": "thread.started", "thread_id": "01a1f500-0000-7000-8000-0000000000ea" } },
            { "emit": { "type": "item.completed", "item": { "id": "item_1", "type": "agent_message", "text": "Done" } } },
        ]] }] }),
    );
    std::fs::write(
        install.join("codex-package.json"),
        r#"{"layoutVersion":1,"version":"0.169.0","variant":"codex","entrypoint":"bin/codex"}"#,
    )
    .unwrap();
    let data = dir.join("data");
    let provider = CodexCli::new(
        CodexConfig {
            data_dir: data.clone(),
            binary: fake.program.clone().into(),
            prefix: Vec::new(),
            home: Some(login.clone()),
            bridge: bridge(),
            launch: Some(Launch::Host),
        },
        Arc::new(mcbench_providers::catalog::CodexModels::default()),
    );
    let mut req = Req::new(json!([{ "role": "user", "content": "Build $castle." }]))
        .chat("r1", Some(json!([{ "id": "u1", "role": "user" }])));
    req.model = "gpt-6-astra".to_owned();
    let reply = complete_codex(
        &provider,
        &req.build(),
        &Deltas::default(),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(as_json(&reply)["content"], "Done");
    let codex_home = data.join("harness/r1/codex-home");
    assert!(
        std::fs::symlink_metadata(codex_home.join("skills")).is_err(),
        "a round's CODEX_HOME has a skills folder of mcbench's"
    );
    let start = fake.last_start();
    let args: Vec<String> = serde_json::from_value(start["argv"].clone()).unwrap();
    // Codex's pinned bundled skills as it ships them (no override), and
    // nothing of the person's.
    assert!(
        !args.iter().any(|a| a.contains("skills.config")),
        "{args:?}"
    );
    assert!(
        !args
            .iter()
            .any(|a| a.contains(&login.to_string_lossy().into_owned()) || a.contains(".agents")),
        "{args:?}"
    );
    let env = start["env"].as_object().unwrap();
    for (key, value) in env {
        let value = value.as_str().unwrap();
        assert!(!value.contains("skills"), "{key}={value}");
    }
    assert_eq!(env["HOME"], json!(codex_home.to_string_lossy()));
    assert_eq!(env["CODEX_HOME"], json!(codex_home.to_string_lossy()));
    let _ = std::fs::remove_dir_all(person.join(".agents"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Every run's `--settings`: hooks and a skill's shell commands off, and
/// the bundled skills mcbench never offers off.
fn settings() -> Value {
    json!({ "disableAllHooks": true, "disableSkillShellExecution": true, "skillOverrides": { "run": "off", "verify": "off", "batch": "off", "debug": "off", "loop": "off", "doctor": "off", "claude-api": "off", "run-skill-generator": "off", "simplify": "off", "code-review": "off", "update-config": "off", "fewer-permission-prompts": "off", "plugin-authoring": "off", "deep-research": "off" } })
}

/// Claude Code's start, as the fake recorded it: its arguments, its
/// folder and its environment, which must be Claude Code's own (beyond it
/// only what the fake's Python, its locale coercion, or macOS adds).
fn claude_start(fake: &Fake, provider: &ClaudeCode) -> (Vec<String>, PathBuf) {
    let start = fake.last_start();
    let args: Vec<String> = serde_json::from_value(start["argv"].clone()).unwrap();
    let env: std::collections::BTreeMap<String, String> =
        serde_json::from_value(start["env"].clone()).unwrap();
    let expected: std::collections::BTreeMap<String, String> = provider
        .config()
        .env()
        .into_iter()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.to_string_lossy().into_owned(),
            )
        })
        .collect();
    for (key, value) in &expected {
        assert_eq!(env.get(key), Some(value), "{key}");
    }
    for key in env.keys().filter(|k| !expected.contains_key(*k)) {
        assert!(
            key == "LC_CTYPE" || key.starts_with("__CF"),
            "the run's environment has {key}"
        );
    }
    (
        args,
        std::fs::canonicalize(start["cwd"].as_str().unwrap()).unwrap(),
    )
}

/// The owner's rule for Bench rounds ("Pinned built-ins only"): a round's
/// run loads what a chat's loads of Claude Code's own (`--setting-sources
/// ""`, the same `--settings`, slash commands on, the filtered built-ins
/// refused) but works in the folder that holds no `.claude`, so it has
/// none of the person's skills, commands and agents; a chat's run works in
/// the chat's folder, which holds no `.claude` either (none of the person's
/// Claude extras load before item 12).
pub async fn a_claude_round_has_the_pinned_built_ins_and_none_of_the_persons_extras() {
    let dir = scratch("extras-claude-round");
    let home = claude_home(&dir);
    let turns: Vec<Value> = (0..3).map(|_| claude_turn(&["castle", "tidy"])).collect();
    let fake = Fake::new(
        &dir.join("fake"),
        "claude",
        &json!({ "mode": "claude", "spawns": [{ "mcp": true, "turns": turns }] }),
    );
    let provider = claude_with(&dir.join("data"), &fake.program, &home);
    let typed = "first $castle on the hill";
    // A chat's run: the chat's folder, nothing of the person's.
    assert_eq!(claude_run(&provider, typed, true).await, Ok("Done".into()));
    let (chat_args, chat_dir) = claude_start(&fake, &provider);
    assert_eq!(chat_dir, std::fs::canonicalize(chat_cwd()).unwrap());
    assert!(
        std::fs::symlink_metadata(chat_cwd().join(".claude")).is_err(),
        "a chat's folder holds a .claude"
    );
    assert_eq!(blocks(&fake), [typed]);
    // A round's run: the folder with no `.claude`, the text as typed.
    assert_eq!(claude_run(&provider, typed, false).await, Ok("Done".into()));
    let (round_args, round_dir) = claude_start(&fake, &provider);
    assert_eq!(round_dir, std::fs::canonicalize(cwd()).unwrap());
    assert!(
        std::fs::symlink_metadata(cwd().join(".claude")).is_err(),
        "a round's folder holds a .claude"
    );
    assert_eq!(blocks(&fake), [typed]);
    for args in [&chat_args, &round_args] {
        assert!(
            !args.iter().any(|a| a == "--disable-slash-commands"),
            "{args:?}"
        );
        assert_eq!(flag(args, "--setting-sources"), Some(""));
        assert_eq!(
            serde_json::from_str::<Value>(flag(args, "--settings").unwrap()).unwrap(),
            settings()
        );
        assert!(
            !args
                .iter()
                .any(|a| a.contains(&home.to_string_lossy().into_owned())),
            "{args:?}"
        );
    }
    // A leading slash that is no listed command is guarded text in a round
    // as in a chat.
    for chat in [true, false] {
        assert_eq!(
            claude_run(&provider, "/build a house", chat).await,
            Ok("Done".into())
        );
        assert_eq!(blocks(&fake), ["\u{200b}/build a house"]);
    }
    let _ = std::fs::remove_dir_all(chat_cwd().join(".claude"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// agy's box for a round binds an empty folder read-only over each of the
/// profile's skill folders, so it has none of the person's skills; a
/// chat's box binds nothing over them. Everything else of the two boxes is
/// the same (the orchestrators are agy's pinned built-ins, every turn's).
pub async fn an_agy_rounds_box_hides_the_profiles_skills_and_a_chats_does_not() {
    use mcbench_sandbox::proxy::{AGY_HOME, AGY_PERSON_SKILLS, AgyRun, agy_box_args};
    let run = |no_person_skills: Option<PathBuf>| AgyRun {
        rootfs: "/r".into(),
        image_env: Vec::new(),
        relay: "/a".into(),
        install: "/i".into(),
        profile: "/p".into(),
        config: "/run/config".into(),
        workspace: "/w".into(),
        tmp: "/t".into(),
        sock_dir: "/s".into(),
        allowed_hosts: Vec::new(),
        proxy_log: "/l".into(),
        command: vec!["/opt/agy/antigravity".into(), "acp".into()],
        no_person_skills,
    };
    let chat = agy_box_args(&run(None), (1000, 1000));
    let round = agy_box_args(&run(Some("/run/config/empty".into())), (1000, 1000));
    let hidden: Vec<String> = AGY_PERSON_SKILLS
        .iter()
        .map(|f| format!("{AGY_HOME}/{f}"))
        .collect();
    for target in &hidden {
        assert!(
            !chat.iter().any(|a| a == target),
            "a chat's box hides {target}"
        );
        assert!(
            round
                .windows(3)
                .any(|w| w[0] == "--ro-bind" && w[1] == "/run/config/empty" && w[2] == *target),
            "a round's box does not hide {target}: {round:?}"
        );
    }
    let without: Vec<String> = {
        let mut out = Vec::new();
        let mut i = 0;
        while i < round.len() {
            if round[i] == "--ro-bind"
                && round.get(i + 1).map(String::as_str) == Some("/run/config/empty")
            {
                i += 3;
                continue;
            }
            out.push(round[i].clone());
            i += 1;
        }
        out
    };
    assert_eq!(
        without, chat,
        "a round's box differs from a chat's beyond the hidden folders"
    );
}

/// The user message's text blocks of every request the fake Anthropic API
/// logged: `POST <path> <body>` lines whose body has `messages`.
fn user_texts(log: &Path) -> Vec<Vec<String>> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.strip_prefix("POST "))
        .filter_map(|l| l.split_once(' '))
        .filter(|(path, _)| path.split('?').next().unwrap().ends_with("/v1/messages"))
        .filter_map(|(_, body)| serde_json::from_str::<Value>(body).ok())
        .filter_map(|body| {
            let last = body["messages"]
                .as_array()?
                .iter()
                .rev()
                .find(|m| m["role"] == "user")?
                .clone();
            Some(match &last["content"] {
                Value::String(text) => vec![text.clone()],
                Value::Array(blocks) => blocks
                    .iter()
                    .filter(|b| b["type"] == "text")
                    .filter_map(|b| b["text"].as_str().map(str::to_owned))
                    .collect(),
                _ => Vec::new(),
            })
        })
        .collect()
}

/// The guard on the real pinned Claude Code (`MCBENCH_CLAUDE_PROGRAM`, the
/// pinned 2.1.346 program), started by the app's own harness with its own
/// arguments (stream-json, `--setting-sources ""`, the same `--settings`,
/// `--tools ""` but the chat's task tools, mcbench's MCP bridge) and
/// environment, against a fake Anthropic API on this machine's loopback
/// (`tests/fakes/fake_anthropic.py`; a wrapper adds only
/// `ANTHROPIC_BASE_URL` and the dummy key `sk-ant-fake`; HOME and the
/// Claude folder are the test's scratch, no sign-in). `/build a house` and
/// `/clear`, no listed command, reach the model as the text typed after the
/// guard's U+200B, and no command runs (the model is asked once, with no
/// command's expansion); `/dataviz`, a command the chat's probe lists,
/// runs as Claude Code's command (the model gets its expansion). The
/// probe's kept list is exactly `extras::CLAUDE_PINNED_KEPT`: a built-in or
/// bundled skill a later pin adds fails here instead of reaching the menu. The cli binary has its own
/// runner, whose `--ignored` runs it ([`ignored`]); without its variable
/// it is skipped, saying so.
pub async fn the_pinned_claude_code_sends_a_guarded_slash_to_the_model_as_text() {
    let Some(program) = std::env::var_os("MCBENCH_CLAUDE_PROGRAM") else {
        println!("  skipped: needs MCBENCH_CLAUDE_PROGRAM (the pinned Claude Code program)");
        return;
    };
    let dir = scratch("extras-claude-pinned");
    let home = claude_home(&dir);
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let log = dir.join("model.log");
    let mut model = tokio::process::Command::new("python3")
        .arg("-I")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fakes/fake_anthropic.py"))
        .arg(port.to_string())
        .arg(&log)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let started = std::time::Instant::now();
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(30),
            "the fake API never listened"
        );
        super::sleep(10).await;
    }
    let wrapper = dir.join("claude");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nexport ANTHROPIC_BASE_URL=http://127.0.0.1:{port} ANTHROPIC_API_KEY=sk-ant-fake NO_PROXY=127.0.0.1 no_proxy=127.0.0.1\nexec '{}' \"$@\"\n",
            PathBuf::from(program).display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(
        &wrapper,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    let provider = claude_with(&dir.join("data"), &wrapper, &home);
    let extras = provider
        .extras()
        .await
        .unwrap_or_else(|e| panic!("the probe: {e}"));
    println!(
        "  the probe's commands: {:?}",
        extras.commands.iter().map(|c| &c.name).collect::<Vec<_>>()
    );
    println!(
        "  the probe's skills: {:?}",
        extras.skills.iter().map(|s| &s.name).collect::<Vec<_>>()
    );
    let mut seen = Vec::new();
    for typed in ["/build a house", "/clear", "/dataviz a chart"] {
        let before = user_texts(&log).len();
        let outcome = claude_run(&provider, typed, true).await;
        let after = user_texts(&log);
        let asked: Vec<Vec<String>> = after[before..].to_vec();
        println!(
            "  {typed:?}: {outcome:?}\n    the model was asked {} time(s), with the user text blocks:",
            asked.len()
        );
        for blocks in &asked {
            println!("      {blocks:?}");
        }
        seen.push((typed, outcome, asked));
    }
    model.kill().await.unwrap();
    for (typed, outcome, asked) in &seen[..2] {
        assert_eq!(*outcome, Ok("Done".to_owned()), "{typed}");
        assert_eq!(asked.len(), 1, "{typed}: the model was not asked once");
        let blocks = &asked[0];
        assert_eq!(
            blocks.last().unwrap(),
            &format!("\u{200b}{typed}"),
            "{typed}"
        );
        assert!(
            !blocks
                .iter()
                .any(|b| b.contains("<command-name>") || b.contains("<local-command")),
            "{typed}: a command ran: {blocks:?}"
        );
    }
    // The kept list: exactly the pinned build's text-only bundled skills.
    let mut kept: Vec<&str> = extras
        .commands
        .iter()
        .map(|c| c.name.as_str())
        .chain(extras.skills.iter().map(|s| s.name.as_str()))
        .collect();
    kept.sort();
    assert_eq!(kept, mcbench_providers::harness::extras::CLAUDE_PINNED_KEPT);
    assert!(
        std::fs::symlink_metadata(chat_cwd().join(".claude")).is_err(),
        "the chat's folder holds a .claude"
    );
    // The listed command runs as Claude Code's own: the model gets its
    // expansion, and no guard.
    let (_, outcome, asked) = &seen[2];
    assert_eq!(*outcome, Ok("Done".to_owned()));
    assert_eq!(asked.len(), 1, "/dataviz: the model was not asked once");
    // 2.1.346 prepends an attribution reminder. Check the command block
    // itself, including its arguments, and that there was exactly one.
    let commands: Vec<_> = asked[0]
        .iter()
        .filter(|text| text.starts_with("<command-message>"))
        .map(String::as_str)
        .collect();
    assert_eq!(
        commands,
        ["<command-message>dataviz</command-message>\n<command-name>/dataviz</command-name>\n<command-args>a chart</command-args>\n"]
    );
    assert!(!asked[0].iter().any(|b| b.starts_with('\u{200b}')));
    let _ = std::fs::remove_dir_all(chat_cwd().join(".claude"));
    let _ = std::fs::remove_dir_all(&dir);
}
