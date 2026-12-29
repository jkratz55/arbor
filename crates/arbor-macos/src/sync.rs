mod stopped;
use super::*;
use arbor_app::operations::{
    Action, Integration, Plan, RemotePlan, ReplacementReview, Transfer, TransferCommit,
};
use arbor_domain::{Head, display_bytes};
pub const VERIFY_REMOTE: isize = 90;
pub const REPLACE: isize = 74;
pub const FETCH: isize = 40;
pub const PUSH: isize = 41;
pub const PUBLISH: isize = 42;
pub const PULL: isize = 43;
pub const MERGE: isize = 44;
pub const PICK: isize = 45;
pub const REVERT: isize = 46;
pub const CONTINUE: isize = 47;
pub const ABORT: isize = 48;
pub const SKIP: isize = 49;
pub const OPERATION_INFO: isize = 162;
impl Window {
    pub fn verify_remote(&mut self, s: Arc<Snapshot>, hosts: Vec<(String, String)>) {
        let labels = hosts
            .iter()
            .map(|(r, u)| format!("{r}    {u}"))
            .collect::<Vec<_>>();
        let Some(i) = choose(
            "Verify Remote Ref",
            "Choose a push address for a manual lookup. To check a pending push, select the operation in Activity and choose Verify Remote.",
            &labels,
            "Continue",
        ) else {
            return;
        };
        let Some((remote, url)) = hosts.get(i) else {
            return;
        };
        let branch = s
            .status
            .upstream
            .as_deref()
            .and_then(|b| std::str::from_utf8(b).ok())
            .and_then(|b| b.strip_prefix(&format!("{remote}/")))
            .map(str::to_owned)
            .or_else(|| {
                if let Some(Head::Attached(name, _)) = &s.status.head {
                    String::from_utf8(name.clone()).ok()
                } else {
                    None
                }
            });
        let default = branch
            .map(|n| format!("refs/heads/{n}"))
            .unwrap_or_default();
        let Some(dest) = prompt(
            "Verify Remote Ref",
            &format!(
                "Read a branch or tag from {url}. Enter a full ref name or leave blank for {default}."
            ),
            "refs/heads/… or refs/tags/…",
            "Check Remote",
        ) else {
            return;
        };
        self.session.request(Query::Observe(
            s,
            remote.clone(),
            url.clone(),
            if dest.is_empty() { default } else { dest },
        ));
    }
    pub fn sync_command(&mut self, tag: isize) {
        let Some(s) = self.snapshot.clone() else {
            return;
        };
        if tag == ABORT && s.status.untracked_unknown {
            self.status
                .setStringValue(&ns(arbor_domain::Status::UNTRACKED_UNKNOWN));
            return;
        }
        if tag == SKIP && !s.skip_allowed() || tag == CONTINUE && !s.continue_allowed() {
            self.operation_info();
            return;
        }
        if tag == VERIFY_REMOTE {
            self.session.request(Query::VerifyHosts(s));
            return;
        }
        if let Some(transfer) = match tag {
            REPLACE => Some(Transfer::Replace),
            FETCH => Some(Transfer::Fetch),
            PUSH if s.status.upstream.is_none() => Some(Transfer::Publish),
            PUSH => Some(Transfer::Push),
            PUBLISH => Some(Transfer::Publish),
            PULL => Some(Transfer::Pull),
            _ => None,
        } {
            self.session.request(Query::Remotes(s, transfer));
            return;
        }
        let Some(head) = s.status.head.as_ref() else {
            return;
        };
        let branch = head.label();
        let step = match tag {
            MERGE => {
                let refs = s
                    .refs
                    .iter()
                    .filter(|r| Some(&r.tip) != head.oid())
                    .collect::<Vec<_>>();
                let choices = refs
                    .iter()
                    .map(|r| format!("{}     {}", display_bytes(&r.name), r.tip.short()))
                    .collect::<Vec<_>>();
                let Some(i) = choose(
                    &format!("Merge into {branch}"),
                    "Choose an incoming tip. This uses a merge commit even if fast-forward is possible.",
                    &choices,
                    "Continue",
                ) else {
                    return;
                };
                let Some(target) = refs.get(i) else { return };
                self.edit_merge(s.clone(), target.tip.clone());
                return;
            }
            REVERT | PICK => {
                self.request_change_review(tag, s);
                return;
            }
            CONTINUE => Integration::Continue,
            ABORT => Integration::Abort,
            SKIP => Integration::Skip,
            _ => return,
        };
        if step == Integration::Continue
            && matches!(
                s.operation,
                arbor_domain::Operation::CherryPick | arbor_domain::Operation::Revert
            )
        {
            self.continue_change(&s);
            return;
        }
        if step == Integration::Continue && s.operation == arbor_domain::Operation::Merge {
            if s.prepared_message.is_none() {
                ask(
                    "Message unavailable",
                    "Review the prepared message and finish the merge with Git.",
                    &["OK"],
                );
            } else {
                self.resume_merge(s);
            }
            return;
        }
        let detail = match &step {
            Integration::Merge(_) | Integration::Apply(_) => return, // Dedicated review.
            Integration::Continue => format!(
                "Continue {:?} using the staged result and Git’s prepared message.",
                s.operation
            ),
            Integration::Abort => format!(
                "Abort {:?}. Git may discard these edits or fail to restore work from before the operation, including changes made by other tools. Current files may be backed up in private plaintext storage.",
                s.operation,
            ),
            Integration::Skip => format!(
                "Skip this {:?} step ({}). Its changes and resolution edits can be lost. Current files may be backed up in private plaintext storage.",
                s.operation,
                s.sequence_commit
                    .as_ref()
                    .map_or("commit unavailable", arbor_domain::Oid::full)
            ),
        };
        let warning = if s.operation == arbor_domain::Operation::Rebase {
            "\n\nPause builds and file generators. Git can replace ignored files while replaying commits or restoring the original branch."
        } else {
            ""
        };
        let msg = format!(
            "{detail}{warning}\n\nArbor protects the previous tip in a local recovery ref. Mirror pushes can export it."
        );
        let approved = if matches!(step, Integration::Abort | Integration::Skip)
            && !s.status.changes.is_empty()
        {
            let mut paths = String::new();
            for c in &s.status.changes {
                let role = match c.side {
                    arbor_domain::Side::Staged => "Staged",
                    arbor_domain::Side::Unstaged => "Unstaged",
                    arbor_domain::Side::Conflict => "Unresolved",
                };
                paths.push_str(role);
                paths.push_str("    ");
                if let Some(original) = &c.original {
                    paths.push_str(&original.display());
                    paths.push_str(" → ");
                }
                paths.push_str(&c.path.display());
                paths.push('\n');
            }
            confirm_text(step.title(), &msg, &paths, step.title())
        } else {
            ask(step.title(), &msg, &["Cancel", step.title()]) == 1
        };
        if approved {
            self.submit(Action::Integrate(step))
        }
    }
    pub fn review_divergence(&mut self, s: Arc<Snapshot>) {
        let (Some(Head::Attached(name, local)), Some(upstream), Some((ahead, behind))) =
            (&s.status.head, &s.status.upstream, s.status.divergence)
        else {
            return;
        };
        let remote_ref = [b"refs/remotes/".as_slice(), upstream].concat();
        let Some(remote) = s.refs.iter().find(|r| r.name == remote_ref) else {
            return;
        };
        let target = remote.tip.clone();
        let (branch, tracking) = (display_bytes(name), display_bytes(upstream));
        let selected = ask(
            "Branches have diverged",
            &format!(
                "Fetched {tracking}. A fast-forward is unavailable. Your branch and files are unchanged.\n\nIncoming   {behind}     {tracking}  ·  {}\nOutgoing   {ahead}     {branch}  ·  {}\n\nCompare the tips, review a merge into {branch}, or check whether your local commits can be rebased onto {tracking}.",
                target.short(),
                local.short()
            ),
            &["Cancel", "Compare", "Review Merge…", "Plan Rebase…"],
        );
        match selected {
            1 => self.session.request(Query::Preview(
                s.repo.clone(),
                arbor_domain::patch::Comparison::Commit {
                    target,
                    parent: Some(local.clone()),
                },
            )),
            2 => self.edit_merge(s, target),
            3 => self.session.request(Query::Series(s, target)),
            _ => {}
        }
    }
    pub fn remote_choices(&mut self, s: Arc<Snapshot>, kind: Transfer, names: Vec<String>) {
        if !self.transfer_current(&s, kind) {
            return;
        }
        let name = if names.len() == 1 {
            names[0].clone()
        } else {
            let Some(i) = choose(kind.title(), "Choose a remote", &names, "Review…") else {
                return;
            };
            names[i].clone()
        };
        let target = if kind == Transfer::Publish {
            let Some(Head::Attached(branch, _)) = &s.status.head else {
                return;
            };
            let Ok(branch) = std::str::from_utf8(branch) else {
                return;
            };
            let panel = NSAlert::new(mt());
            panel.setMessageText(ns_string!("Publish a new branch"));
            panel.setInformativeText(&ns(&format!("Local branch   {branch}\nRemote   {name}\n\nEnter a new branch name. Review the destination and commits before publishing.")));
            let input =
                NSTextField::initWithFrame(NSTextField::alloc(mt()), rect(0., 0., 400., 28.));
            input.setAccessibilityLabel(Some(ns_string!("New destination branch name")));
            input.setStringValue(&ns(branch));
            panel.setAccessoryView(Some(&input));
            panel.addButtonWithTitle(ns_string!("Cancel"));
            panel.addButtonWithTitle(ns_string!("Review…"));
            panel.window().setInitialFirstResponder(Some(&input));
            #[cfg(debug_assertions)]
            if self.publish_fixture() {
                assert_eq!(input.stringValue().to_string(), "fix/retry-cap");
                recovery::probe_confirm(&panel, "Review…");
            }
            let Some(destination) = modal_input::field(&panel, &input) else {
                return;
            };
            Some(destination)
        } else {
            None
        };
        if self.transfer_current(&s, kind) {
            self.session.request(Query::Prepare(s, kind, name, target))
        }
    }
    /// A lookup that ends during a refresh used to vanish without a word.
    /// Keep it until the refresh shows whether it still applies.
    pub(super) fn hold_review(&mut self, answer: Answer) -> Option<Answer> {
        let (Answer::BranchReview(s, _)
        | Answer::TagReview(s, _)
        | Answer::RemoteList(s, ..)
        | Answer::ChangeReview(s, _)
        | Answer::MergeReview(s, _)
        | Answer::InspectedRemote(s, ..)
        | Answer::Series(s, ..)
        | Answer::Amend(s, ..)
        | Answer::Remotes(s, ..)
        | Answer::Prepared(s, _)) = &answer
        else {
            return Some(answer);
        };
        if self.session.pending(arbor_app::Slot::Status) {
            self.status
                .setStringValue(ns_string!("Waiting for the refresh to finish…"));
            self.work.held = Some(Box::new(answer));
            return None;
        }
        let now = self.snapshot.clone()?;
        if Arc::ptr_eq(&now, s) {
            self.work.repeated = 0;
            return Some(answer);
        }
        // Fetch and Push depend little on the files that a build keeps
        // writing. Look them up again for the state on screen.
        let again = match answer {
            Answer::Remotes(_, kind, _) => Some((kind, Query::Remotes(now.clone(), kind))),
            Answer::Prepared(_, p) => {
                let target = (p.kind == Transfer::Publish).then_some(p.target);
                Some((
                    p.kind,
                    Query::Prepare(now.clone(), p.kind, p.remote, target),
                ))
            }
            _ => None,
        };
        self.work.repeated = self.work.repeated.saturating_add(1);
        match again {
            Some((kind, query)) if self.work.repeated <= 5 && self.transfer_current(&now, kind) => {
                self.session.request(query)
            }
            _ => {
                // Refreshes keep coming here. Do not let the next one hide it.
                let reason =
                    "The repository changed before this was ready. Choose the command again.";
                self.work.compose.notice = Some((std::time::Instant::now(), reason.into()));
                self.status.setStringValue(&ns(reason));
            }
        }
        None
    }
    fn transfer_current(&self, s: &Arc<Snapshot>, kind: Transfer) -> bool {
        let command = match kind {
            Transfer::Publish => PUBLISH,
            Transfer::Push => PUSH,
            Transfer::Fetch => FETCH,
            Transfer::Pull => PULL,
            Transfer::Replace => REPLACE,
        };
        self.review_current(s, command)
    }
    pub fn approve_network(&mut self, s: Arc<Snapshot>, p: RemotePlan) {
        if !self.transfer_current(&s, p.kind) {
            return;
        }
        let title = format!("{}   ·   {}", p.kind.title(), p.remote);
        let approved = match p.kind {
            Transfer::Replace => {
                let message = format!(
                    "{}\nrefs/heads/{}\n\nOnly for a personal, unprotected topic branch that you own. Git cannot verify every server policy. Inspect its current remote tip and displaced commits before deciding. No update will be sent yet.",
                    p.url, p.target
                );
                let panel = NSAlert::new(mt());
                panel.setMessageText(ns_string!("Inspect personal branch?"));
                panel.setInformativeText(&ns(&message));
                panel.addButtonWithTitle(ns_string!("Cancel"));
                panel.addButtonWithTitle(ns_string!("I Own This Branch · Inspect"));
                #[cfg(debug_assertions)]
                if self.publish_fixture() {
                    recovery::probe_confirm(&panel, "I Own This Branch · Inspect");
                }
                if panel.runModal() == 1001 && self.transfer_current(&s, p.kind) {
                    self.session.request(Query::Inspection(s, p));
                }
                return;
            }
            Transfer::Fetch => {
                let panel = NSAlert::new(mt());
                panel.setMessageText(&ns(&title));
                panel.setInformativeText(&ns(&format!(
                    "{}\n\nUpdate refs/remotes/{}/* from remote branches only. No tag updates or pruning. Your branch and working files stay unchanged.",
                    p.url,p.remote
                )));
                panel.addButtonWithTitle(ns_string!("Cancel"));
                panel.addButtonWithTitle(ns_string!("Fetch"));
                #[cfg(debug_assertions)]
                if self.publish_fixture() {
                    assert_eq!(self.ticks, 786);
                    assert_eq!(p.remote, "origin");
                    assert!(p.url.ends_with("/public.git"));
                    recovery::probe_confirm(&panel, "Fetch");
                    self.ticks = 793;
                }
                panel.runModal() == 1001
            }
            Transfer::Pull => {
                ask(
                    &title,
                    &format!(
                        "{}\n\nFetch and fast-forward {} from {}/{} if possible. Local files will update. Divergence stops integration. The original tip will have a local recovery ref.",
                        p.url, p.branch, p.remote, p.target
                    ),
                    &["Cancel", "Pull"],
                ) == 1
            }
            Transfer::Push | Transfer::Publish => {
                let panel = NSAlert::new(mt());
                panel.setMessageText(&ns(&title));
                let area = outgoing(&s, &p);
                panel.setAccessoryView(Some(&area));
                panel.addButtonWithTitle(ns_string!("Cancel"));
                panel.addButtonWithTitle(&ns(p.kind.title()));
                #[cfg(debug_assertions)]
                if self.publish_fixture() {
                    self.verify_outgoing(&panel, &area, &p);
                }
                panel.runModal() == 1001
            }
        };
        if approved && self.transfer_current(&s, p.kind) {
            self.status
                .setStringValue(&ns(&format!("{} in progress…", p.kind.title())));
            self.session
                .request(Query::Write(Plan::new(s, Action::Transfer(p))));
        }
    }
}

