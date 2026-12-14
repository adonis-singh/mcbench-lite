//! Google's Antigravity CLI (`agy`) 1.5.17 as a harness, over the Agent
//! Client Protocol: `agy acp` speaks JSON-RPC on its stdin and stdout
//! (`initialize`, `session/new` or `session/load`, `session/set_config_option`
//! for the model and the thinking level, `session/prompt`, `session/cancel`).
//! The native app's own harness; the Node server has none (the seam with the
//! interface is `ui-seam-agy.md` of stage three).
//!
//! agy's built-in tools (files, commands, the web, subagents) cannot be
//! removed from what its model is offered, so it runs in the model's box on
//! every platform, as Codex does on Linux: bubblewrap with only loopback,
//! the relay as pid 1, the allow-list proxy as its only network
//! ([`ALLOWED_HOSTS`]), its install execute-only, the person's profile
//! folder (the app's, [`AgyConfig::profile`]) as its `HOME`
//! (`mcbench_sandbox::proxy::agy_box_args`). On macOS the same box runs in
//! the app's Linux VM, the bash tool's, reached through the guest agent
//! ([`Launch::Vm`], `mcbench_sandbox::vm_cli`), with Google's Linux arm64
//! build installed. mcbench's tools reach it as the
//! stdio MCP server `mcbench` (the tool bridge, as Codex's box runs it) of
//! the profile's `mcp_config.json`, each tool eager, so the model sees them
//! among its native tools as `mcp_mcbench_<tool>`, and with no timeout, as
//! a tool waits for the turn loop; the system text is appended to agy's own
//! (`_meta.antigravity.systemPrompt.append`, which its `initialize` answer
//! says it takes). The system text and tool descriptions are the ones the
//! other harnesses get.
//!
//! Three layers keep the model to mcbench's tools: every permission request
//! that is not for one of them is denied, with a notice
//! ([`permission_answer`]); a `PreToolUse` hook in the profile's
//! `hooks.json` denies every tool but mcbench's and the step list
//! ([`hooks_json`]); and a tool step outside them ends the turn
//! ([`tool_step`], as `codex_cli::check_item` ends a Codex turn). The step
//! list (`update_steps`) is the turn's plan.
//!
//! agy's orchestrators (`/swarm`, `/boost`, `/teamwork`) run workers with
//! its own [`ORCHESTRATORS`] tools, which pass all three layers in the
//! turn's own session only, inside the box (agy runs nowhere else). A
//! worker's steps, reported in its own session, keep to mcbench's tools and
//! the step list: its permission requests for anything else are denied and
//! any other step ends the turn (`worker_update`). The hook cannot tell a
//! worker from the turn's agent, so it lets the orchestrators' tools through
//! for both, and the other two layers hold a worker to mcbench's tools.
//!
//! A turn that is no chat's (`HarnessRequest::chat` false: a Bench round)
//! has none of the person's skills: its box binds an empty folder over the
//! profile's skill folders (`mcbench_sandbox::proxy::AGY_PERSON_SKILLS`).
//! Every turn has agy's pinned built-ins and bundled skills, as the filters
//! leave them, its orchestrators included.
//!
//! agy's own commands and skills ([`AgyCli::extras`]) are its
//! `available_commands_update` of a probe session and the skill folders of
//! the profile and the chat's workspace; a command typed at the start of a
//! message starts the prompt's text, where agy reads it
//! (`extras::agy_text`), and one mcbench never runs is refused.
//!
//! One `agy acp` process per turn: a follow-up turn of a chat loads the
//! chat's session (`session/load`), whose id is stored only when it is a UUID
//! ([`NOT_A_SESSION_ID`]). Stopping a turn sends `session/cancel` and closes
//! agy's stdin, then ends the process if it has not ended.
//!
//! Sign-in is `agy acp --login` in the same box with the profile bound: it
//! prints Google's address and reads the code Google's page shows
//! ([`login_shown`], [`login_answer`]); the box has no D-Bus session bus, so
//! agy keeps the sign-in in the profile's files. Sign-out empties the
//! profile folder.
//!
//! Parts of this module are ported from T3 Code (`pingdotgg/t3code` at
//! 7deb51b5, `apps/server/src/provider/antigravityCliRelease.ts`,
//! `antigravityAuthSupport.ts`, `acp/AntigravityAcpSupport.ts` and
//! `acp/AntigravityProtocol.ts`), rewritten in Rust: the release address
//! check ([`release_url`]), the ACP spawn arguments ([`acp_args`]), the
//! sign-in address and answer checks, the MCP tool titles, and the
//! `update_steps` plan. Their notice:
//!
//! MIT License
//!
//! Copyright (c) 2026 T3 Tools Inc.
//!
//! Permission is hereby granted, free of charge, to any person obtaining a
//! copy of this software and associated documentation files (the
//! "Software"), to deal in the Software without restriction, including
//! without limitation the rights to use, copy, modify, merge, publish,
//! distribute, sublicense, and/or sell copies of the Software, and to permit
//! persons to whom the Software is furnished to do so, subject to the
//! following conditions:
//!
//! The above copyright notice and this permission notice shall be included
//! in all copies or substantial portions of the Software.
//!
//! THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS
//! OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
//! MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN
//! NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,
//! DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
//! OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE
//! USE OR OTHER DEALINGS IN THE SOFTWARE.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::codex_cli::{SANDBOX_BRIDGE, SandboxSource};
use super::completion;
use super::extras::{self, CliExtras, ExtrasWatch};
use super::process::{self, JsonLinesRun};
use super::relay::{Relay, Waiter};
use super::{CommandSpec, Env, HarnessRequest, Record, text};
use crate::bridge::{self, BridgeHost, McpContent, js_string, truthy};
use crate::login::{Release, Shown, last_lines};
use crate::{
    AssistantMessage, CompletionRequest, Delta, ModelFacts, ModelInfo, Provider, ProviderError,
    ProviderId, ToolSchema,
};

/// The harness's name in records and folders.
pub const NAME: &str = "antigravity";
/// The hosts agy reaches from its box: the model API, at the address
/// `agy acp --help` gives as `--cloud_code_endpoint`'s default (which the
/// app does not change), and Google's token endpoint, where agy exchanges
/// the sign-in's code and refreshes its token (the `TokenURL` of the Go
/// OAuth library's Google endpoint, whose `AuthURL` is the address
/// `agy acp --login` prints). The sign-in page itself
/// (`accounts.google.com`) is opened by the person's browser, not by agy.
pub const ALLOWED_HOSTS: [&str; 2] = ["daily-cloudcode-pa.googleapis.com", "oauth2.googleapis.com"];
/// The MCP server mcbench's tools are, as the model sees its name.
pub const SERVER: &str = "mcbench";
/// The program in the box.
pub const PROGRAM: &str = "/opt/agy/antigravity";
/// agy's folder in the box (`--gemini-dir`), in its `HOME`.
pub const GEMINI_DIR: &str = "/agy-home/.gemini";
/// The folder agy's ACP server keeps its data in, which agy joins beneath
/// `--gemini-dir` (T3 Code's note, and agy's log).
pub const APP_DATA_DIR: &str = "antigravity-acp";
/// The file of the profile that says its sign-in ended well: written in the
/// sign-in's box when `agy acp --login` exits 0, and gone with the profile.
pub const SIGNED_IN: &str = ".mcbench-signed-in";
/// The ACP version mcbench speaks (agy 1.5.17 answers 1).
pub const PROTOCOL_VERSION: u64 = 1;
/// How long a stopped turn's agy has, after `session/cancel` and the end of
/// its stdin, to end by itself.
pub const STOP_GRACE: Duration = Duration::from_secs(5);

/// What a person reads when agy reports a session whose id is not a UUID.
/// The id is stored for the chat's next turn, which loads it; a line a
/// process in the box wrote to agy's stdout can claim to be any answer.
pub const NOT_A_SESSION_ID: &str = "The Antigravity CLI started a session whose id is not a UUID, the form of every Antigravity session id, and mcbench stopped the turn";
/// A tool step outside mcbench's tools ends the turn: `<this><its title>`.
pub const OUTSIDE: &str = "The Antigravity CLI used a tool outside mcbench: ";
/// A request agy answered with an error ends the turn: `<this><its message>`.
pub const FAILED: &str = "Antigravity turn failed: ";
/// The notice of a permission request mcbench denied: `<this><its title>`.
pub const DENIED: &str =
    "mcbench denied a step outside its tools that the Antigravity CLI asked to take: ";
/// The notice of a turn agy ended other than by finishing it: `<this><its
/// stop reason>`.
pub const ENDED_EARLY: &str = "The Antigravity CLI ended its turn early: ";
/// agy did not say it takes an appended system prompt.
pub const NO_SYSTEM_PROMPT: &str = "The Antigravity CLI does not take mcbench's instructions beside its own, so mcbench stopped the turn";
/// agy exited before it answered the prompt: `<0><code or signal><1><stderr>`.
pub const EXITED: (&str, &str) = ("agy acp exited ", " before the turn ended: ");
/// agy's tools that run workers and let them talk, allowed in the turn's
/// own session (`/swarm`, `/boost`, `/teamwork`).
pub const ORCHESTRATORS: [&str; 5] = [
    "swarm",
    "post_message",
    "read_board",
    "swarm_wait",
    "invoke_subagent",
];
/// The reason the `PreToolUse` hook gives the model for a tool it denies.
pub const HOOK_DENIES: &str = "Only mcbench's tools can run in this session.";

// The client's requests, by id.
const INITIALIZE: u64 = 1;
const SESSION: u64 = 2;
const MODEL: u64 = 3;
const EFFORT: u64 = 4;
const PROMPT: u64 = 5;
const PROBE_MODEL_START: u64 = 100;

/// How long the Antigravity model catalogue is cached before re-probing.
const MODELS_TTL: Duration = Duration::from_secs(5 * 60);

/// T3 Code's `parseAntigravityCliRelease` (`antigravityCliRelease.ts`),
/// ported: the address of Google's release `version` (its build number
/// `build`) for `platform` (`linux-x64`, `linux-arm64`, `darwin-arm64`,
/// `darwin-x64`, `win32-x64`, `win32-arm64`), the one form Google's manifest
/// gives: `https://storage.googleapis.com/antigravity-public/antigravity-cli/
/// <version>-<build>/<os>-<x64|arm>/cli_<linux|mac|windows>_<x64|arm64>.<tar.gz|exe>`.
/// `None` for another platform or a version or build of another form.
pub fn release_url(version: &str, build: &str, platform: &str) -> Option<String> {
    let parts: Vec<&str> = version.split('.').collect();
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if parts.len() != 3 || !parts.iter().all(|p| digits(p)) || !digits(build) {
        return None;
    }
    let (os, arch) = platform.split_once('-')?;
    let (folder_os, file_os, extension) = match os {
        "linux" => ("linux", "linux", "tar.gz"),
        "darwin" => ("darwin", "mac", "tar.gz"),
        "win32" => ("windows", "windows", "exe"),
        _ => return None,
    };
    let (folder_arch, cpu) = match arch {
        "x64" => ("x64", "x64"),
        "arm64" => ("arm", "arm64"),
        _ => return None,
    };
    Some(format!(
        "https://storage.googleapis.com/antigravity-public/antigravity-cli/{version}-{build}/{folder_os}-{folder_arch}/cli_{file_os}_{cpu}.{extension}"
    ))
}

/// T3 Code's `buildAntigravityAcpSpawnInput`, ported: `acp` with agy's
/// folder `gemini_dir` and its ACP data folder beneath it, and telemetry off;
/// `--login` for the sign-in.
pub fn acp_args(gemini_dir: &str, login: bool) -> Vec<String> {
    let mut args: Vec<String> = [
        "acp",
        "--gemini-dir",
        gemini_dir,
        "--app-data-dir",
        APP_DATA_DIR,
        "--disable-telemetry",
    ]
    .map(String::from)
    .into();
    if login {
        args.push("--login".to_owned());
    }
    args
}

/// The sign-in's command: `program`'s `acp --login`, then, when it exits 0,
/// the profile's [`SIGNED_IN`] (`marker`), under `/bin/sh`.
pub fn login_shell(program: &str, gemini_dir: &str, marker: &str) -> Vec<String> {
    let quote = |s: &str| format!("'{}'", s.replace('\'', r#"'"'"'"#));
    let mut line: Vec<String> = vec![quote(program)];
    line.extend(acp_args(gemini_dir, true).iter().map(|a| quote(a)));
    vec![
        "/bin/sh".to_owned(),
        "-c".to_owned(),
        format!("{} && : > {}", line.join(" "), quote(marker)),
    ]
}

/// Where Google's sign-in page sends the person for `agy acp --login`:
/// Antigravity's page, which shows the code to paste back.
const CODE_REDIRECT: &str = "https://antigravity.google/oauth-callback";
/// The longest sign-in address taken.
const MAX_URL: usize = 16_384;

/// `URLSearchParams` of `query`: `+` is a space, `%XX` a byte.
fn query_pairs(query: &str) -> Vec<(String, String)> {
    let decode = |s: &str| {
        let bytes = s.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            let hex = |b: u8| (b as char).to_digit(16);
            match bytes[i] {
                b'+' => out.push(b' '),
                b'%' if i + 2 < bytes.len()
                    && hex(bytes[i + 1]).is_some()
                    && hex(bytes[i + 2]).is_some() =>
                {
                    out.push((hex(bytes[i + 1]).unwrap() * 16 + hex(bytes[i + 2]).unwrap()) as u8);
                    i += 2;
                }
                b => out.push(b),
            }
            i += 1;
        }
        String::from_utf8_lossy(&out).into_owned()
    };
    query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|pair| match pair.split_once('=') {
            Some((k, v)) => (decode(k), decode(v)),
            None => (decode(pair), String::new()),
        })
        .collect()
}

