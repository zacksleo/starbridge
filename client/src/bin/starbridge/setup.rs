//! First-run login. Passwords are entered on the user's device, never in a tool argument.
use anyhow::{Context, Result, bail, ensure};
use axum::{
    Router,
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode, header},
    response::Html,
    routing::{get, post},
};
use clap::Args;
use starbridge_client::{
    ClientApp,
    account::{LoginForm, normalize_server_url},
    activity, data_directory, secure_store,
};
use std::{
    io::{IsTerminal, Write},
    path::Path,
    process::{Command, Stdio},
    sync::Arc,
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{Mutex, oneshot},
};

pub const SETUP_LOCK: &str = "cli-setup.lock";

#[derive(Args, Default)]
pub struct Options {
    /// Open a private, temporary setup form in the user's browser.
    #[arg(long, conflicts_with_all = ["server", "username", "password_stdin"])]
    browser: bool,
    #[arg(long)]
    server: Option<String>,
    #[arg(long)]
    username: Option<String>,
    /// Read one password line from a protected pipe. Supply both other fields.
    #[arg(long, requires_all = ["server", "username"])]
    password_stdin: bool,
}

pub fn check_directory(root: &Path) -> Result<()> {
    // prepare() sets private permissions. Never adopt an unrelated directory.
    // MCP can create a logs directory in the default profile before first login.
    if root.exists() && data_directory::default_root().as_deref().ok() != Some(root) {
        ensure!(
            root.join("instance.lock").is_file() || std::fs::read_dir(root)?.next().is_none(),
            "请指定专用的私有数据目录"
        );
    }
    Ok(())
}

pub async fn required(root: &Path) -> bool {
    !secure_store::has_valid_session(root).await.unwrap_or(false)
}

fn prompt(label: &str) -> Result<String> {
    eprint!("{label}：");
    std::io::stderr().flush()?;
    let mut line = String::new();
    ensure!(std::io::stdin().read_line(&mut line)? > 0, "已取消配置");
    Ok(line.trim().to_owned())
}

fn endpoint(raw: &str) -> Result<String> {
    let normalized = normalize_server_url(raw)?;
    let url = reqwest::Url::parse(&normalized).context("接口地址无效")?;
    ensure!(
        url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "请填写不包含账号、密码和查询参数的接口地址"
    );
    Ok(normalized)
}

fn terminal(options: Options) -> Result<LoginForm> {
    let interactive = std::io::stdin().is_terminal();
    ensure!(
        interactive || options.password_stdin,
        "请使用 starbridge setup --browser 或在本机终端运行 starbridge setup"
    );
    let server_url = endpoint(&match options.server {
        Some(value) => value,
        None => prompt("StarBridge 接口地址（建议使用 HTTPS）")?,
    })?;
    if interactive && server_url.starts_with("http://") {
        eprintln!("注意：HTTP 会以明文传输登录信息。");
    }
    let username = match options.username {
        Some(value) => value,
        None => prompt("账号")?,
    };
    ensure!(!username.trim().is_empty(), "账号不能为空");
    let password = if options.password_stdin {
        ensure!(!interactive, "请通过管道传递密码");
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        line.trim_end_matches(['\r', '\n']).to_owned()
    } else {
        rpassword::prompt_password("密码（输入时隐藏）：")?
    };
    Ok(LoginForm {
        server_url,
        username,
        password,
    })
}

pub async fn configure(root: &Path, options: Options) -> Result<()> {
    check_directory(root)?;
    let _instance = data_directory::prepare(Some(root.to_owned()))?;
    let setup = activity::open_lock(root, SETUP_LOCK)?;
    setup.try_lock()?;
    let app = ClientApp::load(root.to_owned()).await?;
    if options.browser {
        return browser(app, open_browser).await;
    }
    let form = terminal(options)?;
    login(&app, form).await
}

