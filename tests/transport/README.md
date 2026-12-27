# Authenticated Git integration tests

This standalone Rust workspace drives Arbor's Git adapter and journal against real Git protocols on loopback. It shares the root toolchain pin. The application has no server dependencies. Only this suite binds sockets.

## Run from the repository root

Use a private machine or isolated runner with TCP loopback, a writable temporary directory, CMake, a C compiler, Git 2.45 or newer with its HTTP backend, and OpenSSH tools including ssh-agent. Run the following in a regular user account.

```sh
cargo fmt --manifest-path tests/transport/Cargo.toml -- --check
cargo clippy --locked --manifest-path tests/transport/Cargo.toml --all-targets -- -D warnings
cargo test --locked --manifest-path tests/transport/Cargo.toml -- --nocapture
```

Cargo may download the locked dependencies on first build. Add `--offline` before the final `--` if they are cached. The runtime uses ephemeral IPv4 loopback ports. The test harness displays an inner and outer result because the parent starts the test process inside its own temporary agent session. Count this as one extra suite.

## Isolation

- [Harness](authenticated.rs) starts a child with a cleared environment, temporary home and a separate SSH agent socket. The Git wrapper disables system configuration, counts push invocations and passes arguments directly to the system Git executable. It never echoes arguments.
- [HTTPS](https.rs) creates a temporary TLS certificate, a synthetic credential helper and one synthetic account. Hyper forwards only the fixed fixture routes to Git's HTTP backend. Authorization headers never go to the Git process. The helper only records the operation name. No system trust store changes.
- [SSH](ssh.rs) generates temporary keys. Only the selected fixture key can authenticate. The client uses an isolated host file, a public identity and the temporary agent. The client private key file is removed before the successful clone. The server accepts two exact Git service requests and launches fixed executables against the disposable bare repository. No login shell, system SSH server or existing account is involved.
- The test drops server replies after a real ref update. It checks the exact old and new IDs in a post-receive hook, the number of Git commands and the number of HTTP requests separately. A transport library may repeat a request even when Arbor starts only one Git child. After reopening, a second attempt must stop at the journal before a new Git push starts. The Activity check must preserve Uncertain, save the exact observed ref, and leave the number of updates and push invocations unchanged.

## Evidence boundaries

Tests cover real protocol traffic, timeouts on the harness, helper cancellation, authentication failures and transfer outcomes. The [verification record](../../output/verification/README.md) describes the latest runs. They do not exercise the macOS login keychain, hardware tokens, a commercial hosting service, an organization's access policies or a system browser-based sign-in.