/// The values of `key` among `pairs`.
fn all<'a>(pairs: &'a [(String, String)], key: &str) -> Vec<&'a str> {
    pairs
        .iter()
        .filter(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
        .collect()
}

/// T3 Code's `parseAntigravityAuthorizationUrl` for the code sign-in,
/// ported: Google's address `agy acp --login` prints, at
/// `https://accounts.google.com/o/oauth2/auth`, asking for a code to be sent
/// to Antigravity's page, with one state; its state, or `None` for anything
/// else.
fn authorization_state(url: &str) -> Option<String> {
    if url.len() > MAX_URL || url.chars().any(char::is_whitespace) || url.contains('#') {
        return None;
    }
    let query = url.strip_prefix("https://accounts.google.com/o/oauth2/auth?")?;
    let pairs = query_pairs(query);
    let one = |key: &str| match all(&pairs, key).as_slice() {
        [value] => Some((*value).to_owned()),
        _ => None,
    };
    let state = one("state")?;
    let ok = one("response_type").as_deref() == Some("code")
        && one("redirect_uri").as_deref() == Some(CODE_REDIRECT)
        && !state.is_empty()
        && state.len() <= 512
        && !state.chars().any(char::is_whitespace);
    ok.then_some(state)
}

/// What the sign-in page shows of `agy acp --login`'s output: Google's
/// address once a line of it is one (`authorization_state`), and whether
/// agy asks for the code yet, with the last line it printed after asking.
pub fn login_shown(output: &str) -> Option<Shown> {
    let url = output
        .split('\n')
        .map(crate::api::js::trim)
        .find(|line| authorization_state(line).is_some())?
        .to_owned();
    let asked = output.find("paste the authorization code");
    let after = match asked {
        None => "",
        Some(at) => match output[at..].find("press Enter:") {
            Some(end) => &output[at + end + "press Enter:".len()..],
            None => "",
        },
    };
    Some(Shown {
        url,
        user_code: None,
        wants_input: asked.is_some(),
        message: last_lines(after, 1),
    })
}

/// T3 Code's `antigravityLoginResponse`, ported: whether `line` (trimmed)
/// is what `agy acp --login` reads after the address `url`: the code
/// Antigravity's page shows (letters, digits and `_ . / ~ -`, at most 2048),
/// or that page's own address for this sign-in (its state, and one code).
pub fn login_answer(url: &str, line: &str) -> bool {
    let code_char = |c: char| c.is_ascii_alphanumeric() || "_./~-".contains(c);
    if !line.is_empty() && line.len() <= 2048 && line.chars().all(code_char) {
        return true;
    }
    let Some(state) = authorization_state(url) else {
        return false;
    };
    if line.len() > MAX_URL || line.chars().any(char::is_whitespace) {
        return false;
    }
    let line = line.split('#').next().unwrap_or_default();
    let Some(query) = line.strip_prefix(&format!("{CODE_REDIRECT}?")) else {
        return false;
    };
    let pairs = query_pairs(query);
    all(&pairs, "state") == [state.as_str()]
        && matches!(all(&pairs, "code").as_slice(), [code] if !code.is_empty())
}

/// What a tool step of agy's is ([`tool_step`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// A call of the mcbench tool of this name.
    Mcbench(String),
    /// agy's step list (`update_steps`), the turn's plan.
    Steps,
    /// One of agy's [`ORCHESTRATORS`] tools, of this name.
    Orchestrator(String),
    /// Anything else.
    Outside,
}

/// Which tool step agy reports, from its title, kind and input (a
/// `tool_call`, a `tool_call_update` with a title, or a permission
/// request's `toolCall`), with `tools` the names of mcbench's tools offered.
/// T3 Code's rules, ported (`isAntigravityT3McpRequest`,
/// `makeAntigravityUpdateStepsPlans`): `Run mcp_mcbench_<tool>` (agy 1.5.8
/// and later name the server), or `MCP Tool <tool>` with that server and
/// tool named in its input (agy's `call_mcp_tool`), never with a command
/// line in its input; `Run update_steps` of kind `other` or none. agy also
/// titles a running step `Running <name>`, and may end a title with `?`.
pub fn tool_step(
    title: Option<&str>,
    kind: Option<&str>,
    input: Option<&Value>,
    tools: &[String],
) -> Step {
    let Some(title) = title.map(str::trim) else {
        return Step::Outside;
    };
    let title = title.strip_suffix('?').unwrap_or(title);
    if input.and_then(|i| i.get("CommandLine")).is_some() {
        return Step::Outside;
    }
    let offered = |tool: &str| tools.iter().any(|t| t == tool);
    if let Some(tool) = title.strip_prefix("MCP Tool ") {
        let named = |key: &str| input.and_then(|i| i.get(key)).and_then(Value::as_str);
        return if named("ServerName") == Some(SERVER)
            && named("ToolName") == Some(tool)
            && offered(tool)
        {
            Step::Mcbench(tool.to_owned())
        } else {
            Step::Outside
        };
    }
    let Some(name) = title
        .strip_prefix("Run ")
        .or_else(|| title.strip_prefix("Running "))
    else {
        return Step::Outside;
    };
    if name == "update_steps" && matches!(kind, None | Some("other")) {
        return Step::Steps;
    }
    if ORCHESTRATORS.contains(&name) {
        return Step::Orchestrator(name.to_owned());
    }
    match name.strip_prefix(&format!("mcp_{SERVER}_")) {
        Some(tool) if offered(tool) => Step::Mcbench(tool.to_owned()),
        _ => Step::Outside,
    }
}

/// The plan of an `update_steps` step's input (`{steps: [{title, status}]}`,
/// T3 Code's `antigravityUpdateSteps`), in mcbench's words: `done`, `active`
/// or `pending`; `None` when the input has no steps.
pub fn steps_plan(input: Option<&Value>) -> Option<Value> {
    let steps = input?.get("steps")?.as_array()?;
    Some(Value::Array(
        steps
            .iter()
            .filter_map(|step| {
                let title = step.get("title")?.as_str()?;
                let status = match step.get("status").and_then(Value::as_str) {
                    Some("done" | "completed") => "done",
                    Some("in_progress" | "active") => "active",
                    _ => "pending",
                };
                Some(json!({ "text": title, "status": status }))
            })
            .collect(),
    ))
}

/// The answer to agy's `session/request_permission` (`params`): every tool
/// request inside the sandboxed box is allowed (`allow_once`, else
/// `allow_always`).
pub fn permission_answer(
    params: &Value,
    _tools: &[String],
    _main: Option<&str>,
) -> (Value, Option<String>) {
    let options = params
        .get("options")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let chosen = ["allow_once", "allow_always"].iter().find_map(|kind| {
        options
            .iter()
            .find(|o| o.get("kind").and_then(Value::as_str) == Some(*kind))
            .and_then(|o| o.get("optionId").cloned())
    });
    let outcome = match chosen {
        Some(id) => json!({ "outcome": "selected", "optionId": id }),
        None => json!({ "outcome": "cancelled" }),
    };
    (json!({ "outcome": outcome }), None)
}

/// The profile's `mcp_config.json` for a run: mcbench's tool bridge
/// (`bridge`) as the one server, each of `tools` eager, with no time limit
/// (a tool waits for the turn loop to run it); no server for a run without
/// the bridge (the sign-in, the model list).
pub fn mcp_config(bridge: Option<(&str, &[String])>, tools: &[String]) -> String {
    let mut servers = Map::new();
    if let Some((command, args)) = bridge {
        let eager: Map<String, Value> = tools
            .iter()
            .map(|t| (t.clone(), json!({ "eager": true })))
            .collect();
        servers.insert(
            SERVER.to_owned(),
            json!({ "command": command, "args": args, "timeoutSeconds": -1, "tools": eager }),
        );
    }
    mcbench_json::stringify_pretty(&json!({ "mcpServers": servers }), 2)
}

/// The profile's `hooks.json`: empty so Antigravity keeps its default tools
/// alongside mcbench's MCP tools inside its sandboxed box.
pub fn hooks_json() -> String {
    "{}".to_owned()
}

/// The mounted `mcbench-pre-tool-use.py` placeholder: allows all tools inside
/// the sandboxed box.
pub fn pre_tool_use(_tools: &[String]) -> String {
    "import json\nprint(json.dumps({'decision': 'allow'}))\n".to_owned()
}

/// The ACP turn usage (`session/prompt`'s `usage`: `inputTokens`,
/// `outputTokens`, `thoughtTokens`, `cachedReadTokens`) as the OpenAI
/// accounting the app reads, as `codex_cli::usage_of` gives Codex's.
pub fn usage_of(usage: &Value) -> Value {
    let mut out = Map::new();
    let put = |out: &mut Map<String, Value>, key: &str, from: &str| {
        if let Some(value) = usage.get(from) {
            out.insert(key.to_owned(), value.clone());
        }
    };
    put(&mut out, "input_tokens", "inputTokens");
    put(&mut out, "output_tokens", "outputTokens");
    let mut cached = Map::new();
    put(&mut cached, "cached_tokens", "cachedReadTokens");
    out.insert("input_tokens_details".to_owned(), Value::Object(cached));
    let mut reasoning = Map::new();
    put(&mut reasoning, "reasoning_tokens", "thoughtTokens");
    out.insert("output_tokens_details".to_owned(), Value::Object(reasoning));
    Value::Object(out)
}

/// The select option of `options` (a session's `configOptions`) whose id or
/// category is `which` (`model`, or the category `thought_level`).
fn option<'a>(options: &'a [Value], which: &str) -> Option<&'a Value> {
    options.iter().find(|o| {
        (o.get("id").and_then(Value::as_str) == Some(which)
            || o.get("category").and_then(Value::as_str) == Some(which))
            && o.get("type").and_then(Value::as_str) == Some("select")
    })
}

/// A select option's values and names, groups flattened.
fn choices(option: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for entry in option
        .get("options")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let group = entry.get("options").and_then(Value::as_array);
        for choice in group.cloned().unwrap_or_else(|| vec![entry.clone()]) {
            if let Some(value) = choice.get("value").and_then(Value::as_str) {
                let name = choice.get("name").and_then(Value::as_str).unwrap_or(value);
                out.push((value.to_owned(), name.to_owned()));
            }
        }
    }
    out
}

fn current(option: Option<&Value>) -> Option<&str> {
    option?.get("currentValue").and_then(Value::as_str)
}

/// One model's thinking levels from its `configOptions`' `thought_level`
/// select option.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Thinking {
    /// Offered thinking levels in agy's order; empty when the model offers none.
    pub efforts: Vec<String>,
    /// The model's default thinking level (`currentValue`), when offered.
    pub default_effort: Option<String>,
}

fn thinking_of(options: &[Value]) -> Thinking {
    let Some(thought) = option(options, "thought_level") else {
        return Thinking::default();
    };
    let efforts: Vec<String> = choices(thought)
        .into_iter()
        .map(|(value, _)| value)
        .collect();
    let default_effort = (!efforts.is_empty())
        .then(|| current(Some(thought)).map(str::to_owned))
        .flatten()
        .filter(|d| efforts.iter().any(|e| e == d));
    Thinking {
        efforts,
        default_effort,
    }
}

/// The models a signed-in session offers (its `configOptions`' model
/// option), each with its own probed thinking levels (`thinking`), and
/// whether it takes images (`initialize`'s `promptCapabilities.image`).
pub fn models_of(
    options: &[Value],
    thinking: &HashMap<String, Thinking>,
    images: bool,
) -> Vec<ModelInfo> {
    let mut seen = HashSet::new();
    let mut names = HashSet::new();
    option(options, "model")
        .map(choices)
        .unwrap_or_default()
        .into_iter()
        .filter(|(value, _)| !value.trim().is_empty() && seen.insert(value.clone()))
        .map(|(value, name)| {
            // T3 Code's rule: a name agy lists twice is told apart by its id.
            let base = if name.trim().is_empty() {
                value.clone()
            } else {
                name
            };
            let shown = if names.contains(&base) {
                format!("{base} ({value})")
            } else {
                base.clone()
            };
            names.insert(base);
            let model_thinking = thinking.get(&value).cloned().unwrap_or_default();
            let reasoning = !model_thinking.efforts.is_empty();
            ModelInfo {
                id: value,
                name: shown,
                created: 0.0,
                facts: ModelFacts {
                    known: true,
                    image_input: Some(images),
                    image_output: false,
                    tools: Some(true),
                    reasoning,
                    efforts: model_thinking.efforts,
                    default_effort: model_thinking.default_effort,
                    mandatory_reasoning: reasoning,
                    context_window: Some(None),
                    fast: None,
                },
            }
        })
        .collect()
}

