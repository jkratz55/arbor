use super::*;
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{Request, Response, body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use tokio::{io::AsyncWriteExt, net::TcpListener};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{ServerConfig, pki_types::PrivatePkcs8KeyDer},
};

type Reply = Response<Full<Bytes>>;
fn empty(status: u16) -> Reply {
    Response::builder()
        .status(status)
        .body(Full::default())
        .unwrap()
}

async fn serve(request: Request<Incoming>, backend: Backend) -> Result<Reply> {
    let uri = request.uri();
    let method = request.method().as_str();
    if uri.path().starts_with("/different.git/") {
        backend.followed.fetch_add(1, SeqCst);
        return Ok(empty(404));
    }
    if backend.redirect.load(SeqCst)
        || backend.redirect_push.load(SeqCst) && uri.query() == Some("service=git-receive-pack")
    {
        return Ok(Response::builder()
            .status(302)
            .header(
                "location",
                "/different.git/info/refs?service=git-upload-pack",
            )
            .body(Full::default())?);
    }
    let (service, query) = match (method, uri.path(), uri.query()) {
        (
            "GET",
            "/project.git/info/refs",
            Some(q @ ("service=git-upload-pack" | "service=git-receive-pack")),
        ) => ("info/refs", q),
        ("POST", "/project.git/git-upload-pack", None) => ("git-upload-pack", ""),
        ("POST", "/project.git/git-receive-pack", None) => ("git-receive-pack", ""),
        _ => return Ok(empty(404)),
    };
    if backend.denied.load(SeqCst)
        || request
            .headers()
            .get("authorization")
            .and_then(|s| s.to_str().ok())
            != Some("Basic YXJib3I6bG9jYWwtb25seS1maXh0dXJl")
    {
        return Ok(Response::builder()
            .status(401)
            .header("www-authenticate", r#"Basic realm="arbor-fixture""#)
            .body(Full::default())?);
    }
    if service == "git-receive-pack" {
        backend.writes.fetch_add(1, SeqCst);
    } else {
        backend.reads.fetch_add(1, SeqCst);
    }
    let mut cmd = backend.git();
    cmd.arg("http-backend")
        .env("GIT_PROJECT_ROOT", &backend.home)
        .env("GIT_HTTP_EXPORT_ALL", "1")
        .env("PATH_INFO", format!("/project.git/{service}"))
        .env("REMOTE_USER", "arbor")
        .env("REMOTE_ADDR", "127.0.0.1")
        .env("REQUEST_METHOD", method)
        .env("QUERY_STRING", query);
    if method == "POST" {
        cmd.env("CONTENT_TYPE", format!("application/x-{service}-request"));
    }
    let body = Limited::new(request.into_body(), 1024 * 1024)
        .collect()
        .await
        .map_err(anyhow::Error::from_boxed)?
        .to_bytes();
    let mut child = cmd.env("CONTENT_LENGTH", body.len().to_string()).spawn()?;
    child.stdin.take().unwrap().write_all(&body).await?;
    let out = child.wait_with_output().await?;
    ensure!(out.status.success(), "Git HTTP backend exited");
    if service == "git-receive-pack" && backend.lose_reply.load(SeqCst) {
        anyhow::bail!("Fixture disconnected after Git accepted the update");
    }
    let end = out
        .stdout
        .windows(4)
        .position(|b| b == b"\r\n\r\n")
        .context("CGI headers")?;
    let mut response = Response::builder();
    for header in std::str::from_utf8(&out.stdout[..end])?.lines() {
        let (name, value) = header.split_once(':').context("CGI header")?;
        if name.eq_ignore_ascii_case("status") {
            response = response.status(value.split_whitespace().next().unwrap().parse::<u16>()?);
        } else if name.eq_ignore_ascii_case("content-type") {
            response = response.header(name, value.trim());
        }
    }
    Ok(response.body(Full::new(Bytes::copy_from_slice(&out.stdout[end + 4..])))?)
}

pub async fn check() -> Result<()> {
    let lab = Lab::new()?;
    let pair = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()])?;
    let config = ServerConfig::builder_with_provider(Arc::new(
        tokio_rustls::rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_no_client_auth()
    .with_single_cert(
        vec![pair.cert.der().clone()],
        PrivatePkcs8KeyDer::from(pair.signing_key.serialize_der()).into(),
    )?;
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let socket = TcpListener::bind(("127.0.0.1", 0)).await?;
    let address = socket.local_addr()?;
    let url = format!("https://{address}/project.git");
    let backend = lab.backend.clone();
    let server = tokio::spawn(async move {
        while let Ok((stream, _)) = socket.accept().await {
            let acceptor = acceptor.clone();
            let backend = backend.clone();
            tokio::spawn(async move {
                if let Ok(stream) = acceptor.accept(stream).await {
                    let _ = http1::Builder::new()
                        .serve_connection(
                            TokioIo::new(stream),
                            service_fn(|r| serve(r, backend.clone())),
                        )
                        .await;
                }
            });
        }
    });
    let cert = lab.backend.home.join("fixture-ca.pem");
    fs::write(&cert, pair.cert.pem())?;
    // Record the operation only. Never persist helper inputs.
    let helper = lab.backend.home.join("credential");
    script(
        &helper,
        r#"
cat >/dev/null
printf '%s\n' "$1" >> "$HOME/events"
echo helper-output-sentinel >&2
if [ "$1" = get ]; then
    printf 'username=arbor\npassword=local-only-fixture\n'
fi"#,
    )?;
    lab.config("credential.helper", helper.to_str().unwrap());
    let events = lab.backend.home.join("events");
    lab.refused(&url, "untrusted-certificate", "certificate")
        .await?;
    ensure!(
        !events.exists(),
        "Credential helper ran for an untrusted certificate"
    );
    lab.config("http.sslCAInfo", cert.to_str().unwrap());
    let waiting = lab.backend.home.join("waiting-helper");
    script(
        &waiting,
        r#"cat >/dev/null
if [ "$1" = get ]; then
    echo ready > "$HOME/waiting"
    sleep 25
    echo late > "$HOME/returned"
fi"#,
    )?;
    lab.config("credential.helper", waiting.to_str().unwrap());
    let destination = lab.backend.home.join("canceled");
    let token = Cancellation::default();
    let reviewed = lab
        .git
        .review_setup(&destination, Some(&url), false, &token)
        .await?;
    let marker = lab.backend.home.join("waiting");
    ensure!(
        !marker.exists() && !destination.exists(),
        "Preview ran the helper or created the destination"
    );
    let interrupt = async {
        for _ in 0..300 {
            if marker.exists() {
                token.cancel();
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        token.cancel();
        false
    };
    let (result, started) =
        tokio::join!(lab.git.setup_reviewed(reviewed, "main", &token), interrupt);
    let message = result.unwrap_err().to_string();
    lab.check_redaction(&message, &url)?;
    ensure!(
        started
            && message.contains("Canceled")
            && destination.is_dir()
            && !lab.backend.home.join("returned").exists()
            && lab.backend.counts() == (0, 0),
        "Canceled clone did not stop during helper"
    );
    println!("Stopped clone while the temporary credential helper waited, before backend access");
    lab.config("credential.helper", "");
    lab.refused(&url, "no-helper", "credential helper").await?;
    lab.config("credential.helper", helper.to_str().unwrap());
    lab.backend.denied.store(true, SeqCst);
    lab.refused(&url, "rejected-credential", "Authentication failed")
        .await?;
    let before = fs::read_to_string(&events)?;
    ensure!(
        before.lines().any(|s| s == "get") && before.lines().any(|s| s == "erase"),
        "Credential rejection did not reach helper"
    );
    lab.backend.denied.store(false, SeqCst);
    lab.config(&format!("http.{url}.followRedirects"), "true");
    lab.backend.redirect.store(true, SeqCst);
    let redirect = lab.clone_to(&url, "redirect").await;
    ensure!(
        lab.backend.followed.load(SeqCst) == 0,
        "Git followed an unapproved redirect"
    );
    let err = redirect.unwrap_err().to_string();
    lab.check_redaction(&err, &url)?;
    ensure!(
        err.contains("redirect"),
        "Missing redirect diagnostic: {err}"
    );
    lab.backend.redirect.store(false, SeqCst);
    lab.cycle(&url).await?;
    ensure!(
        fs::read_to_string(events)?.lines().any(|s| s == "store"),
        "Approved credential never reached helper"
    );
    lab.backend.denied.store(false, SeqCst);
    boundaries(&lab, &url).await?;
    server.abort();
    Ok(())
}

async fn boundaries(lab: &Lab, url: &str) -> Result<()> {
    let repo = Arc::new(arbor_git::inspect(&lab.backend.home.join("client"))?);
    let token = Cancellation::default();
    lab.f.git(&[
        "-C",
        "../client",
        "-c",
        "user.name=Arbor",
        "-c",
        "user.email=fixture@example.invalid",
        "commit",
        "--allow-empty",
        "-m",
        "one update only",
    ]);
    let state = Arc::new(lab.git.snapshot(repo.clone(), &token).await?);
    let first = lab.remote_tip();
    let tip = state
        .status
        .head
        .as_ref()
        .and_then(|h| h.oid())
        .unwrap()
        .clone();
    let prior = lab.backend.counts().1;
    let execute = async |kind| {
        let plan = lab.git.prepare(&state, kind, "origin", &token).await?;
        lab.git
            .execute(
                Plan::new(state.clone(), Action::Transfer(plan)),
                lab.db.clone(),
            )
            .await
    };
    lab.backend.redirect.store(true, SeqCst);
    let result = lab
        .git
        .observe_push_ref(&state, "origin", url, "refs/heads/main", &token)
        .await
        .unwrap_err();
    ensure!(
        result.to_string().contains("redirect"),
        "Expected observation redirect diagnostic: {result}"
    );
    let result = execute(Transfer::Fetch).await.unwrap_err();
    ensure!(
        result.to_string().contains("redirect"),
        "Expected fetch redirect diagnostic: {result}"
    );
    lab.backend.redirect.store(false, SeqCst);
    lab.backend.redirect_push.store(true, SeqCst);
    let result = execute(Transfer::Push).await.unwrap_err();
    lab.check_redaction(&result.to_string(), url)?;
    ensure!(
        result.to_string().contains("redirect") && result.to_string().contains("Verify"),
        "Push needs redirect and verification instructions: {result}"
    );
    ensure!(
        lab.backend.followed.load(SeqCst) == 0
            && lab.remote_tip() == first
            && lab.backend.counts().1 == prior,
        "A redirect reached another endpoint"
    );
    println!("Refused clone, ls-remote, fetch and push redirects with a URL-specific Git override");
    lab.backend.redirect_push.store(false, SeqCst);
    let check_last = async |db: Arc<Database>| -> Result<Option<Oid>> {
        let rows = db.activity(&repo)?;
        let entry = &rows[0];
        let sent = entry.sent.as_ref().context("Missing target")?;
        let check = db.publication_check(
            &repo,
            entry.id,
            sent,
            vec![("origin".into(), url.to_owned())],
        )?;
        let observation = arbor_app::check_publication(
            &lab.git,
            db.clone(),
            state.clone(),
            &check,
            token.clone(),
        )
        .await?;
        let rows = db.activity(&repo)?;
        ensure!(
            rows[0].phase == entry.phase
                && rows[0].sent.as_ref().unwrap().observation.as_ref() == Some(&observation),
            "Receipt changed during verification."
        );
        Ok(observation.tip)
    };
    ensure!(
        execute(Transfer::Push)
            .await
            .unwrap_err()
            .to_string()
            .contains("Verify operation"),
        "Redirected push lacked a verification gate"
    );
    ensure!(
        check_last(lab.db.clone()).await? == Some(first.clone()),
        "Unexpected ref after rejected update"
    );
    let bare = lab.backend.home.join("project.git");
    script(&bare.join("hooks/post-receive"), "cat >> accepted")?;
    let pushes = || -> Result<usize> {
        Ok(fs::read_to_string(lab.backend.home.join("push-starts"))?
            .lines()
            .count())
    };
    let invocations = pushes()?;
    lab.backend.lose_reply.store(true, SeqCst);
    let err = execute(Transfer::Push).await.unwrap_err();
    lab.check_redaction(&err.to_string(), url)?;
    ensure!(
        err.to_string().contains("Verify"),
        "Missing push verification instructions"
    );
    println!(
        "approved tip present = {}, receive-pack requests = {}, successful updates = {}",
        lab.remote_tip() == tip,
        lab.backend.counts().1 - prior,
        fs::read_to_string(bare.join("accepted"))
            .unwrap_or_default()
            .lines()
            .count()
    );
    // Count Git children separately from wire requests. Git's HTTP stack
    // can repeat a POST after an empty reply on a reused connection.
    let requests = lab.backend.counts().1;
    let accepted = fs::read_to_string(bare.join("accepted"))?;
    ensure!(
        requests > prior
            && pushes()? == invocations + 1
            && lab.remote_tip() == tip
            && accepted == format!("{} {} refs/heads/main\n", first.full(), tip.full()),
        "One Git process must produce exactly one successful ref update"
    );
    let reopened = Database::open(&lab.backend.home.join("db"))?;
    let entries = reopened.activity(&repo)?;
    let last = &entries[0];
    ensure!(last.phase == "Uncertain", "Missing uncertain result");
    let sent = last.sent.as_ref().context("Missing push evidence")?;
    ensure!(
        sent.previous.as_ref() == Some(&first)
            && sent.proposed == tip
            && sent.destination == "refs/heads/main",
        "Incorrect evidence"
    );
    ensure!(
        execute(Transfer::Push)
            .await
            .unwrap_err()
            .to_string()
            .contains("Verify operation"),
        "Uncertain delivery did not prevent replay"
    );
    let observed = check_last(Arc::new(reopened)).await?;
    ensure!(
        observed == Some(tip)
            && lab.backend.counts().1 == requests
            && pushes()? == invocations + 1
            && fs::read_to_string(bare.join("accepted"))? == accepted,
        "Verify should read without replay"
    );
    println!(
        "Dropped HTTP response after receive-pack, blocked another push after reopening, saved the observed tip and retained Uncertain without replay"
    );
    Ok(())
}
