//! Outbound SSH for the HarmonyOS application sandbox, including PTY and SFTP.
use crate::{ClientApp, mcp, sshd};
use anyhow::{Context, Result, ensure};
use russh::{ChannelMsg, client, keys, keys::PublicKeyOrCertificate};
use sha2::{Digest, Sha256};
use starbridge_protocol::{EMBEDDED_SSH_PORT, EMBEDDED_SSH_USER};
use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};

use russh_sftp::{client::SftpSession, protocol::OpenFlags};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::sync::{Mutex, mpsc};

struct HostKey(PathBuf);

impl client::Handler for HostKey {
    type Error = anyhow::Error;

    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool> {
        // Like the desktop client's StrictHostKeyChecking=accept-new, scoped to the account.
        let public = key.public_key().to_openssh()?;
        match tokio::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&self.0)
            .await
        {
            Ok(mut file) => {
                file.write_all(public.as_bytes()).await?;
                file.sync_all().await?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                ensure!(
                    tokio::fs::read_to_string(&self.0).await? == public,
                    "SSH 主机密钥已变更，连接已阻止"
                );
            }
            Err(e) => return Err(e.into()),
        }
        Ok(true)
    }
}

impl ClientApp {
    async fn ssh_credentials(&self, peer: &str) -> Result<(keys::PrivateKey, HostKey)> {
        let snap = self.snapshot().await;
        ensure!(
            snap.logged_in && snap.peers.iter().any(|p| p.peer_name == peer && p.online),
            "设备不在线"
        );
        let id = serde_json::to_vec(&(snap.server_url, snap.username, peer))?;
        let pin = self.root.join(format!("host-{:x}.pub", Sha256::digest(id)));
        let key = keys::load_secret_key(sshd::client_private_key_path(&self.root), None)?;
        Ok((key, HostKey(pin)))
    }

    // Keep the proxy (including its direct-only monitor) alive exactly as long as the channel.
    async fn with_channel<T>(
        &self,
        peer: &str,
        work: impl AsyncFnOnce(russh::Channel<client::Msg>) -> Result<T>,
    ) -> Result<T> {
        let (key, host) = self.ssh_credentials(peer).await?;
        let (client, transport) = tokio::io::duplex(64 * 1024);
        tokio::select! {
            biased;
            result = mcp::proxy_stream(&self.root, peer, EMBEDDED_SSH_PORT, transport) => {
                result?;
                anyhow::bail!("SSH 连接已关闭")
            }
            result = async {
                let session = tokio::time::timeout(Duration::from_secs(30), authenticate(client,key,host)).await??;
                let channel = session.channel_open_session().await?;
                work(channel).await
            } => result,
        }
    }

    pub async fn execute_ohos_ssh(&self, peer: &str, command: &str) -> Result<String> {
        ensure!(
            !command.trim().is_empty() && command.len() <= 8192,
            "SSH 命令为空或过长"
        );
        tokio::time::timeout(
            Duration::from_secs(60),
            self.with_channel(peer, async |channel| execute(channel, command).await),
        )
        .await
        .context("SSH 命令超时")?
    }
}

async fn authenticate(
    stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    key: keys::PrivateKey,
    host: HostKey,
) -> Result<client::Handle<HostKey>> {
    let mut session =
        client::connect_stream(Arc::new(client::Config::default()), stream, host).await?;
    let auth = session
        .authenticate_publickey(
            EMBEDDED_SSH_USER,
            keys::PrivateKeyWithHashAlg::new(Arc::new(key), None),
        )
        .await?;
    ensure!(auth.success(), "SSH 公钥认证失败");
    Ok(session)
}

async fn execute(mut channel: russh::Channel<client::Msg>, command: &str) -> Result<String> {
    channel.exec(true, command).await?;
    channel.eof().await?;
    let mut output = Vec::new();
    let mut status = None;
    while let Some(msg) = channel.wait().await {
        match msg {
            ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. } => {
                ensure!(
                    output.len() + data.len() <= 1024 * 1024,
                    "SSH 输出超过 1 MiB"
                );
                output.extend_from_slice(&data);
            }
            ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
            ChannelMsg::Failure => anyhow::bail!("SSH 命令被拒绝"),
            _ => {}
        }
    }
    let code = status.context("SSH 连接中断")?;
    Ok(format!(
        "{}\n[exit {code}]",
        mcp::decode_bytes_utf8_or_gbk(&output)
    ))
}

