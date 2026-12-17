//! Images built from a Git repository (a docker-compose.yml's `build:`). The build runs in a
//! short-lived container of the official `docker:cli` image (git and buildx inside) with the
//! server's Docker socket: it clones the repository, then `docker build`s the service's
//! folder into the server's images. Nothing is installed on the server, and the container is
//! removed afterwards. The recipe is kept on the project, so "Reconstruire" takes the
//! repository's latest commit.

use crate::AppState;
use anyhow::Context;
use bollard::models::ContainerCreateBody;
use bollard::models::HostConfig;
use bollard::query_parameters::{
    CreateContainerOptions, LogsOptions, RemoveContainerOptions, WaitContainerOptions,
};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The image the build runs in: Docker's CLI with git and buildx.
pub const BUILDER_IMAGE: &str = "docker:cli";

/// How to build a project's image.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BuildSpec {
    /// https URL of the Git repository.
    pub repo: String,
    /// Branch or tag; None = the repository's default branch.
    #[serde(default)]
    pub git_ref: Option<String>,
    /// Folder of the repository sent to the build ("" = its root).
    #[serde(default)]
    pub context: String,
    /// Dockerfile, relative to `context`; None = "Dockerfile".
    #[serde(default)]
    pub dockerfile: Option<String>,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub args: BTreeMap<String, String>,
}

/// The tag a project's image is built under (kept in `Project.image`).
pub fn tag(project: &str) -> String {
    format!("devhub-build/{project}:latest")
}

/// "https://host/repo.git#branch" → ("https://host/repo.git", Some("branch")).
/// Only https: the build container has no SSH key.
pub fn parse_repo(s: &str) -> Result<(String, Option<String>), String> {
    let s = s.trim();
    let (url, r) = match s.split_once('#') {
        Some((u, r)) => (u, Some(r.trim()).filter(|r| !r.is_empty())),
        None => (s, None),
    };
    if !url.starts_with("https://")
        || url.len() <= "https://".len()
        || url
            .chars()
            .any(|c| c.is_whitespace() || c == '\'' || c == '"')
    {
        return Err(format!(
            "dépôt Git invalide : « {s} » (une adresse https://…, avec #branche en option)"
        ));
    }
    if let Some(r) = r {
        valid_ref(r)?;
    }
    Ok((url.to_string(), r.map(String::from)))
}

fn valid_ref(r: &str) -> Result<(), String> {
    if r.starts_with('-')
        || r.contains("..")
        || !r
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "./_-".contains(c))
    {
        return Err(format!("branche invalide : « {r} »"));
    }
    Ok(())
}

/// A path inside the repository: "./api/" → "api", "." → "". None when it leaves it
/// ("../x", "/srv/app").
pub fn inner_path(p: &str) -> Option<String> {
    let p = p.trim();
    if p.starts_with('/') || p.starts_with('~') || p.starts_with('-') {
        return None;
    }
    let mut parts = Vec::new();
    for part in p.split('/') {
        match part {
            "" | "." => {}
            ".." => return None,
            x => parts.push(x),
        }
    }
    Some(parts.join("/"))
}

/// The build container's command. Every value is a separate argument of `sh -c`, never part
/// of the script: nothing in the compose file can run a command of its own.
pub fn helper_cmd(spec: &BuildSpec, tag: &str) -> Vec<String> {
    const SCRIPT: &str = r#"set -e
repo=$1 ref=$2 ctx=$3 df=$4 tag=$5 target=$6
shift 6
echo "Clonage de $repo"
git ${DEVHUB_GIT_AUTH:+-c "http.extraHeader=$DEVHUB_GIT_AUTH"} clone --quiet --depth 1 ${ref:+--branch "$ref"} -- "$repo" /src
cd "/src/$ctx"
git -C /src log -1 --format='Commit %h : %s'
exec docker build --progress=plain --label "devhub.commit=$(git -C /src rev-parse HEAD)" -t "$tag" ${df:+-f "$df"} ${target:+--target "$target"} "$@" ."#;
    let mut cmd = vec![
        "sh".to_string(),
        "-c".into(),
        SCRIPT.into(),
        "devhub-build".into(),
        spec.repo.clone(),
        spec.git_ref.clone().unwrap_or_default(),
        spec.context.clone(),
        spec.dockerfile.clone().unwrap_or_default(),
        tag.to_string(),
        spec.target.clone().unwrap_or_default(),
    ];
    for (k, v) in &spec.args {
        cmd.push("--build-arg".into());
        cmd.push(format!("{k}={v}"));
    }
    cmd
}