impl Window {
    pub fn approve_replace(&mut self, s: Arc<Snapshot>, p: RemotePlan, review: ReplacementReview) {
        if !self.transfer_current(&s, p.kind) {
            return;
        }
        let Some(id) = s.status.head.as_ref().and_then(Head::oid) else {
            return;
        };
        let Some(expected) = &p.previous else { return };
        let dest = format!("refs/heads/{}", p.target);
        let panel = NSAlert::new(mt());
        panel.setMessageText(ns_string!("Review remote replacement"));
        panel.setInformativeText(ns_string!("Replacing this tip can remove commits from the remote branch. There is no remote undo. Continue only after reviewing both lists."));
        let area = replacement(&s, &p, &review);
        panel.setAccessoryView(Some(&area));
        panel.addButtonWithTitle(ns_string!("Cancel"));
        panel.addButtonWithTitle(ns_string!("Continue…"));
        #[cfg(debug_assertions)]
        if self.publish_fixture() {
            assert_eq!(review.default_ref, "refs/heads/main");
            assert!(
                review
                    .displaced
                    .iter()
                    .any(|c| c.subject == "Restore default retry policy")
            );
            panel.layout();
            self.capture_view("replace-review", &area);
            recovery::probe_press(&panel, 0, "Cancel");
            self.ticks = 788;
        }
        if panel.runModal() != 1001 || !self.transfer_current(&s, p.kind) {
            return;
        }
        let Some(personal_ref) = prompt(
            "Enable replacement for this push only",
            &format!("Type {dest} to confirm this is your personal, unprotected branch."),
            "Full destination ref",
            "Continue",
        ) else {
            return;
        };
        if personal_ref != dest {
            ask(
                "Branch name did not match",
                "No changes were sent. Start a new inspection to try again.",
                &["OK"],
            );
            return;
        }
        if self.transfer_current(&s, p.kind)
            && ask(
                "Replace this remote tip?",
                &format!("{}\n{dest}\n{} → {}", p.url, expected.full(), id.full()),
                &["Cancel", "Replace Once"],
            ) == 1
            && self.transfer_current(&s, p.kind)
        {
            self.session.request(Query::Write(Plan::new(
                s,
                Action::Replace {
                    plan: p,
                    review: Box::new(review),
                    personal_ref,
                },
            )))
        }
    }
}

