//! Query the original and resulting commit against their own pinned parent.
//! Only compare mappings that were verified by the Git adapter.
use super::*;
use arbor_app::{
    Slot,
    replay::{Replay, ReplayState},
};
use arbor_domain::{Oid, display_bytes, patch::Comparison, rebase::Verb};

pub const BEFORE: isize = 158;
pub const AFTER: isize = 159;
pub const SHOW_REPLAY: isize = 160;
pub const ORIGINAL_BRANCH: isize = 161;

pub fn available(plan: &Replay) -> bool {
    matches!(plan.state, ReplayState::Finished { aborted: false, .. })
}

pub fn ledger(plan: &Replay) -> String {
    let status = match &plan.state {
        ReplayState::Prepared => "Result not verified".into(),
        ReplayState::Paused(_) => "Paused at last checkpoint".into(),
        ReplayState::Finished {
            aborted,
            operation,
            tip,
        } => format!(
            "{} at #{}    {}",
            if *aborted { "Aborted" } else { "Completed" },
            operation,
            tip.short()
        ),
    };
    let mut text = format!(
        "\n\nRebase #{}    ·    {status}\nOriginal base    {}\nNew base         {}\nOriginal tip     {}\n",
        plan.operation,
        plan.base.full(),
        plan.target.full(),
        plan.original.full()
    );
    for row in &plan.rows {
        let verb = if row.skipped {
            "skipped"
        } else {
            row.verb.opcode()
        };
        // During a pause it names the approved tree, not a commit.
        let target = row
            .rewritten
            .as_ref()
            .filter(|_| matches!(plan.state, arbor_app::replay::ReplayState::Finished { .. }))
            .map_or("—", Oid::short);
        text.push_str(&format!(
            "\n{:>3}    {:9}    {}  →  {target}{}",
            row.original_position,
            verb,
            row.source.short(),
            if row.adapted { "   review" } else { "" }
        ));
    }
    text
}

impl Window {
    pub fn replay_result(&mut self, plan: Replay) {
        let Some(s) = self.snapshot.clone() else {
            return;
        };
        if !available(&plan) {
            return;
        }
        self.start_panel();
        let count = plan.groups().map_or(0, |groups| groups.len());
        let summary = format!(
            "{} original    →    {count} resulting     /     Base {} → {}     /     Local only",
            plan.rows.len(),
            plan.base.short(),
            plan.target.short()
        );
        let title = format!(
            "Rebase results    /    {}    /    #{}",
            display_bytes(&plan.branch),
            plan.operation
        );
        let rows = plan
            .rows
            .iter()
            .map(|row| {
                let action = if row.skipped {
                    "skipped"
                } else {
                    row.verb.opcode()
                };
                let target = row.rewritten.as_ref().map_or("omitted", Oid::short);
                Row::Record {
                    title: format!("{}   →   {target}", row.source.short()),
                    subtitle: format!(
                        "Original position {}{}",
                        row.original_position,
                        if row.adapted {
                            "    ·    Check adapted changes"
                        } else {
                            ""
                        }
                    ),
                    warning: row.skipped || row.adapted || row.verb == Verb::Drop,
                    badge: action.into(),
                }
            })
            .collect::<Vec<_>>();
        let mut panel = Panel::mount(
            &self.canvas(),
            Mode::Results(plan, false),
            &title,
            &summary,
            &[
                ("Original patch", BEFORE),
                ("Resulting patch", AFTER),
                ("Show in History", REVEAL),
                ("Branch at Original…", ORIGINAL_BRANCH),
                ("Activity", ACTIVITY),
            ],
        );
        panel.list.rows(rows);
        panel.list.select(0);
        panel.update(&s);
        panel.load_inventory(&mut self.session, &s);
        self.status = panel.footer.clone();
        self.window.makeFirstResponder(Some(&panel.list.table));
        self.panel = Some(panel);
    }

