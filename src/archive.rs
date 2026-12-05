//! A container's files through Docker's archive API (GET and PUT /containers/{id}/archive):
//! no program runs in the container, so it works on images without a shell (distroless,
//! scratch). Docker sends a folder as a tar of its whole tree: `walk` reads it as it
//! comes, without keeping it, and stops the download as soon as it has what it needs.

use bollard::query_parameters::{DownloadFromContainerOptions, UploadToContainerOptions};
use bollard::Docker;
use futures_util::StreamExt;
use std::io::Read;
use std::path::{Component, Path};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    File,
    Dir,
    Link,
}

/// One entry of the archive. `path`: its components below the folder asked for (empty for
/// the path asked for itself).
#[derive(Debug, Clone)]
pub struct Item {
    pub path: Vec<String>,
    pub kind: Kind,
    pub size: u64,
    pub mtime: i64,
}

/// Docker answered 404: the path (or the container) doesn't exist.
pub fn not_found(e: &anyhow::Error) -> bool {
    matches!(
        e.downcast_ref::<bollard::errors::Error>(),
        Some(bollard::errors::Error::DockerResponseServerError {
            status_code: 404,
            ..
        })
    )
}

fn normal(p: &Path) -> Vec<String> {
    p.components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect()
}

/// Reads a tar stream entry by entry. The first entry is the path asked for: Docker names it
/// by its last component ("workspace" for /workspace, "/" for the root). `visit` gets each
/// entry and returns false to stop. Returns false when `deadline` cut the walk short.
pub fn walk_tar(
    r: impl Read,
    deadline: Instant,
    mut visit: impl FnMut(&Item) -> bool,
) -> anyhow::Result<bool> {
    let mut ar = tar::Archive::new(r);
    let mut root: Option<Vec<String>> = None;
    for e in ar.entries()? {
        if Instant::now() > deadline {
            return Ok(false);
        }
        let e = e?;
        let comps = normal(&e.path()?);
        let root = root.get_or_insert_with(|| comps.clone());
        let Some(rel) = comps.strip_prefix(root.as_slice()) else {
            continue;
        };
        let t = e.header().entry_type();
        let kind = if t.is_dir() {
            Kind::Dir
        } else if t.is_symlink() || t.is_hard_link() {
            Kind::Link
        } else if t.is_file() {
            Kind::File
        } else if t.is_pax_global_extensions()
            || t.is_pax_local_extensions()
            || t.is_gnu_longname()
            || t.is_gnu_longlink()
        {
            continue;
        } else {
            // Devices, fifos (/dev in a container): shown as plain entries.
            Kind::File
        };
        let item = Item {
            path: rel.to_vec(),
            kind,
            size: if kind == Kind::File { e.size() } else { 0 },
            mtime: e.header().mtime().unwrap_or(0) as i64,
        };
        if !visit(&item) {
            return Ok(true);
        }
    }
    Ok(true)
}

/// A blocking reader over the chunks of an async stream.
struct ChanRead {
    rx: tokio::sync::mpsc::Receiver<std::io::Result<bytes::Bytes>>,
    cur: bytes::Bytes,
}

impl Read for ChanRead {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        while self.cur.is_empty() {
            match self.rx.blocking_recv() {
                Some(Ok(b)) => self.cur = b,
                Some(Err(e)) => return Err(e),
                None => return Ok(0),
            }
        }
        let n = buf.len().min(self.cur.len());
        buf[..n].copy_from_slice(&self.cur[..n]);
        self.cur = self.cur.slice(n..);
        Ok(n)
    }
}

