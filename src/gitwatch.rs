//! Updates from GitHub (« Mise à jour depuis GitHub », choice of Mathéo): a container whose
//! code comes from a GitHub repository, its image built from it (`Project.build`) or its
//! /workspace cloned from it (`Project.git_url`), follows its branch. Two ways to learn of a
//! new commit, both kept: GitHub's webhook (`/hooks/github/<container>`, signed with the
//! container's own secret) for right away, and DevHub asking GitHub for the branch's head
//! every minute (5 without a GitHub token) in case a push was missed.
//!
//! An update never leaves the container without a working version: the image is built while
//! the old container keeps running, the old one is then stopped gently (SIGTERM, then
//! `STOP_GRACE` to finish its work), and the image before is kept (`<image>:previous`). If
//! the new version stops or restarts within `PROBATION`, the one before comes back on its
//! own. « Revenir à la version précédente » does the same by hand. A cloned /workspace is
//! updated by `git pull --ff-only` and the container restarted; its rollback is `git reset`
//! to the commit before.
//!
//! Its state lives in the `git_watch` table (one row per container), never on the project.

use crate::imagebuild::Pull;
use crate::{db, docker, ops, AppState};
use rusqlite::{params, Connection, OptionalExtension};
use std::time::Duration;

/// A new version that stops or restarts within this time is replaced by the one before.
pub const PROBATION: Duration = Duration::from_secs(30);
/// What the old version gets to finish its work after SIGTERM.
pub const STOP_GRACE: i64 = 30;
/// How often the branch's head is asked to GitHub (with a token: 5000 requests an hour; an
/// unchanged head, answered 304, doesn't count).
const WATCH_EVERY: Duration = Duration::from_secs(60);
const WATCH_EVERY_ANON: Duration = Duration::from_secs(300);

/// Where a container's code comes from.
#[derive(Clone, Debug, PartialEq)]
pub struct Origin {
    /// https URL of the repository.
    pub repo: String,
    /// Its branch; None = the repository's default branch.
    pub branch: Option<String>,
    /// "owner/name" on github.com (None elsewhere: no webhook check, no polling).
    pub slug: Option<String>,
    /// The image is built from it; else /workspace is a clone of it.
    pub built: bool,
}

/// A container's code from GitHub, when it has some.
pub fn origin(p: &db::Project) -> Option<Origin> {
    let (repo, branch, built) = match (&p.build, &p.git_url) {
        (Some(b), _) => (b.repo.clone(), b.git_ref.clone(), true),
        (None, Some(u)) => {
            let (r, b) = crate::imagebuild::parse_repo(u).ok()?;
            (r, b, false)
        }
        _ => return None,
    };
    Some(Origin {
        slug: github_slug(&repo),
        repo,
        branch,
        built,
    })
}

/// "https://github.com/Owner/App.git" → "Owner/App".
pub fn github_slug(repo: &str) -> Option<String> {
    let rest = repo.trim().strip_prefix("https://github.com/")?;
    let rest = rest.trim_end_matches('/');
    let rest = rest.strip_suffix(".git").unwrap_or(rest);
    let mut parts = rest.split('/');
    let (owner, name) = (parts.next()?, parts.next()?);
    let ok = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    (parts.next().is_none() && ok(owner) && ok(name)).then(|| format!("{owner}/{name}"))
}

/// The row of a container in `git_watch`.
#[derive(Clone, Debug, Default)]
pub struct Watch {
    /// New commits are deployed by themselves (webhook and polling).
    pub auto: bool,
    /// The webhook's secret (GitHub signs each delivery with it).
    pub secret: String,
    /// The commit running now (None: not known yet, the next check deploys).
    pub deployed: Option<String>,
    /// The commit before, for « Revenir à la version précédente ».
    pub previous: Option<String>,
    /// A commit whose update failed: not tried again until a newer one.
    pub failed: Option<String>,
    /// Why the last update failed or was rolled back.
    pub error: Option<String>,
    /// Last head seen on GitHub, and when.
    pub head: Option<String>,
    pub checked: Option<i64>,
    /// When the last update ended.
    pub updated: Option<i64>,
}

