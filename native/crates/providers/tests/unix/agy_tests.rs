//! The Antigravity CLI harness against the fake `agy` (`fakes/fake_agy.py`,
//! which speaks ACP as agy 1.5.17 does), started on the host by a stand-in
//! launcher that does what the box does with the run's folders (the run's
//! config files over the profile's): the events, the permission answers and
//! the tool steps outside mcbench's, stopping a turn, resuming a session,
//! the session id rule, the model list and the sign-in's states. The events,
//! the permission answers and tool steps, the stop, the resume and the
//! sign-in run again with the fake in its box in the macOS VM
//! (`agy_vm_tests`, [`On::Vm`]).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use mcbench_providers::harness::antigravity::{
    self, AgyCli, AgyConfig, DENIED, FAILED, GEMINI_DIR, Launch, LaunchSpec, Launched,
    NO_SYSTEM_PROMPT, NOT_A_SESSION_ID, OUTSIDE, acp_args, login_shell,
};
use mcbench_providers::harness::claude_code::ClaudeConfig;
use mcbench_providers::harness::codex_cli::CodexConfig;
use mcbench_providers::harness::{Logins, read_session};
use mcbench_providers::login::{LoginPrograms, NOT_AN_ANSWER, SignIns, State};
use mcbench_providers::{Delta, ProviderError, ProviderId};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::agy_tests;
use super::{Deltas, Fake, Req, Test, as_json, bridge, scratch, tests, until};

pub fn all() -> Vec<Test> {
    tests![
        agy_tests::a_turn_streams_its_text_reasoning_and_plan_and_reaches_mcbenchs_tools,
        agy_tests::a_step_outside_mcbenchs_tools_is_denied_with_a_notice_or_ends_the_turn,
        agy_tests::a_stopped_turn_cancels_agys_session_and_its_process_ends,
        agy_tests::a_follow_up_turn_loads_the_chats_session_without_its_replayed_history,
        agy_tests::a_session_id_that_is_not_a_uuid_fails_the_turn_and_is_never_loaded,
        agy_tests::the_models_are_the_signed_in_sessions_with_their_thinking_levels,
        agy_tests::without_a_sign_in_or_an_appended_prompt_a_turn_fails_with_agys_answer,
        agy_tests::the_sign_in_shows_googles_address_takes_only_its_code_and_signs_out_by_emptying_the_profile,
    ]
}

/// The stand-in launcher: the fake on the host, with the run's config
/// files copied where the box binds them, `HOME` the profile and `TMPDIR`
/// the run's.
pub fn launch(fake: &Fake) -> Launch {
    let program = fake.program.to_string_lossy().into_owned();
    Launch::Custom {
        bridge: bridge(),
        launcher: Arc::new(move |spec: &LaunchSpec| {
            let config = spec.profile.join(".gemini").join("config");
            for name in mcbench_sandbox::proxy::AGY_CONFIG_FILES {
                std::fs::copy(spec.config.join(name), config.join(name))
                    .map_err(|e| format!("copy {name}: {e}"))?;
            }
            let gemini = spec.profile.join(".gemini").to_string_lossy().into_owned();
            let mut command = if spec.login {
                login_shell(
                    &program,
                    &gemini,
                    &spec.profile.join(antigravity::SIGNED_IN).to_string_lossy(),
                )
            } else {
                let mut command = vec![program.clone()];
                command.extend(acp_args(&gemini, false));
                command
            };
            let file = command.remove(0);
            Ok(Launched {
                command: file.into(),
                args: command,
                cwd: spec.workspace.clone(),
                env: vec![
                    ("PATH".into(), std::env::var_os("PATH").unwrap_or_default()),
                    ("HOME".into(), spec.profile.clone().into_os_string()),
                    ("TMPDIR".into(), spec.tmp.clone().into_os_string()),
                ],
                workspace: spec.workspace.to_string_lossy().into_owned(),
                release: Box::new(|| Ok(())),
            })
        }),
    }
}

pub fn agy(data: &Path, launch: Launch) -> AgyCli {
    AgyCli::new(config(data, launch))
}

fn config(data: &Path, launch: Launch) -> AgyConfig {
    AgyConfig {
        data_dir: data.to_path_buf(),
        install: data.join("agy-1.5.17"),
        launch: Some(launch),
    }
}

/// Where a test's agy runs: on the host, started by the stand-in launcher
/// ([`launch`]), or in its box in the app's VM on macOS (`agy_vm_tests`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum On {
    Host,
    Vm,
}

/// A test's fake agy, how the provider starts it, and what agy sees of the
/// run's folders.
pub struct Rig {
    /// The fake, its records where it writes them.
    pub fake: Fake,
    /// The data folder.
    pub data: PathBuf,
    /// The launch.
    pub launch: Launch,
    install: PathBuf,
    /// agy's folder (`--gemini-dir`) as agy sees it.
    pub gemini: String,
    on: On,
    _vm: Option<super::agy_vm_tests::Vm>,
}

