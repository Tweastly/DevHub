//! File manager for a project's /workspace: browse, edit text files, upload, create,
//! rename, delete, download. Every operation runs through the Docker API in the
//! project's own container: /workspace, and the rest of the container for the profiles
//! that have its terminal.

use crate::{auth, db, docker, AppState};
use axum::body::Body;
use axum::extract::{Multipart, Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::Form;
use axum_extra::extract::CookieJar;
use std::collections::HashMap;
use std::time::Duration;

/// Files larger than this open as "download only" instead of in the editor.
pub const EDIT_MAX: usize = 2 * 1024 * 1024;
pub const UPLOAD_MAX: usize = 200 * 1024 * 1024;

/// Normalizes a path: relative to /workspace ("" is /workspace itself), or absolute
/// ("/srv/cache", "/" the container's root) for a folder outside it. Rejects "..".
pub fn clean(rel: &str) -> Result<String, Response> {
    let rel = rel.trim();
    let inside = rel == "/workspace" || rel.starts_with("/workspace/");
    let absolute = rel.starts_with('/') && !inside;
    let body = if inside {
        &rel["/workspace".len()..]
    } else {
        rel
    };
    let mut parts = Vec::new();
    for c in body.split('/') {
        match c {
            "" | "." => {}
            ".." => return Err((StatusCode::BAD_REQUEST, "chemin invalide").into_response()),
            c => parts.push(c),
        }
    }
    Ok(if absolute {
        format!("/{}", parts.join("/"))
    } else {
        parts.join("/")
    })
}

pub fn abs(rel: &str) -> String {
    if rel.starts_with('/') {
        rel.into()
    } else if rel.is_empty() {
        "/workspace".into()
    } else {
        format!("/workspace/{rel}")
    }
}

/// Outside /workspace: reading there needs the terminal right too (it shows the whole
/// container, /proc and its variables included).
pub fn outside(rel: &str) -> bool {
    rel.starts_with('/')
}

/// `name` inside the folder `dir` (same notation as clean).
pub fn join(dir: &str, name: &str) -> String {
    match dir {
        "" => name.to_string(),
        "/" => format!("/{name}"),
        d => format!("{d}/{name}"),
    }
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

pub fn parent(rel: &str) -> &str {
    match rel.rsplit_once('/') {
        Some(("", _)) if rel.starts_with('/') => "/",
        Some((p, _)) => p,
        None if rel == "/" => "/",
        None => "",
    }
}

pub fn files_url(project: &str, rel: &str) -> String {
    let q: String = url::form_urlencoded::byte_serialize(rel.as_bytes()).collect();
    format!("/projects/{project}/files?path={q}")
}

/// Reading needs to see the project; changing files needs the terminal & files right.
pub fn check(
    st: &AppState,
    jar: &CookieJar,
    name: &str,
    need: auth::Need,
) -> Result<db::Profile, Response> {
    let who = auth::require_project(st, jar, name, need)?;
    match db::get_project(&st.db.lock().unwrap(), name) {
        Ok(Some(_)) => Ok(who),
        _ => Err(crate::web::Oops::project(name).response(st, jar)),
    }
}

/// Back to the page with the error shown in it.
fn with_err(url: &str, e: &anyhow::Error) -> String {
    let msg = if docker::no_shell(e) {
        NO_SHELL_EDIT.to_string()
    } else {
        format!("{e}")
    };
    let q: String = url::form_urlencoded::byte_serialize(msg.trim().as_bytes()).collect();
    format!("{url}&err={q}")
}

/// Renaming and deleting run mv and rm in the container.
pub const NO_SHELL_EDIT: &str = "Cette image n'a pas de shell (image distroless ou scratch) : DevHub peut y lire, envoyer, créer et modifier des fichiers, mais pas les renommer ni les supprimer.";

pub fn fail(e: impl std::fmt::Display) -> Response {
    (StatusCode::BAD_REQUEST, format!("Erreur : {e}")).into_response()
}

/// Runs a quick `sh` command in the container: its output, or an error (`docker::no_shell`
/// for an image without a shell).
async fn sh(st: &AppState, name: &str, cmd: &str) -> anyhow::Result<String> {
    let r = docker::exec_sh(
        &st.docker,
        name,
        cmd,
        Some("/workspace"),
        Duration::from_secs(60),
    )
    .await?;
    anyhow::ensure!(r.exit_code == 0, "{}", r.output.trim());
    Ok(r.output)
}

pub struct Entry {
    pub name: String,
    pub dir: bool,
    pub link: bool,
    pub size: u64,
    pub mtime: i64,
}

/// What `browse` found.
pub struct Browse {
    /// `rel` is a folder (else a file: `entries` are those of its folder).
    pub is_dir: bool,
    pub entries: Vec<Entry>,
    /// The image has a shell: renaming and deleting work.
    pub shell: bool,
    /// The listing stopped before the end (a huge folder read without a shell).
    pub partial: bool,
}

/// Whether `rel` is a folder, and the entries of that folder (of its parent for a file).
/// With a shell, in one exec: a single `stat` for every entry (GNU coreutils and busybox
/// both have -c); patterns that match nothing stay literal, stat skips them on stderr.
/// Without one (distroless, scratch), through Docker's archive API.
pub async fn browse(st: &AppState, name: &str, rel: &str) -> Result<Browse, Response> {
    let cmd = format!(
        "if [ -d {p} ]; then echo dir; cd {p}; else echo file; cd {parent}; fi && stat -c '%F|%s|%Y|%n' -- * .[!.]* ..?* 2>/dev/null; true",
        p = sh_quote(&abs(rel)),
        parent = sh_quote(&abs(parent(rel))),
    );
    let mut b = match sh(st, name, &cmd).await {
        Ok(out) => parse_stat(&out),
        Err(e) if docker::no_shell(&e) => browse_archive(st, name, rel).await.map_err(fail)?,
        Err(e) => return Err(fail(e)),
    };
    b.entries.sort_by(|a, b| {
        b.dir
            .cmp(&a.dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(b)
}

fn parse_stat(out: &str) -> Browse {
    let mut lines = out.lines();
    let is_dir = lines.next() == Some("dir");
    let entries = lines
        .filter_map(|l| {
            let mut it = l.splitn(4, '|');
            let kind = it.next()?;
            Some(Entry {
                dir: kind == "directory",
                link: kind == "symbolic link",
                size: it.next()?.parse().ok()?,
                mtime: it.next()?.parse().ok()?,
                name: it.next()?.to_string(),
            })
        })
        .collect();
    Browse {
        is_dir,
        entries,
        shell: true,
        partial: false,
    }
}

/// How long listing a folder without a shell may take: Docker sends the whole tree.
const ARCHIVE_LIMIT: Duration = Duration::from_secs(20);

async fn list_archive(
    st: &AppState,
    name: &str,
    path: &str,
) -> anyhow::Result<crate::archive::Listing> {
    let c = docker::container_name(name);
    let l = crate::archive::list(&st.docker, &c, path, 1, 5000, ARCHIVE_LIMIT).await?;
    // A link to a folder: with a final "/", Docker follows it.
    if l.root.kind == crate::archive::Kind::Link && !path.ends_with('/') {
        if let Ok(f) =
            crate::archive::list(&st.docker, &c, &format!("{path}/"), 1, 5000, ARCHIVE_LIMIT).await
        {
            return Ok(f);
        }
    }
    Ok(l)
}

async fn browse_archive(st: &AppState, name: &str, rel: &str) -> anyhow::Result<Browse> {
    let mut l = list_archive(st, name, &abs(rel)).await?;
    let is_dir = l.root.kind == crate::archive::Kind::Dir;
    if !is_dir {
        l = list_archive(st, name, &abs(parent(rel))).await?;
    }
    Ok(Browse {
        is_dir,
        entries: entries_of(l.entries),
        shell: false,
        partial: !l.complete,
    })
}

fn entries_of(items: Vec<crate::archive::Item>) -> Vec<Entry> {
    use crate::archive::Kind;
    items
        .into_iter()
        .filter_map(|i| {
            let name = i.path.last()?.clone();
            Some(Entry {
                name,
                dir: i.kind == Kind::Dir,
                link: i.kind == Kind::Link,
                size: i.size,
                mtime: i.mtime,
            })
        })
        .collect()
}

pub async fn download(
    State(st): State<AppState>,
    jar: CookieJar,
    Path(name): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, Response> {
    check(&st, &jar, &name, auth::Need::See)?;
    let rel = clean(q.get("path").map(String::as_str).unwrap_or(""))?;
    if outside(&rel) {
        check(&st, &jar, &name, auth::Need::Shell)?;
    }
    let bytes = docker::read_file(&st.docker, &name, &abs(&rel))
        .await
        .map_err(fail)?;
    let file = rel.rsplit('/').next().unwrap_or("fichier");
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_string()),
            (header::CONTENT_DISPOSITION, attachment(file)),
        ],
        Body::from(bytes),
    )
        .into_response())
}

/// `Content-Disposition` of a download: the file's name can't add a parameter or a header
/// (quotes, `;`, control characters); an accented name goes in `filename*` (RFC 6266).
fn attachment(file: &str) -> String {
    let plain: String = file
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && !matches!(c, '"' | '\\' | ';' | '%') || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let encoded: String = file
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    format!("attachment; filename=\"{plain}\"; filename*=UTF-8''{encoded}")
}

fn audit(st: &AppState, who: &str, action: &str, detail: &str) {
    db::audit(&st.db.lock().unwrap(), who, action, detail);
}

pub async fn save(
    State(st): State<AppState>,
    jar: CookieJar,
    Path(name): Path<String>,
    Form(f): Form<HashMap<String, String>>,
) -> Result<Redirect, Response> {
    let who = check(&st, &jar, &name, auth::Need::Shell)?.actor();
    let rel = clean(f.get("path").map(String::as_str).unwrap_or(""))?;
    if rel.is_empty() {
        return Err(fail("chemin manquant"));
    }
    // Browsers submit textarea line breaks as CRLF; keep the file's Unix line endings.
    let content = f
        .get("content")
        .map(|c| c.replace("\r\n", "\n"))
        .unwrap_or_default();
    docker::write_file(&st.docker, &name, &abs(&rel), content.as_bytes())
        .await
        .map_err(fail)?;
    audit(&st, &who, "file.save", &format!("{name}:{rel}"));
    Ok(Redirect::to(&files_url(&name, &rel)))
}

pub async fn upload(
    State(st): State<AppState>,
    jar: CookieJar,
    Path(name): Path<String>,
    mut mp: Multipart,
) -> Result<Redirect, Response> {
    let who = check(&st, &jar, &name, auth::Need::Shell)?.actor();
    let mut dir = String::new();
    let mut count = 0;
    while let Some(field) = mp.next_field().await.map_err(fail)? {
        match field.name() {
            Some("dir") => dir = clean(&field.text().await.map_err(fail)?)?,
            Some("files") => {
                let Some(file) = field
                    .file_name()
                    .map(|f| f.rsplit(['/', '\\']).next().unwrap_or(f).to_string())
                else {
                    continue;
                };
                if file.is_empty() || file == "." || file == ".." {
                    continue;
                }
                let data = field.bytes().await.map_err(fail)?;
                let rel = join(&dir, &file);
                docker::write_file(&st.docker, &name, &abs(&rel), &data)
                    .await
                    .map_err(fail)?;
                count += 1;
            }
            _ => {}
        }
    }
    audit(
        &st,
        &who,
        "file.upload",
        &format!("{name}:/{dir} ({count} fichier(s))"),
    );
    Ok(Redirect::to(&files_url(&name, &dir)))
}

pub async fn create(
    State(st): State<AppState>,
    jar: CookieJar,
    Path(name): Path<String>,
    Form(f): Form<HashMap<String, String>>,
) -> Result<Redirect, Response> {
    let who = check(&st, &jar, &name, auth::Need::Shell)?.actor();
    let dir = clean(f.get("dir").map(String::as_str).unwrap_or(""))?;
    let new = f
        .get("name")
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let as_dir = f.get("kind").map(String::as_str) == Some("dir") || new.ends_with('/');
    let rel = clean(&join(&dir, &new))?;
    if rel.is_empty() || rel == dir {
        return Err(fail("nom manquant"));
    }
    let c = docker::container_name(&name);
    let target = abs(&rel);
    if as_dir {
        // mkdir as the container's user when the image has mkdir, else through Docker.
        let made = docker::exec_in(
            &st.docker,
            &c,
            vec!["mkdir", "-p", "--", &target],
            Some("/"),
            Duration::from_secs(10),
            &[],
        )
        .await;
        match made {
            Ok(r) if r.exit_code == 0 => {}
            Ok(r) => return Err(fail(r.output.trim())),
            Err(e) if e.downcast_ref::<docker::NotInImage>().is_some() => {
                if crate::archive::stat(&st.docker, &c, &target)
                    .await
                    .map_err(fail)?
                    .is_none()
                {
                    crate::archive::put(&st.docker, &c, &target, None)
                        .await
                        .map_err(fail)?;
                }
            }
            Err(e) => return Err(fail(e)),
        }
        audit(&st, &who, "file.mkdir", &format!("{name}:{rel}"));
        Ok(Redirect::to(&files_url(&name, &rel)))
    } else {
        if crate::archive::stat(&st.docker, &c, &target)
            .await
            .map_err(fail)?
            .is_some()
        {
            return Err(fail("existe déjà"));
        }
        docker::write_file(&st.docker, &name, &target, b"")
            .await
            .map_err(fail)?;
        audit(&st, &who, "file.create", &format!("{name}:{rel}"));
        Ok(Redirect::to(&files_url(&name, &rel)))
    }
}

pub async fn rename(
    State(st): State<AppState>,
    jar: CookieJar,
    Path(name): Path<String>,
    Form(f): Form<HashMap<String, String>>,
) -> Result<Redirect, Response> {
    let who = check(&st, &jar, &name, auth::Need::Shell)?.actor();
    let rel = clean(f.get("path").map(String::as_str).unwrap_or(""))?;
    let to_name = f.get("to").map(|s| s.trim()).unwrap_or("");
    if rel.is_empty()
        || rel == "/"
        || to_name.is_empty()
        || to_name.contains('/')
        || to_name == ".."
        || to_name == "."
    {
        return Err(fail("nom invalide"));
    }
    let to = clean(&join(parent(&rel), to_name))?;
    let (src, dst) = (sh_quote(&abs(&rel)), sh_quote(&abs(&to)));
    if let Err(e) = sh(&st, &name, &format!("test ! -e {dst} || {{ echo 'un fichier porte déjà ce nom'; exit 1; }}; mv -- {src} {dst}")).await {
        return Ok(Redirect::to(&with_err(&files_url(&name, &rel), &e)));
    }
    audit(&st, &who, "file.rename", &format!("{name}:{rel} → {to}"));
    Ok(Redirect::to(&files_url(&name, parent(&rel))))
}

pub async fn delete(
    State(st): State<AppState>,
    jar: CookieJar,
    Path(name): Path<String>,
    Form(f): Form<HashMap<String, String>>,
) -> Result<Redirect, Response> {
    let who = check(&st, &jar, &name, auth::Need::Shell)?.actor();
    let rel = clean(f.get("path").map(String::as_str).unwrap_or(""))?;
    if rel.is_empty() || rel == "/" || rel.matches('/').count() == 1 && outside(&rel) {
        return Err(fail(
            "impossible de supprimer /workspace ou un dossier à la racine du conteneur",
        ));
    }
    if let Err(e) = sh(&st, &name, &format!("rm -rf -- {}", sh_quote(&abs(&rel)))).await {
        return Ok(Redirect::to(&with_err(&files_url(&name, &rel), &e)));
    }
    audit(&st, &who, "file.delete", &format!("{name}:{rel}"));
    Ok(Redirect::to(&files_url(&name, parent(&rel))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_name_stays_inside_its_header() {
        assert_eq!(
            attachment("notes.txt"),
            "attachment; filename=\"notes.txt\"; filename*=UTF-8''notes.txt"
        );
        let h = attachment("a\";b\r\nSet-Cookie: x=1;été.txt");
        assert!(axum::http::HeaderValue::from_str(&h).is_ok());
        assert_eq!(h.matches('"').count(), 2);
        assert!(!h.contains('\r') && !h.contains('\n') && h.ends_with("%C3%A9t%C3%A9.txt"));
    }

    #[test]
    fn stat_output() {
        let b = parse_stat("dir\ndirectory|4096|1700000000|src\nregular file|12|1700000001|a b.txt\nsymbolic link|7|1700000002|lib\nnot a line\n");
        assert!(b.is_dir && b.shell && !b.partial);
        let e: Vec<_> = b
            .entries
            .iter()
            .map(|e| (e.name.as_str(), e.dir, e.link, e.size))
            .collect();
        assert_eq!(
            e,
            [
                ("src", true, false, 4096),
                ("a b.txt", false, false, 12),
                ("lib", false, true, 7)
            ]
        );
        assert!(!parse_stat("file\n").is_dir);
    }

    #[test]
    fn errors_go_back_to_the_page() {
        let e = anyhow::Error::new(docker::NotInImage("sh".into()));
        let u = with_err("/projects/api/files?path=src", &e);
        assert!(
            u.starts_with("/projects/api/files?path=src&err=Cette+image+n%27a+pas+de+shell"),
            "{u}"
        );
        let u = with_err(
            "/projects/api/files?path=",
            &anyhow::anyhow!("un fichier porte déjà ce nom"),
        );
        assert!(
            u.ends_with("&err=un+fichier+porte+d%C3%A9j%C3%A0+ce+nom"),
            "{u}"
        );
    }

    /// Needs a Docker daemon: `cargo test -- --ignored`. The Files tab of a project whose
    /// image has no shell (distroless).
    #[tokio::test]
    #[ignore]
    async fn browse_without_a_shell() {
        use bollard::models::ContainerCreateBody;
        use bollard::query_parameters::{CreateContainerOptions, RemoveContainerOptions};
        let st = crate::compose::tests::state(":memory:");
        let d = &st.docker;
        let name = format!("filestest-{}", std::process::id());
        let c = docker::container_name(&name);
        let image = "gcr.io/distroless/python3-debian12:latest";
        let _ = d
            .remove_container(
                &c,
                Some(RemoveContainerOptions {
                    force: true,
                    ..Default::default()
                }),
            )
            .await;
        let mut pull = d.create_image(
            Some(bollard::query_parameters::CreateImageOptions {
                from_image: Some(image.to_string()),
                ..Default::default()
            }),
            None,
            None,
        );
        while futures_util::StreamExt::next(&mut pull).await.is_some() {}
        let cfg = ContainerCreateBody {
            image: Some(image.to_string()),
            cmd: Some(vec!["-c".into(), "import time; time.sleep(600)".into()]),
            ..Default::default()
        };
        d.create_container(
            Some(CreateContainerOptions {
                name: Some(c.to_string()),
                ..Default::default()
            }),
            cfg,
        )
        .await
        .unwrap();
        d.start_container(&c, None).await.unwrap();

        docker::write_file(d, &name, "src/main.py", b"print(1)\n")
            .await
            .unwrap();
        docker::write_file(d, &name, "README.md", b"# hi\n")
            .await
            .unwrap();
        let Ok(b) = browse(&st, &name, "").await else {
            panic!("browse /workspace")
        };
        assert!(b.is_dir && !b.shell && !b.partial);
        let names: Vec<_> = b.entries.iter().map(|e| (e.name.as_str(), e.dir)).collect();
        assert_eq!(names, [("src", true), ("README.md", false)]);
        // A file: its folder's entries.
        let Ok(b) = browse(&st, &name, "src/main.py").await else {
            panic!("browse a file")
        };
        assert!(!b.is_dir);
        assert_eq!(
            b.entries
                .iter()
                .map(|e| (e.name.as_str(), e.size))
                .collect::<Vec<_>>(),
            [("main.py", 9)]
        );
        // A link to a folder is followed.
        let mut t = tar::Builder::new(Vec::new());
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Symlink);
        h.set_size(0);
        t.append_link(&mut h, "code", "src").unwrap();
        crate::archive::upload(d, &c, "/workspace", t.into_inner().unwrap())
            .await
            .unwrap();
        let Ok(b) = browse(&st, &name, "").await else {
            panic!("browse /workspace")
        };
        assert!(b.entries.iter().any(|e| e.name == "code" && e.link));
        let Ok(l) = browse(&st, &name, "code").await else {
            panic!("browse a link")
        };
        assert!(l.is_dir);
        assert_eq!(
            l.entries
                .iter()
                .map(|e| e.name.as_str())
                .collect::<Vec<_>>(),
            ["main.py"]
        );
        // The whole container.
        let Ok(b) = browse(&st, &name, "/").await else {
            panic!("browse /")
        };
        assert!(b.entries.iter().any(|e| e.name == "usr" && e.dir));
        let _ = d
            .remove_container(
                &c,
                Some(RemoveContainerOptions {
                    force: true,
                    ..Default::default()
                }),
            )
            .await;
    }
}