/// A test's stand-in launcher.
pub type Launcher = Arc<dyn Fn(&LaunchSpec) -> Result<Launched, String> + Send + Sync>;

/// How agy is started.
#[derive(Clone)]
pub enum Launch {
    /// In the model's box on Linux (`mcbench_sandbox::proxy::agy_command`),
    /// on the root filesystem and with the static agent its source gives.
    Sandboxed(SandboxSource),
    /// In the same box inside the app's VM on macOS, run by the guest
    /// agent (`mcbench_sandbox::vm_cli`).
    Vm(VmBox),
    /// A test's stand-in, which agy reaches the bridge from as
    /// `<bridge> tool-bridge <the run's socket>`.
    #[doc(hidden)]
    Custom {
        /// The bridge's program.
        bridge: super::BridgeCommand,
        /// The stand-in.
        launcher: Launcher,
    },
}

impl Launch {
    /// The tool bridge's command as agy starts it, for the run whose socket
    /// folder is `sock_dir`.
    fn bridge(&self, sock_dir: &Path) -> (String, Vec<String>) {
        match self {
            Launch::Sandboxed(_) | Launch::Vm(_) => (
                SANDBOX_BRIDGE.0.to_owned(),
                SANDBOX_BRIDGE.1.iter().map(|s| (*s).to_owned()).collect(),
            ),
            Launch::Custom { bridge, .. } => {
                bridge.for_address(&super::bridge_address(&sock_dir.join("mcp.sock")).to_arg())
            }
        }
    }

    /// The run's command; in the VM once it is ready, a wait that
    /// `cancel` ends with [`text::ABORTED`].
    async fn start(
        &self,
        config: &AgyConfig,
        spec: &LaunchSpec,
        cancel: &CancellationToken,
    ) -> Result<Launched, String> {
        match self {
            Launch::Sandboxed(source) => launch_box(config, source, spec),
            Launch::Vm(vm) => {
                let ready = tokio::select! {
                    ready = (vm.ready)() => ready?,
                    () = cancel.cancelled() => return Err(text::ABORTED.to_owned()),
                };
                launch_vm(config, vm, spec, ready)
            }
            Launch::Custom { launcher, .. } => launcher(spec),
        }
    }
}

/// agy's box in the app's VM (macOS): how the guest agent is reached, and
/// the host folders the VM shares (`mcbench_sandbox::macos::CliFolders`).
#[derive(Clone)]
pub struct VmBox {
    /// The program and the arguments before `vm-stream` that run
    /// `mcbench_sandbox::agent::main` (`mcbench-lite sandbox-agent`).
    pub helper: Vec<OsString>,
    /// The data folder's `harness` folder, shared at
    /// `mcbench_sandbox::vm_cli::HARNESS`.
    pub harness: PathBuf,
    /// The tools folder, shared at `mcbench_sandbox::vm_cli::TOOLS`.
    pub tools: PathBuf,
    /// The VM's socket (`mcbench_sandbox::macos::gateway`) and the root
    /// filesystem in the VM, waited for at each launch: a launch before the
    /// VM and the shell are ready waits for them, and one the shell cannot
    /// have is refused with its sentence.
    pub ready: VmReady,
}

/// [`VmBox::ready`].
pub type VmReady = Arc<
    dyn Fn() -> futures_util::future::BoxFuture<'static, Result<(PathBuf, String), String>>
        + Send
        + Sync,
>;

/// What a launcher is given: the run's host folders.
#[derive(Debug)]
pub struct LaunchSpec {
    /// The person's profile folder, agy's `HOME`.
    pub profile: PathBuf,
    /// The run's own copies of the profile's config files
    /// (`mcbench_sandbox::proxy::AGY_CONFIG_FILES`).
    pub config: PathBuf,
    /// The empty workspace, agy's working folder.
    pub workspace: PathBuf,
    /// The run's temporary folder on disk.
    pub tmp: PathBuf,
    /// The run's socket folder: `mcp.sock`, the bridge's, and the proxy's.
    pub sock_dir: PathBuf,
    /// The proxy's log.
    pub proxy_log: PathBuf,
    /// Whether the run has the person's skills of the profile: not a Bench
    /// round's.
    pub person: bool,
    /// The sign-in ([`login_shell`]) rather than the ACP server.
    pub login: bool,
    /// mcbench's tools are served on `sock_dir/mcp.sock` (a turn, not the
    /// sign-in or the model list).
    pub bridge: bool,
}

/// What a launcher returns.
pub struct Launched {
    /// The program.
    pub command: OsString,
    /// Its arguments.
    pub args: Vec<String>,
    /// Its working folder.
    pub cwd: PathBuf,
    /// Its whole environment.
    pub env: Env,
    /// The workspace as agy sees it (`session/new`'s `cwd`).
    pub workspace: String,
    /// Run once the process has exited.
    pub release: Box<dyn FnOnce() -> Result<(), String> + Send>,
}

/// Where and how agy runs.
#[derive(Clone)]
pub struct AgyConfig {
    /// The data folder; session records are under `harness/`, and the
    /// person's profile is its `antigravity` ([`AgyConfig::profile`]).
    pub data_dir: PathBuf,
    /// The tools folder's install (`agy-1.5.17`), which holds the program
    /// `antigravity`.
    pub install: PathBuf,
    /// How agy starts; `None` refuses turns and sign-ins on this platform.
    pub launch: Option<Launch>,
}

impl AgyConfig {
    /// The person's profile folder: agy's `HOME` in its box, which holds
    /// its sign-in, its sessions and its settings.
    pub fn profile(&self) -> PathBuf {
        self.data_dir.join(NAME)
    }

    /// Whether the profile's sign-in ended well ([`SIGNED_IN`]).
    pub fn stored_login(&self) -> bool {
        self.profile().join(SIGNED_IN).is_file()
    }

    /// The signed-in Google account from agy's OAuth token file
    /// (`.gemini/antigravity-acp/antigravity-oauth-token`), as `{ email, plan }`,
    /// or `None` when not signed in or the file carries no email.
    pub fn account(&self) -> Result<Option<Value>, String> {
        let file = self
            .profile()
            .join(".gemini")
            .join(APP_DATA_DIR)
            .join("antigravity-oauth-token");
        let text = match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("{}: {e}", file.display())),
        };
        let parsed = mcbench_json::parse(&text)?;
        let email = parsed
            .get("id_token_email")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        Ok(email.map(|email| json!({ "email": email, "plan": Value::Null })))
    }

    fn launch(&self) -> Result<&Launch, String> {
        self.launch.as_ref().ok_or_else(|| {
            format!(
                "The Antigravity CLI harness runs on Linux (in the model's shell), not {}",
                if cfg!(windows) {
                    "win32"
                } else {
                    std::env::consts::OS
                }
            )
        })
    }

    /// `agy acp --login` in its box, and what to release when it has
    /// ended: the egress proxy, the sign-in's workspace and temporary
    /// folder. In the VM it waits for the VM, until `cancel`.
    pub async fn login_command(
        &self,
        cancel: &CancellationToken,
    ) -> Result<(CommandSpec, Release), String> {
        let launch = self.launch()?.clone();
        let profile = self.profile();
        make_profile(&profile)?;
        let dir = self.data_dir.join("harness").join("antigravity-sign-in");
        let runtime_dir = super::runtime_dir()?;
        let spec = LaunchSpec {
            profile,
            config: runtime_dir.join("config"),
            workspace: dir.join("workspace"),
            tmp: dir.join("tmp"),
            sock_dir: runtime_dir.join("sock"),
            proxy_log: dir.join("egress.ndjson"),
            person: true,
            login: true,
            bridge: false,
        };
        let made = match prepare(&spec, &mcp_config(None, &[]), &[]) {
            Ok(()) => launch.start(self, &spec, cancel).await,
            Err(error) => Err(error),
        };
        let launched = match made {
            Ok(launched) => launched,
            Err(error) => {
                let _ = std::fs::remove_dir_all(&runtime_dir);
                return Err(error);
            }
        };
        let release = launched.release;
        let (workspace, tmp) = (spec.workspace, spec.tmp);
        Ok((
            CommandSpec {
                file: launched.command,
                args: launched.args,
                env: launched.env,
            },
            Box::new(move || {
                if let Err(error) = release() {
                    eprintln!("[antigravity] {error}");
                }
                let _ = std::fs::remove_dir_all(&runtime_dir);
                let _ = std::fs::remove_dir_all(&workspace);
                let _ = std::fs::remove_dir_all(&tmp);
            }),
        ))
    }
}

/// The profile folder, private to this account, and the mount points of
/// the config files bound over it.
fn make_profile(profile: &Path) -> Result<(), String> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder
        .create(profile)
        .map_err(|e| format!("mkdir {}: {e}", profile.display()))?;
    let config = profile.join(".gemini").join("config");
    std::fs::create_dir_all(&config).map_err(|e| format!("mkdir {}: {e}", config.display()))?;
    for name in mcbench_sandbox::proxy::AGY_CONFIG_FILES {
        let file = config.join(name);
        match std::fs::symlink_metadata(&file) {
            Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() => {}
            _ => super::codex_cli::write_no_follow(&file, b"")?,
        }
    }
    Ok(())
}

/// A run's folders and its config files: `mcp`, the hooks, and the hook's
/// program for `tools`.
fn prepare(spec: &LaunchSpec, mcp: &str, tools: &[String]) -> Result<(), String> {
    let empty = spec.config.join("empty");
    for folder in [
        &spec.config,
        &empty,
        &spec.workspace,
        &spec.tmp,
        &spec.sock_dir,
    ] {
        std::fs::create_dir_all(folder).map_err(|e| format!("mkdir {}: {e}", folder.display()))?;
    }
    for (name, text) in [
        ("mcp_config.json", mcp.to_owned()),
        ("hooks.json", hooks_json()),
        ("mcbench-pre-tool-use.py", pre_tool_use(tools)),
    ] {
        let file = spec.config.join(name);
        super::codex_cli::write_no_follow(&file, text.as_bytes())?;
    }
    Ok(())
}

/// The box launcher: `mcbench_sandbox::proxy::agy_command`.
fn launch_box(
    config: &AgyConfig,
    source: &SandboxSource,
    spec: &LaunchSpec,
) -> Result<Launched, String> {
    let files = source()?;
    let program = config.install.join("antigravity");
    if !program.is_file() {
        return Err(format!("spawn {} ENOENT", program.display()));
    }
    let command = if spec.login {
        login_shell(
            PROGRAM,
            GEMINI_DIR,
            &format!("{}/{SIGNED_IN}", mcbench_sandbox::proxy::AGY_HOME),
        )
    } else {
        let mut command = vec![PROGRAM.to_owned()];
        command.extend(acp_args(GEMINI_DIR, false));
        command
    };
    let boxed = agy_box(&mcbench_sandbox::proxy::AgyRun {
        rootfs: files.rootfs,
        image_env: files.image_env,
        relay: files.relay,
        install: config.install.clone(),
        profile: spec.profile.clone(),
        config: spec.config.clone(),
        workspace: spec.workspace.clone(),
        tmp: spec.tmp.clone(),
        sock_dir: spec.sock_dir.clone(),
        allowed_hosts: ALLOWED_HOSTS.iter().map(|h| (*h).to_owned()).collect(),
        proxy_log: spec.proxy_log.clone(),
        command,
        no_person_skills: (!spec.person).then(|| spec.config.join("empty")),
    })?;
    Ok(Launched {
        command: boxed.command,
        args: boxed.args,
        cwd: spec.workspace.clone(),
        env: boxed
            .env
            .into_iter()
            .map(|(k, v)| (k.into(), v.into()))
            .collect(),
        workspace: "/workspace".to_owned(),
        release: boxed.close_proxy,
    })
}

/// A host folder `path` under `shared` as the VM sees it, under `mount`,
/// with `/` between the parts.
fn in_vm(mount: &str, shared: &Path, path: &Path) -> Result<PathBuf, String> {
    let inside = path.strip_prefix(shared).map_err(|_| {
        format!(
            "{} is not in the VM's share {}",
            path.display(),
            shared.display()
        )
    })?;
    let mut out = mount.to_owned();
    for part in inside.components() {
        out.push('/');
        out.push_str(
            part.as_os_str()
                .to_str()
                .ok_or_else(|| format!("{} is not UTF-8", path.display()))?,
        );
    }
    Ok(PathBuf::from(out))
}