impl Rig {
    /// The fake of `script` under `dir` (its install `dir/install/bin`, the
    /// data folder `dir/data`), on the host or in its box in a VM booted
    /// for the test (whose shares are the data folder's and `dir/install`).
    pub async fn new(on: On, dir: &Path, script: &Value) -> Rig {
        let mut fake = Fake::agy(&dir.join("install"), script);
        let data = dir.join("data");
        match on {
            On::Host => Rig {
                launch: launch(&fake),
                install: data.join("agy-1.5.17"),
                gemini: data
                    .join("antigravity/.gemini")
                    .to_string_lossy()
                    .into_owned(),
                fake,
                data,
                on,
                _vm: None,
            },
            On::Vm => {
                // The install is read only in the box: the fake records in
                // its HOME, the profile.
                fake.records = data.join("antigravity/fake-record");
                let vm = super::agy_vm_tests::Vm::boot(&data, &dir.join("install")).await;
                Rig {
                    launch: vm.launch(),
                    install: dir.join("install/bin"),
                    gemini: GEMINI_DIR.to_owned(),
                    fake,
                    data,
                    on,
                    _vm: Some(vm),
                }
            }
        }
    }

    /// The provider's configuration.
    pub fn config(&self) -> AgyConfig {
        AgyConfig {
            data_dir: self.data.clone(),
            install: self.install.clone(),
            launch: Some(self.launch.clone()),
        }
    }

    /// The provider.
    pub fn agy(&self) -> AgyCli {
        AgyCli::new(self.config())
    }

    /// The chat's workspace as agy sees it.
    pub fn workspace(&self, chat: &str) -> String {
        match self.on {
            On::Host => mcbench_providers::harness::conversation_dir(&self.data, chat)
                .join("workspace")
                .to_string_lossy()
                .into_owned(),
            On::Vm => "/workspace".to_owned(),
        }
    }
}

pub async fn complete_agy(
    provider: &AgyCli,
    req: &mcbench_providers::CompletionRequest,
    deltas: &Deltas,
    cancel: &CancellationToken,
) -> Result<Map<String, Value>, ProviderError> {
    let sink = deltas.0.clone();
    let mut on_delta = move |d: Delta| {
        sink.lock()
            .unwrap()
            .push(mcbench_providers::harness::delta_json(&d))
    };
    provider.complete_turn(req, &mut on_delta, cancel).await
}

fn chunk(kind: &str, text: &str) -> Value {
    json!({ "update": { "sessionUpdate": kind, "content": { "type": "text", "text": text } } })
}

fn options() -> Value {
    json!([
        { "optionId": "allow-1", "name": "Allow once", "kind": "allow_once" },
        { "optionId": "always-1", "name": "Allow always", "kind": "allow_always" },
        { "optionId": "reject-1", "name": "Deny", "kind": "reject_once" },
    ])
}

/// What the fake read on stdin, by method.
fn sent(fake: &Fake, method: &str) -> Vec<Value> {
    fake.records()
        .into_iter()
        .filter_map(|r| r.get("in").cloned())
        .filter(|m| m.get("method") == Some(&json!(method)))
        .collect()
}

/// The answers the fake got to its permission requests.
fn permission_answers(fake: &Fake) -> Vec<Value> {
    fake.records()
        .into_iter()
        .filter_map(|r| r.get("permission_answer").cloned())
        .collect()
}

const SESSION: &str = "7b5c4a51-0f8e-4f6d-9a3e-2b1c0d9e8f71";

/// A turn: the thought and the step list stream as reasoning and the plan,
/// mcbench's tool is allowed and crosses the bridge as the completion's tool
/// call, its result goes back, and the reply, the usage (as OpenAI's
/// accounting) and the context reading end the turn. What agy is given: the
/// app's name, the system text appended, the workspace, no MCP server of
/// the client's (the profile's config names the bridge, each tool eager,
/// with no time limit), the model and thinking level asked for, the prompt.
pub async fn a_turn_streams_its_text_reasoning_and_plan_and_reaches_mcbenchs_tools() {
    turn(On::Host).await
}