    pub fn result_command(&mut self, tag: isize) {
        let Some(s) = self.snapshot.clone() else {
            return;
        };
        let Some(p) = &mut self.panel else { return };
        p.update(&s);
        if p.controls.iter().any(|b| b.tag() == tag && !b.isEnabled()) {
            return;
        }
        let Some((id, _)) = p.result_pair() else {
            return;
        };
        let Mode::Results(plan, original) = &mut p.mode else {
            return;
        };
        match tag {
            BEFORE | AFTER => {
                *original = tag == BEFORE;
                p.selected = -2;
                p.update(&s);
                p.load_inventory(&mut self.session, &s);
            }
            ORIGINAL_BRANCH => {
                let tip = plan.original.clone();
                if let Some(name) = prompt(
                    "Recover original history",
                    &format!(
                        "Create a new branch at {} without moving HEAD or modifying files.",
                        tip.full()
                    ),
                    "New branch name",
                    "Create",
                ) {
                    self.end_panel();
                    self.submit(arbor_app::operations::Action::Branch {
                        name,
                        start: Some(tip),
                        switch: false,
                    });
                }
            }
            REVEAL => {
                self.end_panel();
                self.reveal(id);
            }
            ACTIVITY => {
                self.end_panel();
                self.command(ACTIVITY);
            }
            REFRESH => {
                self.end_panel();
                self.refresh();
            }
            _ => {}
        }
    }
}

impl Panel {
    pub fn result_pair(&self) -> Option<(Oid, Oid)> {
        let Mode::Results(plan, original) = &self.mode else {
            return None;
        };
        let i = self.selected as usize;
        let row = plan.rows.get(i)?;
        if !*original && let Some(id) = &row.rewritten {
            let parent = plan.rows[..i]
                .iter()
                .rev()
                .filter_map(|r| r.rewritten.as_ref())
                .find(|v| *v != id)
                .unwrap_or(&plan.target);
            Some((id.clone(), parent.clone()))
        } else {
            let parent = plan
                .rows
                .iter()
                .find(|r| r.original_position + 1 == row.original_position)
                .map_or(&plan.base, |r| &r.source);
            Some((row.source.clone(), parent.clone()))
        }
    }

    pub fn update_result(&self, s: &Snapshot) {
        let Mode::Results(plan, _) = &self.mode else {
            return;
        };
        let Some((id, parent)) = self.result_pair() else {
            return;
        };
        let row = &plan.rows[self.selected as usize];
        let original = id == row.source
            && (row.rewritten.as_ref() != Some(&id) || matches!(self.mode, Mode::Results(_, true)));
        self.heading.setStringValue(&ns(&format!(
            "{}    ·    {}",
            if original { "Original" } else { "Result" },
            id.short()
        )));
        self.info
            .setStringValue(&ns(&format!("{}   →   {}", parent.short(), id.short())));
        self.info
            .setToolTip(Some(&ns(&format!("{} → {}", parent.full(), id.full()))));
        self.detail.setString(ns_string!("Loading patch…"));
        self.controls[0].setEnabled(!original);
        self.controls[1].setEnabled(original && row.rewritten.is_some());
        self.controls[3].setEnabled(
            !self.stale && s.operation == arbor_domain::Operation::Idle && !s.repo.bare,
        );
        self.footer.setStringValue(&ns(if self.stale{"Repository changed. The comparison uses recorded commit IDs. Refresh before recovery."}
        else if row.rewritten.is_none() {"This change was omitted. Inspect the original patch or recover the original tip in a new branch."}
        else if row.adapted {"This path had a different base. Check the resulting patch, including any manual conflict resolution."}
        else if matches!(row.verb,Verb::Squash|Verb::Fixup) {"The resulting patch includes the changes combined into this commit."}
        else {"The original tip is available under Recovery until expiry. No remote was updated."}));
    }

    pub fn request_result(&self, session: &mut Session, s: &Snapshot) {
        if let Some((target, parent)) = self.result_pair() {
            session.request(Query::StoredCommit(s.repo.clone(), target.clone()));
            session.request(Query::Patch(
                s.repo.clone(),
                Comparison::Commit {
                    target,
                    parent: Some(parent),
                },
                Default::default(),
            ));
        } else {
            session.invalidate(Slot::Detail);
            session.invalidate(Slot::CommitInfo)
        }
    }

    pub fn result_info(&self, info: &arbor_domain::history::CommitInfo) {
        if let Some((id, _)) = self.result_pair()
            && id == info.id
        {
            self.heading.setStringValue(&ns(&format!(
                "{}    ·    {}",
                id.short(),
                info.message.lines().next().unwrap_or("")
            )));
            self.heading.setToolTip(Some(&ns(&info.message)));
        }
    }
}
