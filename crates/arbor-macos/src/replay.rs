use super::*;
use arbor_app::operations::{Action, RemoteEvidence};
use arbor_domain::{
    Head, display_bytes,
    rebase::{Series, Verb},
};
pub const REBASE: isize = 73;
impl Window {
    pub fn rebase_target(&mut self) {
        let Some(s) = &self.snapshot else { return };
        let refs = s
            .refs
            .iter()
            .filter(|r| Some(&r.tip) != s.status.head.as_ref().and_then(Head::oid))
            .collect::<Vec<_>>();
        let names = refs
            .iter()
            .map(|r| format!("{}    {}", display_bytes(&r.name), r.tip.short()))
            .collect::<Vec<_>>();
        if let Some(i) = choose(
            "Rebase topic",
            "Choose the new base. Only linear, unpublished topic history is eligible.",
            &names,
            "Plan…",
        ) && let Some(r) = refs.get(i)
        {
            self.session
                .request(Query::Series(s.clone(), r.tip.clone()))
        }
    }
    pub fn rebase_editor(
        &mut self,
        s: Arc<Snapshot>,
        series: Series,
        evidence: Option<RemoteEvidence>,
    ) {
        if self.snapshot.as_ref() != Some(&s) || self.session.pending(arbor_app::Slot::Write) {
            return;
        }
        self.start_panel();
        let title = format!(
            "Plan rebase    /    {}     →     {}",
            s.status.head.as_ref().map_or_else(String::new, Head::label),
            series.target.short()
        );
        let summary = format!(
            "Oldest first    /    {} source commits    /    Original base {}    /    Local rewrite only",
            series.original.len(),
            series.base.short()
        );
        let mut p = Panel::mount(
            &self.canvas(),
            Mode::Replay(series, evidence),
            &title,
            &summary,
            &[
                ("Move Up", MOVE_UP),
                ("Move Down", MOVE_DOWN),
                ("Edit Step…", EDIT_STEP),
                ("Reset Plan…", RESTORE),
                ("Review Rebase…", START),
            ],
        );
        p.rebuild_plan(0);
        p.update(&s);
        self.status = p.footer.clone();
        self.window.makeFirstResponder(Some(&p.list.table));
        self.panel = Some(p);
    }
    pub fn replay_command(&mut self, tag: isize) {
        let Some(p) = &mut self.panel else { return };
        if tag == REFRESH {
            // Look again without giving up the plan. If Git changed, the panel
            // says so and stops offering to start it.
            let note = p.footer.stringValue();
            p.note.get_or_insert(note);
            self.rescan();
            return;
        }
        let Mode::Replay(series, evidence) = &mut p.mode else {
            return;
        };
        let mut i = p.selected as usize;
        if i >= series.steps.len() || p.stale {
            return;
        }
        match tag {
            MOVE_UP if i > 0 => {
                series.steps.swap(i, i - 1);
                i -= 1
            }
            MOVE_DOWN if i + 1 < series.steps.len() => {
                series.steps.swap(i, i + 1);
                i += 1
            }
            RESTORE => {
                if ask(
                    "Reset rebase plan?",
                    "Restore the original order and discard edited messages.",
                    &["Cancel", "Reset Plan"],
                ) != 1
                {
                    return;
                }
                series
                    .steps
                    .sort_by_key(|s| series.original.iter().position(|id| *id == s.id));
                for step in &mut series.steps {
                    step.verb = Verb::Pick;
                    step.message = None
                }
                i = 0;
            }
            EDIT_STEP => {
                let step = &series.steps[i];
                let verbs = [
                    Verb::Pick,
                    Verb::Reword,
                    Verb::Squash,
                    Verb::Fixup,
                    Verb::Drop,
                ];
                let names = verbs
                    .iter()
                    .map(|v| {
                        match v {
                            Verb::Pick => "Pick    ·    Keep this commit",
                            Verb::Reword => "Reword    ·    Edit its message",
                            Verb::Squash => "Squash    ·    Combine with previous and edit message",
                            Verb::Fixup => "Fixup    ·    Combine and keep the previous message",
                            Verb::Drop => "Drop    ·    Omit this change",
                        }
                        .to_owned()
                    })
                    .collect::<Vec<_>>();
                let current = verbs.iter().position(|v| *v == step.verb).unwrap_or(0);
                let Some(v) = choose_from(&step.subject, step.id.full(), &names, "Apply", current)
                else {
                    return;
                };
                let verb = verbs[v];
                if verb == Verb::Drop
                    && ask("Drop this commit?", &step.subject, &["Cancel", "Drop"]) != 1
                {
                    return;
                }
                let message = if matches!(verb, Verb::Reword | Verb::Squash) {
                    let mut initial = step.original_message.clone();
                    if verb == Verb::Squash
                        && let Some(previous) = series.steps[..i]
                            .iter()
                            .rev()
                            .find(|v| !matches!(v.verb, Verb::Drop | Verb::Fixup))
                    {
                        let before = previous
                            .message
                            .as_ref()
                            .unwrap_or(&previous.original_message);
                        initial = format!("{}\n\n{initial}", before.trim_end())
                    }
                    if step.verb == verb
                        && let Some(edited) = &step.message
                    {
                        initial = edited.clone()
                    }
                    let Some(text) = inspect_text(
                        "Replacement message",
                        "Enter the complete message for the resulting commit.",
                        &initial,
                        Some("Apply"),
                    ) else {
                        return;
                    };
                    Some(text)
                } else {
                    None
                };
                series.steps[i].message = message;
                series.steps[i].verb = verb;
            }
            START if series.validate().is_ok() => {
                let steps = series
                    .steps
                    .iter()
                    .enumerate()
                    .map(|(n, step)| {
                        let subject = step.message.as_ref().unwrap_or(&step.subject);
                        format!(
                            "{}   {:8}   {}   {subject}",
                            n + 1,
                            step.verb.opcode(),
                            step.id.short()
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let notice = message::remote_notice(evidence.as_ref());
                if confirm_text(
                    "Rewrite this branch?",
                    &format!(
                        "New base {}\nArbor checks publication evidence again. The original tip is protected for 30 days. Mirror pushes may export the recovery ref. No remote will be updated.{notice}",
                        series.target.full()
                    ),
                    &steps,
                    "Start Rebase",
                ) {
                    let series = series.clone();
                    self.end_panel();
                    self.submit(Action::Rebase(series));
                }
                return;
            }
            _ => return,
        }
        p.rebuild_plan(i);
        if let Some(s) = &self.snapshot {
            p.update(s)
        }
    }
}

/// Anything that takes effort to enter again.
fn edited(series: &Series) -> bool {
    series
        .steps
        .iter()
        .any(|step| step.verb != Verb::Pick || step.message.is_some())
        || !series
            .steps
            .iter()
            .map(|step| &step.id)
            .eq(&series.original)
}

impl Window {
    /// True unless the user wants to keep working on an edited plan.
    pub(super) fn leaves_plan(&self) -> bool {
        let Some(Mode::Replay(series, _)) = self.panel.as_ref().map(|p| &p.mode) else {
            return true;
        };
        self.probe
            || !edited(series)
            || ask(
                "Discard this rebase plan?",
                "The order, actions and messages you changed will be lost. No commits have changed.",
                &["Keep Editing", "Discard Plan"],
            ) == 1
    }
}

impl Panel {
    pub fn rebuild_plan(&mut self, i: usize) {
        // The footer below follows the edit. An older one no longer applies.
        self.note = None;
        let Mode::Replay(series, _) = &self.mode else {
            return;
        };
        self.list.rows(
            series
                .steps
                .iter()
                .enumerate()
                .map(|(idx, step)| rows::Row::Record {
                    title: format!("{}     {}", idx + 1, step.subject),
                    subtitle: step.id.short().into(),
                    badge: step.verb.opcode().to_owned(),
                    warning: step.verb == Verb::Drop,
                })
                .collect(),
        );
        self.list.select(i);
        self.selected = -2
    }
    pub fn replay_selection(&mut self, i: usize) {
        let Mode::Replay(series, _) = &self.mode else {
            return;
        };
        let valid = series.validate();
        for (n, b) in self.controls.iter().enumerate() {
            b.setEnabled(
                !self.stale
                    && i < series.steps.len()
                    && match n {
                        0 => i > 0,
                        1 => i + 1 < series.steps.len(),
                        4 => valid.is_ok(),
                        _ => true,
                    },
            );
        }
        let Some(step) = series.steps.get(i) else {
            return;
        };
        self.heading.setStringValue(&ns(&format!(
            "Step {}    ·    {}    ·    {}",
            i + 1,
            step.verb.opcode(),
            step.subject
        )));
        self.info
            .setStringValue(&ns(&format!("Original    {}", step.id.full())));
        let mut predicted: Vec<String> = vec![];
        let mut invalid = None;
        let mut dropped = vec![];
        for (j, v) in series.steps.iter().enumerate() {
            let subject = v
                .message
                .as_deref()
                .and_then(|s| s.lines().next())
                .unwrap_or(&v.subject);
            let line = format!("{}   {subject}", v.id.short());
            match v.verb {
                Verb::Pick | Verb::Reword => predicted.push(line),
                Verb::Squash | Verb::Fixup => {
                    if let Some(last) = predicted.last_mut() {
                        if v.verb == Verb::Squash {
                            *last = format!(
                                "{} + {}   {subject}",
                                last.split_whitespace().next().unwrap_or(""),
                                v.id.short()
                            )
                        } else {
                            last.push_str(&format!("\n      + {}  fixup", v.id.short()))
                        }
                    } else {
                        invalid.get_or_insert(j + 1);
                    }
                }
                Verb::Drop => dropped.push(line),
            }
            if matches!(v.verb, Verb::Reword | Verb::Squash)
                && v.message
                    .as_ref()
                    .is_none_or(|m| m.trim().is_empty() || m.contains('\0') || m.len() > 65536)
            {
                invalid.get_or_insert(j + 1);
            }
        }
        let mut graph = format!(
            "Predicted history    ·    {} resulting commits\n\n●  {}   New base",
            predicted.len(),
            series.target.short()
        );
        for v in predicted {
            graph.push_str(&format!("\n│\n○  {v}"))
        }
        if !dropped.is_empty() {
            graph.push_str(&format!("\n\nDropped\n−  {}", dropped.join("\n−  ")))
        }
        graph.push_str(&format!(
            "\n\nSelected message\n{}",
            step.message.as_ref().unwrap_or(&step.original_message)
        ));
        self.detail.setString(&ns(&graph));
        self.detail.scrollRangeToVisible(NSRange::new(0, 0));
        let note = if self.stale {
            "Repository changed. Return to the checkout and create a fresh plan.".to_owned()
        } else if let Err(reason) = valid {
            format!(
                "{}{reason}",
                invalid.map_or_else(String::new, |i| format!("Step {i}    ·    "))
            )
        } else {
            "Preview uses original IDs. Rewritten IDs can change. The original tip is protected for 30 days.".to_owned()
        };
        let color = if self.stale || valid.is_err() {
            NSColor::systemOrangeColor()
        } else {
            NSColor::secondaryLabelColor()
        };
        self.footer.setTextColor(Some(&color));
        self.footer.setStringValue(&ns(&note));
    }
}