fn outgoing_heading(p: &RemotePlan) -> String {
    let title = if p.whole_history {
        "Branch history"
    } else if p.kind == Transfer::Publish {
        "Estimated outgoing"
    } else {
        "Outgoing commits"
    };
    let count = p.commits.len();
    if p.truncated {
        format!("{title} · first {count}")
    } else {
        format!("{title} · {count}")
    }
}

fn commit_text(rows: &[TransferCommit], full: bool) -> String {
    rows.iter()
        .map(|c| {
            if full {
                format!("{}\n{}", c.subject, c.id.full())
            } else {
                format!("{}  {}", &c.id.full()[..12], c.subject)
            }
        })
        .collect::<Vec<_>>()
        .join(if full { "\n\n" } else { "\n" })
}

fn commit_list(area: &NSView, frame: NSRect, title: &str, text: &str, empty: &str) {
    let body = editor(area, frame, FIXED, false, title);
    body.setBackgroundColor(&canvas_color());
    body.setString(&ns(if text.is_empty() { empty } else { text }));
    body.scrollRangeToVisible(NSRange::new(0, 0));
}

fn field(area: &NSView, title: &str, value: &str, y: f64, mono: bool) {
    label(area, title, rect(12., y, 124., 22.), FIXED, 13., true)
        .setTextColor(Some(&secondary_color()));
    let value = display_bytes(value.as_bytes());
    let text = label(area, &value, rect(144., y, 582., 22.), FIXED, 13., false);
    text.setSelectable(true);
    text.setToolTip(Some(&ns(&value)));
    text.setAccessibilityLabel(Some(&ns(title)));
    if title == "Destination" {
        text.setTextColor(Some(&action_color()));
    }
    if mono {
        text.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(13., 0.)));
    }
}