enum KeyEvent {
    Data(String),
    Resize(u32, u32),
}

struct Terminal {
    task: tokio::task::JoinHandle<()>,
    input: mpsc::Sender<KeyEvent>,
    output: Arc<Mutex<mpsc::Receiver<Result<Vec<u8>>>>>,
}
impl Drop for Terminal {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default)]
pub struct Terminals(Mutex<HashMap<String, Terminal>>);

impl Terminals {
    pub async fn close_all(&self) {
        self.0.lock().await.clear();
    }

    pub async fn open(&self, app: ClientApp, peer: String) -> Result<()> {
        let root = app.root.clone();
        let mut sessions = self.0.lock().await;
        ensure!(sessions.len() < 16, "最多同时打开 16 个终端");
        let title = peer.clone();
        let id = uuid::Uuid::new_v4().to_string();
        let (input, mut keys) = mpsc::channel(32);
        let (tx, output) = mpsc::channel(16);
        let task = tokio::spawn(async move {
            let result = app.with_channel(&peer, async |mut ch| {
                ch.request_pty(true, "xterm-256color", 100, 30, 0, 0, &[]).await?;
                ch.request_shell(true).await?;
                loop {
                    tokio::select! {
                        msg = ch.wait() => match msg {
                            Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                                if tx.send(Ok(data.to_vec())).await.is_err() {
                                    break;
                                }
                            }
                            Some(ChannelMsg::Failure) => anyhow::bail!("远端拒绝交互式终端"),
                            Some(ChannelMsg::Close | ChannelMsg::Eof) | None => break,
                            _ => {}
                        },
                        event = keys.recv() => match event {
                            Some(KeyEvent::Data(s)) => ch.data_bytes(s.into_bytes()).await?,
                            Some(KeyEvent::Resize(w, h)) => ch.window_change(w, h, 0, 0).await?,
                            None => break,
                        }
                    }
                }
                Ok(())
            }).await;
            if let Err(e) = result {
                let _ = tx.send(Err(e)).await;
            }
        });
        sessions.insert(
            id.clone(),
            Terminal {
                task,
                input,
                output: Arc::new(Mutex::new(output)),
            },
        );
        drop(sessions);
        let request = root.join(format!("terminal-{id}.json"));
        let response = request.with_extension("result");
        let result = async {
            crate::secure_store::write_private(
                &request,
                &serde_json::to_vec(&json!({"id":id,"peer":title}))?,
            )
            .await?;
            for _ in 0..150 {
                tokio::time::sleep(Duration::from_millis(100)).await;
                if let Ok(bytes) = tokio::fs::read(&response).await {
                    let _ = tokio::fs::remove_file(response).await;
                    let result: Value = serde_json::from_slice(&bytes)?;
                    if let Some(error) = result["error"].as_str() {
                        anyhow::bail!("{error}")
                    }
                    return Ok(());
                }
            }
            anyhow::bail!("创建终端窗口超时")
        }
        .await;
        if result.is_err() {
            self.0.lock().await.remove(&id);
            let _ = tokio::fs::remove_file(&request).await;
        }
        result
    }

    pub async fn event(
        &self,
        id: &str,
        op: &str,
        data: String,
        cols: u32,
        rows: u32,
    ) -> Result<Value> {
        let mut state = self.0.lock().await;
        if op == "close" {
            state.remove(id);
            return Ok(Value::Null);
        }
        let t = state.get(id).context("终端已关闭")?;
        match op {
            "read" => {
                let output = t.output.clone();
                drop(state);
                let mut rx = output.lock().await;
                return match tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
                    Ok(Some(result)) => Ok(json!(result?)),
                    Ok(None) => Ok(Value::Null),
                    Err(_) => Ok(json!([])),
                };
            }
            "write" | "resize" => {
                ensure!(data.len() <= 65536, "终端输入过长");
                let sender = t.input.clone();
                drop(state);
                let event = if op == "write" {
                    KeyEvent::Data(data)
                } else {
                    KeyEvent::Resize(cols, rows)
                };
                sender.send(event).await.context("终端已关闭")?;
            }
            _ => anyhow::bail!("未知终端操作"),
        }
        Ok(Value::Null)
    }
}

