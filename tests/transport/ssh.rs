use super::*;
use russh::{
    Channel, ChannelId, MethodKind, MethodSet,
    keys::{self, PublicKey},
    server::{self, Auth, Msg, Session, VerifiedPublicKey},
};
use tokio::{
    io::{AsyncWriteExt, copy},
    net::TcpListener,
};

struct Peer {
    expected: Arc<PublicKey>,
    backend: Backend,
    channel: Option<Channel<Msg>>,
}

impl server::Handler for Peer {
    type Error = anyhow::Error;
    async fn auth_publickey(&mut self, user: &str, key: VerifiedPublicKey<'_>) -> Result<Auth> {
        if !self.backend.denied.load(SeqCst)
            && user == "git"
            && key.public_key.key_data() == self.expected.key_data()
        {
            Ok(Auth::Accept)
        } else {
            Ok(Auth::reject())
        }
    }
    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: server::ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<()> {
        self.channel = Some(channel);
        reply.accept().await;
        Ok(())
    }
    async fn exec_request(
        &mut self,
        id: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<()> {
        // No shell or supplied paths. Only the two fixed Git services.
        let service = match data {
            b"git-upload-pack '/project.git'" => {
                self.backend.reads.fetch_add(1, SeqCst);
                "upload-pack"
            }
            b"git-receive-pack '/project.git'" => {
                self.backend.writes.fetch_add(1, SeqCst);
                "receive-pack"
            }
            _ => {
                session.channel_failure(id)?;
                return Ok(());
            }
        };
        let channel = self.channel.take().context("Missing channel")?;
        ensure!(channel.id() == id, "Unexpected channel");
        let mut child = self.backend.git().args([service, "project.git"]).spawn()?;
        let mut input = child.stdin.take().unwrap();
        let mut output = child.stdout.take().unwrap();
        session.channel_success(id)?;
        let handle = session.handle();
        tokio::spawn(async move {
            let stream = channel.into_stream();
            let (mut read, mut write) = tokio::io::split(stream);
            let forward = async move {
                let _ = copy(&mut read, &mut input).await;
                let _ = input.shutdown().await;
            };
            // upload-pack may exit without waiting for an SSH EOF. Drain
            // its output before reporting exit, even in that case.
            tokio::pin!(forward);
            let result = async {
                copy(&mut output, &mut write).await?;
                write.flush().await?;
                child.wait().await
            };
            tokio::pin!(result);
            let status = tokio::select! {
                r=&mut result=>r,
                _=&mut forward=>result.await,
            };
            let code = status.ok().and_then(|s| s.code()).unwrap_or(1);
            let _ = handle.exit_status_request(id, code as u32).await;
            let _ = handle.eof(id).await;
            let _ = handle.close(id).await;
        });
        Ok(())
    }
}
pub async fn check() -> Result<()> {
    let lab = Lab::new()?;
    let home = &lab.backend.home;
    for name in ["host", "client-key"] {
        let status = Command::new("/usr/bin/ssh-keygen")
            .env_clear()
            .env("HOME", home)
            .current_dir(home)
            .args([
                "-q",
                "-t",
                "ed25519",
                "-C",
                "arbor-test",
                "-N",
                "",
                "-f",
                name,
            ])
            .stdin(Stdio::null())
            .status()?;
        ensure!(status.success(), "Could not generate disposable key");
    }
    let mut config = server::Config::default();
    config.keys = vec![keys::load_secret_key(home.join("host"), None)?];
    config.methods = MethodSet::from(&[MethodKind::PublicKey][..]);
    config.max_channels = 1;
    config.auth_rejection_time = Duration::from_millis(20);
    config.inactivity_timeout = Some(Duration::from_secs(8));
    let config = Arc::new(config);
    let expected = Arc::new(keys::load_public_key(home.join("client-key.pub"))?);
    let socket = TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = socket.local_addr()?.port();
    let url = format!("ssh://git@127.0.0.1:{port}/project.git");
    let backend = lab.backend.clone();
    let listener = tokio::spawn(async move {
        while let Ok((socket, _)) = socket.accept().await {
            let peer = Peer {
                expected: expected.clone(),
                backend: backend.clone(),
                channel: None,
            };
            let config = config.clone();
            tokio::spawn(async move {
                if let Ok(session) = server::run_stream(config, socket, peer).await {
                    let _ = session.await;
                }
            });
        }
    });
    let known = home.join("known_hosts");
    let pin = |file: &str| -> Result<()> {
        let key = fs::read_to_string(home.join(file))?;
        fs::write(&known, format!("[127.0.0.1]:{port} {key}"))?;
        Ok(())
    };
    // Neither the user's SSH config nor any of their private keys is
    // eligible. Pass the public key only and require a signature from the agent.
    lab.config("core.sshCommand",r#"/usr/bin/ssh -F /dev/null -o BatchMode=yes -o StrictHostKeyChecking=yes -o GlobalKnownHostsFile=/dev/null -o UserKnownHostsFile="$HOME/known_hosts" -o UpdateHostKeys=no -o IdentitiesOnly=yes -o IdentityFile="$HOME/client-key.pub" -o PreferredAuthentications=publickey -o ConnectTimeout=5"#);
    pin("client-key.pub")?;
    lab.refused(&url, "wrong-host-key", "fingerprint").await?;
    pin("host.pub")?;
    let key = home.join("client-key");
    let status = Command::new("/usr/bin/ssh-add")
        .arg(&key)
        .env_clear()
        .env("HOME", home)
        .env(
            "SSH_AUTH_SOCK",
            std::env::var_os("SSH_AUTH_SOCK").context("No fixture agent")?,
        )
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    ensure!(status.success(), "Cannot prepare temporary agent");
    fs::remove_file(key)?;
    lab.backend.denied.store(true, SeqCst);
    lab.refused(&url, "rejected-agent", "SSH agent").await?;
    lab.backend.denied.store(false, SeqCst);
    lab.cycle(&url).await?;
    listener.abort();
    Ok(())
}