fn endpoint_fields(area: &NSView, s: &Snapshot, p: &RemotePlan, y: f64) {
    let source = s
        .status
        .head
        .as_ref()
        .and_then(Head::oid)
        .map_or("—", arbor_domain::Oid::full);
    let previous = p
        .previous
        .as_ref()
        .map_or("Must be absent at publication", arbor_domain::Oid::full);
    field(
        area,
        "Local branch",
        &format!("refs/heads/{}", p.branch),
        y,
        false,
    );
    field(
        area,
        "Destination",
        &format!("refs/heads/{}", p.target),
        y - 25.,
        false,
    );
    field(area, "Push URL", &p.url, y - 50., false);
    field(area, "Local commit", source, y - 75., true);
    field(area, "Last observed", previous, y - 100., true);
}

fn replacement(s: &Snapshot, p: &RemotePlan, review: &ReplacementReview) -> Retained<NSView> {
    let area = view(rect(0., 0., 740., 433.));
    fill(&area, &NSColor::windowBackgroundColor());
    tint(&area, rect(0., 265., 740., 168.), FIXED, &bar_color(), 10.);
    endpoint_fields(&area, s, p, 401.);
    field(&area, "Remote default", &review.default_ref, 276., false);
    let lost = format!("Displaced commits · {}", review.displaced.len());
    label(&area, &lost, rect(4., 232., 730., 24.), FIXED, 15., true);
    commit_list(
        &area,
        rect(0., 142., 740., 85.),
        &lost,
        &commit_text(&review.displaced, true),
        "",
    );
    let sent = outgoing_heading(p);
    label(&area, &sent, rect(4., 111., 730., 24.), FIXED, 15., true);
    commit_list(
        &area,
        rect(0., 23., 740., 84.),
        &sent,
        &commit_text(&p.commits, false),
        "No new commits. The remote will move back to the local tip.",
    );
    label(
        &area,
        "The server must still have the exact last observed tip when it receives this update.",
        rect(4., 0., 732., 21.),
        FIXED,
        13.,
        false,
    )
    .setTextColor(Some(&secondary_color()));
    area
}

