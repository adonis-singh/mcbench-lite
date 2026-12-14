//! A CLI's own commands and skills for the composer's menu
//! (`Command::ReadCliExtras`): read once per command and answered with
//! exactly one `Update::CliExtras`, then read again for the last provider
//! and chat the window asked about, and published again when they changed,
//! every [`RESCAN`] and when a turn's CLI lists other commands than the
//! last read found (`ExtrasWatch`). Asking about another chat (a workspace
//! change) is a new read.

use std::sync::Arc;

use mcbench_providers::harness::extras::{CliExtras, ExtrasWatch, RESCAN};
use mcbench_ui::Update;

use super::Core;

/// What the core reads again: the last provider and chat asked about, and
/// what it last published for them.
#[derive(Default)]
pub(crate) struct Watched {
    asked: Option<(String, Option<String>)>,
    last: Option<Result<CliExtras, String>>,
}

impl Core {
    /// `Command::ReadCliExtras`.
    pub(crate) async fn read_cli_extras(&self, provider: String, workspace: Option<String>) {
        let extras = self.cli_extras(&provider, workspace.as_deref()).await;
        {
            let mut watched = self.0.extras.lock().expect("the extras' watch");
            watched.asked = Some((provider.clone(), workspace.clone()));
            watched.last = Some(extras.clone());
        }
        self.publish(Update::CliExtras {
            provider,
            workspace,
            extras,
        });
    }

    /// The provider's extras for the chat `workspace` (one the store has).
    async fn cli_extras(
        &self,
        provider: &str,
        workspace: Option<&str>,
    ) -> Result<CliExtras, String> {
        if let Some(chat) = workspace {
            let chat = chat.to_owned();
            self.blocking(move |core| {
                core.0
                    .store
                    .conversation(&chat)
                    .map_err(|e| e.message)?
                    .map(|_| ())
                    .ok_or_else(|| "Conversation not found".to_string())
            })
            .await?;
        }
        self.0.providers.extras(provider, workspace).await
    }

    /// The rescan: every [`RESCAN`], and when a turn's CLI listed other
    /// commands, the last provider and chat asked about are read again and
    /// published when their extras changed.
    pub(crate) fn rescan_cli_extras(&self) {
        let core = self.clone();
        let claude: Option<Arc<ExtrasWatch>> = self
            .0
            .providers
            .claude()
            .ok()
            .map(|claude| claude.extras_watch());
        let agy = self.0.providers.antigravity().extras_watch();
        self.0.handle.spawn(async move {
            let claude_changed = || async {
                match &claude {
                    Some(watch) => watch.changed().await,
                    None => std::future::pending().await,
                }
            };
            loop {
                tokio::select! {
                    _ = tokio::time::sleep(RESCAN) => {}
                    _ = claude_changed() => {}
                    _ = agy.changed() => {}
                    _ = core.0.stopping.cancelled() => return,
                }
                let asked = core
                    .0
                    .extras
                    .lock()
                    .expect("the extras' watch")
                    .asked
                    .clone();
                let Some((provider, workspace)) = asked else {
                    continue;
                };
                let extras = core.cli_extras(&provider, workspace.as_deref()).await;
                let changed = {
                    let mut watched = core.0.extras.lock().expect("the extras' watch");
                    // A read the window asked for meanwhile is newer.
                    if watched.asked.as_ref() != Some(&(provider.clone(), workspace.clone())) {
                        continue;
                    }
                    let changed = watched.last.as_ref() != Some(&extras);
                    watched.last = Some(extras.clone());
                    changed
                };
                if changed {
                    core.publish(Update::CliExtras {
                        provider,
                        workspace,
                        extras,
                    });
                }
            }
        });
    }
}
