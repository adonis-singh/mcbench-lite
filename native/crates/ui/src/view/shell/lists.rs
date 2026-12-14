//! The list the core publishes (`Update::Conversations`: the chats with
//! their running turns, the benches, the prompts' titles, the archive's
//! counts), held once for every view: the sidebar's sections, the chat pane
//! and the window's title read it here. A view that shows a list observes
//! this entity. The rows come newest first and nothing reorders them.

use std::collections::HashMap;

use gpui::*;

use crate::state::place::Titles;
use crate::{ConversationList, ConversationSummary, ListedBench, ListedChat};

/// The list.
pub struct Lists {
    published: ConversationList,
    /// The first list has arrived.
    pub arrived: bool,
    /// Monotonic generation bumped on every `set()`.
    version: u64,
    chat_by_id: HashMap<String, usize>,
    bench_by_id: HashMap<String, usize>,
    build_indices: Vec<usize>,
    members_by_bench: HashMap<String, Vec<usize>>,
}

impl Default for Lists {
    fn default() -> Self {
        Lists {
            published: ConversationList {
                conversations: Vec::new(),
                benches: Vec::new(),
                prompt_titles: Default::default(),
                archived: (0, 0),
            },
            arrived: false,
            version: 0,
            chat_by_id: HashMap::new(),
            bench_by_id: HashMap::new(),
            build_indices: Vec::new(),
            members_by_bench: HashMap::new(),
        }
    }
}

impl Lists {
    /// Monotonic generation bumped on each `set()`.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Every listed chat with its running turn, bench models' included.
    pub fn all(&self) -> &[ListedChat] {
        &self.published.conversations
    }

    /// The Build chats (not a bench model's), newest first.
    pub fn chats(&self) -> Vec<&ConversationSummary> {
        self.build_indices
            .iter()
            .map(|&i| &self.published.conversations[i].summary)
            .collect()
    }

    /// The Build `ListedChat` entries (not a bench model's), newest first.
    pub fn build_listed(&self) -> Vec<&ListedChat> {
        self.build_indices
            .iter()
            .map(|&i| &self.published.conversations[i])
            .collect()
    }

    /// A bench's member `ListedChat` rows in `bench.order` order.
    pub fn bench_members<'a>(&'a self, bench: &ListedBench) -> Vec<&'a ListedChat> {
        let Some(indices) = self.members_by_bench.get(&bench.id) else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(indices.len());
        for id in &bench.order {
            if let Some(&idx) = self.chat_by_id.get(id) {
                let row = &self.published.conversations[idx];
                if row.summary.bench_id.as_deref() == Some(bench.id.as_str()) {
                    out.push(row);
                }
            }
        }
        out
    }

    /// A listed chat's row.
    pub fn chat(&self, id: &str) -> Option<&ConversationSummary> {
        self.chat_by_id
            .get(id)
            .map(|&i| &self.published.conversations[i].summary)
    }

    /// The listed benches.
    pub fn benches(&self) -> &[ListedBench] {
        &self.published.benches
    }

    /// A listed bench by id.
    pub fn bench(&self, id: &str) -> Option<&ListedBench> {
        self.bench_by_id
            .get(id)
            .map(|&i| &self.published.benches[i])
    }

    /// The whole list as published.
    pub fn published(&self) -> &ConversationList {
        &self.published
    }

    /// A new list.
    pub fn set(&mut self, list: ConversationList, cx: &mut Context<Self>) {
        self.chat_by_id.clear();
        self.bench_by_id.clear();
        self.build_indices.clear();
        self.members_by_bench.clear();
        for (i, chat) in list.conversations.iter().enumerate() {
            self.chat_by_id.insert(chat.summary.id.0.clone(), i);
            match &chat.summary.bench_id {
                None => self.build_indices.push(i),
                Some(bench_id) => {
                    self.members_by_bench
                        .entry(bench_id.clone())
                        .or_default()
                        .push(i);
                }
            }
        }
        for (i, bench) in list.benches.iter().enumerate() {
            self.bench_by_id.insert(bench.id.clone(), i);
        }
        self.published = list;
        self.arrived = true;
        self.version = self.version.wrapping_add(1);
        cx.notify();
    }
}

impl Titles for Lists {
    fn chat(&self, id: &str) -> Option<String> {
        Lists::chat(self, id).map(|c| c.title.clone())
    }
    fn bench(&self, id: &str) -> Option<String> {
        self.bench(id).map(|b| b.title.clone())
    }
    /// A member's model, or its Build letter while the bench hides names
    /// (`memberName`, `benchLetter`: `A` plus its index in the bench's
    /// order).
    fn member(&self, bench: &str, member: &str) -> Option<String> {
        let row = Lists::chat(self, member)?;
        let bench = self.bench(bench)?;
        if bench.blind && !bench.revealed {
            let index = bench.order.iter().position(|m| m == member)?;
            Some(format!("Build {}", (b'A' + index as u8) as char))
        } else {
            Some(row.model.clone())
        }
    }
}