/// Every ID is selectable. The approval refers to the plan, never the text
/// rendered here. The worker rechecks both endpoint and tip before sending.
fn outgoing(s: &Snapshot, p: &RemotePlan) -> Retained<NSView> {
    let publish = p.kind == Transfer::Publish;
    let area = view(rect(0., 0., 740., 390.));
    fill(&area, &NSColor::windowBackgroundColor());
    tint(&area, rect(0., 247., 740., 143.), FIXED, &bar_color(), 10.);
    endpoint_fields(&area, s, p, 358.);
    let heading = outgoing_heading(p);
    label(&area, &heading, rect(4., 211., 309., 26.), FIXED, 16., true);
    let explanation = if p.whole_history {
        "Different push URL. No tracking exclusions."
    } else if publish {
        "Excludes history on this remote’s known branches."
    } else {
        "Since the last observed remote tip."
    };
    let boundary = label(
        &area,
        explanation,
        rect(313., 212., 422., 23.),
        FIXED,
        13.,
        false,
    );
    boundary.setAlignment(NSTextAlignment::Right);
    boundary.setTextColor(Some(&secondary_color()));
    commit_list(
        &area,
        rect(0., 66., 740., 136.),
        &heading,
        &commit_text(&p.commits, false),
        if publish {
            "No estimated new commits. The new branch will still expose its history."
        } else {
            "No outgoing commits."
        },
    );
    let note = if publish {
        "Create only. Set upstream after verifying the new remote branch."
    } else {
        "Fast-forward only. Keep the existing upstream."
    };
    label(&area, note, rect(4., 34., 732., 22.), FIXED, 13., true);
    let warning = if publish {
        "Publishing makes the branch and its history available at this destination."
    } else {
        "Remote updates cannot be undone locally."
    };
    label(&area, warning, rect(4., 8., 732., 22.), FIXED, 13., false)
        .setTextColor(Some(&secondary_color()));
    area
}