pub fn migrate(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS git_watch(
            project TEXT PRIMARY KEY, auto INTEGER NOT NULL DEFAULT 0, secret TEXT NOT NULL,
            deployed TEXT, previous TEXT, failed TEXT, error TEXT, head TEXT,
            checked INTEGER, updated INTEGER)",
    )
}

/// The container's row; made (with a new secret) the first time.
pub fn get(c: &Connection, project: &str) -> Watch {
    if let Some(w) = find(c, project) {
        return w;
    }
    let _ = c.execute(
        "INSERT OR IGNORE INTO git_watch(project, secret) VALUES (?1, ?2)",
        params![project, crate::random_token(24)],
    );
    find(c, project).unwrap_or_default()
}

pub fn find(c: &Connection, project: &str) -> Option<Watch> {
    c.query_row(
        "SELECT auto, secret, deployed, previous, failed, error, head, checked, updated
         FROM git_watch WHERE project=?1",
        [project],
        |r| {
            Ok(Watch {
                auto: r.get::<_, i64>(0)? != 0,
                secret: r.get(1)?,
                deployed: r.get(2)?,
                previous: r.get(3)?,
                failed: r.get(4)?,
                error: r.get(5)?,
                head: r.get(6)?,
                checked: r.get(7)?,
                updated: r.get(8)?,
            })
        },
    )
    .optional()
    .ok()
    .flatten()
}

fn auto_projects(c: &Connection) -> Vec<String> {
    let Ok(mut s) = c.prepare("SELECT project FROM git_watch WHERE auto=1") else {
        return Vec::new();
    };
    s.query_map([], |r| r.get(0))
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
}

pub fn set_auto(c: &Connection, project: &str, on: bool) -> rusqlite::Result<()> {
    get(c, project);
    c.execute(
        "UPDATE git_watch SET auto=?2 WHERE project=?1",
        params![project, on as i64],
    )?;
    Ok(())
}

/// A new webhook secret: the old one stops working.
pub fn new_secret(c: &Connection, project: &str) -> rusqlite::Result<()> {
    get(c, project);
    c.execute(
        "UPDATE git_watch SET secret=?2 WHERE project=?1",
        params![project, crate::random_token(24)],
    )?;
    Ok(())
}

fn seen(c: &Connection, project: &str, head: &str) {
    let _ = c.execute(
        "UPDATE git_watch SET head=?2, checked=?3 WHERE project=?1",
        params![project, head, db::now()],
    );
}

/// An update that worked: `sha` runs, `before` is the one to go back to.
fn deployed(c: &Connection, project: &str, sha: &str, before: Option<&str>) {
    let _ = c.execute(
        "UPDATE git_watch SET deployed=?2, head=?2, previous=COALESCE(?3, previous),
         failed=NULL, error=NULL, updated=?4 WHERE project=?1",
        params![project, sha, before.filter(|b| *b != sha), db::now()],
    );
}

fn failed(c: &Connection, project: &str, sha: Option<&str>, why: &str) {
    let _ = c.execute(
        "UPDATE git_watch SET failed=COALESCE(?2, failed), error=?3, updated=?4 WHERE project=?1",
        params![project, sha, why, db::now()],
    );
}

/// A container renamed (Some) or deleted (None): its row follows it, or goes.
pub fn retarget(c: &Connection, old: &str, new: Option<&str>) {
    let _ = match new {
        Some(n) => c.execute(
            "UPDATE OR REPLACE git_watch SET project=?2 WHERE project=?1",
            params![old, n],
        ),
        None => c.execute("DELETE FROM git_watch WHERE project=?1", [old]),
    };
}