async fn login(app: &ClientApp, form: LoginForm) -> Result<()> {
    // Never forward arbitrary server response bodies to an agent or to the form.
    let snapshot = app
        .login(form)
        .await
        .map_err(|_| anyhow::anyhow!("登录失败，请检查接口地址、账号和密码"))?;
    ensure!(snapshot.logged_in, "登录会话不可用，请重新配置");
    Ok(())
}

fn open_browser(url: &str) -> Result<()> {
    #[cfg(target_os = "macos")]
    let mut opener = Command::new("/usr/bin/open");
    #[cfg(windows)]
    let mut opener = {
        let mut cmd = Command::new("rundll32.exe");
        cmd.arg("url.dll,FileProtocolHandler");
        cmd
    };
    #[cfg(not(any(target_os = "macos", windows)))]
    let mut opener = Command::new("xdg-open");
    opener
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut process = opener
        .spawn()
        .context("无法打开浏览器，请在本机终端运行 starbridge setup")?;
    std::thread::sleep(Duration::from_millis(200));
    if let Some(exit) = process.try_wait()? {
        ensure!(
            exit.success(),
            "浏览器启动失败，请在本机终端运行 starbridge setup"
        );
        return Ok(());
    }
    std::thread::spawn(move || {
        let _ = process.wait();
    });
    Ok(())
}

struct FormState {
    app: ClientApp,
    origin: String,
    nonce: String,
    done: Mutex<Option<oneshot::Sender<bool>>>,
}

async fn submit(
    State(state): State<Arc<FormState>>,
    headers: HeaderMap,
    body: Bytes,
) -> StatusCode {
    if headers.get(header::ORIGIN).and_then(|h| h.to_str().ok()) != Some(&state.origin)
        || headers
            .get("x-starbridge-setup")
            .and_then(|h| h.to_str().ok())
            != Some(&state.nonce)
    {
        return StatusCode::FORBIDDEN;
    }
    let Ok(mut done) = state.done.try_lock() else {
        return StatusCode::CONFLICT;
    };
    if done.is_none() {
        return StatusCode::GONE;
    }
    let cancel = headers.get("x-starbridge-cancel").is_some();
    if !cancel {
        let Ok(mut form) = serde_json::from_slice::<LoginForm>(&body) else {
            return StatusCode::BAD_REQUEST;
        };
        let Ok(server) = endpoint(&form.server_url) else {
            return StatusCode::BAD_REQUEST;
        };
        form.server_url = server;
        if login(&state.app, form).await.is_err() {
            return StatusCode::UNAUTHORIZED;
        }
    }
    if let Some(tx) = done.take() {
        let _ = tx.send(!cancel);
    }
    StatusCode::NO_CONTENT
}