/// The build's last meaningful line, for the progress text: "#7 [3/5] RUN npm ci" → as is,
/// the step numbers of BuildKit's plain output and blank lines skipped.
pub fn step_line(line: &str) -> Option<String> {
    let l = line.trim();
    if l.is_empty() {
        return None;
    }
    let l = match l.strip_prefix('#') {
        Some(rest) => rest.split_once(' ').map(|(_, t)| t.trim()).unwrap_or(""),
        None => l,
    };
    // Timing lines ("0.512 added 120 packages") keep only their text.
    let l = match l.split_once(' ') {
        Some((t, rest)) if t.parse::<f64>().is_ok() => rest.trim(),
        _ => l,
    };
    if l.is_empty() || l == "DONE" || l.starts_with("DONE ") || l.starts_with("CACHED") {
        return None;
    }
    Some(l.chars().take(120).collect())
}

/// Builds `spec` into `tag`, reporting progress lines. On failure, the end of the build's output.
pub async fn run(
    st: &AppState,
    project: &str,
    spec: &BuildSpec,
    tag: &str,
    progress: impl Fn(String),
) -> anyhow::Result<()> {
    let d = &st.docker;
    if d.inspect_image(
        BUILDER_IMAGE,
        None::<bollard::query_parameters::InspectImageOptions>,
    )
    .await
    .is_err()
    {
        progress(format!("Téléchargement de {BUILDER_IMAGE}"));
        crate::docker::pull_with(d, BUILDER_IMAGE, |p| {
            progress(format!("Téléchargement de {BUILDER_IMAGE} · {p}"))
        })
        .await?;
    }
    // Project names have no dot: this one can't be a project's container.
    let name = format!("{}-build.{project}", crate::docker::prefix());
    let _ = d
        .remove_container(
            &name,
            Some(RemoveContainerOptions {
                force: true,
                ..Default::default()
            }),
        )
        .await;
    let socket = crate::updater::host_socket(st).await;
    let env: Vec<String> = crate::github::git_auth(&spec.repo)
        .map(|a| format!("DEVHUB_GIT_AUTH={a}"))
        .into_iter()
        .collect();
    let cfg = ContainerCreateBody {
        image: Some(BUILDER_IMAGE.to_string()),
        cmd: Some(helper_cmd(spec, tag)),
        env: Some(env),
        labels: Some(std::collections::HashMap::from([(
            "devhub.role".to_string(),
            "build".to_string(),
        )])),
        host_config: Some(HostConfig {
            binds: Some(vec![format!("{socket}:/var/run/docker.sock")]),
            ..Default::default()
        }),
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
    .context("conteneur de construction")?;
    let res = follow(st, &name, &progress).await;
    let _ = d
        .remove_container(
            &name,
            Some(RemoveContainerOptions {
                force: true,
                ..Default::default()
            }),
        )
        .await;
    res
}

/// The clone helper's script: the repository is an argument, never part of the script, and
/// comes after `--` (an address starting with "-" can't become an option of git).
const CLONE_SCRIPT: &str = r#"set -e
[ -n "$(ls -A /workspace)" ] && exit 0
git ${DEVHUB_GIT_AUTH:+-c "http.extraHeader=$DEVHUB_GIT_AUTH"} clone --quiet -- "$1" /workspace
if [ -n "$2" ]; then chown -R "$2" /workspace; fi"#;

pub fn clone_cmd(url: &str, owner: &str) -> Vec<String> {
    ["sh", "-c", CLONE_SCRIPT, "devhub-clone", url, owner]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

/// Clones `url` into the project's empty /workspace volume, from a short-lived container of
/// `docker:cli` (git inside). The GitHub account's token goes to that container only: the
/// project's own image, whatever it runs, never sees it. The files then belong to the user
/// the project's container runs as.
pub async fn clone_into(st: &AppState, p: &crate::db::Project, url: &str) -> anyhow::Result<()> {
    let owner = workspace_owner(st, p).await;
    in_workspace(st, p, "clone", clone_cmd(url, &owner), url, "git clone").await?;
    Ok(())
}

/// The script that brings a cloned /workspace to its branch's latest commit (`git pull
/// --ff-only`: local changes that conflict stop it, they are never thrown away), or back to
/// commit `$2` (a rollback), or only tells where it is, then prints the commit it is at.
/// Like the clone, its values are arguments, never part of the script.
const PULL_SCRIPT: &str = r#"set -e
cd /workspace
g() { git -c safe.directory=/workspace ${DEVHUB_GIT_AUTH:+-c "http.extraHeader=$DEVHUB_GIT_AUTH"} "$@"; }
case "$1" in
pull) g pull --quiet --ff-only ;;
reset) g reset --quiet --hard "$2" ;;
esac
if [ "$1" != show ] && [ -n "$3" ]; then chown -R "$3" /workspace; fi
echo "DEVHUB_COMMIT $(g rev-parse HEAD)""#;