/// An update in progress (or a build): nothing else starts on the container meanwhile.
fn busy(st: &AppState, name: &str) -> bool {
    st.builds
        .lock()
        .unwrap()
        .get(name)
        .is_some_and(|b| b.error.is_none())
}

/// The previous image of a built container.
pub fn previous_tag(image: &str) -> String {
    let base = image
        .rsplit_once(':')
        .map_or(image, |(b, t)| if t.contains('/') { image } else { b });
    format!("{base}:previous")
}

/// The commit an image was built from (label set by `imagebuild::helper_cmd`).
async fn image_commit(st: &AppState, image: &str) -> Option<String> {
    let i = st
        .docker
        .inspect_image(
            image,
            None::<bollard::query_parameters::InspectImageOptions>,
        )
        .await
        .ok()?;
    i.config?
        .labels?
        .get("devhub.commit")
        .filter(|s| crate::imagebuild::is_sha(s))
        .cloned()
}

async fn tag(st: &AppState, from: &str, to: &str) -> anyhow::Result<()> {
    let (repo, t) = to.rsplit_once(':').unwrap_or((to, "latest"));
    st.docker
        .tag_image(
            from,
            Some(bollard::query_parameters::TagImageOptions {
                repo: Some(repo.to_string()),
                tag: Some(t.to_string()),
            }),
        )
        .await?;
    Ok(())
}

/// Stops the running container gently: SIGTERM, then `STOP_GRACE` seconds to finish.
async fn stop_gently(st: &AppState, name: &str) {
    let _ = st
        .docker
        .stop_container(
            &docker::container_name(name),
            Some(bollard::query_parameters::StopContainerOptions {
                t: Some(STOP_GRACE as i32),
                ..Default::default()
            }),
        )
        .await;
}

/// The new version holds: still running after `PROBATION`, never restarted.
async fn holds(st: &AppState, name: &str) -> bool {
    tokio::time::sleep(PROBATION).await;
    match st
        .docker
        .inspect_container(
            &docker::container_name(name),
            None::<bollard::query_parameters::InspectContainerOptions>,
        )
        .await
    {
        Ok(c) => {
            c.state.as_ref().and_then(|s| s.running) == Some(true)
                && c.restart_count.unwrap_or(0) == 0
        }
        Err(_) => false,
    }
}

/// Switched on, or the card shown: the commit running is read from the image when it
/// isn't known yet (a container built before DevHub labelled its images stays unknown, and
/// the first check updates it).
pub async fn learn(st: &AppState, p: &db::Project) {
    let known = find(&st.db.lock().unwrap(), &p.name).is_some_and(|w| w.deployed.is_some());
    if known || p.build.is_none() {
        return;
    }
    if let Some(sha) = image_commit(st, &p.image).await {
        let c = st.db.lock().unwrap();
        get(&c, &p.name);
        deployed(&c, &p.name, &sha, None);
    }
}

/// Whether a previous version is kept for « Revenir à la version précédente ».
pub async fn can_roll_back(st: &AppState, p: &db::Project, w: &Watch) -> bool {
    if p.build.is_some() {
        st.docker
            .inspect_image(
                &previous_tag(&p.image),
                None::<bollard::query_parameters::InspectImageOptions>,
            )
            .await
            .is_ok()
    } else {
        w.previous.is_some()
    }
}

/// What starts an update.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Why {
    /// The webhook or the polling saw a new commit.
    Auto,
    /// « Mettre à jour maintenant », « Reconstruire ».
    Manual,
    /// « Revenir à la version précédente ».
    Rollback,
}

