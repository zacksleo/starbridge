//! Process-level tests. All state and credentials are disposable.
use serde_json::{Value, json};
use starbridge_client::{activity, data_directory};
use std::{path::PathBuf, process::Output};
use tokio::process::Command;

struct Profile(PathBuf);
impl Profile {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("sb cli {}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        Self(root)
    }
    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_starbridge"));
        cmd.arg("--data-dir")
            .arg(&self.0)
            .args(["--json", "--timeout", "8", "--idle-secs", "1"])
            .args(args)
            .env("STARBRIDGE_TAILSCALE_DIR", self.0.join("runtime"))
            .env("STARBRIDGE_HOSTNAME", "cli-self");
        cmd
    }
    async fn call(&self, args: &[&str], code: i32) -> Value {
        result(self.command(args).output().await.unwrap(), code)
    }
}

fn result(output: Output, code: i32) -> Value {
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

impl Drop for Profile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn no_login_no_background_service_and_no_desktop_takeover() {
    let p = Profile::new();
    let status = p.call(&["status"], 0).await;
    assert_eq!(status["running"], false);
    assert_eq!(status["setup_required"], true);
    assert_eq!(p.call(&["devices"], 1).await["code"], "setup_required");
    assert!(
        p.call(&["ensure"], 1).await["error"]
            .as_str()
            .unwrap()
            .contains("login")
    );
    let _desktop = data_directory::prepare(Some(p.0.clone())).unwrap();
    // A marker left behind by a crash must never identify a desktop as our worker.
    std::fs::write(p.0.join(activity::OWNER), b"stale").unwrap();
    assert_eq!(p.call(&["status"], 0).await["managed_by_cli"], false);
    p.call(&["down"], 1).await;
    assert!(!p.0.join(activity::STOP).exists());
    assert!(activity::locked(&p.0, "instance.lock").unwrap());
}

#[cfg(unix)]
mod unix {
    use super::*;
    use axum::{Json, Router, routing::post};
    use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Stdio, time::Duration};
    use tokio::{io::AsyncWriteExt, net::TcpListener, time::sleep};

    fn script(path: &Path, body: &str) {
        fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    async fn fixture() -> Profile {
        let p = Profile::new();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let router = Router::new()
            .route(
                "/api/v1/auth/login",
                post(|Json(body): Json<Value>| async move {
                    assert_eq!(body["password"], "fixture-password");
                    Json(json!({"username":"tester","access_token":"fixture-token","expires_at":0}))
                }),
            )
            .route(
                "/api/v1/tailscale/bootstrap",
                post(|| async { Json(json!({"control_url":"http://127.0.0.1","profiles":{}})) }),
            );
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let mut child = p
            .command(&[
                "login",
                "--server",
                &url,
                "--username",
                "tester",
                "--password-stdin",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"fixture-password\n")
            .await
            .unwrap();
        assert_eq!(
            result(child.wait_with_output().await.unwrap(), 0),
            json!({"logged_in":true,"setup_required":false})
        );
        assert!(
            !String::from_utf8_lossy(&fs::read(p.0.join("session.enc")).unwrap())
                .contains("fixture-token")
        );

        let dir = p.0.join("runtime");
        fs::create_dir(&dir).unwrap();
        script(
            &dir.join("tailscaled"),
            "echo started >> starts; exec sleep 60",
        );
        let status = json!({"BackendState":"Running","Self":{"HostName":"cli-self","Online":true,
          "TailscaleIPs":["100.64.0.1"]},"Peer":{"a":{"HostName":"sb-fixture","Online":true,
          "OS":"linux","TailscaleIPs":["100.64.0.2"]}}});
        script(
            &dir.join("tailscale"),
            &format!(
                "if [ -n \"$SB_FIXTURE_DELAY\" ]; then sleep \"$SB_FIXTURE_DELAY\"; fi\necho '{status}'"
            ),
        );
        p
    }

    async fn wait_stopped(p: &Profile) {
        for _ in 0..40 {
            if !activity::locked(&p.0, "instance.lock").unwrap() {
                assert!(!p.0.join("runtime.json").exists());
                return;
            }
            sleep(Duration::from_millis(150)).await;
        }
        panic!("worker did not drain");
    }

    #[tokio::test]
    async fn concurrent_cold_start_mcp_lease_and_idle_restart() {
        let p = fixture().await;
        let (one, two, three) = tokio::join!(
            p.call(&["ensure"], 0),
            p.call(&["devices"], 0),
            p.call(&["up"], 0)
        );
        assert_eq!(one["ready"], true);
        assert_eq!(two["peers"][0]["peer_id"], "sb-fixture");
        assert_eq!(three["managed_by_cli"], true);
        assert_eq!(fs::read_to_string(p.0.join("starts")).unwrap(), "started\n");
        // Slow only the MCP status subprocess. It must keep the worker alive
        // even before there is a proxy connection or SSH session.
        let mut mcp = Command::new(env!("CARGO_BIN_EXE_starbridge-mcp"))
            .arg("--data-dir")
            .arg(&p.0)
            .env("SB_FIXTURE_DELAY", "2")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"list_remote_devices","arguments":{}}});
        mcp.stdin
            .take()
            .unwrap()
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        sleep(Duration::from_millis(1400)).await;
        p.call(&["down"], 1).await;
        let reply = result(mcp.wait_with_output().await.unwrap(), 0);
        assert_eq!(reply["result"]["isError"], false);
        let list: Value =
            serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(list["peers"][0]["peer_id"], "sb-fixture");
        assert_eq!(p.call(&["status"], 0).await["ready"], true);
        wait_stopped(&p).await;
        p.call(&["devices"], 0).await;
        assert_eq!(p.call(&["down"], 0).await["stopped"], true);
        wait_stopped(&p).await;
        assert!(p.0.join("session.enc").exists());
        assert_eq!(
            fs::read_to_string(p.0.join("starts"))
                .unwrap()
                .lines()
                .count(),
            2
        );
    }

    #[tokio::test]
    async fn starting_is_not_ready() {
        let p = fixture().await;
        script(
            &p.0.join("runtime/tailscale"),
            r#"echo '{"BackendState":"Starting"}'"#,
        );
        let output = p.command(&["ensure"]).output().await.unwrap();
        assert!(
            result(output, 1)["error"]
                .as_str()
                .unwrap()
                .contains("超时")
        );
        wait_stopped(&p).await;
    }

    // Use a disposable OS account or a sandbox that denies writes to ~/.ssh
    // because OpenSSH records a first-use host key in known_hosts.
    #[tokio::test]
    #[ignore = "requires OpenSSH and an isolated known_hosts"]
    async fn real_openssh_command_and_sftp_round_trip() {
        use starbridge_client::{sshd, tailscale};
        use tokio::io::AsyncReadExt;
        let p = fixture().await;
        let setup = activity::Lease::acquire(&p.0).unwrap();
        p.call(&["ensure"], 0).await;
        let (_, key) = sshd::load_or_create_client_key(&p.0).await.unwrap();
        let mut ssh = sshd::EmbeddedSshd::start(
            &p.0.join("peer"),
            "127.0.0.1:0".parse().unwrap(),
            [key].into_iter().collect(),
        )
        .await
        .unwrap();
        let addr = ssh.listen_addr();
        let runtime = tailscale::read_runtime_info(&p.0).await.unwrap();
        let listener = TcpListener::bind(runtime.socks5_addr).await.unwrap();
        // Only the mesh is simulated. Route the fixture peer to an actual embedded SSH server.
        let forward = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut hello = [0; 3];
                    socket.read_exact(&mut hello).await.unwrap();
                    assert_eq!(hello, [5, 1, 0]);
                    socket.write_all(&[5, 0]).await.unwrap();
                    let mut req = [0; 10];
                    socket.read_exact(&mut req).await.unwrap();
                    assert_eq!(&req[..8], &[5, 1, 0, 1, 100, 64, 0, 2]);
                    assert_eq!(
                        u16::from_be_bytes([req[8], req[9]]),
                        starbridge_protocol::EMBEDDED_SSH_PORT
                    );
                    let mut dest = tokio::net::TcpStream::connect(addr).await.unwrap();
                    socket
                        .write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 0])
                        .await
                        .unwrap();
                    let _ = tokio::io::copy_bidirectional(&mut socket, &mut dest).await;
                });
            }
        });
        drop(setup);
        let run = p
            .call(
                &[
                    "exec",
                    "sb-fixture",
                    "--",
                    "sleep 2 && printf cli-ok && exit 17",
                ],
                17,
            )
            .await;
        assert_eq!(run["stdout"], "cli-ok");
        let local = p.0.join("source.bin");
        let out = p.0.join("downloaded.bin");
        let remote = format!("sb-fixture:{}", p.0.join("remote dir/file.bin").display());
        let bytes: Vec<_> = (0..=255u8).cycle().take(128 * 1024).collect();
        fs::write(&local, &bytes).unwrap();
        p.call(&["push", local.to_str().unwrap(), &remote], 0).await;
        p.call(&["pull", &remote, out.to_str().unwrap()], 0).await;
        assert_eq!(fs::read(out).unwrap(), bytes);
        assert_eq!(fs::read_to_string(p.0.join("starts")).unwrap(), "started\n");
        forward.abort();
        ssh.stop();
        wait_stopped(&p).await;
    }
}

#[tokio::test]
async fn expired_session_requires_setup_and_status_is_read_only() {
    use starbridge_client::secure_store::{self, SavedSession};
    let p = Profile::new();
    let session = SavedSession {
        server_url: "http://127.0.0.1".into(),
        username: "test".into(),
        access_token: "invalid-fixture".into(),
        expires_at: 1,
    };
    secure_store::save_session(&p.0, &session).await.unwrap();
    assert_eq!(p.call(&["status"], 0).await["setup_required"], true);
    assert!(p.0.join("session.enc").exists());
}
