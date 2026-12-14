//! The stand-in's answers to `Command::ReadCliExtras` (slash agent): a few
//! commands and skills per CLI, taken from `stage4-slash-menu-t3code.md`'s
//! examples and the core's kept lists (`providers::harness::extras`); a
//! slow read (`--extras-ms N`, or held until [`StandIn::release_extras`])
//! and a failed one ([`EXTRAS_FAILED`], `--extras-fail`).

use std::time::Duration;

use super::StandIn;
use crate::{CliCommand, CliExtras, CliSkill, SkillSource, Update};

/// The failed read's sentence, as the core's would say it.
pub const EXTRAS_FAILED: &str =
    "The CLI's commands and skills could not be read: it exited with status 1";

/// How the reads answer.
#[derive(Default)]
pub struct State {
    /// Each answer waits this long.
    delay: Option<Duration>,
    /// Answers kept until released, while set.
    held: Option<Vec<Update>>,
    /// Every read fails.
    fails: bool,
    /// The provider and chat of every read, in order.
    asked: Vec<(String, Option<String>)>,
}

fn command(name: &str, description: Option<&str>, hint: Option<&str>) -> CliCommand {
    CliCommand {
        name: name.into(),
        description: description.map(str::to_string),
        argument_hint: hint.map(str::to_string),
    }
}

fn skill(name: &str, description: &str, source: SkillSource) -> CliSkill {
    CliSkill {
        name: name.into(),
        description: Some(description.into()),
        source,
    }
}

/// A CLI's commands and skills in the stand-in.
pub fn extras_of(provider: &str) -> CliExtras {
    let (commands, skills) = match provider {
        "claude-code" => (
            vec![
                command(
                    "fix-issue",
                    Some("Fix a GitHub issue by its number"),
                    Some("<issue>"),
                ),
                command("standup", Some("Summarise today's commits"), None),
                command("castle-check", None, Some("[towers]")),
            ],
            vec![
                skill(
                    "agent-browser",
                    "Drive a headless browser to check a page",
                    SkillSource::Personal,
                ),
                skill(
                    "gh-fix-ci",
                    "Find and fix failing GitHub CI checks",
                    SkillSource::Personal,
                ),
                skill(
                    "redstone-rules",
                    "The project's redstone conventions",
                    SkillSource::Project,
                ),
                skill(
                    "simplify",
                    "Review changed code for reuse and quality",
                    SkillSource::System,
                ),
            ],
        ),
        "codex-cli" => (
            Vec::new(),
            vec![
                skill(
                    "gh-fix-ci",
                    "Find and fix failing GitHub CI checks",
                    SkillSource::Personal,
                ),
                skill(
                    "github",
                    "Work with GitHub issues and pull requests",
                    SkillSource::Personal,
                ),
                skill(
                    "imagegen",
                    "Generate or edit images with the image model",
                    SkillSource::System,
                ),
                skill(
                    "openai-docs",
                    "Answer from OpenAI's documentation",
                    SkillSource::System,
                ),
            ],
        ),
        "antigravity" => (
            vec![
                command("plan", Some("Plan before making changes"), None),
                command("goal", Some("Set a goal to work towards"), Some("<goal>")),
                command(
                    "grill-me",
                    Some("Ask me questions until the plan is clear"),
                    None,
                ),
                command("swarm", Some("Split the work across agents"), None),
            ],
            vec![skill(
                "castle-style",
                "Build in the project's castle style",
                SkillSource::Project,
            )],
        ),
        other => panic!("the stand-in reads no CLI extras for {other}"),
    };
    CliExtras {
        provider: provider.into(),
        commands,
        skills,
    }
}

impl StandIn {
    /// `Command::ReadCliExtras`: the CLI's list, or the failure, now, after
    /// the delay, or when released.
    pub(super) fn read_extras(&self, provider: String, workspace: Option<String>) {
        let update = {
            let mut state = self.extras.lock().expect("lock");
            state.asked.push((provider.clone(), workspace.clone()));
            let extras = if state.fails {
                Err(EXTRAS_FAILED.to_string())
            } else {
                Ok(extras_of(&provider))
            };
            let update = Update::CliExtras {
                provider,
                workspace,
                extras,
            };
            if let Some(held) = state.held.as_mut() {
                held.push(update);
                return;
            }
            match state.delay {
                Some(delay) => {
                    let window = self.window();
                    std::thread::spawn(move || {
                        std::thread::sleep(delay);
                        window.publish(update)
                    });
                    return;
                }
                None => update,
            }
        };
        self.window().publish(update);
    }

    /// Every read of a CLI's extras answers after `delay` (`--extras-ms`).
    pub fn delay_extras(&self, delay: Duration) {
        self.extras.lock().expect("lock").delay = Some(delay);
    }

    /// Keeps every read's answer until [`StandIn::release_extras`].
    pub fn hold_extras(&self) {
        self.extras.lock().expect("lock").held = Some(Vec::new());
    }

    /// Sends the kept answers, and answers at once from now.
    pub fn release_extras(&self) {
        let held = self.extras.lock().expect("lock").held.take();
        for update in held.into_iter().flatten() {
            self.window().publish(update);
        }
    }

    /// Every read of a CLI's extras fails with [`EXTRAS_FAILED`]
    /// (`--extras-fail`), or answers again.
    pub fn fail_extras(&self, fails: bool) {
        self.extras.lock().expect("lock").fails = fails;
    }

    /// The provider and chat of every read so far.
    pub fn extras_asked(&self) -> Vec<(String, Option<String>)> {
        self.extras.lock().expect("lock").asked.clone()
    }

    /// Publishes `extras` for `provider` and `workspace` as the core's
    /// rescan does when the lists changed.
    pub fn push_extras(&self, provider: &str, workspace: Option<&str>, extras: CliExtras) {
        self.window().publish(Update::CliExtras {
            provider: provider.into(),
            workspace: workspace.map(str::to_string),
            extras: Ok(extras),
        });
    }
}