/// Starts an update of the container in the background. Err when one is already running.
pub fn spawn(st: &AppState, p: db::Project, why: Why) -> Result<(), String> {
    if busy(st, &p.name) {
        return Err("mise à jour déjà en cours".into());
    }
    ops::set_step(st, &p.name, "Préparation".into());
    let st = st.clone();
    tokio::spawn(async move {
        let name = p.name.clone();
        // The head that started it: the one not to try again if it fails.
        let trigger = find(&st.db.lock().unwrap(), &name).and_then(|w| w.head);
        let res = run(&st, p, why).await;
        st.builds.lock().unwrap().remove(&name);
        let c = st.db.lock().unwrap();
        match res {
            Ok(sha) => db::audit(
                &c,
                "system",
                "project.git-update",
                &format!("{name} → {}", short(&sha)),
            ),
            Err(e) => {
                let msg = format!("{e:#}");
                db::audit(&c, "system", "project.error", &format!("{name}: {msg}"));
                // The commit that failed, so the polling doesn't try it again in a loop.
                failed(
                    &c,
                    &name,
                    trigger.as_deref().filter(|_| why == Why::Auto),
                    &msg,
                );
            }
        }
    });
    Ok(())
}

pub fn short(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

/// One update: returns the commit now running.
async fn run(st: &AppState, p: db::Project, why: Why) -> anyhow::Result<String> {
    let o =
        origin(&p).ok_or_else(|| anyhow::anyhow!("ce conteneur ne vient pas d'un dépôt Git"))?;
    let w = get(&st.db.lock().unwrap(), &p.name);
    if o.built {
        run_built(st, &p, &w, why).await
    } else {
        run_workspace(st, &p, &o, &w, why).await
    }
}

async fn run_built(st: &AppState, p: &db::Project, w: &Watch, why: Why) -> anyhow::Result<String> {
    let d = &st.docker;
    let prev_tag = previous_tag(&p.image);
    let running = image_commit(st, &p.image).await.or(w.deployed.clone());
    if why == Why::Rollback {
        let before = image_commit(st, &prev_tag)
            .await
            .or(w.previous.clone())
            .ok_or_else(|| anyhow::anyhow!("pas de version précédente gardée"))?;
        ops::set_step(st, &p.name, "Retour à la version précédente".into());
        // The two versions swap: the current one becomes « previous ».
        let swap = format!("{}:swap", prev_tag.rsplit_once(':').map_or("", |x| x.0));
        tag(st, &p.image, &swap).await?;
        tag(st, &prev_tag, &p.image).await?;
        tag(st, &swap, &prev_tag).await?;
        let _ = d
            .remove_image(
                &swap,
                None::<bollard::query_parameters::RemoveImageOptions>,
                None,
            )
            .await;
        stop_gently(st, &p.name).await;
        docker::create(d, p, &st.limits()).await?;
        deployed(&st.db.lock().unwrap(), &p.name, &before, running.as_deref());
        return Ok(before);
    }
    // The image running now is kept for a rollback before the new one takes its tag.
    let had_image = d
        .inspect_image(
            &p.image,
            None::<bollard::query_parameters::InspectImageOptions>,
        )
        .await
        .is_ok();
    // The previous version until now, put back if this update doesn't go through.
    let older = format!("{}:older", prev_tag.rsplit_once(':').map_or("", |x| x.0));
    let had_prev = d
        .inspect_image(
            &prev_tag,
            None::<bollard::query_parameters::InspectImageOptions>,
        )
        .await
        .is_ok();
    if had_image {
        if had_prev {
            tag(st, &prev_tag, &older).await?;
        }
        tag(st, &p.image, &prev_tag).await?;
    }
    let res = build_switch(st, p, had_image, &prev_tag, running).await;
    let untag = |t: String| async move {
        let _ = d
            .remove_image(
                &t,
                Some(bollard::query_parameters::RemoveImageOptions {
                    noprune: true,
                    ..Default::default()
                }),
                None,
            )
            .await;
    };
    if res.is_err() && had_image {
        if had_prev {
            let _ = tag(st, &older, &prev_tag).await;
        } else {
            untag(prev_tag.clone()).await;
        }
    }
    if had_prev && had_image {
        untag(older).await;
    }
    res
}

/// Builds the new image, then puts it in place of the running version, and the one before
/// back if it doesn't hold.
async fn build_switch(
    st: &AppState,
    p: &db::Project,
    had_image: bool,
    prev_tag: &str,
    running: Option<String>,
) -> anyhow::Result<String> {
    let d = &st.docker;
    let spec = p
        .build
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("pas de recette de construction"))?;
    let (st2, name) = (st.clone(), p.name.clone());
    crate::imagebuild::run(st, &p.name, spec, &p.image, move |step| {
        ops::set_step(&st2, &name, step)
    })
    .await?;
    let sha = image_commit(st, &p.image).await.unwrap_or_default();
    // Deleted while it was building.
    if db::get_project(&st.db.lock().unwrap(), &p.name)?.is_none() {
        anyhow::bail!("conteneur supprimé pendant la mise à jour");
    }
    ops::set_step(st, &p.name, "Arrêt de l'ancienne version".into());
    stop_gently(st, &p.name).await;
    ops::set_step(st, &p.name, "Démarrage de la nouvelle version".into());
    docker::create(d, p, &st.limits()).await?;
    if !had_image {
        deployed(&st.db.lock().unwrap(), &p.name, &sha, None);
        return Ok(sha);
    }
    ops::set_step(st, &p.name, "Vérification de la nouvelle version".into());
    if holds(st, &p.name).await {
        deployed(&st.db.lock().unwrap(), &p.name, &sha, running.as_deref());
        return Ok(sha);
    }
    // The new version doesn't hold: the one before comes back, the new one waits.
    ops::set_step(st, &p.name, "Retour à la version précédente".into());
    tag(st, prev_tag, &p.image).await?;
    docker::create(d, p, &st.limits()).await?;
    if let Some(r) = &running {
        deployed(&st.db.lock().unwrap(), &p.name, r, None);
    }
    failed(
        &st.db.lock().unwrap(),
        &p.name,
        Some(&sha).filter(|s| !s.is_empty()).map(String::as_str),
        "",
    );
    anyhow::bail!(
        "la nouvelle version ({}) s'est arrêtée dans les {} s : la version précédente a été remise",
        short(&sha),
        PROBATION.as_secs()
    )
}