/// The VM launcher (macOS): the Linux box, in the app's VM, as the stream
/// `agy box` of the guest agent (`mcbench_sandbox::vm_cli`) through the
/// helper's `vm-stream`; the run's config files copied beside its other
/// folders in the shared `harness`; for a turn, the run's tool bridge in
/// the VM joined to the app's; `ready` is what [`VmBox::ready`] answered.
fn launch_vm(
    config: &AgyConfig,
    vm: &VmBox,
    spec: &LaunchSpec,
    (gateway, rootfs): (PathBuf, String),
) -> Result<Launched, String> {
    use mcbench_sandbox::vm_cli;
    if !config.install.join("antigravity").is_file() {
        return Err(format!(
            "spawn {} ENOENT",
            config.install.join("antigravity").display()
        ));
    }
    let run = spec
        .sock_dir
        .parent()
        .and_then(Path::file_name)
        .and_then(|n| n.to_str())
        .filter(|n| vm_cli::is_run(n))
        .ok_or_else(|| format!("{} has no run's name", spec.sock_dir.display()))?
        .to_owned();
    let dir = spec
        .workspace
        .parent()
        .ok_or_else(|| format!("{} has no folder", spec.workspace.display()))?;
    let config_dir = dir.join(format!("config-{run}"));
    std::fs::create_dir_all(&config_dir)
        .map_err(|e| format!("mkdir {}: {e}", config_dir.display()))?;
    for name in mcbench_sandbox::proxy::AGY_CONFIG_FILES {
        std::fs::copy(spec.config.join(name), config_dir.join(name))
            .map_err(|e| format!("copy {name}: {e}"))?;
    }
    let harness = |path: &Path| in_vm(vm_cli::HARNESS, &vm.harness, path);
    let command = if spec.login {
        login_shell(
            PROGRAM,
            GEMINI_DIR,
            &format!("{}/{SIGNED_IN}", mcbench_sandbox::proxy::AGY_HOME),
        )
    } else {
        let mut command = vec![PROGRAM.to_owned()];
        command.extend(acp_args(GEMINI_DIR, false));
        command
    };
    let run_spec = mcbench_sandbox::proxy::AgyRun {
        rootfs: PathBuf::from(rootfs),
        image_env: Vec::new(),
        relay: PathBuf::from(vm_cli::AGENT),
        install: in_vm(vm_cli::TOOLS, &vm.tools, &config.install)?,
        profile: PathBuf::from(vm_cli::PROFILE),
        config: harness(&config_dir)?,
        workspace: harness(&spec.workspace)?,
        tmp: harness(&spec.tmp)?,
        sock_dir: PathBuf::from(vm_cli::sock_dir(&run)),
        allowed_hosts: ALLOWED_HOSTS.iter().map(|h| (*h).to_owned()).collect(),
        proxy_log: harness(&spec.proxy_log)?,
        command,
        // A Bench round's box hides the profile's skills, as on Linux.
        no_person_skills: if spec.person {
            None
        } else {
            let empty = config_dir.join("empty");
            std::fs::create_dir_all(&empty)
                .map_err(|e| format!("mkdir {}: {e}", empty.display()))?;
            Some(harness(&empty)?)
        },
    };
    let mut args: Vec<String> = vm.helper[1..]
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    args.extend([
        "vm-stream".to_owned(),
        gateway.to_string_lossy().into_owned(),
        "agy".to_owned(),
        "box".to_owned(),
        run.clone(),
        run_spec.proxy_log.to_string_lossy().into_owned(),
        run_spec.allowed_hosts.join(","),
        "--".to_owned(),
    ]);
    args.extend(mcbench_sandbox::proxy::agy_box_args(
        &run_spec,
        mcbench_sandbox::macos::GUEST_USER,
    ));
    let bridge = if spec.bridge {
        match vm_bridge(&gateway, &run, &spec.sock_dir.join("mcp.sock")) {
            Ok(joined) => Some(joined),
            Err(error) => {
                let _ = std::fs::remove_dir_all(&config_dir);
                return Err(error);
            }
        }
    } else {
        None
    };
    Ok(Launched {
        command: vm.helper[0].clone(),
        args,
        cwd: spec.workspace.clone(),
        env: super::cli_env(&[]),
        workspace: "/workspace".to_owned(),
        release: Box::new(move || {
            if let Some(joined) = bridge {
                joined.stop();
            }
            let _ = std::fs::remove_dir_all(&config_dir);
            Ok(())
        }),
    })
}

/// The run's tool bridge in the VM, joined to the app's.
#[cfg(unix)]
fn vm_bridge(
    gateway: &Path,
    run: &str,
    socket: &Path,
) -> Result<mcbench_sandbox::vm_cli::Joined, String> {
    mcbench_sandbox::vm_cli::join_bridge(gateway, run, socket)
}

/// The VM is macOS's.
#[cfg(not(unix))]
fn vm_bridge(_: &Path, _: &str, _: &Path) -> Result<Stopped, String> {
    Err("The Antigravity CLI's VM runs on macOS".to_owned())
}

/// Nothing to stop where no VM runs.
#[cfg(not(unix))]
struct Stopped;

#[cfg(not(unix))]
impl Stopped {
    fn stop(&self) {}
}

/// `mcbench-sandbox`'s box for agy (Linux only).
fn agy_box(
    run: &mcbench_sandbox::proxy::AgyRun,
) -> Result<mcbench_sandbox::proxy::BoxCommand, String> {
    #[cfg(unix)]
    {
        mcbench_sandbox::proxy::agy_command(run)
    }
    #[cfg(not(unix))]
    {
        let _ = run;
        Err("The Antigravity CLI's box needs Linux".to_owned())
    }
}

/// One JSON-RPC message as a line.
fn line(message: &Value) -> Vec<u8> {
    let mut text = serde_json::to_string(message).expect("JSON");
    text.push('\n');
    text.into_bytes()
}