impl Window {
    pub fn probe_publish_preview(&self) {
        let s = self.snapshot.as_ref().unwrap();
        let plan = RemotePlan {
            kind: Transfer::Publish,
            remote: "origin".into(),
            url: "ssh://git@example.invalid/team/atlas.git".into(),
            branch: "fix/retry-cap".into(),
            target: "topic/retry-limit".into(),
            previous: None,
            truncated: false,
            whole_history: false,
            commits: self
                .work
                .history_data
                .iter()
                .map(|row| TransferCommit {
                    id: row.id.clone(),
                    subject: row.subject.clone(),
                })
                .collect(),
        };
        let preview = outgoing(s, &plan);
        let parent = self.window.contentView().unwrap();
        parent.addSubview(&preview);
        self.capture_view("publish", &preview);
        preview.removeFromSuperview();
    }
}

impl Window {
    pub fn operation_info(&self) {
        let Some(s) = &self.snapshot else { return };
        use arbor_domain::{Oid, Operation, Side};
        if s.operation == Operation::Idle {
            return;
        }
        let id = |v: Option<&Oid>| v.map_or("Unavailable", Oid::full).to_owned();
        if s.operation == Operation::MissingIndex {
            inspect_text(
                "Git index is missing",
                "Keep a copy of the checkout and its Git metadata. Rebuilding the index from HEAD can lose staged-only changes.",
                &format!(
                    "Checkout\n{}\n\nExpected index\n{}\n\nCurrent HEAD\n{}",
                    shown_path(&s.repo.root.canonical),
                    shown_path(&s.repo.git_dir.canonical.join("index")),
                    id(s.status.head.as_ref().and_then(Head::oid))
                ),
                None,
            );
            return;
        }
        let reason = s.rebase_stop.as_ref().and_then(|r| r.blocked);
        let guide = if let Some(reason) = reason {
            reason
        } else if s.operation == Operation::Unknown {
            "Arbor cannot verify a single active operation. Inspect git status and any pending sequence in Git. Finish the sequence there, then refresh."
        } else if s.status.changes.iter().any(|c| c.side == Side::Conflict) {
            "Resolve each conflicted path and stage the result. Finishing the operation is a separate action."
        } else if s.operation == Operation::CherryPick && s.skip_allowed() && !s.continue_allowed()
        {
            "No staged changes remain for this cherry-pick. Review the selected commit and choose Skip to omit it, or finish in Git to preserve an empty commit."
        } else if s.step_repeats() {
            "Git could not make this commit and put it back on its list. A file may be in its way, or signing was refused. Fix the cause, then choose Continue to apply it again."
        } else if s.continue_allowed() {
            "Review the staged changes and select Continue to resume. Git checks the active operation again."
        } else {
            "Check git status in this checkout and inspect the operation in Git before making further changes."
        };
        let mut report = format!(
            "Checkout\n{}\n\nCurrent HEAD\n{}",
            shown_path(&s.repo.root.canonical),
            id(s.status.head.as_ref().and_then(Head::oid))
        );
        if let Some((i, n)) = s.sequence_step {
            report.push_str(&format!("\n\nStep {i} of {n}"));
        }
        if let Some(commit) = s.sequence_commit.as_ref().or(s.merge_parent.as_ref()) {
            report.push_str(&format!("\nSelected commit    {}", commit.full()));
        }
        if let Some(stop) = &s.rebase_stop {
            let branch = stop
                .branch
                .as_deref()
                .map(display_bytes)
                .unwrap_or_else(|| "Unavailable".into());
            report.push_str(&format!("\n\nOriginal branch    {branch}\nOriginal tip       {}\nNew base           {}\nCurrent action     {}",id(stop.original.as_ref()),id(stop.onto.as_ref()),stop.current.as_deref().unwrap_or("Unavailable")));
            if !stop.remaining.is_empty() {
                report.push_str("\n\nRemaining instructions");
                for (action, commit) in stop.remaining.iter().take(100) {
                    report.push_str(&format!("\n{action:16} {}", id(commit.as_ref())));
                }
                if stop.remaining.len() > 100 {
                    report.push_str("\n… more instructions in Git");
                }
            }
            if reason.is_some() {
                report.push_str("\n\nReview git status and the pending todo in Git. Check every instruction before using git rebase --continue. Re-enter replacement messages in Git if prompted. You can also inspect Activity for the original tip.");
            }
        }
        let count = s
            .status
            .changes
            .iter()
            .filter(|c| c.side == Side::Conflict)
            .count();
        report.push_str(&format!("\n\n{count} unresolved paths"));
        for c in s.status.changes.iter().take(200) {
            report.push_str(&format!("\n{:?}    {}", c.side, c.path.display()));
        }
        if s.status.changes.len() > 200 {
            report.push_str("\n… more paths in Changes");
        }
        inspect_text(
            &format!("Inspect {:?} operation", s.operation),
            guide,
            &report,
            None,
        );
    }
}