async fn run_workspace(
    st: &AppState,
    p: &db::Project,
    o: &Origin,
    w: &Watch,
    why: Why,
) -> anyhow::Result<String> {
    let d = &st.docker;
    let target = match why {
        Why::Rollback => Some(
            w.previous
                .clone()
                .ok_or_else(|| anyhow::anyhow!("pas de version précédente gardée"))?,
        ),
        _ => None,
    };
    ops::set_step(st, &p.name, "Récupération des nouveaux commits".into());
    // The commit there now (a no-op reset returns it), for a rollback.
    let before = match &w.deployed {
        Some(s) => Some(s.clone()),
        None => crate::imagebuild::pull_into(st, p, &o.repo, Pull::Show)
            .await
            .ok(),
    };
    let what = match &target {
        Some(t) => Pull::Reset(t),
        None => Pull::Latest,
    };
    let sha = crate::imagebuild::pull_into(st, p, &o.repo, what).await?;
    if before.as_deref() == Some(sha.as_str()) && why != Why::Rollback {
        deployed(&st.db.lock().unwrap(), &p.name, &sha, None);
        return Ok(sha);
    }
    ops::set_step(st, &p.name, "Redémarrage".into());
    let _ = d
        .restart_container(
            &docker::container_name(&p.name),
            Some(bollard::query_parameters::RestartContainerOptions {
                t: Some(STOP_GRACE as i32),
                ..Default::default()
            }),
        )
        .await;
    if why == Why::Rollback || before.is_none() {
        deployed(&st.db.lock().unwrap(), &p.name, &sha, before.as_deref());
        return Ok(sha);
    }
    ops::set_step(st, &p.name, "Vérification de la nouvelle version".into());
    if holds(st, &p.name).await {
        deployed(&st.db.lock().unwrap(), &p.name, &sha, before.as_deref());
        return Ok(sha);
    }
    let b = before.unwrap_or_default();
    ops::set_step(st, &p.name, "Retour à la version précédente".into());
    crate::imagebuild::pull_into(st, p, &o.repo, Pull::Reset(&b)).await?;
    let _ = d
        .restart_container(
            &docker::container_name(&p.name),
            None::<bollard::query_parameters::RestartContainerOptions>,
        )
        .await;
    deployed(&st.db.lock().unwrap(), &p.name, &b, None);
    failed(&st.db.lock().unwrap(), &p.name, Some(&sha), "");
    anyhow::bail!(
        "la nouvelle version ({}) s'est arrêtée dans les {} s : la version précédente a été remise",
        short(&sha),
        PROBATION.as_secs()
    )
}