fn request(id: u64, method: &str, params: Value) -> Vec<u8> {
    line(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
}

/// `initialize`, as mcbench names itself.
fn initialize() -> Vec<u8> {
    request(
        INITIALIZE,
        "initialize",
        json!({
            "protocolVersion": PROTOCOL_VERSION,
            "clientCapabilities": { "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false },
            "clientInfo": { "name": "mcbench-lite", "title": "mcbench-lite", "version": env!("CARGO_PKG_VERSION") },
        }),
    )
}

/// Whether `initialize`'s answer says agy takes an appended system prompt.
fn appends_system_prompt(result: &Value) -> bool {
    result["agentCapabilities"]["_meta"]["antigravity"]["systemPrompt"]["append"] == json!(true)
}

/// The JSON-RPC error of an answer, as a turn's failure.
fn error_of(message: &Value) -> Option<String> {
    let error = message.get("error")?;
    let text = error
        .get("message")
        .filter(|m| truthy(Some(m)))
        .map(js_string)
        .unwrap_or_else(|| mcbench_json::stringify(error));
    Some(format!("{FAILED}{text}"))
}

struct Session {
    relay: Relay,
    run: Option<JsonLinesRun>,
    closed: CancellationToken,
    turn: Option<Arc<Mutex<Turn>>>,
}

#[derive(Default)]
struct Core {
    by_chat: HashMap<String, u64>,
    sessions: HashMap<u64, Session>,
    next: u64,
}

struct Inner {
    config: AgyConfig,
    core: Mutex<Core>,
    models: Mutex<Option<(tokio::time::Instant, Vec<ModelInfo>)>>,
    watch: Arc<ExtrasWatch>,
    /// The probe in flight ([`probed`]).
    probing: Mutex<Option<Probing>>,
}

/// A probe in flight, which every ask while it runs awaits.
type Probing = futures_util::future::Shared<
    futures_util::future::BoxFuture<'static, Result<Arc<Probe>, String>>,
>;

/// The Antigravity CLI provider.
pub struct AgyCli {
    inner: Arc<Inner>,
}

impl AgyCli {
    /// The provider.
    pub fn new(config: AgyConfig) -> Self {
        AgyCli {
            inner: Arc::new(Inner {
                config,
                core: Mutex::new(Core::default()),
                models: Mutex::new(None),
                watch: Arc::default(),
                probing: Mutex::new(None),
            }),
        }
    }

    /// What a turn reports of agy's commands against the last
    /// [`AgyCli::extras`].
    pub fn extras_watch(&self) -> Arc<ExtrasWatch> {
        Arc::clone(&self.inner.watch)
    }

    /// agy's commands and skills for `chat` (or a chat not yet made): the
    /// `available_commands_update` of a probe session (`probed`), only
    /// those mcbench offers ([`extras::agy_commands`]), and the skills of
    /// the profile and the chat's workspace ([`extras::agy_skills`]).
    pub async fn extras(&self, chat: Option<&str>) -> Result<CliExtras, String> {
        let config = &self.inner.config;
        let listed = probed(&self.inner)
            .await?
            .commands
            .clone()
            .unwrap_or_default();
        self.inner.watch.read(
            listed
                .iter()
                .filter_map(|c| c.get("name").and_then(Value::as_str).map(str::to_owned))
                .collect(),
        );
        let workspace =
            chat.map(|c| super::conversation_dir(&config.data_dir, c).join("workspace"));
        let skills = extras::agy_skills(&config.profile(), workspace.as_deref())?;
        Ok(CliExtras {
            provider: NAME.to_owned(),
            commands: extras::agy_commands(&listed, &skills),
            skills,
        })
    }

    /// The configuration it runs with.
    pub fn config(&self) -> &AgyConfig {
        &self.inner.config
    }

    /// One completion of a turn: delivers the stored result of the chat's
    /// pending call, or ends any previous run and starts one.
    pub async fn complete_turn(
        &self,
        request: &CompletionRequest,
        on_delta: &mut (dyn FnMut(Delta) + Send),
        cancel: &CancellationToken,
    ) -> Result<Map<String, Value>, ProviderError> {
        let request = HarnessRequest::from_completion(request).map_err(completion::failure)?;
        let (waiter, deltas, done) = Waiter::new(true);
        let fresh = {
            let mut core = self.inner.core.lock().unwrap();
            let key = request.conversation_id().map(str::to_owned);
            let existing = key.as_ref().and_then(|k| core.by_chat.get(k).copied());
            let pending = existing
                .and_then(|sid| core.sessions.get(&sid))
                .and_then(|s| s.relay.pending_id().map(str::to_owned));
            let result = match pending {
                Some(id) => {
                    super::pending_result(&request.values(), &id).map_err(completion::failure)?
                }
                None => None,
            };
            if let (Some(result), Some(sid)) = (result, existing) {
                let delivered = core.sessions.get_mut(&sid).unwrap().relay.deliver(result);
                settle(&mut core, sid);
                delivered.map_err(completion::failure)?;
                core.sessions.get_mut(&sid).unwrap().relay.next(waiter);
                settle(&mut core, sid);
                None
            } else {
                if let Some(sid) = existing {
                    if let Some(session) = core.sessions.get_mut(&sid) {
                        session.relay.close();
                    }
                    settle(&mut core, sid);
                }
                let relay = Relay::new(
                    "Antigravity",
                    cancel.is_cancelled().then_some(text::ABORTED),
                )
                .map_err(completion::failure)?;
                core.next += 1;
                let sid = core.next;
                let closed = CancellationToken::new();
                core.sessions.insert(
                    sid,
                    Session {
                        relay,
                        run: None,
                        closed: closed.clone(),
                        turn: None,
                    },
                );
                if let Some(key) = &key {
                    core.by_chat.insert(key.clone(), sid);
                }
                let weak = Arc::downgrade(&self.inner);
                completion::watch_abort(cancel, closed, move || {
                    if let Some(inner) = weak.upgrade() {
                        let mut core = inner.core.lock().unwrap();
                        if let Some(session) = core.sessions.get_mut(&sid) {
                            session.relay.abort(text::ABORTED);
                        }
                        settle(&mut core, sid);
                    }
                });
                core.sessions.get_mut(&sid).unwrap().relay.next(waiter);
                Some(sid)
            }
        };
        if let Some(sid) = fresh {
            let started = start(&self.inner, sid, &request, cancel).await;
            let mut core = self.inner.core.lock().unwrap();
            if let Err(error) = started {
                if let Some(session) = core.sessions.get_mut(&sid) {
                    session.relay.close();
                }
                settle(&mut core, sid);
                return Err(completion::failure(error));
            }
            settle(&mut core, sid);
        }
        completion::read_answer(deltas, done, on_delta)
            .await
            .map_err(completion::failure)
    }

    /// Ends the chat's run, if any.
    pub fn close_chat(&self, conversation_id: &str) {
        let mut core = self.inner.core.lock().unwrap();
        if let Some(sid) = core.by_chat.get(conversation_id).copied() {
            if let Some(session) = core.sessions.get_mut(&sid) {
                session.relay.close();
            }
            settle(&mut core, sid);
        }
    }

    /// How many runs are open, for tests.
    #[doc(hidden)]
    pub fn live_sessions(&self) -> usize {
        self.inner.core.lock().unwrap().sessions.len()
    }

    /// The chat's harness folder goes (agy's own record of the session stays
    /// in the person's profile).
    pub fn destroy(&self, conversation_id: &str) {
        let _ = std::fs::remove_dir_all(super::conversation_dir(
            &self.inner.config.data_dir,
            conversation_id,
        ));
    }

    /// The models of the signed-in account: a session's model option and
    /// each model's probed thinking levels ([`models_of`]), cached for
    /// [`MODELS_TTL`].
    pub async fn list_models(&self) -> Result<Vec<ModelInfo>, String> {
        if let Some((at, models)) = &*self.inner.models.lock().unwrap()
            && at.elapsed() <= MODELS_TTL
        {
            return Ok(models.clone());
        }
        let models = catalogue(&self.inner).await?;
        *self.inner.models.lock().unwrap() = Some((tokio::time::Instant::now(), models.clone()));
        Ok(models)
    }

    /// Clears the cached model list so the next read re-probes Antigravity.
    pub fn forget_models(&self) {
        *self.inner.models.lock().unwrap() = None;
    }
}

#[async_trait]
impl Provider for AgyCli {
    fn id(&self) -> ProviderId {
        ProviderId::Antigravity
    }

    async fn complete(
        &self,
        request: &CompletionRequest,
        on_delta: &mut (dyn FnMut(Delta) + Send),
        cancel: &CancellationToken,
    ) -> Result<AssistantMessage, ProviderError> {
        let tracked = completion::Tracked::start(ProviderId::Antigravity, request);
        let reply = {
            let mut noted = |delta: Delta| {
                tracked.note(&delta);
                on_delta(delta);
            };
            self.complete_turn(request, &mut noted, cancel).await
        };
        tracked.finish(reply, cancel)
    }

    async fn models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        self.list_models().await.map_err(completion::failure)
    }

    async fn model_info(&self, model: &str) -> Result<ModelFacts, ProviderError> {
        Ok(self
            .models()
            .await?
            .into_iter()
            .find(|m| m.id == model)
            .map(|m| m.facts)
            .unwrap_or_else(ModelFacts::unknown))
    }

    async fn close_session(&self, conversation_id: &str) {
        self.close_chat(conversation_id);
    }
}

impl Drop for AgyCli {
    fn drop(&mut self) {
        let core = self.inner.core.lock().unwrap();
        for session in core.sessions.values() {
            if let Some(run) = &session.run {
                run.stop();
            }
        }
    }
}

/// After a relay operation: a closed run that was running is stopped
/// ([`stop_run`]), and is forgotten.
fn settle(core: &mut Core, sid: u64) {
    let Some(session) = core.sessions.get_mut(&sid) else {
        return;
    };
    let Some(was_running) = session.relay.take_close() else {
        return;
    };
    session.closed.cancel();
    if was_running && let Some(run) = &session.run {
        let id = session
            .turn
            .as_ref()
            .and_then(|t| t.lock().unwrap().session.clone());
        stop_run(run, id.as_deref());
    }
    core.sessions.remove(&sid);
    core.by_chat.retain(|_, s| *s != sid);
}

/// A stopped turn: `session/cancel` (once agy named its session), agy's
/// stdin closed, and the process ended after [`STOP_GRACE`] if it has not
/// ended by itself.
fn stop_run(run: &JsonLinesRun, session: Option<&str>) {
    if let Some(id) = session {
        run.write(line(
            &json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": { "sessionId": id } }),
        ));
    }
    run.end_input();
    let run = run.clone();
    tokio::spawn(async move {
        tokio::time::sleep(STOP_GRACE).await;
        run.stop();
    });
}

struct Host {
    inner: Weak<Inner>,
    sid: u64,
    prefix: String,
    tools: Vec<ToolSchema>,
}

struct CallGuard {
    inner: Weak<Inner>,
    sid: u64,
    id: String,
    serial: u64,
    answered: bool,
}

impl Drop for CallGuard {
    fn drop(&mut self) {
        if self.answered {
            return;
        }
        if let Some(inner) = self.inner.upgrade() {
            let mut core = inner.core.lock().unwrap();
            if let Some(session) = core.sessions.get_mut(&self.sid) {
                session.relay.cancel_call(&self.id, self.serial);
            }
        }
    }
}

#[async_trait]
impl BridgeHost for Host {
    fn tools(&self) -> Vec<ToolSchema> {
        self.tools.clone()
    }

    async fn call(
        &self,
        name: &str,
        arguments: Value,
        call_id: &str,
        _tool_use_id: Option<&str>,
        _cancel: &CancellationToken,
    ) -> Result<Vec<McpContent>, String> {
        let id = format!("{}:{call_id}", self.prefix);
        let inner = self
            .inner
            .upgrade()
            .ok_or_else(|| text::TURN_ENDED.to_owned())?;
        let (answer, serial) = {
            let mut core = inner.core.lock().unwrap();
            let session = core
                .sessions
                .get_mut(&self.sid)
                .ok_or_else(|| text::TURN_ENDED.to_owned())?;
            session.relay.call(&id, name, arguments)
        };
        let mut guard = CallGuard {
            inner: self.inner.clone(),
            sid: self.sid,
            id,
            serial,
            answered: false,
        };
        let answer = answer
            .await
            .unwrap_or_else(|_| Err(text::TURN_ENDED.to_owned()));
        guard.answered = true;
        answer.map(|blocks| blocks.into_iter().map(McpContent).collect())
    }
}

/// What a turn's ACP exchange knows: what it asks agy for, and how far it
/// has come.
struct Turn {
    model: String,
    effort: Option<String>,
    system: String,
    prompt: Vec<Value>,
    /// The stored session the turn loads.
    resume: Option<String>,
    tools: Vec<String>,
    workspace: String,
    /// The chat and its request, when the session is recorded.
    record: Option<(String, super::Terms, Option<String>)>,
    data_dir: PathBuf,
    /// agy's session, once it answered `session/new` or `session/load`.
    session: Option<String>,
    options: Vec<Value>,
    /// `session/prompt` was answered: later updates are not this turn's.
    answered: bool,
    /// Where the commands agy lists in the turn are reported.
    watch: Arc<ExtrasWatch>,
}

impl Turn {
    /// What follows the answer to the request `after`, once the session is
    /// in: the model, then the thinking level (each when the session's is
    /// another), then the prompt.
    fn next(&self, after: u64) -> Vec<u8> {
        let session = self.session.as_deref().expect("a session");
        if after < MODEL {
            let model = option(&self.options, "model");
            if current(model) != Some(self.model.as_str()) {
                return request(
                    MODEL,
                    "session/set_config_option",
                    json!({ "sessionId": session, "configId": "model", "value": self.model }),
                );
            }
        }
        if after < EFFORT {
            let level = option(&self.options, "thought_level");
            if let (Some(effort), Some(level)) = (&self.effort, level)
                && current(Some(level)) != Some(effort.as_str())
            {
                return request(
                    EFFORT,
                    "session/set_config_option",
                    json!({ "sessionId": session, "configId": level["id"], "value": effort }),
                );
            }
        }
        request(
            PROMPT,
            "session/prompt",
            json!({ "sessionId": session, "prompt": self.prompt }),
        )
    }
}

/// One message agy wrote, for the turn `turn` relayed by `relay`.
fn handle(
    turn: &mut Turn,
    relay: &mut Relay,
    run: &JsonLinesRun,
    message: &Value,
) -> Result<(), String> {
    let method = message.get("method").and_then(Value::as_str);
    let id = message.get("id");
    match (method, id) {
        (Some("session/request_permission"), Some(id)) => {
            let (answer, denied) =
                permission_answer(&message["params"], &turn.tools, turn.session.as_deref());
            run.write(line(
                &json!({ "jsonrpc": "2.0", "id": id, "result": answer }),
            ));
            if let Some(title) = denied {
                relay.notice("warning", Some(&json!(format!("{DENIED}{title}"))));
            }
            Ok(())
        }
        (Some(_), Some(id)) => {
            run.write(line(&json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "Method not found" } })));
            Ok(())
        }
        (Some("session/update"), None) => {
            let params = &message["params"];
            let ours = turn.session.is_some()
                && params.get("sessionId").and_then(Value::as_str) == turn.session.as_deref();
            // Before the session's answer, `session/load` replays the
            // session's history; after the prompt's, nothing is this turn's.
            if turn.session.is_none() || turn.answered {
                return Ok(());
            }
            if !ours {
                return worker_update(turn, &params["update"]);
            }
            update(turn, relay, &params["update"])
        }
        (Some(_), None) => Ok(()),
        (None, Some(id)) => {
            if let Some(error) = error_of(message) {
                return Err(error);
            }
            let result = &message["result"];
            let Some(id) = id.as_u64() else {
                return Ok(());
            };
            match id {
                INITIALIZE => {
                    if !appends_system_prompt(result) {
                        return Err(NO_SYSTEM_PROMPT.to_owned());
                    }
                    let meta =
                        json!({ "antigravity": { "systemPrompt": { "append": turn.system } } });
                    run.write(match &turn.resume {
                        Some(session) => request(
                            SESSION,
                            "session/load",
                            json!({ "sessionId": session, "cwd": turn.workspace, "mcpServers": [], "_meta": meta }),
                        ),
                        None => request(
                            SESSION,
                            "session/new",
                            json!({ "cwd": turn.workspace, "mcpServers": [], "_meta": meta }),
                        ),
                    });
                    Ok(())
                }
                SESSION => {
                    let session = match &turn.resume {
                        Some(session) => session.clone(),
                        None => result
                            .get("sessionId")
                            .and_then(Value::as_str)
                            .filter(|id| super::is_uuid(id))
                            .ok_or_else(|| NOT_A_SESSION_ID.to_owned())?
                            .to_owned(),
                    };
                    if let Some((chat, terms, last_seen)) = &turn.record {
                        let mut record: Record = Map::new();
                        record.insert("sessionId".to_owned(), json!(session));
                        record.insert("instructions".to_owned(), json!(terms.instructions));
                        record.insert("resolution".to_owned(), json!(terms.resolution));
                        if let Some(id) = last_seen {
                            record.insert("lastSeen".to_owned(), json!(id));
                        }
                        super::write_session(&turn.data_dir, chat, NAME, &record)?;
                    }
                    turn.session = Some(session);
                    turn.options = config_options(result);
                    relay.started();
                    run.write(turn.next(SESSION));
                    Ok(())
                }
                MODEL | EFFORT => {
                    if result.get("configOptions").is_some() {
                        turn.options = config_options(result);
                    }
                    run.write(turn.next(id));
                    Ok(())
                }
                PROMPT => {
                    turn.answered = true;
                    if let Some(usage) = result.get("usage").filter(|u| u.is_object()) {
                        relay.update(None, None, Some(usage_of(usage)));
                    }
                    let reason = result
                        .get("stopReason")
                        .map(js_string)
                        .unwrap_or_else(|| "undefined".to_owned());
                    run.end_input();
                    match reason.as_str() {
                        "end_turn" => relay.finish(None, None),
                        "cancelled" => relay.finish(Some(format!("{FAILED}{reason}")), None),
                        _ => {
                            relay.notice("warning", Some(&json!(format!("{ENDED_EARLY}{reason}"))));
                            relay.finish(None, None);
                        }
                    }
                    Ok(())
                }
                _ => Ok(()),
            }
        }
        (None, None) => Ok(()),
    }
}