/// `walk_tar` over the archive Docker sends for `path` in `container` (name or id).
/// A missing path is an error that `not_found` recognizes.
pub async fn walk<F>(
    d: &Docker,
    container: &str,
    path: &str,
    limit: Duration,
    visit: F,
) -> anyhow::Result<bool>
where
    F: FnMut(&Item) -> bool + Send + 'static,
{
    let mut s = d.download_from_container(
        container,
        Some(DownloadFromContainerOptions {
            path: path.to_string(),
        }),
    );
    // The first chunk carries Docker's answer: a 404 stays a bollard error.
    let first = match s.next().await {
        Some(c) => c?,
        None => anyhow::bail!("archive vide"),
    };
    let (tx, rx) = tokio::sync::mpsc::channel(8);
    let feed = tokio::spawn(async move {
        if tx.send(Ok(first)).await.is_err() {
            return;
        }
        while let Some(c) = s.next().await {
            let c = c.map_err(std::io::Error::other);
            // The reader stopped: dropping the stream ends the download.
            if tx.send(c).await.is_err() {
                return;
            }
        }
    });
    let deadline = Instant::now() + limit;
    let work = tokio::task::spawn_blocking(move || {
        walk_tar(
            ChanRead {
                rx,
                cur: bytes::Bytes::new(),
            },
            deadline,
            visit,
        )
    });
    let r = tokio::time::timeout(limit + Duration::from_secs(5), work).await;
    feed.abort();
    match r {
        Ok(j) => j?,
        Err(_) => Ok(false),
    }
}

