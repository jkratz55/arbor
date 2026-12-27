//! Memoize only the order of full, unfiltered pages. Every display still
//! reads Git's current metadata, including object disambiguation. No write
//! or operation preview uses these records as evidence of ancestry.
use super::{Cancellation, Checkout, Entry, Runner};
use crate::observation::{Stamp, stamp};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

const PAGES: usize = 32;
const MAX_TIPS_BYTES: usize = 128 * 1024;

#[derive(PartialEq, Eq)]
struct Generation {
    packed: Option<Stamp>,
    objects: Vec<Option<Stamp>>,
}

impl Generation {
    fn read(repo: &Checkout) -> Option<Self> {
        let dir = &repo.common.canonical;
        // Let Git walk repositories with nonstandard ancestry or object
        // storage, and ones where Git already has a traversal accelerator.
        for path in [
            "refs/replace",
            "info/grafts",
            "reftable",
            "objects/info/alternates",
            "objects/info/commit-graph",
            "objects/info/commit-graphs/commit-graph-chain",
        ] {
            if stamp(&dir.join(path)).ok()?.is_some() {
                return None;
            }
        }
        let path = dir.join("packed-refs");
        let packed = stamp(&path).ok()?;
        if packed.is_some() && !path.symlink_metadata().ok()?.is_file() {
            return None;
        }
        // A prune can remove an intermediate commit outside this page.
        // Check pack turnover and loose-object fanout directory turnover.
        let base = dir.join("objects");
        let mut objects = vec![stamp(&base).ok()?, stamp(&base.join("pack")).ok()?];
        for byte in 0..=255 {
            objects.push(stamp(&base.join(format!("{byte:02x}"))).ok()?);
        }
        Some(Self { packed, objects })
    }
}

#[derive(PartialEq, Eq)]
pub(super) struct Key {
    repo: Checkout,
    tips: Box<[u8]>,
    skip: usize,
    shallow: Option<[u8; 32]>,
    generation: Generation,
}

impl Key {
    pub(super) fn capture(
        repo: &Checkout,
        tips: &[u8],
        skip: usize,
        shallow: Option<[u8; 32]>,
    ) -> Option<Self> {
        if tips.len() > MAX_TIPS_BYTES {
            return None;
        }
        Some(Self {
            repo: repo.clone(),
            tips: tips.into(),
            skip,
            shallow,
            generation: Generation::read(repo)?,
        })
    }

    pub(super) fn current(&self) -> bool {
        Generation::read(&self.repo).as_ref() == Some(&self.generation)
    }

    pub(super) async fn eligible(&self, runner: &Runner, cancel: &Cancellation) -> bool {
        // A packed replacement may have no loose refs/replace directory.
        // Recheck on every new generation before saving the walk.
        self.generation.packed.is_none()
            || runner
                .run(
                    &self.repo.root.canonical,
                    &[
                        "for-each-ref",
                        "--count=1",
                        "--format=%(refname)",
                        "refs/replace",
                    ],
                    &[],
                    cancel,
                    1024,
                    true,
                )
                .await
                .and_then(|result| result.success())
                .is_ok_and(|bytes| bytes.is_empty())
    }
}

pub(super) struct Order {
    key: Key,
    pub(super) ids: Vec<u8>,
    edges: blake3::Hash,
}

fn edges(rows: &[Entry]) -> blake3::Hash {
    let mut digest = blake3::Hasher::new();
    for row in rows {
        digest.update(row.commit.id.full().as_bytes());
        for id in &row.commit.parents {
            digest.update(b" ");
            digest.update(id.full().as_bytes());
        }
        digest.update(b"\n");
    }
    digest.finalize()
}

impl Order {
    pub(super) fn matches(&self, rows: &[Entry]) -> bool {
        rows.len() == 200 && edges(rows) == self.edges && self.key.current()
    }
}

#[derive(Default)]
pub(crate) struct Cache(Mutex<VecDeque<Arc<Order>>>);

impl Cache {
    pub(super) fn get(&self, key: &Key) -> Option<Arc<Order>> {
        let mut pages = self.0.lock().ok()?;
        let i = pages.iter().position(|page| &page.key == key)?;
        let hit = pages.remove(i)?;
        pages.push_front(hit.clone());
        Some(hit)
    }

    pub(super) fn remove(&self, order: &Arc<Order>) {
        if let Ok(mut pages) = self.0.lock() {
            pages.retain(|item| !Arc::ptr_eq(item, order));
        }
    }

    pub(super) fn save(&self, key: Key, rows: &[Entry]) {
        if rows.len() != 200 || !key.current() {
            return;
        }
        let mut ids = Vec::with_capacity(200 * 65);
        for row in rows {
            ids.extend_from_slice(row.commit.id.full().as_bytes());
            ids.push(b'\n');
        }
        let order = Arc::new(Order {
            key,
            ids,
            edges: edges(rows),
        });
        if let Ok(mut pages) = self.0.lock() {
            pages.retain(|item| item.key != order.key);
            pages.push_front(order);
            pages.truncate(PAGES);
        }
    }
}