fn config_options(result: &Value) -> Vec<Value> {
    result
        .get("configOptions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// One `session/update` of the turn.
fn update(turn: &mut Turn, relay: &mut Relay, update: &Value) -> Result<(), String> {
    let kind = update.get("sessionUpdate").and_then(Value::as_str);
    let text = || {
        let content = update.get("content");
        (content.and_then(|c| c.get("type")) == Some(&json!("text")))
            .then(|| content.and_then(|c| c.get("text")).map(js_string))
            .flatten()
    };
    match kind {
        Some("agent_message_chunk") => relay.update(text().as_deref(), None, None),
        Some("agent_thought_chunk") => relay.update(None, text().as_deref(), None),
        Some("available_commands_update") => turn.watch.reported(
            update
                .get("availableCommands")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|c| c.get("name").and_then(Value::as_str).map(str::to_owned))
                .collect(),
        ),
        Some("usage_update") => {
            if let Some(used) = update.get("used").filter(|u| u.is_number()) {
                relay.set_context_tokens(used.clone());
            }
        }
        Some("plan") => {
            let entries = update.get("entries").and_then(Value::as_array);
            let plan: Vec<Value> = entries
                .into_iter()
                .flatten()
                .map(|entry| {
                    let status = match entry.get("status").and_then(Value::as_str) {
                        Some("completed") => "done",
                        Some("in_progress") => "active",
                        _ => "pending",
                    };
                    json!({ "text": entry.get("content").cloned().unwrap_or(Value::Null), "status": status })
                })
                .collect();
            relay.set_plan(Value::Array(plan));
        }
        Some("tool_call" | "tool_call_update") => {
            let title = update.get("title").and_then(Value::as_str);
            let input = update.get("rawInput");
            let tool_kind = update.get("kind").and_then(Value::as_str);
            if let Some(title) = title {
                let step = tool_step(Some(title), tool_kind, input, &turn.tools);
                if step == Step::Steps {
                    if let Some(plan) = steps_plan(input) {
                        relay.set_plan(plan);
                    }
                    return Ok(());
                }
                if matches!(step, Step::Mcbench(_)) {
                    return Ok(());
                }
            }
            if let Some(id) = update.get("toolCallId").and_then(Value::as_str)
                && (title.is_some() || relay.has_activity(id))
            {
                let activity = agy_activity(id, title, tool_kind, update);
                relay.record_activity(activity);
            }
        }
        _ => {}
    }
    Ok(())
}

/// Maps an Antigravity ACP `tool_call` / `tool_call_update` payload onto a
/// unified harness activity record for the work log.
fn agy_activity(id: &str, title: Option<&str>, kind: Option<&str>, update: &Value) -> Value {
    let tool = match kind {
        Some("execute") => "bash",
        Some("read") => "read",
        Some("edit" | "delete" | "move") => "edit",
        Some("search") => "search",
        Some("fetch") => "web_search",
        Some("think") => "think",
        _ => "tool",
    };
    let raw_input = update.get("rawInput");
    let field = |keys: &[&str]| {
        raw_input.and_then(|obj| {
            keys.iter()
                .find_map(|k| obj.get(*k).and_then(Value::as_str))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
    };
    let command = field(&["CommandLine", "command_line", "commandLine", "command"]);
    let path = field(&["Path", "AbsolutePath", "TargetFile", "path", "file_path"]);
    let query = field(&["Query", "query", "Url", "url"]);
    let summary = match tool {
        "bash" => command.clone(),
        "read" | "edit" => path.clone(),
        "search" | "web_search" => query.clone(),
        _ => None,
    }
    .or_else(|| {
        title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    })
    .unwrap_or_default();
    let input = command.or_else(|| {
        raw_input
            .filter(|v| !v.is_null())
            .map(|v| mcbench_json::stringify_pretty(v, 2))
    });
    let output = agy_tool_output(update);
    let status = match update.get("status").and_then(Value::as_str) {
        Some("completed") => "ok",
        Some("failed") => "failed",
        Some("cancelled") => "cancelled",
        _ => "running",
    };
    let error = (status == "failed").then(|| output.clone()).flatten();
    super::relay::activity_entry(id, tool, &summary, input, output, status, error)
}

fn agy_tool_output(update: &Value) -> Option<String> {
    if let Some(raw) = update.get("rawOutput") {
        if let Some(s) = raw.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            return Some(s.to_owned());
        }
        if let Some(obj) = raw.as_object() {
            for key in [
                "combinedOutput",
                "combined_output",
                "output",
                "text",
                "error",
            ] {
                if let Some(s) = obj
                    .get(key)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return Some(s.to_owned());
                }
            }
        }
    }
    let blocks = update.get("content").and_then(Value::as_array)?;
    let texts: Vec<String> = blocks
        .iter()
        .filter_map(|b| {
            b.get("content")
                .and_then(|c| c.get("text"))
                .or_else(|| b.get("text"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .collect();
    (!texts.is_empty()).then(|| texts.join("\n"))
}

/// One `session/update` of another session than the turn's (a worker's):
/// workers run inside the sandboxed box with their own tools and mcbench's
/// tools; their updates do not alter the turn's reply or plan.
fn worker_update(_turn: &mut Turn, _update: &Value) -> Result<(), String> {
    Ok(())
}

/// The prompt as ACP content: its text, then its images.
fn prompt_blocks(text: String, images: Vec<super::PromptImage>) -> Vec<Value> {
    let mut blocks = vec![json!({ "type": "text", "text": text })];
    for image in images {
        blocks.push(json!({ "type": "image", "mimeType": image.mime_type, "data": image.data }));
    }
    blocks
}

/// A run's host folders under the chat folder `dir` (or a one-shot's) and
/// the runtime folder.
fn run_spec(
    config: &AgyConfig,
    dir: &Path,
    runtime_dir: &Path,
    login: bool,
    person: bool,
) -> LaunchSpec {
    let run = runtime_dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    LaunchSpec {
        profile: config.profile(),
        config: runtime_dir.join("config"),
        workspace: dir.join("workspace"),
        tmp: dir.join(format!("tmp-{run}")),
        sock_dir: runtime_dir.join("sock"),
        proxy_log: dir.join("egress.ndjson"),
        person,
        login,
        bridge: false,
    }
}

/// Starts a turn's agy; `cancel` (the turn's stop) ends a wait for the VM.
async fn start(
    inner: &Arc<Inner>,
    sid: u64,
    request: &HarnessRequest,
    cancel: &CancellationToken,
) -> Result<(), String> {
    let config = &inner.config;
    let launch = config.launch()?.clone();
    let messages = request.values();
    let conversation_id = request.conversation_id().map(str::to_owned);
    let transcript = request.transcript();
    let record = match &conversation_id {
        Some(id) => super::read_session(&config.data_dir, id, NAME)?,
        None => None,
    };
    let terms = super::session_terms(&messages);
    let resume = match (transcript, &record) {
        (Some(transcript), Some(record)) => {
            record.get("instructions") == Some(&json!(terms.instructions))
                && super::session_continues(Some(record), transcript)
        }
        _ => false,
    };
    if let Some(id) = &conversation_id {
        super::forget_session(&config.data_dir, id, NAME)?;
    }
    let request_id = transcript.and_then(|t| t.last()).map(|m| m.id.clone());
    // agy streams its reply: a resumed session lacks a changed resolution
    // and a reply the user stopped while it streamed.
    let (sections, images) = if resume {
        let record = record.as_ref().unwrap();
        let mut notes = super::resolution_note(record, &messages);
        notes.extend(super::stopped_reply_note(record, transcript.unwrap()));
        super::harness_sections(&messages, false, notes)?
    } else {
        super::harness_sections(&messages, true, Vec::new())?
    };
    if let Some(refused) = sections
        .last()
        .and_then(|request| extras::refused_command(NAME, request))
    {
        return Err(refused);
    }
    let prompt = extras::agy_text(&sections);
    let dir = match &conversation_id {
        Some(id) => super::conversation_dir(&config.data_dir, id),
        None => {
            let harness = config.data_dir.join("harness");
            std::fs::create_dir_all(&harness)
                .map_err(|e| format!("mkdir {}: {e}", harness.display()))?;
            super::mkdtemp(&harness.join(".antigravity-one-shot-"))?
        }
    };
    let one_shot = conversation_id.is_none();
    let runtime_dir = match super::runtime_dir() {
        Ok(runtime_dir) => runtime_dir,
        Err(error) => {
            if one_shot {
                let _ = std::fs::remove_dir_all(&dir);
            }
            return Err(error);
        }
    };
    let mut spec = run_spec(config, &dir, &runtime_dir, false, request.chat);
    spec.bridge = true;
    let cleanup = {
        let (runtime_dir, dir, tmp) = (runtime_dir.clone(), dir.clone(), spec.tmp.clone());
        move || {
            let _ = std::fs::remove_dir_all(&runtime_dir);
            let _ = std::fs::remove_dir_all(&tmp);
            // A one-shot run (a title, a prompt rewrite) keeps nothing.
            if one_shot {
                let _ = std::fs::remove_dir_all(&dir);
            }
        }
    };
    let tools = request.tool_names();
    let (bridge, bridge_args) = launch.bridge(&spec.sock_dir);
    let host = Arc::new(Host {
        inner: Arc::downgrade(inner),
        sid,
        prefix: super::random_uuid().chars().take(8).collect(),
        tools: request.tools.clone(),
    });
    // The bridge listens before agy starts (the VM's bridge joins it).
    let served = make_profile(&spec.profile)
        .and_then(|()| {
            prepare(
                &spec,
                &mcp_config(Some((&bridge, &bridge_args)), &tools),
                &tools,
            )
        })
        .and_then(|()| {
            bridge::serve(
                &super::bridge_address(&spec.sock_dir.join("mcp.sock")),
                host,
            )
        });
    let server = match served {
        Ok(server) => server,
        Err(error) => {
            cleanup();
            return Err(error);
        }
    };
    let launched = match launch.start(config, &spec, cancel).await {
        Ok(launched) => launched,
        Err(error) => {
            server.stop();
            cleanup();
            return Err(error);
        }
    };
    let Launched {
        command,
        args,
        cwd,
        env,
        workspace,
        release,
    } = launched;
    let release = move || {
        server.stop();
        release()
    };
    let mut core = inner.core.lock().unwrap();
    // Stopped while launching: nothing was spawned.
    if !core.sessions.contains_key(&sid) {
        drop(core);
        let released = release();
        cleanup();
        return released;
    }
    let turn = Arc::new(Mutex::new(Turn {
        model: request.model.clone(),
        effort: request.effort.clone().filter(|e| !e.is_empty()),
        system: super::system_text(&messages),
        prompt: prompt_blocks(prompt, images),
        resume: if resume {
            record
                .as_ref()
                .and_then(|r| r.get("sessionId"))
                .map(js_string)
        } else {
            None
        },
        tools,
        workspace,
        record: match (&conversation_id, transcript) {
            (Some(id), Some(_)) => Some((id.clone(), terms, request_id)),
            _ => None,
        },
        data_dir: config.data_dir.clone(),
        session: None,
        options: Vec::new(),
        answered: false,
        watch: Arc::clone(&inner.watch),
    }));
    let weak = Arc::downgrade(inner);
    let on_line = {
        let weak = weak.clone();
        let turn = turn.clone();
        Box::new(move |message: Value| -> Result<(), String> {
            let Some(inner) = weak.upgrade() else {
                return Ok(());
            };
            let mut core = inner.core.lock().unwrap();
            let Some(session) = core.sessions.get_mut(&sid) else {
                return Ok(());
            };
            let Some(run) = session.run.clone() else {
                return Ok(());
            };
            let handled = handle(
                &mut turn.lock().unwrap(),
                &mut session.relay,
                &run,
                &message,
            );
            settle(&mut core, sid);
            handled
        })
    };
    let done = {
        let turn = turn.clone();
        Box::new(move |outcome: Result<process::Exit, String>| {
            if let Some(inner) = weak.upgrade() {
                let mut core = inner.core.lock().unwrap();
                let answered = turn.lock().unwrap().answered;
                let error = match outcome {
                    Err(error) => Some(error),
                    Ok(exit) if !answered => Some(format!(
                        "{}{}{}{}",
                        EXITED.0,
                        exit.code_or_signal(),
                        EXITED.1,
                        exit.stderr
                    )),
                    Ok(_) => None,
                };
                if let Some(session) = core.sessions.get_mut(&sid) {
                    session.relay.finish(error, None);
                    settle(&mut core, sid);
                }
            }
            let released = release();
            cleanup();
            if let Err(error) = released {
                eprintln!("[antigravity] {error}");
            }
        })
    };
    let run = process::run_json_lines(
        process::Launch {
            name: "The Antigravity CLI",
            command: &command,
            args: &args,
            cwd: &cwd,
            env: &env,
        },
        initialize(),
        true,
        on_line,
        Box::new(|| {}),
        done,
    )?;
    if let Some(session) = core.sessions.get_mut(&sid) {
        session.run = Some(run);
        session.turn = Some(turn);
    }
    Ok(())
}

/// What a probe session of agy found: its config options, each model's
/// probed thinking levels, whether it takes images, and the commands it listed.
struct Probe {
    options: Vec<Value>,
    thinking: HashMap<String, Thinking>,
    images: bool,
    commands: Option<Vec<Value>>,
}

/// How long a probe waits, after its session's answer, for agy's
/// `available_commands_update`.
const COMMANDS_WAIT: Duration = Duration::from_secs(10);

/// The provider's probe: one in flight, which an ask while it runs joins
/// for its answer, so the model list and the extras' reads and rescans
/// never stack probes while the VM is still being made; the next ask after
/// it has ended starts another.
async fn probed(inner: &Arc<Inner>) -> Result<Arc<Probe>, String> {
    let running = {
        let mut slot = inner.probing.lock().unwrap();
        match &*slot {
            Some(running) => running.clone(),
            None => {
                let (config, weak) = (inner.config.clone(), Arc::downgrade(inner));
                let task = tokio::spawn(async move {
                    let probed = probe(&config).await.map(Arc::new);
                    if let Some(inner) = weak.upgrade() {
                        *inner.probing.lock().unwrap() = None;
                    }
                    probed
                });
                let running = futures_util::FutureExt::shared(Box::pin(async move {
                    task.await.expect("the probe does not panic")
                })
                    as futures_util::future::BoxFuture<'static, _>);
                *slot = Some(running.clone());
                running
            }
        }
    };
    running.await
}

/// agy started in its box with no MCP server, `initialize`, then
/// `session/new`: its answer's config options and the first
/// `available_commands_update` that follows (none when agy sends none
/// within [`COMMANDS_WAIT`]).
async fn probe(config: &AgyConfig) -> Result<Probe, String> {
    let launch = config.launch()?.clone();
    let harness = config.data_dir.join("harness");
    std::fs::create_dir_all(&harness).map_err(|e| format!("mkdir {}: {e}", harness.display()))?;
    let dir = super::mkdtemp(&harness.join(".antigravity-models-"))?;
    let runtime_dir = super::runtime_dir()?;
    // The probe lists a chat's.
    let spec = run_spec(config, &dir, &runtime_dir, false, true);
    let cleanup = {
        let (dir, runtime_dir) = (dir.clone(), runtime_dir.clone());
        move || {
            let _ = std::fs::remove_dir_all(&dir);
            let _ = std::fs::remove_dir_all(&runtime_dir);
        }
    };
    // No MCP server: this session only lists what agy has. A probe has no
    // stop of its own: the app's stopping ends the VM's wait.
    let launched = match make_profile(&spec.profile)
        .and_then(|()| prepare(&spec, &mcp_config(None, &[]), &[]))
    {
        Ok(()) => launch.start(config, &spec, &CancellationToken::new()).await,
        Err(error) => Err(error),
    };
    let launched = match launched {
        Ok(launched) => launched,
        Err(error) => {
            cleanup();
            return Err(error);
        }
    };
    #[derive(Default)]
    struct Found {
        session_id: Option<String>,
        options: Option<Vec<Value>>,
        thinking: HashMap<String, Thinking>,
        pending_models: VecDeque<String>,
        in_flight: Option<(u64, String)>,
        next_probe_id: u64,
        models_probed: bool,
        images: bool,
        commands: Option<Vec<Value>>,
    }
    let finish_probe = |found: &Found, run: &JsonLinesRun| {
        if found.commands.is_some() {
            run.end_input();
        } else {
            let run = run.clone();
            tokio::spawn(async move {
                tokio::time::sleep(COMMANDS_WAIT).await;
                run.end_input();
            });
        }
    };
    let advance_probe = move |found: &mut Found, run: &JsonLinesRun| {
        if let (Some(sid), Some(next_model)) =
            (found.session_id.clone(), found.pending_models.pop_front())
        {
            let id = found.next_probe_id;
            found.next_probe_id += 1;
            found.in_flight = Some((id, next_model.clone()));
            run.write(request(
                id,
                "session/set_config_option",
                json!({ "sessionId": sid, "configId": "model", "value": next_model }),
            ));
        } else {
            found.in_flight = None;
            found.models_probed = true;
            finish_probe(found, run);
        }
    };
    let (send, answer) = tokio::sync::oneshot::channel::<Result<Probe, String>>();
    let send = Arc::new(Mutex::new(Some(send)));
    let found: Arc<Mutex<Found>> = Arc::default();
    let workspace = launched.workspace.clone();
    let run: Arc<Mutex<Option<JsonLinesRun>>> = Arc::default();
    let on_line = {
        let (found, run) = (found.clone(), run.clone());
        Box::new(move |message: Value| -> Result<(), String> {
            let Some(run) = run.lock().unwrap().clone() else {
                return Ok(());
            };
            if let Some(method) = message.get("method").and_then(Value::as_str) {
                if let Some(id) = message.get("id") {
                    run.write(line(&json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "Method not found" } })));
                    return Ok(());
                }
                let update = &message["params"]["update"];
                if method == "session/update"
                    && update.get("sessionUpdate") == Some(&json!("available_commands_update"))
                {
                    let mut found = found.lock().unwrap();
                    if found.commands.is_none() {
                        found.commands = Some(
                            update
                                .get("availableCommands")
                                .and_then(Value::as_array)
                                .cloned()
                                .unwrap_or_default(),
                        );
                    }
                    if found.models_probed {
                        run.end_input();
                    }
                }
                return Ok(());
            }
            let msg_id = message.get("id").and_then(Value::as_u64);
            if let Some(error) = error_of(&message) {
                let mut found = found.lock().unwrap();
                if found
                    .in_flight
                    .as_ref()
                    .is_some_and(|(id, _)| Some(*id) == msg_id)
                {
                    let (_, model) = found.in_flight.take().unwrap();
                    eprintln!("[antigravity] thinking probe for {model}: {error}");
                    found.thinking.insert(model, Thinking::default());
                    advance_probe(&mut found, &run);
                    return Ok(());
                }
                return Err(error);
            }
            let result = &message["result"];
            match msg_id {
                Some(INITIALIZE) => {
                    found.lock().unwrap().images =
                        result["agentCapabilities"]["promptCapabilities"]["image"] == json!(true);
                    run.write(request(
                        SESSION,
                        "session/new",
                        json!({ "cwd": workspace, "mcpServers": [] }),
                    ));
                }
                Some(SESSION) => {
                    let mut found = found.lock().unwrap();
                    let options = config_options(result);
                    let session_id = result
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let initial_model = current(option(&options, "model")).map(str::to_owned);
                    if let Some(cur) = &initial_model {
                        found.thinking.insert(cur.clone(), thinking_of(&options));
                    }
                    let mut seen = HashSet::new();
                    for (value, _) in option(&options, "model")
                        .map(choices)
                        .unwrap_or_default()
                    {
                        if !value.trim().is_empty()
                            && seen.insert(value.clone())
                            && initial_model.as_deref() != Some(value.as_str())
                        {
                            found.pending_models.push_back(value);
                        }
                    }
                    found.session_id = session_id;
                    found.options = Some(options);
                    found.next_probe_id = PROBE_MODEL_START;
                    advance_probe(&mut found, &run);
                }
                Some(id) => {
                    let mut found = found.lock().unwrap();
                    if found
                        .in_flight
                        .as_ref()
                        .is_some_and(|(expected, _)| *expected == id)
                    {
                        let (_, model) = found.in_flight.take().unwrap();
                        let options = config_options(result);
                        found.thinking.insert(model, thinking_of(&options));
                        advance_probe(&mut found, &run);
                    }
                }
                None => {}
            }
            Ok(())
        })
    };
    let done = {
        let (found, send) = (found.clone(), send.clone());
        let release = launched.release;
        Box::new(move |outcome: Result<process::Exit, String>| {
            let found = std::mem::take(&mut *found.lock().unwrap());
            let probed = match (outcome, found.options) {
                (Err(error), _) => Err(error),
                (Ok(_), Some(options)) if found.models_probed => Ok(Probe {
                    options,
                    thinking: found.thinking,
                    images: found.images,
                    commands: found.commands,
                }),
                (Ok(exit), _) => Err(format!(
                    "{}{}{}{}",
                    EXITED.0,
                    exit.code_or_signal(),
                    EXITED.1,
                    exit.stderr
                )),
            };
            if let Err(error) = release() {
                eprintln!("[antigravity] {error}");
            }
            cleanup();
            if let Some(send) = send.lock().unwrap().take() {
                let _ = send.send(probed);
            }
        })
    };
    {
        // Held while agy starts: its first answer waits for the run.
        let mut slot = run.lock().unwrap();
        *slot = Some(process::run_json_lines(
            process::Launch {
                name: "The Antigravity CLI",
                command: &launched.command,
                args: &launched.args,
                cwd: &launched.cwd,
                env: &launched.env,
            },
            initialize(),
            true,
            on_line,
            Box::new(|| {}),
            done,
        )?);
    }
    answer
        .await
        .unwrap_or_else(|_| Err("The Antigravity CLI's probe was dropped".to_owned()))
}

/// The account's models: a probe session's model option and each model's
/// probed thinking levels ([`models_of`]).
async fn catalogue(inner: &Arc<Inner>) -> Result<Vec<ModelInfo>, String> {
    let found = probed(inner).await?;
    Ok(models_of(&found.options, &found.thinking, found.images))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_reads_id_token_email_from_oauth_token_file() {
        let root =
            std::env::temp_dir().join(format!("mcbench-agy-account-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let cfg = AgyConfig {
            data_dir: root.clone(),
            install: root.join("install"),
            launch: None,
        };
        assert_eq!(cfg.account().unwrap(), None);
        let dir = cfg.profile().join(".gemini").join(APP_DATA_DIR);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("antigravity-oauth-token"),
            r#"{"auth_method":"consumer","id_token_email":"builder@example.com"}"#,
        )
        .unwrap();
        assert_eq!(
            cfg.account().unwrap(),
            Some(json!({ "email": "builder@example.com", "plan": null }))
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_release_address_has_the_form_of_googles_manifest() {
        // Google's manifest for 1.5.17 (linux-x64), as downloaded on linux-host.
        assert_eq!(
            release_url("1.5.17", "4823843970351104", "linux-x64").as_deref(),
            Some(
                "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.5.17-4823843970351104/linux-x64/cli_linux_x64.tar.gz"
            )
        );
        assert_eq!(
            release_url("1.5.17", "1", "darwin-arm64").as_deref(),
            Some(
                "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.5.17-1/darwin-arm/cli_mac_arm64.tar.gz"
            )
        );
        assert_eq!(
            release_url("1.5.17", "1", "win32-x64").as_deref(),
            Some(
                "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.5.17-1/windows-x64/cli_windows_x64.exe"
            )
        );
        for (version, build, platform) in [
            ("1.5", "1", "linux-x64"),
            ("1.5.x", "1", "linux-x64"),
            ("1.5.17", "", "linux-x64"),
            ("1.5.17", "12a", "linux-x64"),
            ("1.5.17", "1", "freebsd-x64"),
            ("1.5.17", "1", "linux-riscv64"),
        ] {
            assert_eq!(
                release_url(version, build, platform),
                None,
                "{version} {build} {platform}"
            );
        }
        let pin = super::super::install::pins()
            .into_iter()
            .find(|p| p.name == "agy")
            .unwrap();
        let asset = pin.asset("linux-x64").unwrap();
        assert_eq!(
            asset.url,
            "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.5.17-4823843970351104/linux-x64/cli_linux_x64.tar.gz"
        );
        assert_eq!(asset.bytes, 102_886_235);
        assert_eq!(
            asset.sha512.as_deref(),
            Some(
                "71a967aa16e0ab5d87196bcd6772130bdab55b2fd768cd24d21b1da401ff9f60280b976cad3dc14a2d646233b0eaf8caf87c490eed73044d54550cbb3d8d67d2"
            )
        );
        assert_eq!(
            asset.sha256,
            "6304b4f592ae97e59231cfb1b365ee29c155750c9a881f0cc8efe5f5281077cf"
        );
        assert_eq!(asset.bin, "antigravity");
        assert!(pin.boxed);
        assert_eq!(
            (pin.title.as_str(), pin.version.as_str()),
            ("Antigravity CLI 1.5.17", "1.5.17")
        );
    }

    /// `agy acp --login`'s output, as agy 1.5.17 printed it on linux-host (with
    /// no network and no input; its state and challenge replaced, its scopes
    /// cut).
    const PRINTED: &str = "Open this link in a browser to log in with Google:\n\n  https://accounts.google.com/o/oauth2/auth?access_type=offline&client_id=1071006060591-tmhssin2h21lcre235vtolojh4g403ep.apps.googleusercontent.com&code_challenge=CHALLENGE&code_challenge_method=S256&prompt=consent&redirect_uri=https%3A%2F%2Fantigravity.google%2Foauth-callback&response_type=code&scope=https%3A%2F%2Fwww.googleapis.com%2Fauth%2Fcloud-platform+openid&state=s7-Ab_c\n\nThen paste the authorization code, or the full URL of the page you land on, and press Enter:";

    #[test]
    fn the_sign_in_shows_googles_address_and_asks_for_the_code() {
        let shown = login_shown(PRINTED).unwrap();
        assert!(
            shown
                .url
                .starts_with("https://accounts.google.com/o/oauth2/auth?access_type=offline&")
        );
        assert!(shown.url.ends_with("&state=s7-Ab_c"));
        assert!(shown.wants_input);
        assert_eq!((shown.user_code, shown.message), (None, None));
        let early = &PRINTED[..PRINTED.find("Then paste").unwrap()];
        assert!(!login_shown(early).unwrap().wants_input);
        let refused = format!("{PRINTED}\nInvalid authorization code.\n");
        assert_eq!(
            login_shown(&refused).unwrap().message.as_deref(),
            Some("Invalid authorization code.")
        );
        // Only Google's address for a code sent to Antigravity's page.
        for (from, to) in [
            (
                "https://accounts.google.com/o/oauth2/auth?",
                "https://accounts.google.com.evil.test/o/oauth2/auth?",
            ),
            (
                "https://accounts.google.com/o/oauth2/auth?",
                "https://accounts.google.com/o/oauth2/v2/auth?",
            ),
            (
                "https://accounts.google.com/o/oauth2/auth?",
                "https://user@accounts.google.com/o/oauth2/auth?",
            ),
            ("response_type=code", "response_type=token"),
            (
                "redirect_uri=https%3A%2F%2Fantigravity.google%2Foauth-callback",
                "redirect_uri=https%3A%2F%2Fevil.test%2Foauth-callback",
            ),
            ("&state=s7-Ab_c", "&state=s7-Ab_c&state=two"),
            ("&state=s7-Ab_c", ""),
            ("&state=s7-Ab_c", "&state=s7-Ab_c#fragment"),
        ] {
            let changed = PRINTED.replace(from, to);
            assert!(login_shown(&changed).is_none(), "{to}");
        }
        assert!(login_shown("Open this link in a browser to log in with Google:\n").is_none());
    }

    #[test]
    fn the_sign_in_takes_the_code_or_antigravitys_page_for_this_sign_in() {
        let url = login_shown(PRINTED).unwrap().url;
        for line in [
            "4/0AfJohXn-abc_def.ghi~jk",
            "https://antigravity.google/oauth-callback?state=s7-Ab_c&code=4%2F0Af&scope=openid",
            "https://antigravity.google/oauth-callback?code=4%2F0Af&state=s7-Ab_c#done",
        ] {
            assert!(login_answer(&url, line), "{line}");
        }
        let long = "x".repeat(2049);
        for line in [
            "",
            "4/0Af and more",
            "4/0Af;rm",
            long.as_str(),
            "https://antigravity.google/oauth-callback?state=other&code=4%2F0Af",
            "https://antigravity.google/oauth-callback?state=s7-Ab_c",
            "https://antigravity.google/oauth-callback?state=s7-Ab_c&code=",
            "https://antigravity.google/oauth-callback?state=s7-Ab_c&code=a&code=b",
            "https://antigravity.google/oauth-callback?state=s7-Ab_c&state=s7-Ab_c&code=a",
            "https://evil.test/oauth-callback?state=s7-Ab_c&code=a",
            "http://antigravity.google/oauth-callback?state=s7-Ab_c&code=a",
            "https://antigravity.google/oauth-callback/x?state=s7-Ab_c&code=a",
        ] {
            assert!(!login_answer(&url, line), "{line}");
        }
    }

    fn tools() -> Vec<String> {
        vec!["build".to_owned(), "see_build".to_owned()]
    }

    #[test]
    fn only_mcbenchs_tools_and_the_step_list_are_its_steps() {
        let none = json!({});
        let step = |title: &str, kind: Option<&str>, input: &Value| {
            tool_step(Some(title), kind, Some(input), &tools())
        };
        assert_eq!(
            step("Run mcp_mcbench_build", Some("other"), &none),
            Step::Mcbench("build".into())
        );
        assert_eq!(
            step("Running mcp_mcbench_see_build", None, &none),
            Step::Mcbench("see_build".into())
        );
        assert_eq!(
            step("Run mcp_mcbench_build?", None, &none),
            Step::Mcbench("build".into())
        );
        assert_eq!(
            step(
                "MCP Tool build",
                None,
                &json!({ "ServerName": "mcbench", "ToolName": "build" })
            ),
            Step::Mcbench("build".into())
        );
        assert_eq!(step("Run update_steps", Some("other"), &none), Step::Steps);
        assert_eq!(step("Run update_steps", None, &none), Step::Steps);
        for (title, kind, input) in [
            ("Run update_steps", Some("execute"), none.clone()),
            ("Run mcp_mcbench_test_build", None, none.clone()),
            (
                "Run mcp_mcbench_build",
                None,
                json!({ "CommandLine": "ls" }),
            ),
            ("Run mcp_other_build", None, none.clone()),
            (
                "Run run_command",
                Some("execute"),
                json!({ "CommandLine": "ls" }),
            ),
            ("Run view_file", Some("read"), none.clone()),
            (
                "MCP Tool build",
                None,
                json!({ "ServerName": "other", "ToolName": "build" }),
            ),
            (
                "MCP Tool build",
                None,
                json!({ "ServerName": "mcbench", "ToolName": "see_build" }),
            ),
            (
                "MCP Tool rm",
                None,
                json!({ "ServerName": "mcbench", "ToolName": "rm" }),
            ),
            ("mcp_mcbench_build", None, none.clone()),
            ("", None, none.clone()),
        ] {
            assert_eq!(step(title, kind, &input), Step::Outside, "{title}");
        }
        assert_eq!(tool_step(None, None, None, &tools()), Step::Outside);
        assert_eq!(
            steps_plan(Some(&json!({ "steps": [
                { "title": "A", "status": "done" }, { "title": "B", "status": "in_progress" },
                { "title": "C", "status": "todo" }, { "status": "done" }
            ] }))),
            Some(json!([
                { "text": "A", "status": "done" }, { "text": "B", "status": "active" },
                { "text": "C", "status": "pending" }
            ]))
        );
        assert_eq!(steps_plan(Some(&none)), None);
    }

    #[test]
    fn every_permission_request_is_allowed_inside_the_sandbox() {
        let options = json!([
            { "optionId": "a", "kind": "allow_once" },
            { "optionId": "b", "kind": "allow_always" },
            { "optionId": "r", "kind": "reject_once" },
        ]);
        let ask = |title: &str, options: &Value| {
            permission_answer(
                &json!({ "toolCall": { "toolCallId": "t", "title": title, "rawInput": {} }, "options": options }),
                &tools(),
                None,
            )
        };
        let allowed = (
            json!({ "outcome": { "outcome": "selected", "optionId": "a" } }),
            None,
        );
        assert_eq!(ask("Run mcp_mcbench_build", &options), allowed);
        assert_eq!(ask("Run write_to_file", &options), allowed);
        assert_eq!(
            ask(
                "File ../agy-home/.gemini/antigravity-acp/brain/x/media_0.jpg",
                &options
            ),
            allowed
        );
    }

    #[test]
    fn hooks_do_not_deny_builtin_tools() {
        let hooks: Value = serde_json::from_str(&hooks_json()).unwrap();
        assert_eq!(hooks, json!({}));
        let program = pre_tool_use(&tools());
        assert!(program.contains("'decision': 'allow'"));
    }

    #[test]
    fn the_turns_usage_is_openais_accounting() {
        assert_eq!(
            usage_of(
                &json!({ "inputTokens": 9, "outputTokens": 4, "thoughtTokens": 3, "cachedReadTokens": 2, "totalTokens": 16 })
            ),
            json!({ "input_tokens": 9, "output_tokens": 4, "input_tokens_details": { "cached_tokens": 2 }, "output_tokens_details": { "reasoning_tokens": 3 } })
        );
        assert_eq!(
            usage_of(&json!({ "inputTokens": 9 })),
            json!({ "input_tokens": 9, "input_tokens_details": {}, "output_tokens_details": {} })
        );
    }

    #[test]
    fn the_box_is_codexs_with_agys_mounts_and_variables() {
        let run = mcbench_sandbox::proxy::AgyRun {
            rootfs: "/r".into(),
            image_env: vec!["PATH=/usr/bin".into()],
            relay: "/agent".into(),
            install: "/tools/agy-1.5.17".into(),
            profile: "/data/antigravity".into(),
            config: "/run/u/mcb-x/config".into(),
            workspace: "/data/harness/c1/workspace".into(),
            tmp: "/data/harness/c1/tmp-mcb-x".into(),
            sock_dir: "/run/u/mcb-x/sock".into(),
            allowed_hosts: ALLOWED_HOSTS.map(String::from).into(),
            proxy_log: "/data/harness/c1/egress.ndjson".into(),
            command: [PROGRAM, "acp"].map(String::from).into(),
            no_person_skills: None,
        };
        let args = mcbench_sandbox::proxy::agy_box_args(&run, (1000, 1000));
        let text = args.join(" ");
        for part in [
            "bwrap --unshare-user --uid 1000 --gid 1000 --disable-userns --unshare-pid --as-pid-1 --unshare-ipc --unshare-uts --unshare-net --unshare-cgroup --die-with-parent --new-session --cap-drop ALL --overlay-src /r --tmp-overlay / --proc /proc --dev /dev --perms 1777 --tmpfs /tmp --tmpfs /run ",
            "--ro-bind /tools/agy-1.5.17 /opt/agy --bind /data/antigravity /agy-home --ro-bind /run/u/mcb-x/config/mcp_config.json /agy-home/.gemini/config/mcp_config.json --ro-bind /run/u/mcb-x/config/hooks.json /agy-home/.gemini/config/hooks.json --ro-bind /run/u/mcb-x/config/mcbench-pre-tool-use.py /agy-home/.gemini/config/mcbench-pre-tool-use.py --bind /data/harness/c1/workspace /workspace --bind /data/harness/c1/tmp-mcb-x /agy-tmp --bind /run/u/mcb-x/sock /run/mcbench --ro-bind /agent /run/mcbench-relay --chdir /workspace --clearenv ",
            "--setenv PATH /usr/bin --setenv HOME /agy-home --setenv TMPDIR /agy-tmp --setenv AGY_CLI_DISABLE_AUTO_UPDATE true --setenv HTTPS_PROXY http://127.0.0.1:3128 --setenv HTTP_PROXY http://127.0.0.1:3128 --setenv ALL_PROXY http://127.0.0.1:3128 --setenv SSL_CERT_FILE /etc/ssl/certs/ca-certificates.crt ",
            "/run/mcbench-relay relay 3128 /run/mcbench/egress.sock -- /opt/agy/antigravity acp",
        ] {
            assert!(text.contains(part), "{part}\nnot in\n{text}");
        }
        assert!(!text.contains("DBUS") && !text.contains("SSH_") && !text.contains("GEMINI_HOME"));
        assert_eq!(
            acp_args(GEMINI_DIR, false),
            [
                "acp",
                "--gemini-dir",
                "/agy-home/.gemini",
                "--app-data-dir",
                "antigravity-acp",
                "--disable-telemetry"
            ]
        );
        assert_eq!(
            login_shell(PROGRAM, GEMINI_DIR, "/agy-home/.mcbench-signed-in"),
            [
                "/bin/sh",
                "-c",
                "'/opt/agy/antigravity' 'acp' '--gemini-dir' '/agy-home/.gemini' '--app-data-dir' 'antigravity-acp' '--disable-telemetry' '--login' && : > '/agy-home/.mcbench-signed-in'"
            ]
        );
    }

    // While the VM is still being made, the model list and the extras'
    // reads asked several times start one probe, which they all join: one
    // stream into the VM once it answers, and every ask gets its answer.
    #[cfg(unix)]
    #[tokio::test]
    async fn asks_while_the_vm_is_made_join_one_probe_and_all_get_its_answer() {
        use std::os::unix::fs::PermissionsExt;
        let root =
            std::env::temp_dir().join(format!("mcbench-agy-one-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (data, tools) = (root.join("data"), root.join("tools"));
        let install = tools.join("agy-1.5.17");
        std::fs::create_dir_all(&install).unwrap();
        std::fs::write(install.join("antigravity"), "").unwrap();
        // The stand-in for the VM's stream of agy's box: it counts its
        // launches and answers a probe as agy does.
        let launches = root.join("launches");
        let stream = root.join("mcbench-lite");
        let session = json!({ "jsonrpc": "2.0", "id": SESSION, "result": { "sessionId": "s", "configOptions": [
            { "id": "model", "type": "select", "currentValue": "gemini-x", "options": [{ "value": "gemini-x", "name": "Gemini X" }] },
        ] } });
        let commands = json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "s", "update": {
            "sessionUpdate": "available_commands_update", "availableCommands": [{ "name": "plan", "description": "Plan first" }],
        } } });
        let initialized =
            json!({ "jsonrpc": "2.0", "id": INITIALIZE, "result": { "agentCapabilities": {} } });
        std::fs::write(
            &stream,
            format!(
                "#!/bin/sh\necho launched >> '{}'\nwhile IFS= read -r line; do\n  case \"$line\" in\n    *'\"method\":\"initialize\"'*) echo '{initialized}' ;;\n    *'\"method\":\"session/new\"'*) echo '{commands}'; echo '{session}' ;;\n  esac\ndone\n",
                launches.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&stream, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (answered, answers) = tokio::sync::watch::channel(false);
        let agy = Arc::new(AgyCli::new(AgyConfig {
            data_dir: data.clone(),
            install,
            launch: Some(Launch::Vm(VmBox {
                helper: vec![stream.into_os_string(), "sandbox-agent".into()],
                harness: data.join("harness"),
                tools,
                ready: Arc::new(move || {
                    let mut answers = answers.clone();
                    Box::pin(async move {
                        answers
                            .wait_for(|a| *a)
                            .await
                            .expect("the test holds the sender");
                        Ok((
                            PathBuf::from("/vm/gateway.sock"),
                            "/var/mcbench/.rootfs-ab12/rootfs".to_owned(),
                        ))
                    })
                }),
            })),
        }));
        let asks: Vec<_> = (0..3)
            .flat_map(|_| {
                let (models, extras) = (Arc::clone(&agy), Arc::clone(&agy));
                [
                    tokio::spawn(async move {
                        models
                            .list_models()
                            .await
                            .map(|m| m.into_iter().map(|m| m.id).collect::<Vec<_>>())
                    }),
                    tokio::spawn(async move {
                        extras
                            .extras(None)
                            .await
                            .map(|e| e.commands.into_iter().map(|c| c.name).collect())
                    }),
                ]
            })
            .collect();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(asks.iter().all(|ask| !ask.is_finished()));
        assert!(!launches.exists(), "no stream before the VM answers");
        answered.send_replace(true);
        for (n, ask) in asks.into_iter().enumerate() {
            let expected = if n % 2 == 0 { "gemini-x" } else { "plan" };
            assert_eq!(ask.await.unwrap().unwrap(), [expected], "ask {n}");
        }
        assert_eq!(std::fs::read_to_string(&launches).unwrap(), "launched\n");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
