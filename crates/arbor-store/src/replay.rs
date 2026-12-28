//! Replay checkpoints are local to the checkout. Preserve only enough to
//! validate the next transition and to report the observed result in Activity.
use super::*;
use arbor_app::replay::{Replay, ReplayRow, ReplayState};
use arbor_domain::{Oid, rebase::Verb};

fn oid(text: String) -> Result<Oid> {
    Oid::parse(text.as_bytes()).context("Invalid replay object ID")
}
fn digest(bytes: Vec<u8>) -> Result<[u8; 32]> {
    bytes.try_into().ok().context("Invalid replay checkpoint")
}

pub(super) fn read(db: &Connection, id: i64) -> Result<Option<Replay>> {
    let mut query=db.prepare_cached("SELECT r.operation,o.branch,o.before_id,r.base,r.target,r.paused,r.completed,r.result,r.aborted FROM replays r JOIN operations o ON o.id=r.operation WHERE r.operation=?1 OR r.completed=?1")?;
    let mut result = query.query([id])?;
    let Some(row) = result.next()? else {
        return Ok(None);
    };
    let operation = row.get(0)?;
    let state = if let Some(finish) = row.get::<_, Option<i64>>(6)? {
        ReplayState::Finished {
            operation: finish,
            tip: oid(row.get(7)?)?,
            aborted: row.get(8)?,
        }
    } else if let Some(bytes) = row.get::<_, Option<Vec<u8>>>(5)? {
        ReplayState::Paused(digest(bytes)?)
    } else {
        ReplayState::Prepared
    };
    let mut replay = Replay {
        operation,
        state,
        branch: row.get(1)?,
        original: oid(row.get(2)?)?,
        base: oid(row.get(3)?)?,
        target: oid(row.get(4)?)?,
        rows: vec![],
    };
    let mut steps=db.prepare_cached("SELECT original_position,source,verb,message_check,skipped,rewritten,adapted FROM replay_steps WHERE operation=? ORDER BY position")?;
    let mut rows = steps.query([operation])?;
    while let Some(step) = rows.next()? {
        let verb = match step.get::<_, String>(2)?.as_str() {
            "pick" => Verb::Pick,
            "drop" => Verb::Drop,
            "reword" => Verb::Reword,
            "squash" => Verb::Squash,
            "fixup" => Verb::Fixup,
            _ => anyhow::bail!("Invalid stored rebase action"),
        };
        replay.rows.push(ReplayRow {
            original_position: usize::from(step.get::<_, u16>(0)?),
            source: oid(step.get(1)?)?,
            verb,
            message_check: digest(step.get(3)?)?,
            skipped: step.get(4)?,
            adapted: step.get(6)?,
            rewritten: step.get::<_, Option<String>>(5)?.map(oid).transpose()?,
        });
    }
    ensure!(
        !replay.rows.is_empty()
            && replay
                .rows
                .iter()
                .all(|r| r.original_position <= replay.rows.len()),
        "Incomplete saved rebase plan."
    );
    Ok(Some(replay))
}

impl Database {
    pub(super) fn pending_plan(&self, repo: &Checkout) -> Result<Option<Replay>> {
        identity::observe(repo);
        let db = self.lock()?;
        let op:Option<i64>=db.query_row("SELECT r.operation FROM replays r JOIN operations o ON o.id=r.operation WHERE o.checkout=? AND r.completed IS NULL AND r.paused IS NOT NULL ORDER BY r.operation DESC LIMIT 1",[fingerprint(repo)],|r|r.get(0)).optional()?;
        match op {
            Some(id) => read(&db, id),
            None => Ok(None),
        }
    }

    pub(super) fn save_plan(&self, repo: &Checkout, plan: &Replay) -> Result<()> {
        identity::observe(repo);
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let op = plan.operation;
        let owner:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE id=? AND checkout=? AND branch=? AND before_id=? AND action='Rebase')",
            params![op,fingerprint(repo),plan.branch,plan.original.full()],|r|r.get(0))?;
        ensure!(owner, "Rebase belongs to another checkout or branch.");
        if plan.state == ReplayState::Prepared {
            ensure!((1..=100).contains(&plan.rows.len()), "Invalid plan length");
            tx.execute(
                "INSERT INTO replays(operation,base,target) VALUES(?,?,?)",
                params![op, plan.base.full(), plan.target.full()],
            )?;
            for (n, row) in plan.rows.iter().enumerate() {
                tx.execute("INSERT INTO replay_steps(operation,position,original_position,source,verb,message_check) VALUES(?,?,?,?,?,?)",
                    params![op,i64::try_from(n+1)?,i64::try_from(row.original_position)?,row.source.full(),row.verb.opcode(),row.message_check.as_slice()])?;
            }
        } else {
            let saved = read(&tx, op)?.context("Missing rebase plan")?;
            ensure!(
                saved.operation == op
                    && saved.result().is_none()
                    && saved.base == plan.base
                    && saved.target == plan.target
                    && saved.rows.len() == plan.rows.len(),
                "Rebase plan has changed."
            );
            for (prior, row) in saved.rows.iter().zip(&plan.rows) {
                ensure!(
                    prior.source == row.source
                        && prior.original_position == row.original_position
                        && prior.verb == row.verb
                        && prior.message_check == row.message_check
                        && (!prior.skipped || row.skipped),
                    "Replay instructions changed."
                );
                tx.execute(
                    "UPDATE replay_steps SET skipped=?,adapted=?,rewritten=? WHERE operation=? AND source=?",
                    params![
                        row.skipped,
                        row.adapted,
                        row.rewritten.as_ref().map(Oid::full),
                        op,
                        row.source.full()
                    ],
                )?;
            }
            match &plan.state {
                ReplayState::Paused(stamp) => {
                    tx.execute(
                        "UPDATE replays SET paused=? WHERE operation=?",
                        params![stamp.as_slice(), op],
                    )?;
                }
                ReplayState::Finished {
                    operation,
                    tip,
                    aborted,
                } => {
                    let updated=tx.execute("UPDATE replays SET paused=NULL,completed=?1,result=?2,aborted=?3 WHERE operation=?4 AND EXISTS (SELECT 1 FROM operations WHERE id=?1 AND checkout=?5 AND finished IS NULL)",params![operation,tip.full(),aborted,op,fingerprint(repo)])?;
                    ensure!(
                        updated == 1,
                        "Unable to link the rebase result to this checkout."
                    );
                }
                ReplayState::Prepared => unreachable!(),
            }
        }
        tx.commit()?;
        Ok(())
    }
}