/// A new commit `sha` seen on the container's branch (webhook or polling): updates it when
/// it follows its branch, and the commit is neither running nor known to fail.
fn on_commit(st: &AppState, project: &str, sha: &str) {
    let (w, p) = {
        let c = st.db.lock().unwrap();
        seen(&c, project, sha);
        (
            find(&c, project),
            db::get_project(&c, project).ok().flatten(),
        )
    };
    let (Some(w), Some(p)) = (w, p) else { return };
    if !w.auto
        || w.deployed.as_deref() == Some(sha)
        || w.failed.as_deref() == Some(sha)
        || busy(st, project)
    {
        return;
    }
    tracing::info!(
        "{project} : nouveau commit {} sur GitHub, mise à jour",
        short(sha)
    );
    let _ = spawn(st, p, Why::Auto);
}

fn token() -> Option<String> {
    std::env::var("DEVHUB_GITHUB_TOKEN")
        .ok()
        .filter(|t| !t.is_empty())
        .or_else(|| crate::github::cred().map(|c| c.token))
}

/// The head of `slug`'s branch (None: unchanged since `etag`), with its new ETag.
async fn branch_head(
    slug: &str,
    branch: Option<&str>,
    etag: Option<&str>,
) -> anyhow::Result<Option<(String, String)>> {
    let mut req = reqwest::Client::new()
        .get(format!(
            "https://api.github.com/repos/{slug}/commits/{}",
            branch.unwrap_or("HEAD")
        ))
        .header("User-Agent", "devhub")
        .header("Accept", "application/vnd.github.sha")
        .timeout(Duration::from_secs(10));
    if let Some(t) = token() {
        req = req.bearer_auth(t);
    }
    if let Some(e) = etag {
        req = req.header("If-None-Match", e);
    }
    let resp = req.send().await?;
    if resp.status() == reqwest::StatusCode::NOT_MODIFIED {
        return Ok(None);
    }
    let resp = resp.error_for_status()?;
    let tag = resp
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let sha = resp.text().await?.trim().to_string();
    anyhow::ensure!(
        crate::imagebuild::is_sha(&sha),
        "réponse inattendue de GitHub"
    );
    Ok(Some((sha, tag)))
}

/// Asks GitHub for the head of each followed container's branch, every minute.
pub fn spawn_watch(st: AppState) {
    tokio::spawn(async move {
        let mut etags: std::collections::HashMap<String, String> = Default::default();
        loop {
            let names = auto_projects(&st.db.lock().unwrap());
            for name in names {
                let (p, w) = {
                    let c = st.db.lock().unwrap();
                    (db::get_project(&c, &name).ok().flatten(), find(&c, &name))
                };
                let (Some(p), Some(w)) = (p, w) else { continue };
                let Some(o) = origin(&p) else { continue };
                let Some(slug) = &o.slug else { continue };
                let key = format!("{slug}#{}", o.branch.as_deref().unwrap_or(""));
                // Not known yet (just switched on): the head is read again, not from the cache.
                let etag = w.deployed.as_ref().and(etags.get(&key)).cloned();
                match branch_head(slug, o.branch.as_deref(), etag.as_deref()).await {
                    Ok(Some((sha, tag))) => {
                        etags.insert(key, tag);
                        on_commit(&st, &name, &sha);
                    }
                    // Unchanged since the last answer: nothing new.
                    Ok(None) => {}
                    Err(e) => tracing::warn!("{name} : branche GitHub illisible : {e:#}"),
                }
            }
            tokio::time::sleep(if token().is_some() {
                WATCH_EVERY
            } else {
                WATCH_EVERY_ANON
            })
            .await;
        }
    });
}