#[cfg(debug_assertions)]
impl Window {
    pub fn publish_fixture(&self) -> bool {
        self.probe
            && std::env::args_os()
                .nth(1)
                .is_some_and(|s| s == "--publish-probe")
    }

    fn verify_outgoing(&self, panel: &NSAlert, area: &NSView, p: &RemotePlan) {
        panel.layout();
        match self.ticks {
            781 | 782 => {
                assert_eq!(p.kind, Transfer::Publish);
                assert!(
                    p.commits
                        .iter()
                        .any(|c| c.subject == "Cap the initial retry delay")
                );
                assert_eq!(p.commits.len(), 1);
                assert!(!p.truncated && !p.whole_history);
                self.capture_view("publish-destination", area);
                if self.ticks == 781 {
                    recovery::probe_press(panel, 0, "Cancel");
                } else {
                    recovery::probe_confirm(panel, "Publish");
                }
            }
            783 | 785 => {
                assert_eq!(p.kind, Transfer::Push);
                assert!(p.commits.is_empty());
                if self.ticks == 783 {
                    self.capture_view("push-up-to-date", area);
                    recovery::probe_press(panel, 0, "Cancel");
                } else {
                    recovery::probe_confirm(panel, "Push");
                }
            }
            _ => panic!("Unexpected outbound plan"),
        }
    }