async fn browser(app: ClientApp, open: impl FnOnce(&str) -> Result<()>) -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let nonce = uuid::Uuid::new_v4().to_string();
    // Fragments stay in the browser. No secret is printed to stdout or stderr.
    let link = format!("{origin}/#{nonce}");
    let (tx, rx) = oneshot::channel();
    let state = Arc::new(FormState {
        app,
        origin,
        nonce,
        done: Mutex::new(Some(tx)),
    });
    let router = Router::new()
        .route("/", get(|| async {
            let headers = [
                (header::CACHE_CONTROL, "no-store"),
                (header::REFERRER_POLICY, "no-referrer"),
                (header::CONTENT_SECURITY_POLICY, concat!(
                    "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; ",
                    "connect-src 'self'; frame-ancestors 'none'; form-action 'none'; base-uri 'none'"
                )),
            ];
            (headers, Html(include_str!("setup.html")))
        }))
        .route("/login", post(submit))
        .layer(DefaultBodyLimit::max(8192))
        .with_state(state);
    let (shutdown, stop) = oneshot::channel();
    let server = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(async {
                let _ = stop.await;
            })
            .await
    });
    open(&link)?;
    let result = tokio::time::timeout(Duration::from_secs(300), rx).await;
    let _ = shutdown.send(());
    let _ = tokio::time::timeout(Duration::from_secs(2), server).await;
    match result {
        Ok(Ok(true)) => Ok(()),
        Ok(Ok(false)) => bail!("已取消配置"),
        _ => bail!("配置已超时，请重新运行 starbridge setup"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Json;
    use serde_json::{Value, json};
    use tokio::io::AsyncWriteExt;

    async fn mock_server() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let router=Router::new().route("/api/v1/auth/login",post(|Json(form):Json<Value>|async move{
            if form["username"]!="fixture-user" || form["password"]!="fixture-password" {
                return Err(StatusCode::UNAUTHORIZED);
            }
            Ok(Json(json!({"username":"fixture-user","access_token":"fixture-token","expires_at":0})))
        })).route("/api/v1/tailscale/bootstrap",post(||async{
            Json(json!({"control_url":"http://127.0.0.1","profiles":{}}))
        }));
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        url
    }

    async fn wizard() -> (
        std::path::PathBuf,
        String,
        tokio::task::JoinHandle<Result<()>>,
    ) {
        let root = std::env::temp_dir().join(format!("sb-wizard-{}", uuid::Uuid::new_v4()));
        let app = ClientApp::load(root.clone()).await.unwrap();
        let (send, recv) = oneshot::channel();
        let task = tokio::spawn(browser(app, move |link| {
            send.send(link.to_string()).unwrap();
            Ok(())
        }));
        (root, recv.await.unwrap(), task)
    }

    #[tokio::test]
    async fn form_requires_local_origin_and_one_time_token() {
        let (root, link, task) = wizard().await;
        let (url, token) = link.split_once('#').unwrap();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let page = client.get(url).send().await.unwrap();
        assert_eq!(page.headers()[header::CACHE_CONTROL], "no-store");
        assert!(!page.text().await.unwrap().contains(token));
        let origin = url.trim_end_matches('/');
        let submit = |from: &str, secret: &str, form: Value| {
            client
                .post(format!("{url}login"))
                .header("origin", from)
                .header("x-starbridge-setup", secret)
                .json(&form)
                .send()
        };
        assert_eq!(
            submit("https://example.org", token, json!({}))
                .await
                .unwrap()
                .status(),
            403
        );
        assert_eq!(
            submit(origin, "wrong", json!({})).await.unwrap().status(),
            403
        );
        assert_eq!(
            submit(origin, token, json!({"server_url":"ftp://wrong"}))
                .await
                .unwrap()
                .status(),
            400
        );
        let server = mock_server().await;
        let mut form =
            json!({"server_url":server,"username":"fixture-user","password":"wrong-password"});
        assert_eq!(
            submit(origin, token, form.clone()).await.unwrap().status(),
            401
        );
        assert!(required(&root).await);
        form["password"] = json!("fixture-password");
        assert_eq!(submit(origin, token, form).await.unwrap().status(), 204);
        task.await.unwrap().unwrap();
        assert!(client.get(url).send().await.is_err());
        assert!(!required(&root).await);
        for path in ["config.json", "session.enc"] {
            let bytes = std::fs::read(root.join(path)).unwrap();
            for secret in ["fixture-password", "fixture-token"] {
                assert!(!String::from_utf8_lossy(&bytes).contains(secret));
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn cancel_closes_form_without_logging_in() {
        let (root, link, task) = wizard().await;
        let (url, token) = link.split_once('#').unwrap();
        let response = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .post(format!("{url}login"))
            .header("origin", url.trim_end_matches('/'))
            .header("x-starbridge-setup", token)
            .header("x-starbridge-cancel", "1")
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 204);
        assert!(task.await.unwrap().is_err());
        assert!(!root.join("session.enc").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    #[ignore = "requires Playwright and Chromium"]
    async fn browser_first_run() {
        let (root, link, task) = wizard().await;
        let server = mock_server().await;
        let mut child = tokio::process::Command::new("node")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../tools/test_skill_setup.cjs"
            ))
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(format!("{link}\n{server}\n").as_bytes())
            .await
            .unwrap();
        assert!(child.wait().await.unwrap().success());
        task.await.unwrap().unwrap();
        assert!(!required(&root).await);
        std::fs::remove_dir_all(root).unwrap();
    }
}