pub async fn turn(on: On) {
    let dir = scratch("agy-turn");
    let steps = json!([
        chunk("agent_thought_chunk", "Thinking."),
        { "update": { "sessionUpdate": "tool_call", "toolCallId": "steps-1", "title": "Run update_steps", "kind": "other", "status": "pending",
            "rawInput": { "steps": [ { "title": "Plan", "status": "done" }, { "title": "Build", "status": "in_progress" }, { "title": "Check" } ] } } },
        { "update": { "sessionUpdate": "tool_call", "toolCallId": "call-1", "title": "Run mcp_mcbench_build", "kind": "other", "status": "pending", "rawInput": { "summary": "s" } } },
        { "permission": { "toolCall": { "toolCallId": "call-1", "title": "Run mcp_mcbench_build", "kind": "other", "rawInput": { "summary": "s" } }, "options": options() }, "as": "p1" },
        { "update": { "sessionUpdate": "tool_call_update", "toolCallId": "call-1", "status": "in_progress" } },
        { "call": { "name": "build", "arguments": { "summary": "s" } }, "as": "r1" },
        { "update": { "sessionUpdate": "tool_call_update", "toolCallId": "call-1", "status": "completed" } },
        { "reply": "r1", "prefix": "Built: " },
        { "update": { "sessionUpdate": "usage_update", "used": 1234, "size": 1_000_000 } },
        { "stop": { "stopReason": "end_turn", "usage": { "inputTokens": 10, "outputTokens": 5, "thoughtTokens": 2, "cachedReadTokens": 3, "totalTokens": 17 } } },
    ]);
    let rig = Rig::new(
        on,
        &dir,
        &json!({ "spawns": [{ "session_id": SESSION, "turns": [steps] }] }),
    )
    .await;
    let (fake, provider) = (&rig.fake, rig.agy());
    let transcript = json!([{ "id": "u1", "role": "user" }]);
    let mut req = Req::new(json!([
        { "role": "system", "content": "You build." },
        { "role": "user", "content": "Build a hut." },
    ]))
    .chat("c1", Some(transcript));
    req.model = "gemini-3.8-flash".to_owned();
    req.effort = Some("high".to_owned());
    let cancel = CancellationToken::new();
    let deltas = Deltas::default();
    let first = as_json(
        &complete_agy(&provider, &req.build(), &deltas, &cancel)
            .await
            .unwrap_or_else(|e| panic!("{}", e.message)),
    );
    assert_eq!(first["finish_reason"], "tool_calls");
    assert_eq!(first["tool_calls"][0]["function"]["name"], "build");
    assert_eq!(
        first["tool_calls"][0]["function"]["arguments"],
        "{\"summary\":\"s\"}"
    );
    assert_eq!(first["reasoning"], "Thinking.");
    let plan = json!([
        { "text": "Plan", "status": "done" },
        { "text": "Build", "status": "active" },
        { "text": "Check", "status": "pending" },
    ]);
    assert_eq!(first["plan"], plan);
    let streamed = deltas.take();
    assert!(
        streamed.contains(&json!({ "started": true })),
        "{streamed:?}"
    );
    assert!(
        streamed.contains(&json!({ "reasoning": "Thinking." })),
        "{streamed:?}"
    );
    assert!(streamed.contains(&json!({ "plan": plan })), "{streamed:?}");
    let mut messages = req.messages.as_array().unwrap().clone();
    messages.push(json!({ "role": "assistant", "content": "", "tool_calls": first["tool_calls"] }));
    messages.push(
        json!({ "role": "tool", "tool_call_id": first["tool_calls"][0]["id"], "content": "built" }),
    );
    let next = Req {
        messages: Value::Array(messages),
        ..req
    };
    let last = as_json(
        &complete_agy(&provider, &next.build(), &deltas, &cancel)
            .await
            .unwrap_or_else(|e| panic!("{}", e.message)),
    );
    assert_eq!(last["content"], "Built: built");
    assert_eq!(last["finish_reason"], "stop");
    assert_eq!(
        last["usage"],
        json!({ "input_tokens": 10, "output_tokens": 5, "input_tokens_details": { "cached_tokens": 3 }, "output_tokens_details": { "reasoning_tokens": 2 } })
    );
    assert_eq!(last["contextTokens"], 1234);
    until("the run ended", || provider.live_sessions() == 0).await;
    until("agy's stdin ended", || {
        fake.records().iter().any(|r| r.get("eof").is_some())
    })
    .await;
    // What agy was given.
    let init = &sent(fake, "initialize")[0]["params"];
    assert_eq!(init["clientInfo"]["name"], "mcbench-lite");
    assert_eq!(init["protocolVersion"], 1);
    assert_eq!(
        init["clientCapabilities"],
        json!({ "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false })
    );
    let new = &sent(fake, "session/new")[0]["params"];
    assert_eq!(new["cwd"], rig.workspace("c1"));
    assert_eq!(new["mcpServers"], json!([]));
    assert_eq!(
        new["_meta"],
        json!({ "antigravity": { "systemPrompt": { "append": "You build." } } })
    );
    let set: Vec<(Value, Value)> = sent(fake, "session/set_config_option")
        .iter()
        .map(|m| {
            (
                m["params"]["configId"].clone(),
                m["params"]["value"].clone(),
            )
        })
        .collect();
    assert_eq!(
        set,
        [
            (json!("model"), json!("gemini-3.8-flash")),
            (json!("thought_level"), json!("high"))
        ]
    );
    let prompt = &sent(fake, "session/prompt")[0]["params"];
    assert_eq!(prompt["sessionId"], SESSION);
    assert_eq!(
        prompt["prompt"],
        json!([{ "type": "text", "text": "Build a hut." }])
    );
    assert_eq!(
        permission_answers(fake),
        [
            json!({ "jsonrpc": "2.0", "id": 1001, "result": { "outcome": { "outcome": "selected", "optionId": "allow-1" } } })
        ]
    );
    let start = fake.last_start();
    assert_eq!(start["argv"], json!(acp_args(&rig.gemini, false)));
    let mcp: Value =
        serde_json::from_str(start["config"]["mcp_config.json"].as_str().unwrap()).unwrap();
    let server = &mcp["mcpServers"]["mcbench"];
    assert_eq!(server["args"][0], "tool-bridge");
    assert_eq!(server["timeoutSeconds"], -1);
    assert_eq!(server["tools"], json!({ "build": { "eager": true } }));
    let hooks: Value =
        serde_json::from_str(start["config"]["hooks.json"].as_str().unwrap()).unwrap();
    assert_eq!(
        hooks["mcbench-tools-only"]["PreToolUse"][0]["hooks"][0]["command"],
        "python3 -I /agy-home/.gemini/config/mcbench-pre-tool-use.py"
    );
    assert!(
        start["config"]["mcbench-pre-tool-use.py"]
            .as_str()
            .unwrap()
            .contains("ALLOWED = [\"mcp_mcbench_build\",\"update_steps\",\"swarm\",\"post_message\",\"read_board\",\"swarm_wait\",\"invoke_subagent\"]")
    );
    // The chat's session is recorded for its next turn.
    let record = read_session(&dir.join("data"), "c1", antigravity::NAME)
        .unwrap()
        .unwrap();
    assert_eq!(record["sessionId"], SESSION);
    assert_eq!(record["lastSeen"], "u1");
}

/// A permission request for anything but one of mcbench's tools (a command;
/// mcbench's own tool's title with a command line in its input) is answered
/// with agy's rejection, and a notice names it; a tool step outside
/// mcbench's tools ends the turn with a sentence naming it.
pub async fn a_step_outside_mcbenchs_tools_is_denied_with_a_notice_or_ends_the_turn() {
    outside(On::Host).await
}

pub async fn outside(on: On) {
    let dir = scratch("agy-outside");
    let steps = json!([
        { "permission": { "toolCall": { "toolCallId": "x-1", "title": "Run run_command", "kind": "execute", "rawInput": { "CommandLine": "ls /" } }, "options": options() } },
        { "permission": { "toolCall": { "toolCallId": "x-2", "title": "Run mcp_mcbench_build", "kind": "other", "rawInput": { "CommandLine": "ls /" } }, "options": options() } },
        { "permission": { "toolCall": { "toolCallId": "x-3", "title": "Run mcp_mcbench_build", "kind": "other", "rawInput": {} }, "options": [{ "optionId": "only-always", "name": "Allow always", "kind": "allow_always" }] } },
        { "update": { "sessionUpdate": "tool_call", "toolCallId": "x-4", "title": "Run view_file", "kind": "read", "status": "pending", "rawInput": { "AbsolutePath": "/etc/passwd" } } },
        { "sleep": 10_000 },
    ]);
    let rig = Rig::new(on, &dir, &json!({ "spawns": [{ "turns": [steps] }] })).await;
    let (fake, provider) = (&rig.fake, rig.agy());
    let req = Req::new(json!([{ "role": "user", "content": "Look." }]));
    let deltas = Deltas::default();
    let error = complete_agy(&provider, &req.build(), &deltas, &CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(error.message, format!("{OUTSIDE}Run view_file"));
    let outcomes: Vec<Value> = permission_answers(fake)
        .iter()
        .map(|a| a["result"]["outcome"].clone())
        .collect();
    assert_eq!(
        outcomes,
        [
            json!({ "outcome": "selected", "optionId": "reject-1" }),
            json!({ "outcome": "selected", "optionId": "reject-1" }),
            json!({ "outcome": "selected", "optionId": "only-always" }),
        ]
    );
    let notices: Vec<Value> = deltas
        .take()
        .into_iter()
        .filter_map(|d| d.get("notice").cloned())
        .collect();
    assert_eq!(
        notices,
        [
            json!({ "level": "warning", "text": format!("{DENIED}Run run_command") }),
            json!({ "level": "warning", "text": format!("{DENIED}Run mcp_mcbench_build") }),
        ]
    );
    until("the run ended", || provider.live_sessions() == 0).await;
}

/// Stopping a turn: the completion answers at once with the stop's reason,
/// agy is sent `session/cancel` for its session and its stdin ends, and its
/// process ends with it.
pub async fn a_stopped_turn_cancels_agys_session_and_its_process_ends() {
    stop(On::Host).await
}

pub async fn stop(on: On) {
    let dir = scratch("agy-stop");
    let steps = json!([chunk("agent_message_chunk", "Starting"), { "until_cancel": true }]);
    let rig = Rig::new(
        on,
        &dir,
        &json!({ "spawns": [{ "session_id": SESSION, "turns": [steps] }] }),
    )
    .await;
    let (fake, provider) = (&rig.fake, Arc::new(rig.agy()));
    let req = Req::new(json!([{ "role": "user", "content": "Build." }])).chat("c1", None);
    let cancel = CancellationToken::new();
    let turn = {
        let (provider, cancel, req) = (provider.clone(), cancel.clone(), req.build());
        tokio::spawn(
            async move { complete_agy(&provider, &req, &Deltas::default(), &cancel).await },
        )
    };
    until("the prompt was sent", || {
        !sent(fake, "session/prompt").is_empty()
    })
    .await;
    cancel.cancel();
    let error = turn.await.unwrap().unwrap_err();
    assert_eq!(error.message, "This operation was aborted");
    until("agy's stdin ended", || {
        fake.records().iter().any(|r| r.get("eof").is_some())
    })
    .await;
    let cancels = sent(fake, "session/cancel");
    assert_eq!(cancels.len(), 1);
    assert_eq!(cancels[0]["params"], json!({ "sessionId": SESSION }));
    until("the run ended", || provider.live_sessions() == 0).await;
}

fn chat_messages(turns: &[(&str, &str)]) -> Value {
    let mut messages = vec![json!({ "role": "system", "content": "You build." })];
    for (role, content) in turns {
        messages.push(json!({ "role": role, "content": content }));
    }
    Value::Array(messages)
}

/// A follow-up turn of a chat whose session continues loads it: the
/// history agy replays before it answers `session/load` reaches nothing,
/// and the prompt is the new request alone.
pub async fn a_follow_up_turn_loads_the_chats_session_without_its_replayed_history() {
    resume(On::Host).await
}

pub async fn resume(on: On) {
    let dir = scratch("agy-resume");
    let rig = Rig::new(
        on,
        &dir,
        &json!({ "spawns": [
            { "session_id": SESSION, "turns": [[chunk("agent_message_chunk", "One.")]] },
            { "turns": [[chunk("agent_message_chunk", "Two.")]] },
        ] }),
    )
    .await;
    let (fake, provider) = (&rig.fake, rig.agy());
    let cancel = CancellationToken::new();
    let first = Req::new(chat_messages(&[("user", "First.")]))
        .chat("c1", Some(json!([{ "id": "u1", "role": "user" }])));
    let one = complete_agy(&provider, &first.build(), &Deltas::default(), &cancel)
        .await
        .unwrap();
    assert_eq!(as_json(&one)["content"], "One.");
    until("the first run ended", || provider.live_sessions() == 0).await;
    let second = Req::new(chat_messages(&[
        ("user", "First."),
        ("assistant", "One."),
        ("user", "Second."),
    ]))
    .chat(
        "c1",
        Some(json!([
            { "id": "u1", "role": "user" },
            { "id": "a1", "role": "assistant" },
            { "id": "u2", "role": "user" },
        ])),
    );
    let deltas = Deltas::default();
    let two = complete_agy(&provider, &second.build(), &deltas, &cancel)
        .await
        .unwrap();
    assert_eq!(as_json(&two)["content"], "Two.");
    assert!(
        !deltas.take().contains(&json!({ "content": "One." })),
        "the replayed history streamed"
    );
    assert_eq!(sent(fake, "session/new").len(), 1);
    let load = &sent(fake, "session/load")[0]["params"];
    assert_eq!(load["sessionId"], SESSION);
    assert_eq!(
        load["_meta"]["antigravity"]["systemPrompt"]["append"],
        "You build."
    );
    let prompts = sent(fake, "session/prompt");
    assert_eq!(
        prompts[1]["params"]["prompt"],
        json!([{ "type": "text", "text": "Second." }])
    );
    let record = read_session(&dir.join("data"), "c1", antigravity::NAME)
        .unwrap()
        .unwrap();
    assert_eq!(record["lastSeen"], "u2");
}

/// agy's session id is stored for the chat's next turn only as a UUID: an
/// answer whose id is anything else (one an attacker in the box could forge,
/// shaped as an option) fails the turn with [`NOT_A_SESSION_ID`] and leaves
/// no record, so the next turn starts a new session.
pub async fn a_session_id_that_is_not_a_uuid_fails_the_turn_and_is_never_loaded() {
    for id in [
        "7b5c4a51-0f8e-4f6d-9a3e-2b1c0d9e8f71",
        "00000000-0000-0000-0000-000000000000",
    ] {
        assert!(mcbench_providers::harness::is_uuid(id), "{id}");
    }
    for id in [
        "--dangerously-skip-permissions",
        "7B5C4A51-0F8E-4F6D-9A3E-2B1C0D9E8F71",
        "7b5c4a510f8e4f6d9a3e2b1c0d9e8f71",
        "7b5c4a51-0f8e-4f6d-9a3e-2b1c0d9e8f7",
        "",
    ] {
        assert!(!mcbench_providers::harness::is_uuid(id), "{id}");
    }
    assert_eq!(
        NOT_A_SESSION_ID,
        "The Antigravity CLI started a session whose id is not a UUID, the form of every Antigravity session id, and mcbench stopped the turn"
    );
    let dir = scratch("agy-not-uuid");
    let fake = Fake::agy(
        &dir.join("install"),
        &json!({ "spawns": [
            { "session_id": "--dangerously-skip-permissions", "turns": [[chunk("agent_message_chunk", "Forged.")]] },
            { "session_id": SESSION, "turns": [[chunk("agent_message_chunk", "Fresh.")]] },
        ] }),
    );
    let provider = agy(&dir.join("data"), launch(&fake));
    let cancel = CancellationToken::new();
    let first = Req::new(chat_messages(&[("user", "First.")]))
        .chat("c1", Some(json!([{ "id": "u1", "role": "user" }])));
    let error = complete_agy(&provider, &first.build(), &Deltas::default(), &cancel)
        .await
        .unwrap_err();
    assert_eq!(error.message, NOT_A_SESSION_ID);
    assert_eq!(
        read_session(&dir.join("data"), "c1", antigravity::NAME).unwrap(),
        None
    );
    until("the first run ended", || provider.live_sessions() == 0).await;
    let second = Req::new(chat_messages(&[
        ("user", "First."),
        ("assistant", ""),
        ("user", "Second."),
    ]))
    .chat(
        "c1",
        Some(json!([
            { "id": "u1", "role": "user" },
            { "id": "e1", "role": "error" },
            { "id": "u2", "role": "user" },
        ])),
    );
    let fresh = complete_agy(&provider, &second.build(), &Deltas::default(), &cancel)
        .await
        .unwrap();
    assert_eq!(as_json(&fresh)["content"], "Fresh.");
    assert!(sent(&fake, "session/load").is_empty());
    assert_eq!(sent(&fake, "session/new").len(), 2);
}

/// The model list is the signed-in session's model option, each model with
/// its own probed thinking levels (never cloned from the initial model), and
/// image input as `initialize` says; cached until forgotten.
pub async fn the_models_are_the_signed_in_sessions_with_their_thinking_levels() {
    let dir = scratch("agy-models");
    let neon_thinking = json!({
        "id": "thought_level",
        "name": "Thinking Level",
        "category": "thought_level",
        "type": "select",
        "currentValue": "high",
        "options": [
            { "value": "low", "name": "Low" },
            { "value": "medium", "name": "Medium" },
            { "value": "high", "name": "High" },
            { "value": "xhigh", "name": "Extra" }
        ]
    });
    let carbon_thinking = json!({
        "id": "thought_level",
        "name": "Thinking Level",
        "category": "thought_level",
        "type": "select",
        "currentValue": "high",
        "options": [
            { "value": "low", "name": "Low" },
            { "value": "medium", "name": "Medium" },
            { "value": "high", "name": "High" }
        ]
    });
    let claude_thinking = json!({
        "id": "thought_level",
        "name": "Thinking Level",
        "category": "thought_level",
        "type": "select",
        "currentValue": "medium",
        "options": [
            { "value": "low", "name": "Low" },
            { "value": "medium", "name": "Medium" },
            { "value": "high", "name": "High" }
        ]
    });
    let spawn_spec = json!({
        "commands": [],
        "config_options": [
            {
                "id": "model",
                "name": "Model",
                "category": "model",
                "type": "select",
                "currentValue": "gemini-4-neon",
                "options": [
                    { "value": "gemini-4-neon", "name": "Gemini 4 Neon" },
                    { "value": "gemini-4-carbon", "name": "Gemini 4 Carbon" },
                    { "value": "gemini-pro-orchestrator", "name": "Orchestrator (Carbon)" },
                    { "value": "claude-opus-5-5", "name": "Claude Opus 5.5" }
                ]
            },
            neon_thinking
        ],
        "model_thinking": {
            "gemini-4-neon": neon_thinking,
            "gemini-4-carbon": carbon_thinking,
            "gemini-pro-orchestrator": null,
            "claude-opus-5-5": claude_thinking
        }
    });
    let fake = Fake::agy(&dir.join("install"), &json!({ "spawns": [spawn_spec, spawn_spec] }));
    let provider = agy(&dir.join("data"), launch(&fake));
    let models = provider.list_models().await.unwrap();
    let listed: Vec<Value> = models.iter().map(|m| m.to_json()).collect();
    assert_eq!(
        listed,
        [
            json!({ "id": "gemini-4-neon", "name": "Gemini 4 Neon", "created": 0.0, "known": true, "imageInput": true, "imageOutput": false, "tools": true, "reasoning": true,
                "efforts": ["low", "medium", "high", "xhigh"], "defaultEffort": "high", "mandatoryReasoning": true, "contextWindow": null }),
            json!({ "id": "gemini-4-carbon", "name": "Gemini 4 Carbon", "created": 0.0, "known": true, "imageInput": true, "imageOutput": false, "tools": true, "reasoning": true,
                "efforts": ["low", "medium", "high"], "defaultEffort": "high", "mandatoryReasoning": true, "contextWindow": null }),
            json!({ "id": "gemini-pro-orchestrator", "name": "Orchestrator (Carbon)", "created": 0.0, "known": true, "imageInput": true, "imageOutput": false, "tools": true, "reasoning": false,
                "efforts": [], "defaultEffort": null, "mandatoryReasoning": false, "contextWindow": null }),
            json!({ "id": "claude-opus-5-5", "name": "Claude Opus 5.5", "created": 0.0, "known": true, "imageInput": true, "imageOutput": false, "tools": true, "reasoning": true,
                "efforts": ["low", "medium", "high"], "defaultEffort": "medium", "mandatoryReasoning": true, "contextWindow": null }),
        ]
    );
    assert_eq!(provider.list_models().await.unwrap().len(), 4);
    assert_eq!(fake.spawns(), 1, "cached within TTL");
    let probed_models: Vec<String> = sent(&fake, "session/set_config_option")
        .iter()
        .map(|m| m["params"]["value"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        probed_models,
        ["gemini-4-carbon", "gemini-pro-orchestrator", "claude-opus-5-5"]
    );
    provider.forget_models();
    assert_eq!(provider.list_models().await.unwrap().len(), 4);
    assert_eq!(fake.spawns(), 2, "forget_models forces a fresh probe");
    let new = &sent(&fake, "session/new")[0]["params"];
    assert!(new.get("_meta").is_none());
    let start = fake.last_start();
    assert_eq!(
        start["config"]["mcp_config.json"].as_str().unwrap(),
        "{\n  \"mcpServers\": {}\n}"
    );
}

/// Without a sign-in agy refuses `session/new` with -32000 "Authentication
/// required" (agy 1.5.17's answer, observed), which fails the turn and the
/// model list with its words; an agy whose `initialize` does not say it
/// takes an appended system prompt fails the turn before any session.
pub async fn without_a_sign_in_or_an_appended_prompt_a_turn_fails_with_agys_answer() {
    let dir = scratch("agy-no-sign-in");
    let fake = Fake::agy(
        &dir.join("install"),
        &json!({ "spawns": [
            { "signed_in": false },
            { "signed_in": false },
            { "initialize": { "agentCapabilities": { "loadSession": true } } },
        ] }),
    );
    let provider = agy(&dir.join("data"), launch(&fake));
    let req = Req::new(json!([{ "role": "user", "content": "Build." }]));
    let cancel = CancellationToken::new();
    let error = complete_agy(&provider, &req.build(), &Deltas::default(), &cancel)
        .await
        .unwrap_err();
    assert_eq!(error.message, format!("{FAILED}Authentication required"));
    assert_eq!(
        provider.list_models().await.unwrap_err(),
        format!("{FAILED}Authentication required")
    );
    let error = complete_agy(&provider, &req.build(), &Deltas::default(), &cancel)
        .await
        .unwrap_err();
    assert_eq!(error.message, NO_SYSTEM_PROMPT);
    assert_eq!(sent(&fake, "session/new").len(), 2);
}

fn logins(data: &Path, antigravity: AgyConfig) -> Logins {
    let bridge = bridge();
    Logins {
        claude: ClaudeConfig {
            data_dir: data.to_path_buf(),
            binary: "claude".into(),
            home: Some(data.join("claude")),
            bridge: bridge.clone(),
        },
        codex: CodexConfig {
            data_dir: data.to_path_buf(),
            binary: "codex".into(),
            prefix: Vec::new(),
            home: Some(data.join("codex")),
            bridge,
            launch: None,
        },
        antigravity,
    }
}

async fn settled(sign_ins: &SignIns, what: &str, done: impl Fn(State) -> bool) {
    until(what, || {
        sign_ins
            .state(ProviderId::Antigravity)
            .unwrap()
            .is_some_and(|v| done(v.state))
    })
    .await;
}

/// The sign-in: `agy acp --login` runs (in its box, here the stand-in),
/// shows Google's address and asks for the code; a line that is neither the
/// code nor Antigravity's page's address for this sign-in is refused before
/// agy reads it, and a code agy does not take fails the sign-in with its
/// words. A taken code (or the page's address) signs in: the profile holds
/// the sign-in's mark. Sign-out empties the profile folder. A sign-in can be
/// cancelled.
pub async fn the_sign_in_shows_googles_address_takes_only_its_code_and_signs_out_by_emptying_the_profile()
 {
    sign_in(On::Host).await
}

pub async fn sign_in(on: On) {
    let dir = scratch("agy-sign-in");
    let rig = Rig::new(on, &dir, &json!({ "code": "4/fake-code", "spawns": [{}] })).await;
    let (fake, data) = (&rig.fake, rig.data.clone());
    let logins = Arc::new(logins(&data, rig.config()));
    let sign_ins = SignIns::new(logins.clone());
    let view = sign_ins.start(ProviderId::Antigravity, None).unwrap();
    assert_eq!(view.state, State::Starting);
    settled(&sign_ins, "the address is out", |s| s == State::Waiting).await;
    until("the code is asked for", || {
        sign_ins
            .state(ProviderId::Antigravity)
            .unwrap()
            .is_some_and(|v| v.wants_input)
    })
    .await;
    let view = sign_ins.state(ProviderId::Antigravity).unwrap().unwrap();
    assert!(
        view.url
            .as_deref()
            .unwrap()
            .starts_with("https://accounts.google.com/o/oauth2/auth?")
    );
    assert_eq!(view.user_code, None);
    for refused in [
        "the code is 4/fake-code",
        "https://antigravity.google/oauth-callback?state=another&code=4%2Ffake-code",
        "https://evil.test/oauth-callback?state=fake-state&code=4%2Ffake-code",
    ] {
        let error = sign_ins
            .input(ProviderId::Antigravity, refused)
            .await
            .unwrap_err();
        assert_eq!(
            (error.status, error.message.as_str()),
            (400, NOT_AN_ANSWER),
            "{refused}"
        );
    }
    sign_ins
        .input(ProviderId::Antigravity, "4/wrong-code")
        .await
        .unwrap();
    settled(&sign_ins, "the sign-in failed", |s| s == State::Failed).await;
    let view = sign_ins.state(ProviderId::Antigravity).unwrap().unwrap();
    assert!(
        view.error
            .as_deref()
            .is_some_and(|e| e.ends_with("press Enter:\nThat authorization code was not accepted.")),
        "{:?}",
        view.error
    );
    assert!(
        !logins
            .stored(mcbench_providers::login::Login::Antigravity)
            .unwrap()
    );
    // The page's address for this sign-in.
    sign_ins.start(ProviderId::Antigravity, None).unwrap();
    until("the code is asked for again", || {
        sign_ins
            .state(ProviderId::Antigravity)
            .unwrap()
            .is_some_and(|v| v.wants_input)
    })
    .await;
    sign_ins
        .input(
            ProviderId::Antigravity,
            "https://antigravity.google/oauth-callback?state=fake-state&code=4%2Ffake-code&scope=openid",
        )
        .await
        .unwrap();
    settled(&sign_ins, "the sign-in is done", |s| s == State::Done).await;
    assert!(
        logins
            .stored(mcbench_providers::login::Login::Antigravity)
            .unwrap()
    );
    let login = fake
        .records()
        .into_iter()
        .rev()
        .find_map(|r| r.get("login").cloned())
        .unwrap();
    assert_eq!(login["argv"], json!(acp_args(&rig.gemini, true)));
    sign_ins.logout(ProviderId::Antigravity).await.unwrap();
    assert_eq!(
        std::fs::read_dir(data.join("antigravity"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect::<Vec<_>>(),
        Vec::<std::ffi::OsString>::new(),
        "the profile is empty"
    );
    assert!(
        !logins
            .stored(mcbench_providers::login::Login::Antigravity)
            .unwrap()
    );
    // Cancelled.
    sign_ins.start(ProviderId::Antigravity, None).unwrap();
    settled(&sign_ins, "the address is out once more", |s| {
        s == State::Waiting
    })
    .await;
    sign_ins.cancel(ProviderId::Antigravity).unwrap();
    assert_eq!(
        sign_ins
            .state(ProviderId::Antigravity)
            .unwrap()
            .unwrap()
            .state,
        State::Cancelled
    );
}
