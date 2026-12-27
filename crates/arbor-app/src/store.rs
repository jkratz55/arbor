use anyhow::Result;
use arbor_domain::Checkout;
use std::{path::PathBuf, sync::Arc};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bookmark {
    /// Opaque persisted checkout identity. Compare when acting on a reviewed row.
    pub identity: Vec<u8>,
    pub path: PathBuf,
    pub opened: i64,
    pub last_head: Option<String>,
    pub pinned: bool,
    pub trusted: bool,
}
/// The setup journal contains no remote address, branch, credentials or Git output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupNotice {
    /// Private sibling used during clone. May already be at destination.
    pub preparation: Option<PathBuf>,
    /// Device and directory number recorded before Git starts. Absent for
    /// older attempts or if setup stopped before the destination was ready.
    pub directory: Option<(u64, u64)>,
    pub destination: PathBuf,
    pub cloning: bool,
    pub attempt: [u8; 16],
    pub active: bool,
}

#[derive(Debug)]
pub enum PrivacyEdit {
    Inspect,
    ClearRecents(Vec<Bookmark>),
    Revoke(Bookmark),
    Forget(Bookmark),
}
#[derive(Debug)]
pub enum Local {
    Privacy(PrivacyEdit),
    Bookmarks,
    Remember(Arc<Checkout>, bool),
    LastHead(Arc<Checkout>, String),
    Relocate(PathBuf, Arc<Checkout>, bool),
    TogglePin(PathBuf),
}
#[derive(Debug, Clone, Copy)]
pub enum CheckoutUse {
    Open,
    Remove,
}
pub trait Store: crate::operations::Journal + Send + Sync + 'static {
    fn begin_setup(
        &self,
        destination: PathBuf,
        cloning: bool,
    ) -> Result<(SetupNotice, crate::operations::Lease)>;
    fn bind_setup(
        &self,
        notice: &SetupNotice,
        folder: &arbor_domain::FileIdentity,
    ) -> Result<SetupNotice>;
    fn verify_setup(&self, notice: &SetupNotice, candidate: &std::path::Path) -> Result<PathBuf>;
    fn setup_notices(&self) -> Result<Vec<SetupNotice>>;
    fn dismiss_setup(&self, notice: &SetupNotice) -> Result<()>;
    fn check_setup(&self, destination: &arbor_domain::FileIdentity) -> Result<()>;
    fn checkout_lease(
        &self,
        repo: &Checkout,
        usage: CheckoutUse,
    ) -> Result<crate::operations::Lease>;
    fn export_bytes(&self, repo: &Checkout, path: PathBuf, bytes: &[u8]) -> Result<()>;
    fn export_draft(&self, repo: &Checkout, path: PathBuf, text: &str) -> Result<()> {
        self.export_bytes(repo, path, text.as_bytes())
    }
    fn draft_policy(&self, change: Option<bool>) -> Result<bool>;
    fn message(
        &self,
        repo: &Checkout,
        request: crate::message::Request,
    ) -> Result<crate::message::Record>;
    fn commit_draft(
        &self,
        repo: &Checkout,
        request: crate::drafts::Request,
    ) -> Result<crate::drafts::Save>;
    fn draft(
        &self,
        repo: &Checkout,
        branch: &[u8],
        update: Option<(i64, String)>,
    ) -> Result<(i64, String)> {
        use crate::drafts::{Request, Save};
        let request = match update {
            Some((revision, message)) => Request::Save(Save {
                branch: branch.to_vec(),
                base: None,
                revision,
                message,
            }),
            None => Request::Load(branch.to_vec()),
        };
        let stored = self.commit_draft(repo, request)?;
        Ok((stored.revision, stored.message))
    }
    fn trusted(&self, repo: &Checkout) -> Result<bool>;
    fn library(&self, action: Local) -> Result<Vec<Bookmark>>;
}
