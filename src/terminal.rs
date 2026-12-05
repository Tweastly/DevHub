//! Web terminal: a WebSocket bridged to an interactive `docker exec` with a TTY.
//! Client → server: binary frames = keystrokes, text frames = {"cols":N,"rows":N} resize.
//! Server → client: binary frames = terminal output.

use crate::{auth, db, docker, AppState};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use bollard::exec::{CreateExecOptions, ResizeExecOptions, StartExecOptions, StartExecResults};
use futures_util::StreamExt;
use serde::Deserialize;
use tokio::io::AsyncWriteExt;

pub async fn ws(
    State(st): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    Path(name): Path<String>,
    upgrade: WebSocketUpgrade,
) -> Response {
    let who = match auth::require_project(&st, &jar, &name, auth::Need::Shell) {
        Ok(w) => w,
        Err(_) => return StatusCode::FORBIDDEN.into_response(),
    };
    // Cross-site WebSocket hijacking guard: browsers always send Origin on WS.
    if headers.get(header::ORIGIN).and_then(|o| o.to_str().ok()) != Some(st.cfg.origin.as_str()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if db::get_project(&st.db.lock().unwrap(), &name)
        .ok()
        .flatten()
        .is_none()
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    db::audit(&st.db.lock().unwrap(), &who.actor(), "terminal.open", &name);
    let en = crate::i18n::wants_en(&headers);
    upgrade.on_upgrade(move |socket| async move {
        if let Err(e) = session(
            st,
            docker::container_name(&name),
            Some("/workspace"),
            en,
            socket,
        )
        .await
        {
            tracing::warn!("terminal: {e:#}");
        }
    })
}

/// Same, in one of the server's containers created outside DevHub (administrators, or the
/// project it is followed in), in its own working folder.
pub async fn ws_container(
    State(st): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    Path(name): Path<String>,
    upgrade: WebSocketUpgrade,
) -> Response {
    let Some(who) = auth::current_profile(&st, &jar) else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let project = db::followed_in(&st.db.lock().unwrap(), &name);
    if !crate::followed::allowed(&who, project.as_deref(), auth::Need::Shell) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if headers.get(header::ORIGIN).and_then(|o| o.to_str().ok()) != Some(st.cfg.origin.as_str()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let names: Vec<String> = db::list_projects(&st.db.lock().unwrap())
        .unwrap_or_default()
        .into_iter()
        .map(|p| p.name)
        .collect();
    let Some(o) = docker::other(&st.docker, &names, st.cfg.self_container.as_deref(), &name)
        .await
        .filter(|o| o.controllable())
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    db::audit(
        &st.db.lock().unwrap(),
        &who.actor(),
        "terminal.open",
        &o.name,
    );
    let en = crate::i18n::wants_en(&headers);
    upgrade.on_upgrade(move |socket| async move {
        if let Err(e) = session(st, o.id, None, en, socket).await {
            tracing::warn!("terminal: {e:#}");
        }
    })
}

#[derive(Deserialize)]
struct Resize {
    cols: u16,
    rows: u16,
}

/// Shown in the terminal when the image has no shell.
pub fn no_shell_text(en: bool) -> &'static str {
    if en {
        "This image has no shell (neither bash nor sh: a distroless or scratch image), so there is no terminal here. Its files stay available in the Files tab, and its output in the Logs tab."
    } else {
        "Cette image n'a pas de shell (ni bash ni sh : image distroless ou scratch), il n'y a donc pas de terminal ici. Ses fichiers restent accessibles dans l'onglet Fichiers, et ses messages dans l'onglet Journaux."
    }
}

/// `container`: its name or id; `workdir`: None = its own.
async fn session(
    st: AppState,
    container: String,
    workdir: Option<&str>,
    en: bool,
    mut socket: WebSocket,
) -> anyhow::Result<()> {
    let d = &st.docker;
    let Some(shell) = docker::shell_of(d, &container).await? else {
        let msg = format!("\x1b[33m{}\x1b[0m\r\n", no_shell_text(en));
        socket
            .send(Message::Binary(msg.into_bytes().into()))
            .await?;
        let _ = socket.send(Message::Close(None)).await;
        return Ok(());
    };
    let exec = d
        .create_exec(
            &container,
            CreateExecOptions {
                cmd: Some(vec![shell, "-l"]),
                env: Some(vec!["TERM=xterm-256color"]),
                working_dir: workdir,
                attach_stdin: Some(true),
                attach_stdout: Some(true),
                attach_stderr: Some(true),
                tty: Some(true),
                ..Default::default()
            },
        )
        .await?;
    let StartExecResults::Attached {
        mut output,
        mut input,
    } = d
        .start_exec(
            &exec.id,
            Some(StartExecOptions {
                detach: false,
                tty: true,
                output_capacity: None,
            }),
        )
        .await?
    else {
        anyhow::bail!("exec detached");
    };

    loop {
        tokio::select! {
            out = output.next() => match out {
                Some(Ok(chunk)) => socket.send(Message::Binary(chunk.into_bytes())).await?,
                _ => break, // shell exited
            },
            msg = socket.recv() => match msg {
                Some(Ok(Message::Binary(b))) => { input.write_all(&b).await?; input.flush().await?; }
                Some(Ok(Message::Text(t))) => {
                    if let Ok(r) = serde_json::from_str::<Resize>(&t) {
                        let _ = d.resize_exec(&exec.id, ResizeExecOptions { width: r.cols, height: r.rows }).await;
                    }
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                _ => {}
            },
        }
    }
    let _ = socket.send(Message::Close(None)).await;
    Ok(())
}
