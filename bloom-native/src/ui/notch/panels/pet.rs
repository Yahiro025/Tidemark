//! Pet panel: the animated notch companion.
//!
//! Pure view. The dock state it paints is the same information the external pet
//! publishes in `pet-state.json`; the app translates that file's `agents` map
//! into [`PetSlotState`] rows in a stable order before calling
//! [`PetPanel::set_snapshot`]. No file or OS access lives here.

use gpui::{div, prelude::*, px, rgb, AnyElement, Context, Render, Window};

use crate::model::theme;

/// One agent slot, mirroring one `agents[*]` entry of the pet bridge file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PetSlotState {
    pub agent: String,
    pub docked: bool,
    pub drop_hot: bool,
    pub ring_pop: bool,
}

impl PetSlotState {
    pub fn new(agent: impl Into<String>) -> Self {
        Self {
            agent: agent.into(),
            docked: false,
            drop_hot: false,
            ring_pop: false,
        }
    }
}

/// The dock state the panel paints. `agents` is a `Vec` rather than a map so the
/// row order does not change between paints when the pet rewrites its file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PetDockSnapshot {
    pub agents: Vec<PetSlotState>,
}

impl PetDockSnapshot {
    pub fn from_agents(agents: impl IntoIterator<Item = PetSlotState>) -> Self {
        Self {
            agents: agents.into_iter().collect(),
        }
    }

    pub fn docked_count(&self) -> usize {
        self.agents.iter().filter(|slot| slot.docked).count()
    }

    pub fn get(&self, agent: &str) -> Option<&PetSlotState> {
        self.agents.iter().find(|slot| slot.agent == agent)
    }

    /// Inserts or replaces one agent in place, keeping the row order stable.
    pub fn upsert(&mut self, slot: PetSlotState) {
        match self
            .agents
            .iter_mut()
            .find(|existing| existing.agent == slot.agent)
        {
            Some(existing) => *existing = slot,
            None => self.agents.push(slot),
        }
    }
}

pub struct PetPanel {
    snapshot: PetDockSnapshot,
}

impl PetPanel {
    pub fn new() -> Self {
        Self {
            snapshot: PetDockSnapshot::default(),
        }
    }

    pub fn snapshot(&self) -> &PetDockSnapshot {
        &self.snapshot
    }

    pub fn set_snapshot(&mut self, snapshot: PetDockSnapshot, cx: &mut Context<Self>) {
        if self.snapshot != snapshot {
            self.snapshot = snapshot;
            cx.notify();
        }
    }

    pub fn upsert(&mut self, slot: PetSlotState, cx: &mut Context<Self>) {
        self.snapshot.upsert(slot);
        cx.notify();
    }
}

impl Default for PetPanel {
    fn default() -> Self {
        Self::new()
    }
}

fn chip(label: &'static str, color: u32) -> AnyElement {
    div()
        .px(px(theme::SPACE_1))
        .rounded(px(theme::RADIUS_BADGE))
        .border_1()
        .border_color(rgb(color))
        .text_size(px(theme::TYPE_LABEL))
        .text_color(rgb(color))
        .child(label)
        .into_any_element()
}

fn slot_row(slot: &PetSlotState) -> AnyElement {
    let dot_color = if slot.docked {
        theme::ACCENT
    } else {
        theme::TEXT_MUTED
    };
    let mut row = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(theme::SPACE_2))
        .py(px(theme::SPACE_1))
        .child(
            div()
                .w(px(6.0))
                .h(px(6.0))
                .rounded(px(3.0))
                .bg(rgb(dot_color)),
        )
        .child(
            div()
                .flex_1()
                .text_size(px(theme::TYPE_VALUE))
                .text_color(rgb(if slot.docked {
                    theme::TEXT_PRIMARY
                } else {
                    theme::TEXT_MUTED
                }))
                .child(slot.agent.clone()),
        )
        .child(
            div()
                .text_size(px(theme::TYPE_LABEL))
                .text_color(rgb(dot_color))
                .child(if slot.docked { "docked" } else { "away" }),
        );

    if slot.drop_hot {
        row = row.child(chip("HOT", theme::WARN));
    }
    if slot.ring_pop {
        row = row.child(chip("POP", theme::ACCENT));
    }
    row.into_any_element()
}

impl Render for PetPanel {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let docked = self.snapshot.docked_count();
        let total = self.snapshot.agents.len();

        let mut body = div().flex().flex_col().gap(px(theme::SPACE_1));
        if self.snapshot.agents.is_empty() {
            body = body.child(
                div()
                    .py(px(theme::SPACE_3))
                    .text_size(px(theme::TYPE_LABEL))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child("No pet is running."),
            );
        }
        for slot in &self.snapshot.agents {
            body = body.child(slot_row(slot));
        }

        div()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_2))
            .p(px(theme::SPACE_3))
            .rounded(px(theme::RADIUS_CARD))
            .bg(rgb(theme::PILL_BG))
            .text_color(rgb(theme::TEXT_PRIMARY))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(theme::TYPE_TITLE))
                            .text_color(rgb(theme::TEXT_PRIMARY))
                            .child("Pet"),
                    )
                    .child(
                        div()
                            .text_size(px(theme::TYPE_LABEL))
                            .text_color(rgb(theme::TEXT_MUTED))
                            .child(format!("{docked} of {total} docked")),
                    ),
            )
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(agent: &str, docked: bool) -> PetSlotState {
        PetSlotState {
            agent: agent.to_string(),
            docked,
            drop_hot: false,
            ring_pop: false,
        }
    }

    #[test]
    fn upsert_keeps_row_order_and_counts_docked_agents() {
        let mut snapshot = PetDockSnapshot::from_agents([
            slot("claude", true),
            slot("codex", false),
            PetSlotState {
                drop_hot: true,
                ..slot("qoder", true)
            },
        ]);
        assert_eq!(snapshot.docked_count(), 2);
        assert_eq!(
            snapshot
                .agents
                .iter()
                .map(|s| s.agent.as_str())
                .collect::<Vec<_>>(),
            vec!["claude", "codex", "qoder"]
        );

        snapshot.upsert(slot("codex", true));
        assert_eq!(snapshot.docked_count(), 3);
        assert_eq!(snapshot.agents[1].agent, "codex");
        assert!(snapshot.get("qoder").is_some_and(|slot| slot.drop_hot));

        // A new agent appends rather than re-sorting.
        snapshot.upsert(slot("opencode", false));
        assert_eq!(snapshot.agents[3].agent, "opencode");
        assert!(snapshot.get("missing").is_none());
    }
}