    pub fn check_tracking_comparison(&mut self, patch: &arbor_domain::patch::Patch) {
        assert_eq!(self.ticks, 794);
        let s = self.snapshot.as_ref().unwrap();
        let local = s.status.head.as_ref().unwrap().oid().unwrap();
        let remote = s
            .refs
            .iter()
            .find(|r| r.name == b"refs/remotes/origin/fix/retry-cap")
            .unwrap();
        assert_eq!(
            patch.comparison,
            arbor_domain::patch::Comparison::Commit {
                parent: Some(local.clone()),
                target: remote.tip.clone()
            }
        );
        assert!(patch.added + patch.deleted > 0);
        let panel = resolve::comparison_panel(patch);
        panel.layout();
        self.capture_view("push-compare", &panel.accessoryView().unwrap());
        recovery::probe_press(&panel, 0, "Close");
        panel.runModal();
        self.ticks = 795;
    }

    pub fn publish_probe(&mut self) {
        use arbor_app::Slot;
        assert!(
            self.probe_start.elapsed().as_secs() < 33,
            "Publish stalled at {}",
            self.ticks
        );
        if self.panel.is_some() {
            self.panel_tick();
        } else {
            self.selection_changed();
        }
        if self.ticks < 780
            || [
                Slot::Activity,
                Slot::Inventory,
                Slot::Write,
                Slot::Status,
                Slot::Draft,
                Slot::Detail,
            ]
            .iter()
            .any(|s| self.session.pending(*s))
        {
            return;
        }
        let Some(s) = self.snapshot.as_ref() else {
            return;
        };
        match self.ticks {
            780 | 781 => {
                assert!(self.allowed(PUSH) && self.allowed(PUBLISH) && !self.allowed(REPLACE));
                assert!(s.status.upstream.is_none());
                self.command(PUSH);
            }
            782 => {
                assert_eq!(
                    s.status.upstream.as_deref(),
                    Some(&b"origin/fix/retry-cap"[..])
                );
                assert!(self.allowed(PUSH) && self.allowed(REPLACE) && !self.allowed(PUBLISH));
                self.command(PUSH);
            }
            783 => std::fs::write(s.repo.git_dir.canonical.join("advance-public"), "").unwrap(),
            784 => {
                if !s.repo.git_dir.canonical.join("advanced-public").exists() {
                    return;
                }
                assert_eq!(s.status.divergence, Some((0, 0)));
                self.command(PUSH);
            }
            785 | 786 | 794 | 796 => panic!("Missing push decision at {}", self.ticks),
            793 | 795 => {
                assert_eq!(s.status.divergence, Some((0, 1)));
                self.command(PUSH);
            }
            797 => {
                assert_eq!(s.status.divergence, Some((0, 1)));
                self.ticks = 785;
                self.command(REPLACE);
            }
            788 => self.command(ACTIVITY),
            789 | 790 => {
                let panel = self.panel.as_ref().unwrap();
                let Mode::Journal(log, false) = &panel.mode else {
                    panic!()
                };
                let publication = log
                    .entries
                    .iter()
                    .position(|e| e.title == "Publish")
                    .unwrap();
                if panel.selected != publication as isize {
                    panel.list.select(publication);
                    return;
                }
                assert_eq!(panel.controls[4].tag(), VERIFY_REMOTE);
                assert!(panel.controls[4].isEnabled());
                self.command(VERIFY_REMOTE);
            }
            791 => panic!("Missing observation or comparison."),
            792 => {
                self.capture("publication-activity");
                self.stop_probe();
            }
            _ => return,
        }
        self.ticks += 1;
    }
}