/// What `pull_into` does to /workspace.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pull<'a> {
    /// The branch's latest commit.
    Latest,
    /// Back to this commit.
    Reset(&'a str),
    /// Nothing: only the commit it is at.
    Show,
}

pub fn pull_cmd(what: Pull, owner: &str) -> Vec<String> {
    let (mode, sha) = match what {
        Pull::Latest => ("pull", ""),
        Pull::Reset(s) => ("reset", s),
        Pull::Show => ("show", ""),
    };
    ["sh", "-c", PULL_SCRIPT, "devhub-pull", mode, sha, owner]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

/// Updates the project's cloned /workspace: returns the commit it is now at. The project's
/// container is not restarted here.
pub async fn pull_into(
    st: &AppState,
    p: &crate::db::Project,
    url: &str,
    what: Pull<'_>,
) -> anyhow::Result<String> {
    if let Pull::Reset(sha) = what {
        anyhow::ensure!(is_sha(sha), "commit invalide");
    }
    let owner = workspace_owner(st, p).await;
    let out = in_workspace(st, p, "pull", pull_cmd(what, &owner), url, "git pull").await?;
    out.lines()
        .filter_map(|l| l.trim().strip_prefix("DEVHUB_COMMIT "))
        .map(str::trim)
        .find(|s| is_sha(s))
        .map(String::from)
        .context("commit introuvable après git pull")
}

/// A full commit id (40 hex digits, or 64 for SHA-256 repositories).
pub fn is_sha(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// "uid:gid" of the user the project's container runs as ("" when unknown): the files git
/// writes belong to it.
async fn workspace_owner(st: &AppState, p: &crate::db::Project) -> String {
    let owner = match crate::docker::exec(
        &st.docker,
        &p.name,
        "echo \"$(id -u):$(id -g)\"",
        Some("/"),
        std::time::Duration::from_secs(10),
    )
    .await
    {
        Ok(r) if r.exit_code == 0 => r.output.trim().to_string(),
        _ => String::new(),
    };
    if owner
        .split(':')
        .all(|x| !x.is_empty() && x.chars().all(|c| c.is_ascii_digit()))
    {
        owner
    } else {
        String::new()
    }
}

/// Runs `cmd` in a short-lived `docker:cli` container with the project's /workspace volume
/// (and the GitHub token for `url`, when it has one): returns what it printed.
async fn in_workspace(
    st: &AppState,
    p: &crate::db::Project,
    role: &str,
    cmd: Vec<String>,
    url: &str,
    what: &str,
) -> anyhow::Result<String> {
    let d = &st.docker;
    if d.inspect_image(
        BUILDER_IMAGE,
        None::<bollard::query_parameters::InspectImageOptions>,
    )
    .await
    .is_err()
    {
        crate::docker::pull_with(d, BUILDER_IMAGE, |_| {}).await?;
    }
    let name = format!("{}-{role}.{}", crate::docker::prefix(), p.name);
    let _ = d
        .remove_container(
            &name,
            Some(RemoveContainerOptions {
                force: true,
                ..Default::default()
            }),
        )
        .await;
    let env: Vec<String> = crate::github::git_auth(url)
        .map(|a| format!("DEVHUB_GIT_AUTH={a}"))
        .into_iter()
        .collect();
    let mount = bollard::models::Mount {
        target: Some("/workspace".into()),
        source: Some(p.main_volume()),
        typ: Some(bollard::models::MountType::VOLUME),
        ..Default::default()
    };
    let cfg = ContainerCreateBody {
        image: Some(BUILDER_IMAGE.to_string()),
        entrypoint: Some(Vec::new()),
        cmd: Some(cmd),
        env: Some(env),
        labels: Some(std::collections::HashMap::from([(
            "devhub.role".to_string(),
            role.to_string(),
        )])),
        host_config: Some(HostConfig {
            mounts: Some(vec![mount]),
            ..Default::default()
        }),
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
    .with_context(|| format!("conteneur {what}"))?;
    let res = async {
        d.start_container(&name, None).await?;
        let code = match tokio::time::timeout(
            std::time::Duration::from_secs(600),
            d.wait_container(
                &name,
                Some(WaitContainerOptions {
                    condition: "not-running".to_string(),
                }),
            )
            .next(),
        )
        .await
        {
            Ok(Some(Ok(r))) => r.status_code,
            Ok(Some(Err(bollard::errors::Error::DockerContainerWaitError { code, .. }))) => code,
            Ok(Some(Err(e))) => return Err(e.into()),
            Ok(None) => -1,
            Err(_) => anyhow::bail!("{what} : plus de 10 minutes, arrêté"),
        };
        let mut out = String::new();
        let mut logs = d.logs(
            &name,
            Some(LogsOptions {
                stdout: true,
                stderr: true,
                tail: "15".into(),
                ..Default::default()
            }),
        );
        while let Some(Ok(chunk)) = logs.next().await {
            out.push_str(&chunk.to_string());
        }
        if code != 0 {
            anyhow::bail!("{what}: {}", out.trim());
        }
        Ok(out)
    }
    .await;
    let _ = d
        .remove_container(
            &name,
            Some(RemoveContainerOptions {
                force: true,
                ..Default::default()
            }),
        )
        .await;
    res
}

async fn follow(st: &AppState, name: &str, progress: &impl Fn(String)) -> anyhow::Result<()> {
    let d = &st.docker;
    d.start_container(name, None).await?;
    progress("Construction de l'image".into());
    let mut tail: std::collections::VecDeque<String> = Default::default();
    let mut logs = d.logs(
        name,
        Some(LogsOptions {
            follow: true,
            stdout: true,
            stderr: true,
            ..Default::default()
        }),
    );
    // A build that prints nothing for 30 minutes is stuck.
    while let Ok(Some(chunk)) =
        tokio::time::timeout(std::time::Duration::from_secs(1800), logs.next()).await
    {
        let Ok(chunk) = chunk else { break };
        for line in chunk.to_string().lines() {
            if let Some(l) = step_line(line) {
                progress(format!("Construction de l'image · {l}"));
            }
            if tail.len() == 15 {
                tail.pop_front();
            }
            tail.push_back(line.to_string());
        }
    }
    let code = match d
        .wait_container(
            name,
            Some(WaitContainerOptions {
                condition: "not-running".to_string(),
            }),
        )
        .next()
        .await
    {
        Some(Ok(r)) => r.status_code,
        // bollard reports a non-zero exit as an error carrying the code.
        Some(Err(bollard::errors::Error::DockerContainerWaitError { code, .. })) => code,
        Some(Err(e)) => return Err(e.into()),
        None => -1,
    };
    anyhow::ensure!(
        code == 0,
        "construction de l'image impossible :\n{}",
        tail.into_iter().collect::<Vec<_>>().join("\n")
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repositories_and_branches() {
        assert_eq!(
            parse_repo(" https://github.com/example/app ").unwrap(),
            ("https://github.com/example/app".into(), None)
        );
        assert_eq!(
            parse_repo("https://github.com/example/app.git#dev").unwrap(),
            (
                "https://github.com/example/app.git".into(),
                Some("dev".into())
            )
        );
        assert!(parse_repo("git@github.com:example/app.git").is_err());
        assert!(parse_repo("https://").is_err());
        assert!(parse_repo("https://github.com/example/app#--upload-pack=x").is_err());
    }

    #[test]
    fn paths_stay_in_the_repository() {
        assert_eq!(inner_path(".").as_deref(), Some(""));
        assert_eq!(inner_path("./api/").as_deref(), Some("api"));
        assert_eq!(inner_path("apps/web").as_deref(), Some("apps/web"));
        assert_eq!(inner_path("../other"), None);
        assert_eq!(inner_path("api/../../x"), None);
        assert_eq!(inner_path("/srv/app"), None);
    }

    #[test]
    fn values_are_arguments_not_script() {
        let spec = BuildSpec {
            repo: "https://example.com/a.git".into(),
            git_ref: Some("main".into()),
            context: "api".into(),
            dockerfile: Some("Dockerfile.prod".into()),
            target: None,
            args: BTreeMap::from([("NODE_ENV".into(), "production; rm -rf /".into())]),
        };
        let cmd = helper_cmd(&spec, &tag("shop-api"));
        assert_eq!(&cmd[..2], ["sh", "-c"]);
        assert!(!cmd[2].contains("example.com") && !cmd[2].contains("rm -rf"));
        assert_eq!(
            &cmd[4..10],
            [
                "https://example.com/a.git",
                "main",
                "api",
                "Dockerfile.prod",
                "devhub-build/shop-api:latest",
                ""
            ]
        );
        assert_eq!(&cmd[10..], ["--build-arg", "NODE_ENV=production; rm -rf /"]);
        assert_eq!(
            crate::web::images::reference(&tag("shop-api")).unwrap(),
            "devhub-build/shop-api:latest"
        );
    }

    #[test]
    fn the_clone_takes_the_address_as_an_argument() {
        let cmd = clone_cmd("--upload-pack=touch /tmp/x", "1000:1000");
        assert_eq!(&cmd[..2], ["sh", "-c"]);
        assert!(
            cmd[2].contains("clone --quiet -- \"$1\" /workspace")
                && !cmd[2].contains("upload-pack")
        );
        assert_eq!(
            &cmd[3..],
            ["devhub-clone", "--upload-pack=touch /tmp/x", "1000:1000"]
        );
    }

    #[test]
    fn progress_lines() {
        assert_eq!(
            step_line("#7 [3/5] RUN npm ci").as_deref(),
            Some("[3/5] RUN npm ci")
        );
        assert_eq!(
            step_line("#7 12.30 added 120 packages").as_deref(),
            Some("added 120 packages")
        );
        assert_eq!(step_line("#7 DONE 3.1s"), None);
        assert_eq!(step_line("#5 CACHED"), None);
        assert_eq!(step_line("   "), None);
        assert_eq!(
            step_line("Clonage de https://example.com/a.git").as_deref(),
            Some("Clonage de https://example.com/a.git")
        );
    }
}