fn safe_name(name: &str) -> Result<&str> {
    ensure!(
        !name.is_empty()
            && name.trim() == name
            && name != "."
            && name != ".."
            && !name.contains(['/', '\\', '\0']),
        "文件名无效"
    );
    Ok(name)
}

impl ClientApp {
    pub async fn ohos_files(&self, peer: &str, op: &str, path: &str, name: &str) -> Result<Value> {
        let snap = self.snapshot().await;
        ensure!(snap.logged_in, "请先登录");
        let account = serde_json::to_vec(&(snap.server_url, snap.username))?;
        let scope = format!("{:x}", Sha256::digest(account));
        let dir = self.root.join("transfers").join(&scope);
        crate::secure_store::ensure_dir_private(&dir).await?;
        if op == "remove_local" {
            tokio::fs::remove_file(dir.join(safe_name(name)?)).await?;
            return Ok(Value::Null);
        }
        if op == "local" {
            let mut files = tokio::fs::read_dir(dir).await?;
            let mut out = Vec::new();
            while let Some(entry) = files.next_entry().await? {
                if entry.file_type().await?.is_file() {
                    out.push(json!({"name":entry.file_name().to_string_lossy(),"size":entry.metadata().await?.len()}));
                }
            }
            return Ok(json!(out));
        }
        if op == "import" || op == "export" {
            if op == "export" {
                safe_name(name)?;
            }
            let ticket = uuid::Uuid::new_v4().to_string();
            let base = &self.root;
            let request = base.join(format!("picker-{ticket}.json"));
            let response = base.join(format!("picker-{ticket}.result"));
            crate::secure_store::write_private(
                &request,
                &serde_json::to_vec(&json!({"op":op,"name":name,"scope":scope}))?,
            )
            .await?;
            for _ in 0..1200 {
                tokio::time::sleep(Duration::from_millis(150)).await;
                if let Ok(bytes) = tokio::fs::read(&response).await {
                    let _ = tokio::fs::remove_file(&response).await;
                    let result: Value = serde_json::from_slice(&bytes)?;
                    if let Some(e) = result["error"].as_str() {
                        anyhow::bail!("{e}")
                    }
                    return Ok(result);
                }
            }
            let _ = tokio::fs::remove_file(request).await;
            anyhow::bail!("文件选择超时")
        }
        self.with_channel(peer, async |channel| {
            channel.request_subsystem(true, "sftp").await?;
            let s = SftpSession::new(channel.into_stream()).await?;
            s.set_timeout(30);
            if op == "list" {
                let path = s.canonicalize(path).await?;
                let path = path.as_str();
                let mut items = vec![];
                for e in s.read_dir(path).await? {
                    let n = e.file_name();
                    if safe_name(&n).is_err() {
                        continue;
                    }
                    items.push(
                        json!({"name":n,"dir":e.file_type().is_dir(),"size":e.metadata().len()}),
                    );
                }
                return Ok(json!({"path":path,"items":items}));
            }
            let local = dir.join(safe_name(name)?);
            let remote = format!("{}/{}", path.trim_end_matches('/'), name);
            // CREATE + EXCLUDE prevents overwriting an existing destination.
            let size = match op {
                "upload" => {
                    let mut src = tokio::fs::File::open(local).await?;
                    let mut dest = s
                        .open_with_flags(
                            &remote,
                            OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE,
                        )
                        .await
                        .context("无法新建远端文件，请检查是否重名")?;
                    let result = async {
                        let n = tokio::io::copy(&mut src, &mut dest).await?;
                        dest.shutdown().await?;
                        Ok::<_, anyhow::Error>(n)
                    }
                    .await;
                    if result.is_err() {
                        let _ = s.remove_file(&remote).await;
                    }
                    result?
                }
                "download" => {
                    let mut src = s.open(&remote).await?;
                    let mut options = tokio::fs::OpenOptions::new();
                    options.create_new(true).write(true);
                    #[cfg(unix)]
                    options.mode(0o600);
                    let mut dest = options
                        .open(&local)
                        .await
                        .context("无法新建本地文件，请检查是否重名")?;
                    let result = async {
                        let n = tokio::io::copy(&mut src, &mut dest).await?;
                        dest.sync_all().await?;
                        Ok::<_, anyhow::Error>(n)
                    }
                    .await;
                    if result.is_err() {
                        let _ = tokio::fs::remove_file(&local).await;
                    }
                    result?
                }
                _ => anyhow::bail!("未知文件操作"),
            };
            Ok(json!(size))
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn terminal_windows_route_input_output_and_close_independently() -> Result<()> {
        let sessions = Terminals::default();
        for id in ["a", "b"] {
            let (input, mut keys) = mpsc::channel(1);
            let (tx, output) = mpsc::channel(1);
            let task = tokio::spawn(async move {
                while let Some(event) = keys.recv().await {
                    let value = match event {
                        KeyEvent::Data(data) => format!("{id}:{data}"),
                        KeyEvent::Resize(w, h) => format!("{id}:{w}x{h}"),
                    };
                    if tx.send(Ok(value.into_bytes())).await.is_err() {
                        break;
                    }
                }
            });
            sessions.0.lock().await.insert(
                id.into(),
                Terminal {
                    task,
                    input,
                    output: Arc::new(Mutex::new(output)),
                },
            );
        }
        let call =
            |id: &'static str, op: &'static str| sessions.event(id, op, "test".into(), 92, 27);
        call("a", "write").await?;
        call("b", "resize").await?;
        assert_eq!(call("b", "read").await?, json!(b"b:92x27"));
        assert_eq!(call("a", "read").await?, json!(b"a:test"));
        call("a", "close").await?;
        assert!(call("a", "write").await.is_err());
        call("b", "write").await?;
        assert_eq!(call("b", "read").await?, json!(b"b:test"));
        sessions.close_all().await;
        assert!(call("b", "read").await.is_err());
        Ok(())
    }

    #[test]
    fn transfer_names_are_single_components() {
        for raw in [
            "",
            "..",
            ".",
            "./a",
            "../a",
            "x\\y",
            "/etc/passwd",
            "a\0b",
            "a ",
            " ..",
        ] {
            assert!(safe_name(raw).is_err());
        }
        assert_eq!(safe_name("测试 1.bin").unwrap(), "测试 1.bin");
    }

    #[tokio::test]
    async fn exec_with_pinned_host_rejects_changed_key() -> Result<()> {
        let root = std::env::temp_dir().join(format!("sb-ssh-{}", uuid::Uuid::new_v4()));
        let (path, public) = sshd::load_or_create_client_key(&root).await?;
        let mut server = sshd::EmbeddedSshd::start(
            &root,
            "127.0.0.1:0".parse()?,
            [public].into_iter().collect(),
        )
        .await?;
        let pin = root.join("pin");
        let run = || async {
            let tcp = tokio::net::TcpStream::connect(server.listen_addr()).await?;
            let session = authenticate(
                tcp,
                keys::load_secret_key(&path, None)?,
                HostKey(pin.clone()),
            )
            .await?;
            execute(session.channel_open_session().await?, "echo OHOS_OK").await
        };
        for _ in 0..2 {
            let output = tokio::time::timeout(Duration::from_secs(10), run()).await??;
            assert!(
                output.contains("OHOS_OK") && output.contains("[exit 0]"),
                "{output}"
            );
        }
        tokio::fs::write(&pin, "different").await?;
        assert!(run().await.is_err());
        server.stop();
        tokio::fs::remove_dir_all(root).await?;
        Ok(())
    }
}