/// What `path` is, without reading a folder's content. None if it doesn't exist.
pub async fn stat(d: &Docker, container: &str, path: &str) -> anyhow::Result<Option<Item>> {
    let found = std::sync::Arc::new(std::sync::Mutex::new(None));
    let keep = found.clone();
    match walk(d, container, path, Duration::from_secs(10), move |i| {
        *keep.lock().unwrap() = Some(i.clone());
        false
    })
    .await
    {
        Ok(_) => Ok(found.lock().unwrap().take()),
        Err(e) if not_found(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

/// The folder (or file) at `path` and, for a folder, its direct entries, up to `depth`
/// levels down. `complete` is false when `limit` cut the listing short.
pub struct Listing {
    pub root: Item,
    pub entries: Vec<Item>,
    pub complete: bool,
}

pub async fn list(
    d: &Docker,
    container: &str,
    path: &str,
    depth: usize,
    max: usize,
    limit: Duration,
) -> anyhow::Result<Listing> {
    let acc = std::sync::Arc::new(std::sync::Mutex::new((
        None::<Item>,
        Vec::<Item>::new(),
        false,
    )));
    let keep = acc.clone();
    let complete = walk(d, container, path, limit, move |i| {
        let mut a = keep.lock().unwrap();
        if a.0.is_none() {
            let dir = i.kind == Kind::Dir;
            a.0 = Some(i.clone());
            return dir;
        }
        if (1..=depth).contains(&i.path.len()) {
            if a.1.len() >= max {
                a.2 = true;
                return false;
            }
            a.1.push(i.clone());
        }
        true
    })
    .await?;
    let (root, entries, capped) = std::mem::take(&mut *acc.lock().unwrap());
    let root = root.ok_or_else(|| anyhow::anyhow!("archive vide"))?;
    Ok(Listing {
        root,
        entries,
        complete: complete && !capped,
    })
}

/// A tar holding `content` at `name` (a file), or a folder when `content` is None.
pub fn tar_of(name: &str, content: Option<&[u8]>) -> anyhow::Result<Vec<u8>> {
    let mut tar = tar::Builder::new(Vec::new());
    let mut h = tar::Header::new_gnu();
    h.set_mtime(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
    );
    match content {
        Some(c) => {
            h.set_entry_type(tar::EntryType::Regular);
            h.set_size(c.len() as u64);
            h.set_mode(0o644);
            tar.append_data(&mut h, name, c)?;
        }
        None => {
            h.set_entry_type(tar::EntryType::Directory);
            h.set_size(0);
            h.set_mode(0o755);
            tar.append_data(&mut h, name, std::io::empty())?;
        }
    }
    Ok(tar.into_inner()?)
}

pub async fn upload(d: &Docker, container: &str, dir: &str, tar: Vec<u8>) -> anyhow::Result<()> {
    d.upload_to_container(
        container,
        Some(UploadToContainerOptions {
            path: dir.to_string(),
            ..Default::default()
        }),
        bollard::body_full(tar.into()),
    )
    .await?;
    Ok(())
}

/// Writes the file (content) or creates the folder (None) at the absolute `path`. When its
/// folder is missing, the tar goes to / with the whole path: Docker creates the missing
/// folders on the way.
pub async fn put(
    d: &Docker,
    container: &str,
    path: &str,
    content: Option<&[u8]>,
) -> anyhow::Result<()> {
    let (dir, name) = path
        .rsplit_once('/')
        .ok_or_else(|| anyhow::anyhow!("chemin invalide"))?;
    let dir = if dir.is_empty() { "/" } else { dir };
    anyhow::ensure!(!name.is_empty(), "chemin invalide");
    match upload(d, container, dir, tar_of(name, content)?).await {
        Err(e) if not_found(&e) => {
            upload(
                d,
                container,
                "/",
                tar_of(path.trim_start_matches('/'), content)?,
            )
            .await
        }
        r => r,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(root: &str) -> Vec<u8> {
        let mut b = tar::Builder::new(Vec::new());
        let mut add = |name: &str, data: Option<&[u8]>| {
            let mut h = tar::Header::new_gnu();
            h.set_mtime(1_700_000_000);
            match data {
                Some(d) => {
                    h.set_entry_type(tar::EntryType::Regular);
                    h.set_size(d.len() as u64);
                    h.set_mode(0o644);
                    b.append_data(&mut h, name, d).unwrap();
                }
                None => {
                    h.set_entry_type(tar::EntryType::Directory);
                    h.set_size(0);
                    h.set_mode(0o755);
                    b.append_data(&mut h, name, std::io::empty()).unwrap();
                }
            }
        };
        let p = |s: &str| {
            if root.is_empty() {
                s.to_string()
            } else {
                format!("{root}/{s}")
            }
        };
        add(if root.is_empty() { "./" } else { root }, None);
        add(&p("a.txt"), Some(b"hello"));
        add(&p("src"), None);
        add(&p("src/main.rs"), Some(b"fn main() {}"));
        let long = "x".repeat(150);
        add(&p(&format!("src/{long}.txt")), Some(b"long name"));
        add(&p("z"), None);
        b.into_inner().unwrap()
    }

    fn all(tar: &[u8]) -> Vec<Item> {
        let mut v = Vec::new();
        assert!(walk_tar(tar, Instant::now() + Duration::from_secs(5), |i| {
            v.push(i.clone());
            true
        })
        .unwrap());
        v
    }

    #[test]
    fn paths_are_relative_to_the_folder_asked_for() {
        let v = all(&sample("workspace"));
        assert_eq!(v[0].path, Vec::<String>::new());
        assert_eq!(v[0].kind, Kind::Dir);
        assert_eq!(v[1].path, ["a.txt"]);
        assert_eq!(
            (v[1].kind, v[1].size, v[1].mtime),
            (Kind::File, 5, 1_700_000_000)
        );
        assert_eq!(v[3].path, ["src", "main.rs"]);
        // GNU long names come back whole.
        assert_eq!(v[4].path[1].len(), 154);
        assert_eq!(v.len(), 6);
    }

    #[test]
    fn root_of_the_container() {
        // Docker names the entries "/", "/bin/"…: the root has no component.
        let v = all(&sample(""));
        assert_eq!(v[0].path, Vec::<String>::new());
        assert_eq!(v[1].path, ["a.txt"]);
    }

    #[test]
    fn a_file_alone() {
        let t = tar_of("notes.md", Some(b"# hi")).unwrap();
        let v = all(&t);
        assert_eq!(v.len(), 1);
        assert_eq!((v[0].kind, v[0].size, v[0].path.len()), (Kind::File, 4, 0));
    }

    #[test]
    fn stops_when_asked() {
        let mut n = 0;
        walk_tar(
            &sample("w")[..],
            Instant::now() + Duration::from_secs(5),
            |_| {
                n += 1;
                n < 2
            },
        )
        .unwrap();
        assert_eq!(n, 2);
    }

    #[test]
    fn deadline_cuts_short() {
        let past = Instant::now() - Duration::from_secs(1);
        assert!(!walk_tar(&sample("w")[..], past, |_| true).unwrap());
    }

    #[test]
    fn folder_tar() {
        let t = tar_of("workspace/new/dir", None).unwrap();
        let v = all(&t);
        assert_eq!(v[0].kind, Kind::Dir);
    }

    /// Needs a Docker daemon: `cargo test -- --ignored`. A distroless image (no sh, no
    /// mkdir) and alpine (sh, no bash), both kept running.
    #[tokio::test]
    #[ignore]
    async fn files_without_a_shell() {
        use crate::docker;
        use bollard::models::ContainerCreateBody;
        use bollard::query_parameters::{CreateContainerOptions, RemoveContainerOptions};
        let d = Docker::connect_with_local_defaults().unwrap();
        let run = |name: String, image: &'static str, cmd: Vec<&'static str>| {
            let d = d.clone();
            async move {
                let _ = d
                    .remove_container(
                        &name,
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
                while pull.next().await.is_some() {}
                let cfg = ContainerCreateBody {
                    image: Some(image.to_string()),
                    cmd: Some(cmd.iter().map(|s| s.to_string()).collect()),
                    ..Default::default()
                };
                d.create_container(
                    Some(CreateContainerOptions {
                        name: Some(name.to_string()),
                        ..Default::default()
                    }),
                    cfg,
                )
                .await
                .unwrap();
                d.start_container(&name, None).await.unwrap();
            }
        };
        let bare = format!("archtest-dl-{}", std::process::id());
        let alpine = format!("archtest-al-{}", std::process::id());
        let c = docker::container_name(&bare);
        run(
            c.clone(),
            "gcr.io/distroless/python3-debian12:latest",
            vec!["-c", "import time; time.sleep(600)"],
        )
        .await;
        run(
            docker::container_name(&alpine),
            "alpine:latest",
            vec!["sleep", "600"],
        )
        .await;

        // Write in folders that don't exist yet (no mkdir in the image), read back.
        docker::write_file(&d, &bare, "app/conf/a.toml", b"x = 1\n")
            .await
            .unwrap();
        assert_eq!(
            docker::read_file(&d, &bare, "/workspace/app/conf/a.toml")
                .await
                .unwrap(),
            b"x = 1\n"
        );
        docker::write_file(&d, &bare, "app/conf/a.toml", b"x = 2\n")
            .await
            .unwrap();
        assert_eq!(
            docker::read_file(&d, &bare, "app/conf/a.toml")
                .await
                .unwrap(),
            b"x = 2\n"
        );
        put(&d, &c, "/workspace/app/empty", None).await.unwrap();

        // No shell: a clear error, no terminal.
        let e = docker::exec(&d, &bare, "ls", None, Duration::from_secs(5))
            .await
            .unwrap_err();
        assert!(docker::no_shell(&e), "{e:#}");
        assert_eq!(docker::shell_of(&d, &c).await.unwrap(), None);
        // Alpine has sh but no bash: commands fall back to sh.
        let r = docker::exec(
            &d,
            &alpine,
            "echo $((40+2))",
            Some("/"),
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        assert_eq!(r.output.trim(), "42");
        assert_eq!(
            docker::shell_of(&d, &docker::container_name(&alpine))
                .await
                .unwrap(),
            Some("sh")
        );

        let l = list(&d, &c, "/workspace/app", 1, 100, Duration::from_secs(10))
            .await
            .unwrap();
        assert_eq!(l.root.kind, Kind::Dir);
        let mut names: Vec<_> = l
            .entries
            .iter()
            .map(|i| (i.path.join("/"), i.kind))
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                ("conf".to_string(), Kind::Dir),
                ("empty".to_string(), Kind::Dir)
            ]
        );
        let f = stat(&d, &c, "/workspace/app/conf/a.toml")
            .await
            .unwrap()
            .unwrap();
        assert_eq!((f.kind, f.size), (Kind::File, 6));
        assert!(stat(&d, &c, "/workspace/nope").await.unwrap().is_none());

        // The whole container, stopped at the first entry for a stat, listed for "/".
        assert_eq!(stat(&d, &c, "/").await.unwrap().unwrap().kind, Kind::Dir);
        let root = list(&d, &c, "/", 1, 1000, Duration::from_secs(30))
            .await
            .unwrap();
        assert!(root.complete);
        assert!(root
            .entries
            .iter()
            .any(|i| i.path == ["usr"] && i.kind == Kind::Dir));
        assert!(root.entries.iter().all(|i| i.path.len() == 1));

        for n in [c, docker::container_name(&alpine)] {
            let _ = d
                .remove_container(
                    &n,
                    Some(RemoveContainerOptions {
                        force: true,
                        ..Default::default()
                    }),
                )
                .await;
        }
    }
}