/// GitHub's signature of a delivery: "sha256=<hex of HMAC-SHA256(secret, body)>".
pub fn signature(secret: &str, body: &[u8]) -> String {
    use openssl::{hash::MessageDigest, pkey::PKey, sign::Signer};
    let mac = PKey::hmac(secret.as_bytes())
        .and_then(|k| {
            let mut s = Signer::new(MessageDigest::sha256(), &k)?;
            s.update(body)?;
            s.sign_to_vec()
        })
        .unwrap_or_default();
    let hex: String = mac.iter().map(|b| format!("{b:02x}")).collect();
    format!("sha256={hex}")
}

fn signed(secret: &str, body: &[u8], given: &str) -> bool {
    let want = signature(secret, body);
    want.len() == given.len() && openssl::memcmp::eq(want.as_bytes(), given.as_bytes())
}

/// What a push delivery says: the branch pushed and its new head.
#[derive(Debug, PartialEq)]
pub struct Push {
    pub branch: String,
    pub head: String,
    pub default_branch: Option<String>,
    pub slug: Option<String>,
}

pub fn parse_push(body: &[u8]) -> Option<Push> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    if v["deleted"].as_bool() == Some(true) {
        return None;
    }
    let branch = v["ref"].as_str()?.strip_prefix("refs/heads/")?.to_string();
    let head = v["after"].as_str()?.to_string();
    crate::imagebuild::is_sha(&head).then_some(())?;
    Some(Push {
        branch,
        head,
        default_branch: v["repository"]["default_branch"].as_str().map(String::from),
        slug: v["repository"]["full_name"].as_str().map(String::from),
    })
}

/// POST /hooks/github/<container>: GitHub's webhook (content type application/json).
pub async fn webhook(
    axum::extract::State(st): axum::extract::State<AppState>,
    axum::extract::Path(project): axum::extract::Path<String>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> axum::response::Response {
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    let h = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).unwrap_or("");
    let (w, p) = {
        let c = st.db.lock().unwrap();
        (
            find(&c, &project),
            db::get_project(&c, &project).ok().flatten(),
        )
    };
    // The same answer for an unknown container and a wrong signature: nothing to learn.
    let (Some(w), Some(p)) = (w, p) else {
        return (StatusCode::UNAUTHORIZED, "signature invalide").into_response();
    };
    if !signed(&w.secret, &body, h("x-hub-signature-256")) {
        return (StatusCode::UNAUTHORIZED, "signature invalide").into_response();
    }
    match h("x-github-event") {
        "ping" => return (StatusCode::OK, "pong").into_response(),
        "push" => {}
        _ => return (StatusCode::ACCEPTED, "évènement ignoré").into_response(),
    }
    let Some(push) = parse_push(&body) else {
        return (StatusCode::ACCEPTED, "rien à déployer").into_response();
    };
    let Some(o) = origin(&p) else {
        return (StatusCode::ACCEPTED, "ce conteneur ne vient pas de GitHub").into_response();
    };
    if let (Some(a), Some(b)) = (&o.slug, &push.slug) {
        if !a.eq_ignore_ascii_case(b) {
            return (StatusCode::ACCEPTED, "autre dépôt").into_response();
        }
    }
    let followed = o.branch.clone().or(push.default_branch.clone());
    if followed.as_deref() != Some(push.branch.as_str()) {
        return (StatusCode::ACCEPTED, "autre branche").into_response();
    }
    if !w.auto {
        seen(&st.db.lock().unwrap(), &project, &push.head);
        return (StatusCode::ACCEPTED, "mise à jour automatique désactivée").into_response();
    }
    on_commit(&st, &project, &push.head);
    (StatusCode::ACCEPTED, "mise à jour lancée").into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_slugs() {
        assert_eq!(
            github_slug("https://github.com/Example/App.git").as_deref(),
            Some("Example/App")
        );
        assert_eq!(
            github_slug("https://github.com/example/app/").as_deref(),
            Some("example/app")
        );
        assert_eq!(github_slug("https://gitlab.com/example/app"), None);
        assert_eq!(github_slug("https://github.com/example"), None);
        assert_eq!(github_slug("https://github.com/a/b/c"), None);
        assert_eq!(github_slug("https://github.com/a/b?x=1"), None);
    }

    #[test]
    fn previous_tags() {
        assert_eq!(
            previous_tag("devhub-build/shop-worker:latest"),
            "devhub-build/shop-worker:previous"
        );
        assert_eq!(
            previous_tag("localhost:5000/app"),
            "localhost:5000/app:previous"
        );
    }

    #[test]
    fn webhook_signatures() {
        // The example of GitHub's documentation (validating webhook deliveries).
        let s = signature("It's a Secret to Everybody", b"Hello, World!");
        assert_eq!(
            s,
            "sha256=757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17"
        );
        assert!(signed("It's a Secret to Everybody", b"Hello, World!", &s));
        assert!(!signed("autre", b"Hello, World!", &s));
        assert!(!signed(
            "It's a Secret to Everybody",
            b"Hello, World!",
            "sha256=00"
        ));
    }

    #[test]
    fn push_deliveries() {
        let sha = "a".repeat(40);
        let body = format!(
            r#"{{"ref":"refs/heads/main","after":"{sha}","deleted":false,
                "repository":{{"full_name":"example/worker","default_branch":"main"}}}}"#
        );
        assert_eq!(
            parse_push(body.as_bytes()),
            Some(Push {
                branch: "main".into(),
                head: sha.clone(),
                default_branch: Some("main".into()),
                slug: Some("example/worker".into()),
            })
        );
        // A tag, a deleted branch, a head that isn't a commit: nothing to deploy.
        let tag = body.replace("refs/heads/main", "refs/tags/v1");
        assert_eq!(parse_push(tag.as_bytes()), None);
        let gone = body.replace(r#""deleted":false"#, r#""deleted":true"#);
        assert_eq!(parse_push(gone.as_bytes()), None);
        let bad = body.replace(&sha, "$(reboot)");
        assert_eq!(parse_push(bad.as_bytes()), None);
    }

    #[test]
    fn rows() {
        let c = Connection::open_in_memory().unwrap();
        migrate(&c).unwrap();
        let w = get(&c, "shop-worker");
        assert!(!w.auto && w.secret.len() >= 32 && w.deployed.is_none());
        set_auto(&c, "shop-worker", true).unwrap();
        assert_eq!(auto_projects(&c), ["shop-worker"]);
        let sha = "b".repeat(40);
        deployed(&c, "shop-worker", &sha, None);
        deployed(&c, "shop-worker", &"c".repeat(40), Some(&sha));
        let w = get(&c, "shop-worker");
        assert_eq!(w.previous.as_deref(), Some(sha.as_str()));
        let old = w.secret.clone();
        new_secret(&c, "shop-worker").unwrap();
        assert_ne!(get(&c, "shop-worker").secret, old);
        retarget(&c, "shop-worker", Some("shop-jobs"));
        assert!(find(&c, "shop-worker").is_none() && find(&c, "shop-jobs").unwrap().auto);
        retarget(&c, "shop-jobs", None);
        assert!(find(&c, "shop-jobs").is_none());
    }
}
