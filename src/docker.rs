//! Everything that touches the Docker daemon. Only the orchestrator holds the socket;
//! project containers never see it, unless the owner turns on "Accès à Docker du serveur".

use crate::db::Project;
use anyhow::Context;
use bollard::exec::{CreateExecOptions, StartExecResults};
use bollard::models::ContainerCreateBody;
use bollard::models::{
    HostConfig, Mount, MountType, PortBinding, RestartPolicy, RestartPolicyNameEnum,
};
use bollard::models::{NetworkConnectRequest, NetworkCreateRequest, NetworkDisconnectRequest};
use bollard::query_parameters::CreateImageOptions;
use bollard::query_parameters::{
    CreateContainerOptions, DownloadFromContainerOptions, InspectContainerOptions, LogsOptions,
    RemoveContainerOptions, StatsOptions, UploadToContainerOptions,
};
use bollard::Docker;
use futures_util::StreamExt;
use std::collections::HashMap;
use std::time::Duration;

pub const TEMPLATES: &[(&str, &str, &str)] = &[
    (
        "site",
        "python:3.12-bookworm",
        "Page web (modèle avec le nom du projet)",
    ),
    ("node", "node:22-bookworm", "Node.js 22 (npm, git)"),
    ("rust", "rust:1-bookworm", "Rust stable (cargo, git)"),
    ("python", "python:3.12-bookworm", "Python 3.12 (pip, git)"),
    ("go", "golang:1.23-bookworm", "Go 1.23 (git)"),
    (
        "base",
        "buildpack-deps:bookworm",
        "Debian + outils de build (git, curl)",
    ),
    (
        "minecraft",
        "itzg/minecraft-server",
        "Serveur Minecraft Java (Paper par défaut)",
    ),
    (
        "pocketmine",
        "ghcr.io/pmmp/pocketmine-mp",
        "Serveur Minecraft Bedrock (PocketMine-MP, UDP 19132)",
    ),
    (
        "postgres",
        "postgres:17-alpine",
        "Base de données PostgreSQL 17, joignable par les projets liés",
    ),
    (
        "redis",
        "redis:7-alpine",
        "Redis 7 (cache, files d'attente), joignable par les projets liés",
    ),
    (
        "mariadb",
        "mariadb:11",
        "Base de données MariaDB 11 (MySQL), joignable par les projets liés",
    ),
];

pub fn image_for(template: &str) -> Option<&'static str> {
    TEMPLATES.iter().find(|t| t.0 == template).map(|t| t.1)
}

/// Start of every container, network and volume name: "devhub", or DEVHUB_NAME_PREFIX for a
/// DevHub running inside a project with the server's Docker, so the two never share a name.
pub fn prefix() -> &'static str {
    static P: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    P.get_or_init(|| {
        std::env::var("DEVHUB_NAME_PREFIX")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "devhub".into())
    })
}

/// This DevHub runs inside another one's project: it leaves the server-wide chores to it.
pub fn nested() -> bool {
    prefix() != "devhub"
}

pub fn container_name(p: &str) -> String {
    format!("{}-{p}", prefix())
}
pub fn network_name(p: &str) -> String {
    format!("{}-net-{p}", prefix())
}
/// The private network of a project of several containers: each of its containers is on it,
/// under its own name and its short name ("api", "db"). Apart from the containers' own
/// networks: a container may be named like its project.
pub fn stack_network(stack: &str) -> String {
    format!("{}-stack-{stack}", prefix())
}
/// "devhub-vol-": the volumes this DevHub manages.
pub fn volume_prefix() -> &'static str {
    static P: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    P.get_or_init(|| format!("{}-vol-", prefix()))
}

pub fn volume_name(p: &str) -> String {
    format!("{}{p}", volume_prefix())
}

pub struct Limits {
    pub memory_bytes: i64,
    pub nano_cpus: i64,
    pub bind_ip: String,
    /// Name of the DevHub container itself, when it runs in Docker (enables proxying by container name).
    pub self_container: Option<String>,
    /// DevHub's address ("https://dev.example.com") and port range, to set up a DevHub run as a project.
    pub origin: String,
    pub port_range: (u16, u16),
    /// Web ports also published on the server (bind_ip). Off without a domain: Caddy listens
    /// on those port numbers itself and DevHub reaches projects by container name.
    pub publish_web: bool,
    /// DevHub on the server's network: it can't join project networks (see `Reach`).
    pub host_network: bool,
    /// DevHub listens on the host ports of private TCP/UDP ports itself (`portguard`):
    /// Docker doesn't publish them.
    pub guard: bool,
}

/// How DevHub reaches a project's ports.
#[derive(Clone, Copy, PartialEq)]
pub enum Reach {
    /// DevHub outside Docker: the ports published on the server.
    Published,
    /// DevHub in a container that joins each project's network: the container's name.
    Name,
    /// DevHub on the server's network (its usual setup, with Caddy inside): the container's
    /// address on its project network, which the server routes to.
    Address,
}

static ADDRESSES: std::sync::LazyLock<std::sync::Mutex<HashMap<String, std::net::IpAddr>>> =
    std::sync::LazyLock::new(Default::default);

/// A project container's address on its network. `fresh`: ask Docker again (it changes when
/// the container is recreated), else the last one seen.
pub async fn container_address(d: &Docker, project: &str, fresh: bool) -> Option<std::net::IpAddr> {
    if !fresh {
        if let Some(ip) = ADDRESSES.lock().unwrap().get(project) {
            return Some(*ip);
        }
    }
    let info = d
        .inspect_container(&container_name(project), None::<InspectContainerOptions>)
        .await
        .ok()?;
    let nets = info.network_settings?.networks?;
    let net = nets
        .get(&network_name(project))
        .or_else(|| nets.values().next())?;
    let ip: std::net::IpAddr = net.ip_address.as_deref()?.parse().ok()?;
    ADDRESSES.lock().unwrap().insert(project.to_string(), ip);
    Some(ip)
}

/// "host:port" where DevHub reaches a project's port.
pub async fn project_addr(
    d: &Docker,
    reach: Reach,
    project: &str,
    container_port: u16,
    host_port: u16,
    fresh: bool,
) -> String {
    match reach {
        Reach::Published => format!("127.0.0.1:{host_port}"),
        Reach::Name => format!("{}:{container_port}", container_name(project)),
        Reach::Address => match container_address(d, project, fresh).await {
            Some(ip) => std::net::SocketAddr::new(ip, container_port).to_string(),
            None => format!("127.0.0.1:{host_port}"),
        },
    }
}

const SOCKET: &str = "/var/run/docker.sock";

/// Where the server's Docker socket is: the source of DevHub's own socket mount.
async fn host_socket(d: &Docker, me: Option<&str>) -> String {
    let Some(me) = me else { return SOCKET.into() };
    let Ok(c) = d
        .inspect_container(me, None::<InspectContainerOptions>)
        .await
    else {
        return SOCKET.into();
    };
    c.mounts
        .unwrap_or_default()
        .into_iter()
        .find(|m| m.destination.as_deref() == Some(SOCKET))
        .and_then(|m| m.source)
        .unwrap_or_else(|| SOCKET.into())
}

/// DevHub's own image ("ghcr.io/tweastly/devhub:latest", "devhub").
pub fn is_devhub_image(image: &str) -> bool {
    let repo = image.split('@').next().unwrap_or(image);
    let repo = repo
        .rsplit_once(':')
        .filter(|(_, tag)| !tag.contains('/'))
        .map_or(repo, |x| x.0);
    repo.rsplit('/').next() == Some("devhub")
}

/// Settings for a DevHub run as a project with the server's Docker: its own address, data
/// in /workspace, its own names and ports, and proxying through its container's name.
fn nested_devhub_env(p: &Project, lim: &Limits) -> Vec<(&'static str, String)> {
    let (scheme, base) = lim
        .origin
        .split_once("://")
        .unwrap_or(("https", &lim.origin));
    let host = format!("{}.{base}", p.name);
    let (lo, hi) = lim.port_range;
    let span = hi.saturating_sub(lo).max(99);
    let lo2 = hi.saturating_add(1);
    // The passkey domain is a bare host name; the address keeps DevHub's port, if any.
    let domain = host.split(':').next().unwrap_or(&host).to_string();
    vec![
        ("DEVHUB_DOMAIN", domain),
        ("DEVHUB_ORIGIN", format!("{scheme}://{host}")),
        ("DEVHUB_DATA", "/workspace/devhub-data".into()),
        ("DEVHUB_NAME_PREFIX", format!("{}-in-{}", prefix(), p.name)),
        (
            "DEVHUB_PORT_RANGE",
            format!("{lo2}-{}", lo2.saturating_add(span)),
        ),
        ("DEVHUB_SELF_CONTAINER", container_name(&p.name)),
    ]
}

pub async fn pull(docker: &Docker, image: &str) -> anyhow::Result<()> {
    pull_with(docker, image, |_| {}).await
}

/// Without news from the registry for this long, a download is considered stuck.
const PULL_STALL: std::time::Duration = std::time::Duration::from_secs(300);

/// "repo" → "repo:latest". The Engine API pulls EVERY tag of an image named without one
/// (unlike `docker pull`): gigabytes for itzg/minecraft-server or pocketmine-mp.
pub fn with_tag(image: &str) -> String {
    let last = image.rsplit('/').next().unwrap_or(image);
    if image.contains('@') || last.contains(':') {
        image.to_string()
    } else {
        format!("{image}:latest")
    }
}

/// Untags the extra versions an untagged pull brought for the game templates (fixed since),
/// keeping `latest` and anything a container uses. Run once at startup.
pub async fn prune_template_tags(d: &Docker) {
    use bollard::query_parameters::{ListImagesOptions, RemoveImageOptions};
    let repos: Vec<String> = TEMPLATES
        .iter()
        .filter(|t| !t.1.rsplit('/').next().unwrap_or("").contains(':'))
        .map(|t| t.1.to_string())
        .collect();
    let used: Vec<String> = d
        .list_containers(Some(bollard::query_parameters::ListContainersOptions {
            all: true,
            ..Default::default()
        }))
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|c| c.image)
        .collect();
    for repo in repos {
        let filters = HashMap::from([("reference".to_string(), vec![repo.clone()])]);
        let Ok(images) = d
            .list_images(Some(ListImagesOptions {
                filters: Some(filters),
                ..Default::default()
            }))
            .await
        else {
            continue;
        };
        for tag in images.iter().flat_map(|i| i.repo_tags.iter()) {
            if tag.ends_with(":latest") || used.contains(tag) {
                continue;
            }
            if d.remove_image(
                tag,
                Some(RemoveImageOptions {
                    force: false,
                    noprune: false,
                    ..Default::default()
                }),
                None,
            )
            .await
            .is_ok()
            {
                tracing::info!("image inutile retirée : {tag}");
            }
        }
    }
}

/// Pulls `image`, reporting "7/12 couches · 312 Mo" style progress along the way.
/// Where a download stands: bytes received of the layers' total, and layers downloaded and
/// unpacked. Shown as "2/5 couches · 40 / 120 Mo", then "décompression 3/5 couches".
#[derive(Clone, Default)]
pub struct PullProgress {
    pub got: i64,
    pub total: i64,
    pub layers: usize,
    pub downloaded: usize,
    pub extracted: usize,
}

impl PullProgress {
    /// 0 to 1: the download counts for most of it, unpacking for the rest.
    pub fn fraction(&self) -> f64 {
        if self.layers == 0 {
            return 0.0;
        }
        let bytes = if self.total > 0 {
            self.got as f64 / self.total as f64
        } else {
            self.downloaded as f64 / self.layers as f64
        };
        (0.85 * bytes.min(1.0) + 0.15 * self.extracted as f64 / self.layers as f64).min(1.0)
    }
}

impl std::fmt::Display for PullProgress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mb = |b: i64| b / 1_048_576;
        if self.downloaded == self.layers {
            write!(
                f,
                "décompression {}/{} couches",
                self.extracted, self.layers
            )
        } else {
            write!(
                f,
                "{}/{} couches · {} / {} Mo",
                self.downloaded,
                self.layers,
                mb(self.got),
                mb(self.total)
            )
        }
    }
}

pub async fn pull_with(
    docker: &Docker,
    image: &str,
    progress: impl Fn(&PullProgress),
) -> anyhow::Result<()> {
    let tagged = with_tag(image);
    let image = tagged.as_str();
    // Private ghcr.io images: the GitHub account connected in "Mon profil".
    let mut s = docker.create_image(
        Some(CreateImageOptions {
            from_image: Some(image.to_string()),
            ..Default::default()
        }),
        None,
        crate::github::docker_auth(image),
    );
    // Layer id → (bytes downloaded, layer size, downloaded, extracted).
    let mut layers: HashMap<String, (i64, i64, bool, bool)> = HashMap::new();
    loop {
        let next = tokio::time::timeout(PULL_STALL, s.next())
            .await
            .map_err(|_| {
                anyhow::anyhow!(
                    "téléchargement de {image} bloqué depuis 5 min (réseau ou registre)"
                )
            })?;
        let Some(r) = next else { break };
        let info = r.map_err(|e| {
            // DockerStreamError's Display is just "Docker stream error": show the registry's message.
            let msg = match &e {
                bollard::errors::Error::DockerStreamError { error } => error.clone(),
                e => e.to_string(),
            };
            anyhow::anyhow!("téléchargement de {image} : {}", pull_error(&msg))
        })?;
        let (Some(id), Some(status)) = (info.id, info.status) else {
            continue;
        };
        if id == image || id.contains(':') {
            continue; // image-level lines, not layers
        }
        let l = layers.entry(id).or_insert((0, 0, false, false));
        let detail = info.progress_detail.unwrap_or_default();
        match status.as_str() {
            "Downloading" => {
                l.0 = detail.current.unwrap_or(l.0);
                l.1 = detail.total.unwrap_or(l.1).max(l.1);
            }
            "Download complete" | "Verifying Checksum" => l.2 = true,
            "Extracting" => {
                l.2 = true;
                l.1 = detail.total.unwrap_or(l.1).max(l.1);
            }
            "Pull complete" | "Already exists" => (l.2, l.3) = (true, true),
            _ => {}
        }
        progress(&PullProgress {
            got: layers
                .values()
                .map(|l| if l.2 { l.1.max(l.0) } else { l.0 })
                .sum(),
            total: layers.values().map(|l| l.1.max(l.0)).sum(),
            layers: layers.len(),
            downloaded: layers.values().filter(|l| l.2).count(),
            extracted: layers.values().filter(|l| l.3).count(),
        });
    }
    Ok(())
}

/// Turns the registry's most common refusals into something actionable.
fn pull_error(e: &str) -> String {
    if e.contains("toomanyrequests") || e.contains("rate limit") {
        "Docker Hub limite les téléchargements anonymes (trop de requêtes). Réessaie dans quelques heures, ou connecte le serveur à un compte Docker Hub (docker login).".into()
    } else if e.contains("no such host") || e.contains("lookup ") {
        format!("le serveur n'arrive pas à résoudre le registre (DNS). {e}")
    } else if e.contains("no space left") {
        "disque plein sur le serveur.".into()
    } else if (e.contains("unauthorized") || e.contains("denied"))
        && crate::github::cred().is_none()
    {
        format!("image privée ou introuvable. Pour une image ghcr.io privée, connecte GitHub dans Mon profil. {e}")
    } else if e.contains("not found")
        || e.contains("manifest unknown")
        || e.contains("denied")
        || e.contains("unauthorized")
    {
        format!("image introuvable ou privée. {e}")
    } else {
        e.to_string()
    }
}

/// (Re)creates the project container. The /workspace volume survives recreation.
pub async fn create(docker: &Docker, p: &Project, lim: &Limits) -> anyhow::Result<()> {
    let name = container_name(&p.name);
    let _ = docker
        .remove_container(
            &name,
            Some(RemoveContainerOptions {
                force: true,
                ..Default::default()
            }),
        )
        .await;

    let net = network_name(&p.name);
    ensure_network(docker, &net).await?;
    if let (Some(me), false) = (&lim.self_container, lim.host_network) {
        join_network(docker, &net, me).await;
    }
    if docker
        .inspect_image(
            &p.image,
            None::<bollard::query_parameters::InspectImageOptions>,
        )
        .await
        .is_err()
    {
        pull(docker, &p.image).await?;
    }

    let mut exposed = Vec::new();
    let mut bindings = HashMap::new();
    for m in &p.ports {
        let key = format!("{}/{}", m.container, m.proto());
        if !exposed.contains(&key) {
            exposed.push(key.clone());
        }
        // Public TCP/UDP ports (players) listen on every interface; HTTP ones stay behind the proxy.
        if !m.is_public() && !lim.publish_web {
            continue;
        }
        // A private TCP/UDP port: DevHub listens on its host port and lets through the
        // addresses opened (portguard), reaching the container by its address.
        if m.is_public() && m.listened() && lim.guard {
            continue;
        }
        let ip = if m.is_public() {
            "0.0.0.0".to_string()
        } else {
            lim.bind_ip.clone()
        };
        bindings.insert(
            key,
            Some(vec![PortBinding {
                host_ip: Some(ip),
                host_port: Some(m.host.to_string()),
            }]),
        );
    }
    // Its project's variables, then its own (which win on a same name).
    let all_env = p.effective_env();
    let mut env: Vec<String> = all_env.iter().map(|(k, v)| format!("{k}={v}")).collect();
    if p.template == "minecraft" && !all_env.contains_key("MEMORY") {
        // Java heap at ~75 % of the container limit, the rest for the JVM itself.
        env.push(format!(
            "MEMORY={}M",
            memory_bytes(p, lim) / 1_048_576 * 3 / 4
        ));
    }
    let mut mounts = vec![Mount {
        target: Some("/workspace".into()),
        source: Some(p.main_volume()),
        typ: Some(MountType::VOLUME),
        ..Default::default()
    }];
    let vol = |target: &str, source: String| Mount {
        target: Some(target.into()),
        source: Some(source),
        typ: Some(MountType::VOLUME),
        ..Default::default()
    };
    if p.is_game() {
        // Both images keep the world in /data: same volume, so the Files tab shows it.
        mounts.push(vol("/data", p.main_volume()));
    }
    if let Some(dir) = p.data_dir() {
        // A database keeps its files in its volume, seen in the Files tab under /workspace.
        mounts.push(vol(dir, p.main_volume()));
    }
    for m in &p.mounts {
        mounts.push(vol(&m.path, m.volume.clone()));
    }

    if p.docker_access {
        let sock = host_socket(docker, lim.self_container.as_deref()).await;
        mounts.push(Mount {
            target: Some(SOCKET.into()),
            source: Some(sock),
            typ: Some(MountType::BIND),
            ..Default::default()
        });
        if is_devhub_image(&p.image) {
            env.extend(
                nested_devhub_env(p, lim)
                    .into_iter()
                    .filter(|(k, _)| !all_env.contains_key(*k))
                    .map(|(k, v)| format!("{k}={v}")),
            );
        }
    }

    let labels = HashMap::from([("devhub.project".to_string(), p.name.clone())]);
    // On its own network, the project also answers to its bare name: a linked project
    // reaches "ma-base:5432".
    let aliases = std::iter::once(p.name.clone())
        .chain(p.alias.clone())
        .collect();
    let endpoint = bollard::models::EndpointSettings {
        aliases: Some(aliases),
        ..Default::default()
    };
    let networking = bollard::models::NetworkingConfig {
        endpoints_config: Some(HashMap::from([(net.clone(), endpoint)])),
    };

    let cfg = ContainerCreateBody {
        image: Some(p.image.clone()),
        hostname: Some(p.name.clone()),
        // Services keep the image's own command. Others run /workspace/start.sh in the
        // background if the project has one, then idle.
        cmd: if p.template == "pocketmine" {
            // The image's start command, with plugins kept in the world's volume (/data/plugins,
            // so the Files tab shows them), without IPv6 (project networks don't have it) and
            // without ANSI, whose title updates would flood the logs and the console's answers.
            // $POCKETMINE_ARGS still adds options.
            Some(vec![
                "sh".into(),
                "-c".into(),
                "cd /opt/pocketmine && exec php PocketMine-MP.phar --no-wizard --disable-ansi --data=/data --plugins=/data/plugins --enable-ipv6=off $POCKETMINE_ARGS".into(),
            ])
        } else if p.is_service() && !p.command.is_empty() {
            Some(p.command.clone())
        } else {
            (!p.is_service()).then(|| {
            vec![
                "sh".into(),
                "-c".into(),
                "[ -x /workspace/start.sh ] && (cd /workspace && ./start.sh > /tmp/start.log 2>&1 &); exec sleep infinity".into(),
            ]
        })
        },
        // A service imported with its compose `entrypoint` ([""] clears the image's, as in compose).
        entrypoint: (p.is_service() && p.template == "custom" && !p.entrypoint.is_empty())
            .then(|| p.entrypoint.clone()),
        working_dir: (!p.is_service()).then(|| "/workspace".into()),
        // Services read their console on stdin: DevHub sends commands by attaching to it
        // (Minecraft Java uses RCON instead).
        open_stdin: (p.is_service() && p.template != "minecraft").then_some(true),
        env: Some(env),
        labels: Some(labels),
        exposed_ports: Some(exposed),
        networking_config: Some(networking),
        host_config: Some(HostConfig {
            network_mode: Some(net.clone()),
            port_bindings: Some(bindings),
            memory: Some(memory_bytes(p, lim)),
            nano_cpus: Some(nano_cpus(p, lim)),
            pids_limit: Some(2048),
            init: Some(true),
            security_opt: Some(vec!["no-new-privileges".into()]),
            cap_drop: Some(vec![
                "NET_RAW".into(),
                "SYS_ADMIN".into(),
                "SYS_PTRACE".into(),
            ]),
            restart_policy: Some(RestartPolicy {
                name: Some(if p.autostart {
                    RestartPolicyNameEnum::UNLESS_STOPPED
                } else {
                    RestartPolicyNameEnum::NO
                }),
                ..Default::default()
            }),
            mounts: Some(mounts),
            ..Default::default()
        }),
        ..Default::default()
    };
    docker
        .create_container(
            Some(CreateContainerOptions {
                name: Some(name.clone().to_string()),
                ..Default::default()
            }),
            cfg,
        )
        .await?;
    for target in &p.links {
        if let Err(e) = link(docker, &p.name, target).await {
            tracing::warn!("{} : liaison à {target} impossible ({e:#})", p.name);
        }
    }
    if let Some(stack) = &p.stack {
        join_stack(docker, p, stack).await?;
    }
    for x in &p.networks {
        // A shared network deleted meanwhile is made again rather than left behind.
        let aliases = if lan_name(&x.network).is_some() {
            let _ = ensure_network(docker, &x.network).await;
            lan_aliases(p)
        } else {
            x.aliases.clone()
        };
        // A compose network removed since (`docker compose down`): nothing to reach there.
        if let Err(e) = join_named(docker, &name, &x.network, &aliases).await {
            tracing::warn!("{} : réseau {} non rejoint ({e:#})", p.name, x.network);
        }
    }
    docker.start_container(&name, None).await?;
    Ok(())
}

pub(crate) async fn ensure_network(docker: &Docker, net: &str) -> anyhow::Result<()> {
    if docker.inspect_network(net, None).await.is_err() {
        let created = docker
            .create_network(NetworkCreateRequest {
                name: net.to_string(),
                driver: Some("bridge".into()),
                ..Default::default()
            })
            .await;
        // Two builds of the same project can race here (e.g. a rebuild during the initial build).
        if let Err(e) = created {
            if docker.inspect_network(net, None).await.is_err() {
                return Err(e.into());
            }
        }
    }
    Ok(())
}

/// Puts `project`'s container on `target`'s network: it reaches `target` by its name, and
/// nothing else of the other projects. Works on a running container. The target's network
/// is made if the target has no container yet.
pub async fn link(docker: &Docker, project: &str, target: &str) -> anyhow::Result<()> {
    let net = network_name(target);
    ensure_network(docker, &net).await?;
    match docker
        .connect_network(
            &net,
            NetworkConnectRequest {
                container: container_name(project),
                ..Default::default()
            },
        )
        .await
    {
        // Already on it.
        Err(bollard::errors::Error::DockerResponseServerError {
            status_code: 403 | 409,
            ..
        }) => Ok(()),
        r => Ok(r?),
    }
}

/// Puts a container on its project's network (made if needed), under its name and its short
/// name: the other containers of the project reach it as "db", "api"… Works on a running
/// container; already on it is fine.
pub async fn join_stack(docker: &Docker, p: &Project, stack: &str) -> anyhow::Result<()> {
    let net = stack_network(stack);
    ensure_network(docker, &net).await?;
    let mut aliases = vec![p.name.clone()];
    if p.short_name() != p.name {
        aliases.push(p.short_name().to_string());
    }
    let endpoint = bollard::models::EndpointSettings {
        aliases: Some(aliases),
        ..Default::default()
    };
    let opts = NetworkConnectRequest {
        container: container_name(&p.name),
        endpoint_config: Some(endpoint),
    };
    match docker.connect_network(&net, opts).await {
        Err(bollard::errors::Error::DockerResponseServerError {
            status_code: 403 | 409,
            ..
        }) => Ok(()),
        r => Ok(r?),
    }
}

/// Puts `container` (a name or id) on `net`, an existing network, under `aliases`. Already on
/// it is fine.
pub async fn join_named(
    docker: &Docker,
    container: &str,
    net: &str,
    aliases: &[String],
) -> anyhow::Result<()> {
    let endpoint = bollard::models::EndpointSettings {
        aliases: Some(aliases.to_vec()),
        ..Default::default()
    };
    let opts = NetworkConnectRequest {
        container: container.to_string(),
        endpoint_config: Some(endpoint),
    };
    match docker.connect_network(net, opts).await {
        Err(bollard::errors::Error::DockerResponseServerError {
            status_code: 403 | 409,
            ..
        }) => Ok(()),
        r => Ok(r?),
    }
}

/// Takes `container` (a name or id) off `net`.
pub async fn leave_named(docker: &Docker, container: &str, net: &str) {
    let _ = docker
        .disconnect_network(
            net,
            NetworkDisconnectRequest {
                container: container.to_string(),
                force: Some(true),
            },
        )
        .await;
}

/// One of the networks this DevHub makes for its projects (`devhub-net-…`, `devhub-stack-…`,
/// and the shared ones made from the Réseau page, `devhub-lan-…`).
pub fn is_devhub_network(net: &str) -> bool {
    net.strip_prefix(prefix()).is_some_and(|r| {
        r.starts_with("-net-") || r.starts_with("-stack-") || r.starts_with("-lan-")
    })
}

/// A shared network made from the Réseau page: the projects chosen join it (`Project.networks`)
/// and reach each other there by their names.
pub fn lan_network(name: &str) -> String {
    format!("{}-lan-{name}", prefix())
}

/// The name given to a shared network ("devhub-lan-backend" → "backend").
pub fn lan_name(net: &str) -> Option<&str> {
    net.strip_prefix(prefix())?.strip_prefix("-lan-")
}

/// The names a project answers to on a shared network: its name, and its short name in its
/// project. Computed, so a renamed project answers to its new name.
pub fn lan_aliases(p: &Project) -> Vec<String> {
    let mut v = vec![p.name.clone()];
    if p.short_name() != p.name {
        v.push(p.short_name().to_string());
    }
    v
}

/// Removes a project's network, once the project is gone (its containers leave it first).
pub async fn remove_stack_network(d: &Docker, stack: &str) {
    let net = stack_network(stack);
    if let Ok(n) = d.inspect_network(&net, None).await {
        for (_, c) in n.containers.unwrap_or_default() {
            if let Some(name) = c.name {
                let _ = d
                    .disconnect_network(
                        &net,
                        NetworkDisconnectRequest {
                            container: name,
                            force: Some(true),
                        },
                    )
                    .await;
            }
        }
    }
    let _ = d.remove_network(&net).await;
}

/// Takes `project`'s container off `target`'s network.
pub async fn unlink(docker: &Docker, project: &str, target: &str) {
    let opts = NetworkDisconnectRequest {
        container: container_name(project),
        force: Some(true),
    };
    let _ = docker.disconnect_network(&network_name(target), opts).await;
}

fn memory_bytes(p: &Project, lim: &Limits) -> i64 {
    p.memory_mb
        .map(|mb| mb * 1024 * 1024)
        .unwrap_or(lim.memory_bytes)
}

fn nano_cpus(p: &Project, lim: &Limits) -> i64 {
    p.cpus.map(|c| (c * 1e9) as i64).unwrap_or(lim.nano_cpus)
}

/// Applies the project's limits to its running container, without a restart.
pub async fn update_limits(d: &Docker, p: &Project, lim: &Limits) -> anyhow::Result<()> {
    match set_limits(
        d,
        &container_name(&p.name),
        memory_bytes(p, lim),
        nano_cpus(p, lim),
    )
    .await
    {
        Ok(_) => Ok(()),
        // No container yet (still building): the limits apply when it's created.
        Err(bollard::errors::Error::DockerResponseServerError {
            status_code: 404, ..
        }) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Limits of DevHub's own container, applied live. None = no limit: Docker can't lift a
/// limit once set, so it's raised to the whole server instead.
pub async fn limit_container(
    d: &Docker,
    name: &str,
    memory_mb: Option<i64>,
    cpus: Option<f64>,
) -> anyhow::Result<()> {
    let (ncpu, mem_total) = host_resources(d).await;
    let mem = memory_mb.unwrap_or(mem_total).max(64) * 1024 * 1024;
    set_limits(d, name, mem, (cpus.unwrap_or(ncpu as f64) * 1e9) as i64).await?;
    Ok(())
}

/// Swap = RAM, as Docker does at creation. Always explicit: with cgroup v1, runc doesn't
/// write an "unlimited" (-1) swap, and the RAM then can't rise above the old swap limit.
async fn set_limits(
    d: &Docker,
    name: &str,
    memory: i64,
    nano_cpus: i64,
) -> Result<(), bollard::errors::Error> {
    let opts = bollard::models::ContainerUpdateBody {
        memory: Some(memory),
        memory_swap: Some(memory * 2),
        nano_cpus: Some(nano_cpus),
        ..Default::default()
    };
    d.update_container(name, opts).await.map(|_| ())
}

/// Server totals, as seen by Docker: (CPU count, RAM in MB).
pub async fn host_resources(d: &Docker) -> (i64, i64) {
    match d.info().await {
        Ok(i) => (i.ncpu.unwrap_or(1), i.mem_total.unwrap_or(0) / 1_048_576),
        Err(_) => (1, 0),
    }
}

pub async fn join_network(docker: &Docker, net: &str, me: &str) {
    // Errors when already connected; that's fine.
    let _ = docker
        .connect_network(
            net,
            NetworkConnectRequest {
                container: me.to_string(),
                ..Default::default()
            },
        )
        .await;
}

/// On startup, rejoin every project network (they are lost if DevHub's container is recreated).
pub async fn join_all(docker: &Docker, projects: &[Project], me: &str) {
    for p in projects {
        join_network(docker, &network_name(&p.name), me).await;
    }
}

pub async fn start(d: &Docker, p: &str) -> anyhow::Result<()> {
    d.start_container(&container_name(p), None).await?;
    Ok(())
}
pub async fn stop(d: &Docker, p: &str) -> anyhow::Result<()> {
    d.stop_container(&container_name(p), None).await?;
    Ok(())
}
pub async fn restart(d: &Docker, p: &str) -> anyhow::Result<()> {
    Ok(d.restart_container(&container_name(p), None).await?)
}

/// Removes the container and its network, and `volume` when given.
pub async fn destroy(d: &Docker, p: &str, volume: Option<&str>) -> anyhow::Result<()> {
    // A container that can't be removed (Docker unreachable…) keeps the project in DevHub:
    // otherwise it would keep running, and holding its ports, with nothing to manage it.
    match d
        .remove_container(
            &container_name(p),
            Some(RemoveContainerOptions {
                force: true,
                ..Default::default()
            }),
        )
        .await
    {
        Ok(())
        | Err(bollard::errors::Error::DockerResponseServerError {
            status_code: 404, ..
        }) => {}
        Err(e) => anyhow::bail!("conteneur impossible à supprimer : {e}"),
    }
    // Projects linked to it (and DevHub) are on its network: they leave it, so it can go.
    let net = network_name(p);
    if let Ok(n) = d.inspect_network(&net, None).await {
        for (_, c) in n.containers.unwrap_or_default() {
            if let Some(name) = c.name {
                let _ = d
                    .disconnect_network(
                        &net,
                        NetworkDisconnectRequest {
                            container: name,
                            force: Some(true),
                        },
                    )
                    .await;
            }
        }
    }
    let _ = d.remove_network(&net).await;
    if let Some(v) = volume {
        let _ = d
            .remove_volume(v, None::<bollard::query_parameters::RemoveVolumeOptions>)
            .await;
    }
    Ok(())
}

#[derive(Default, Clone)]
pub struct Status {
    pub state: String,
    pub cpu_pct: f64,
    pub mem_used: u64,
    pub mem_limit: u64,
}

/// State plus timing details from one inspect call.
#[derive(Default, Clone)]
pub struct Detail {
    pub state: String,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub exit_code: Option<i64>,
    /// Killed by the kernel for going over its memory limit.
    pub oom_killed: bool,
}

pub async fn detail(d: &Docker, p: &str) -> Detail {
    container_detail(d, &container_name(p)).await
}

/// Same, for any container by name or id.
pub async fn container_detail(d: &Docker, name: &str) -> Detail {
    let Ok(info) = d
        .inspect_container(name, None::<InspectContainerOptions>)
        .await
    else {
        return Detail {
            state: "absent".into(),
            ..Default::default()
        };
    };
    let s = info.state.unwrap_or_default();
    Detail {
        state: s
            .status
            .map(|x| x.to_string())
            .unwrap_or_else(|| "unknown".into()),
        started_at: s
            .started_at
            .as_deref()
            .and_then(crate::timefmt::parse_rfc3339),
        finished_at: s
            .finished_at
            .as_deref()
            .and_then(crate::timefmt::parse_rfc3339),
        exit_code: s.exit_code,
        oom_killed: s.oom_killed.unwrap_or(false),
    }
}

/// Is something listening on this container port? (Proxy-style check, 300 ms max.)
pub async fn port_open(
    d: &Docker,
    reach: Reach,
    project: &str,
    container_port: u16,
    host_port: u16,
) -> bool {
    let addr = project_addr(d, reach, project, container_port, host_port, true).await;
    matches!(
        tokio::time::timeout(
            Duration::from_millis(300),
            tokio::net::TcpStream::connect(addr)
        )
        .await,
        Ok(Ok(_))
    )
}

/// Minecraft Bedrock / PocketMine status from a RakNet "unconnected ping" (UDP).
pub struct BedrockStatus {
    pub motd: String,
    pub version: String,
    pub online: String,
    pub max: String,
}

pub async fn bedrock_ping(
    d: &Docker,
    reach: Reach,
    project: &str,
    container_port: u16,
    host_port: u16,
) -> Option<BedrockStatus> {
    const MAGIC: [u8; 16] = [
        0x00, 0xff, 0xff, 0x00, 0xfe, 0xfe, 0xfe, 0xfe, 0xfd, 0xfd, 0xfd, 0xfd, 0x12, 0x34, 0x56,
        0x78,
    ];
    let addr = project_addr(d, reach, project, container_port, host_port, true).await;
    let sock = tokio::net::UdpSocket::bind("0.0.0.0:0").await.ok()?;
    sock.connect(&addr).await.ok()?;
    let mut ping = vec![0x01];
    ping.extend_from_slice(&(crate::db::now() as u64).to_be_bytes());
    ping.extend_from_slice(&MAGIC);
    ping.extend_from_slice(&0x6465_7668_7562_0001u64.to_be_bytes());
    sock.send(&ping).await.ok()?;
    let mut buf = [0u8; 2048];
    let n = tokio::time::timeout(Duration::from_millis(800), sock.recv(&mut buf))
        .await
        .ok()?
        .ok()?;
    // Pong: 0x1c, time (8), server guid (8), magic (16), length (2), "MCPE;motd;protocol;version;online;max;…".
    if n < 35 || buf[0] != 0x1c {
        return None;
    }
    let len = u16::from_be_bytes([buf[33], buf[34]]) as usize;
    let s = String::from_utf8_lossy(buf.get(35..(35 + len).min(n))?).to_string();
    let f: Vec<&str> = s.split(';').collect();
    let get = |i: usize| f.get(i).map(|x| x.to_string()).unwrap_or_default();
    Some(BedrockStatus {
        motd: get(1),
        version: get(3),
        online: get(4),
        max: get(5),
    })
}

/// Writes one line on the main process's stdin (PocketMine's console). The container
/// must have been created with stdin open.
pub async fn console_write(d: &Docker, p: &str, line: &str) -> anyhow::Result<()> {
    use tokio::io::AsyncWriteExt;
    let opts = bollard::query_parameters::AttachContainerOptions {
        stdin: true,
        stream: true,
        ..Default::default()
    };
    let mut r = d.attach_container(&container_name(p), Some(opts)).await?;
    r.input.write_all(format!("{line}\n").as_bytes()).await?;
    r.input.flush().await?;
    Ok(())
}

/// Log lines written since `since` (unix seconds), without timestamps.
pub async fn logs_since(d: &Docker, p: &str, since: i64) -> String {
    let mut s = d.logs(
        &container_name(p),
        Some(LogsOptions {
            stdout: true,
            stderr: true,
            since: i32::try_from(since).unwrap_or(i32::MAX),
            ..Default::default()
        }),
    );
    let mut out = String::new();
    while let Some(Ok(l)) = s.next().await {
        out.push_str(&l.to_string());
    }
    out
}

/// Container state only (one fast inspect call, a few ms).
pub async fn state(d: &Docker, p: &str) -> String {
    match d
        .inspect_container(&container_name(p), None::<InspectContainerOptions>)
        .await
    {
        Ok(info) => info
            .state
            .and_then(|s| s.status)
            .map(|s| s.to_string())
            .unwrap_or_else(|| "unknown".into()),
        Err(_) => "absent".into(),
    }
}

/// Full status with CPU/memory (CPU since the previous read of the same container), so
/// only the background collector calls it.
pub async fn status(d: &Docker, p: &str) -> Status {
    container_status(d, &container_name(p)).await
}

/// Same, for any container by name (DevHub's own one, too).
pub async fn container_status(d: &Docker, name: &str) -> Status {
    let name = name.to_string();
    let Ok(info) = d
        .inspect_container(&name, None::<InspectContainerOptions>)
        .await
    else {
        return Status {
            state: "absent".into(),
            ..Default::default()
        };
    };
    let state = info
        .state
        .and_then(|s| s.status)
        .map(|s| s.to_string())
        .unwrap_or_else(|| "unknown".into());
    let mut st = Status {
        state: state.clone(),
        ..Default::default()
    };
    if state == "running" {
        // One read of the container's counters (`one_shot`): without it Docker waits for a
        // second sample and keeps polling the container's cgroup each second meanwhile.
        let mut s = d.stats(
            &name,
            Some(StatsOptions {
                stream: false,
                one_shot: true,
            }),
        );
        if let Some(Ok(x)) = s.next().await {
            let used = x
                .cpu_stats
                .and_then(|c| c.cpu_usage)
                .and_then(|u| u.total_usage)
                .unwrap_or(0);
            let id = info.id.unwrap_or(name);
            st.cpu_pct = cpu_since_last(&id, used, std::time::Instant::now()).unwrap_or(0.0);
            let mem = x.memory_stats.unwrap_or_default();
            st.mem_used = mem.usage.unwrap_or(0);
            st.mem_limit = mem.limit.unwrap_or(0);
        }
    }
    st
}

/// Last CPU counter read for each container (id → nanoseconds used, when).
static CPU_SEEN: std::sync::LazyLock<std::sync::Mutex<HashMap<String, (u64, std::time::Instant)>>> =
    std::sync::LazyLock::new(Default::default);

/// CPU used by a container since its previous read, in % of one core: its nanoseconds of
/// CPU over the nanoseconds elapsed. Never Docker's `system_cpu_usage`, which comes from
/// the idle counters of /proc/stat (see `host::usage`). None on the first read.
fn cpu_since_last(id: &str, used_ns: u64, now: std::time::Instant) -> Option<f64> {
    let mut seen = CPU_SEEN.lock().unwrap();
    let prev = seen.insert(id.to_string(), (used_ns, now));
    if seen.len() > 1000 {
        seen.retain(|_, (_, at)| now.duration_since(*at) < Duration::from_secs(600));
    }
    let (before, then) = prev?;
    cpu_pct(before, used_ns, now.duration_since(then))
}

fn cpu_pct(before_ns: u64, now_ns: u64, elapsed: Duration) -> Option<f64> {
    let used = now_ns.checked_sub(before_ns)? as f64;
    let elapsed = elapsed.as_nanos() as f64;
    (elapsed > 0.0).then(|| used / elapsed * 100.0)
}

pub async fn logs(d: &Docker, p: &str, tail: usize) -> String {
    container_logs(d, &container_name(p), tail).await
}

/// Same, for any container by name or id.
pub async fn container_logs(d: &Docker, name: &str, tail: usize) -> String {
    let mut s = d.logs(
        name,
        Some(LogsOptions {
            stdout: true,
            stderr: true,
            tail: tail.to_string(),
            timestamps: true,
            ..Default::default()
        }),
    );
    let mut out = String::new();
    while let Some(Ok(l)) = s.next().await {
        out.push_str(&l.to_string());
    }
    out
}

#[derive(Debug)]
pub struct ExecResult {
    pub exit_code: i64,
    pub output: String,
    pub timed_out: bool,
}

const MAX_OUTPUT: usize = 100_000;

/// The program asked for (a shell, mkdir…) is not in the image: distroless or scratch
/// images have neither bash nor sh. Docker says so in the exec's output (or its error).
#[derive(Debug)]
pub struct NotInImage(pub String);

impl std::fmt::Display for NotInImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if matches!(self.0.as_str(), "sh" | "bash") {
            write!(f, "{NO_SHELL}")
        } else {
            write!(f, "cette image n'a pas la commande {}", self.0)
        }
    }
}

impl std::error::Error for NotInImage {}

pub const NO_SHELL: &str = "cette image n'a pas de shell (ni sh ni bash, image distroless ou scratch) : les commandes ne peuvent pas s'y lancer";

/// Docker's answer when the program of an exec isn't in the container.
pub fn exec_not_found(text: &str) -> bool {
    text.contains("executable file not found")
}

/// The error says the image has no shell.
pub fn no_shell(e: &anyhow::Error) -> bool {
    e.downcast_ref::<NotInImage>()
        .is_some_and(|n| matches!(n.0.as_str(), "sh" | "bash"))
}

/// Runs `cmd` with bash (a login shell: nvm, conda… loaded), or sh when the image has no bash.
pub async fn exec(
    d: &Docker,
    p: &str,
    cmd: &str,
    workdir: Option<&str>,
    timeout: Duration,
) -> anyhow::Result<ExecResult> {
    exec_env(d, p, cmd, workdir, timeout, &[]).await
}

/// `exec` with extra environment variables (secrets stay out of the command line).
pub async fn exec_env(
    d: &Docker,
    p: &str,
    cmd: &str,
    workdir: Option<&str>,
    timeout: Duration,
    env: &[String],
) -> anyhow::Result<ExecResult> {
    let c = container_name(p);
    match exec_in(d, &c, vec!["bash", "-lc", cmd], workdir, timeout, env).await {
        Err(e) if e.downcast_ref::<NotInImage>().is_some() => {
            exec_in(d, &c, vec!["sh", "-c", cmd], workdir, timeout, env).await
        }
        r => r,
    }
}

/// Like `exec`, with plain `sh` instead of a bash login shell: no profile to load (nvm,
/// conda… can take a second), for DevHub's own quick commands (the Files tab).
pub async fn exec_sh(
    d: &Docker,
    p: &str,
    cmd: &str,
    workdir: Option<&str>,
    timeout: Duration,
) -> anyhow::Result<ExecResult> {
    exec_in(
        d,
        &container_name(p),
        vec!["sh", "-c", cmd],
        workdir,
        timeout,
        &[],
    )
    .await
}

/// The interactive shell `container` (name or id) has: "bash", else "sh"; None without one.
pub async fn shell_of(d: &Docker, container: &str) -> anyhow::Result<Option<&'static str>> {
    match exec_in(
        d,
        container,
        vec![
            "sh",
            "-c",
            "command -v bash >/dev/null 2>&1 && echo bash || echo sh",
        ],
        Some("/"),
        Duration::from_secs(5),
        &[],
    )
    .await
    {
        Ok(r) => Ok(Some(if r.output.trim() == "bash" {
            "bash"
        } else {
            "sh"
        })),
        Err(e) if no_shell(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Runs `argv` in `container` (name or id). A program missing from the image is a
/// `NotInImage` error, not an output.
pub async fn exec_in(
    d: &Docker,
    container: &str,
    argv: Vec<&str>,
    workdir: Option<&str>,
    timeout: Duration,
    env: &[String],
) -> anyhow::Result<ExecResult> {
    let missing = || anyhow::Error::new(NotInImage(argv[0].to_string()));
    let e = d
        .create_exec(
            container,
            CreateExecOptions {
                cmd: Some(argv.clone()),
                env: (!env.is_empty()).then(|| env.iter().map(String::as_str).collect()),
                working_dir: Some(workdir.unwrap_or("/workspace")),
                attach_stdout: Some(true),
                attach_stderr: Some(true),
                ..Default::default()
            },
        )
        .await?;
    let mut output = String::new();
    let mut timed_out = false;
    let started = match d.start_exec(&e.id, None).await {
        Err(err) if exec_not_found(&err.to_string()) => return Err(missing()),
        r => r?,
    };
    if let StartExecResults::Attached { output: mut s, .. } = started {
        let collect = async {
            while let Some(Ok(chunk)) = s.next().await {
                if output.len() < MAX_OUTPUT {
                    output.push_str(&chunk.to_string());
                }
            }
        };
        if tokio::time::timeout(timeout, collect).await.is_err() {
            timed_out = true;
        }
    }
    if output.len() > MAX_OUTPUT {
        output.truncate(MAX_OUTPUT);
        output.push_str("\n…[sortie tronquée]");
    }
    let exit_code = d.inspect_exec(&e.id).await?.exit_code.unwrap_or(-1);
    if exit_code != 0 && exec_not_found(&output) && output.contains(&format!("\"{}\"", argv[0])) {
        return Err(missing());
    }
    Ok(ExecResult {
        exit_code,
        output,
        timed_out,
    })
}

/// Through Docker's archive API: works on images without a shell. A missing folder is
/// created by the container's user (mkdir) when the image has mkdir, else by Docker.
pub async fn write_file(d: &Docker, p: &str, path: &str, content: &[u8]) -> anyhow::Result<()> {
    let path = absolute(path);
    let c = container_name(p);
    let (dir, file) = path.rsplit_once('/').context("bad path")?;
    let dir = if dir.is_empty() { "/" } else { dir };
    match crate::archive::upload(d, &c, dir, crate::archive::tar_of(file, Some(content))?).await {
        Err(e) if crate::archive::not_found(&e) => {
            let made = exec_in(
                d,
                &c,
                vec!["mkdir", "-p", "--", dir],
                Some("/"),
                Duration::from_secs(10),
                &[],
            )
            .await;
            if made.is_ok_and(|r| r.exit_code == 0) {
                crate::archive::upload(d, &c, dir, crate::archive::tar_of(file, Some(content))?)
                    .await
            } else {
                crate::archive::put(d, &c, &path, Some(content)).await
            }
        }
        r => r,
    }
}

pub async fn read_file(d: &Docker, p: &str, path: &str) -> anyhow::Result<Vec<u8>> {
    let mut s = d.download_from_container(
        &container_name(p),
        Some(DownloadFromContainerOptions {
            path: absolute(path),
        }),
    );
    let mut buf = Vec::new();
    while let Some(c) = s.next().await {
        buf.extend_from_slice(&c?);
    }
    let mut ar = tar::Archive::new(&buf[..]);
    let mut entry = ar.entries()?.next().context("empty archive")??;
    anyhow::ensure!(entry.header().entry_type().is_file(), "not a regular file");
    let mut out = Vec::new();
    std::io::Read::read_to_end(&mut entry, &mut out)?;
    Ok(out)
}

fn absolute(path: &str) -> String {
    if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/workspace/{path}")
    }
}

/// Folders the image asks to keep (its VOLUME lines), e.g. /var/lib/postgresql/data.
pub async fn image_volumes(d: &Docker, image: &str) -> Vec<String> {
    // Inspecting an image takes some 50 ms with the containerd image store, on each visit
    // of a project's Volumes tab: what it declares is kept a few minutes.
    type Seen = std::sync::Mutex<HashMap<String, (std::time::Instant, Vec<String>)>>;
    static SEEN: std::sync::OnceLock<Seen> = std::sync::OnceLock::new();
    const KEPT: Duration = Duration::from_secs(300);
    let seen = SEEN.get_or_init(Default::default);
    if let Some((at, v)) = seen.lock().unwrap().get(image) {
        if at.elapsed() < KEPT {
            return v.clone();
        }
    }
    let Ok(info) = d
        .inspect_image(
            &with_tag(image),
            None::<bollard::query_parameters::InspectImageOptions>,
        )
        .await
    else {
        // Not there (yet): asked again next time.
        return Vec::new();
    };
    let mut v: Vec<String> = info
        .config
        .and_then(|c| c.volumes)
        .map(|m| {
            m.into_iter()
                .map(|p| p.trim_end_matches('/').to_string())
                .filter(|p| !p.is_empty())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    seen.lock()
        .unwrap()
        .insert(image.to_string(), (std::time::Instant::now(), v.clone()));
    v
}

/// Saves what the container has at `path` (a tar, the folder itself at its root) to
/// `file`, before the folder becomes a kept one. Ok(false): nothing there to save.
pub async fn save_dir(
    d: &Docker,
    p: &str,
    path: &str,
    file: &std::path::Path,
) -> anyhow::Result<bool> {
    use tokio::io::AsyncWriteExt;
    let mut s = d.download_from_container(
        &container_name(p),
        Some(DownloadFromContainerOptions {
            path: path.to_string(),
        }),
    );
    let mut out = tokio::fs::File::create(file).await?;
    while let Some(c) = s.next().await {
        match c {
            Ok(b) => out.write_all(&b).await?,
            Err(bollard::errors::Error::DockerResponseServerError {
                status_code: 404, ..
            }) => {
                drop(out);
                let _ = tokio::fs::remove_file(file).await;
                return Ok(false);
            }
            Err(e) => return Err(e.into()),
        }
    }
    out.flush().await?;
    Ok(true)
}

/// Puts a folder saved by save_dir back, into `parent` (where its kept folder is now mounted).
pub async fn restore_dir(
    d: &Docker,
    p: &str,
    parent: &str,
    file: &std::path::Path,
) -> anyhow::Result<()> {
    use tokio::io::AsyncReadExt;
    let f = tokio::fs::File::open(file).await?;
    let chunks = futures_util::stream::unfold(f, |mut f| async move {
        let mut buf = vec![0u8; 1 << 20];
        match f.read(&mut buf).await {
            Ok(0) | Err(_) => None,
            Ok(n) => {
                buf.truncate(n);
                Some((bytes::Bytes::from(buf), f))
            }
        }
    });
    d.upload_to_container(
        &container_name(p),
        Some(UploadToContainerOptions {
            path: parent.to_string(),
            ..Default::default()
        }),
        bollard::body_stream(chunks),
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::is_devhub_image;

    #[test]
    fn devhub_images() {
        assert!(is_devhub_image("ghcr.io/tweastly/devhub:latest"));
        assert!(is_devhub_image("ghcr.io/tweastly/devhub@sha256:abc"));
        assert!(is_devhub_image("devhub"));
        assert!(is_devhub_image("localhost:5000/devhub"));
        assert!(!is_devhub_image("nginx:latest"));
        assert!(!is_devhub_image("ghcr.io/tweastly/devhub-site"));
    }
}

// ---------- The server's other containers ----------

/// A container of the server that is not one of this DevHub's projects: shown in the
/// projects list (administrators only), with start / stop / restart and its logs.
#[derive(Clone)]
pub struct Other {
    pub id: String,
    pub name: String,
    pub image: String,
    pub state: String,
    pub created: i64,
    /// Ports published on the server: (server port, container port, protocol).
    pub ports: Vec<(u16, u16, String)>,
    pub kind: OtherKind,
    /// The networks it is on.
    pub networks: Vec<String>,
    /// Its docker compose service, when compose made it.
    pub service: Option<String>,
}

#[derive(Clone, PartialEq)]
pub enum OtherKind {
    /// DevHub's own container: never stopped from here.
    DevHub,
    /// One of DevHub's short-lived helpers (update, move to a domain, image build, install).
    Helper(&'static str),
    /// A project of another DevHub (one run as a project here, with the server's Docker).
    Nested(String),
    /// Part of a docker compose project.
    Compose(String),
    /// Started some other way (docker run, another tool).
    Plain,
}

impl Other {
    /// May DevHub start, stop or restart it? Not itself, nor its helpers mid-task.
    pub fn controllable(&self) -> bool {
        matches!(
            self.kind,
            OtherKind::Nested(_) | OtherKind::Compose(_) | OtherKind::Plain
        )
    }
    /// May it join a project (« Suivre », « Reprendre »)? Never DevHub itself, its helpers,
    /// nor the projects of another DevHub (that one manages them).
    pub fn attachable(&self) -> bool {
        matches!(self.kind, OtherKind::Compose(_) | OtherKind::Plain)
    }
    /// Its name on a project's network: its compose service ("db"), else its own name.
    pub fn short_name(&self) -> &str {
        self.service
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.name)
    }
}

/// What a container of the server is, from its name, labels and image (see `OtherKind`).
pub fn other_kind(
    name: &str,
    labels: &HashMap<String, String>,
    image: &str,
    me: Option<&str>,
) -> OtherKind {
    if Some(name) == me {
        OtherKind::DevHub
    } else if name == crate::updater::UPDATER {
        OtherKind::Helper("mise à jour")
    } else if name == crate::updater::RECONFIGURE {
        OtherKind::Helper("passage sur un domaine")
    } else if labels.get("devhub.role").map(String::as_str) == Some("build") {
        OtherKind::Helper("construction")
    } else if labels.contains_key("devhub.role") {
        OtherKind::Helper("tâche")
    } else if let Some(p) = labels.get("devhub.project") {
        OtherKind::Nested(p.clone())
    } else if is_devhub_image(image) {
        // The installer, a copy of data, another DevHub panel: DevHub's own.
        OtherKind::Helper("tâche")
    } else if let Some(p) = labels.get("com.docker.compose.project") {
        OtherKind::Compose(p.clone())
    } else {
        OtherKind::Plain
    }
}

/// The server's containers as Docker listed them, shared. A listing is slow (100 ms and
/// more with the containerd image store, more with many containers), and it was asked for
/// by every page of the projects and the network, by every open page every 2 s (live
/// stats) and by the collector: one listing now serves them all, and a page doesn't wait
/// for the next one.
struct Listing {
    /// When this listing was asked for.
    at: std::time::Instant,
    generation: u64,
    list: std::sync::Arc<Vec<bollard::models::ContainerSummary>>,
}

static LISTING: std::sync::Mutex<Option<Listing>> = std::sync::Mutex::new(None);
/// Bumped by `forget_listing`: a listing asked for before is not used again.
static LISTING_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// A listing being made in the background.
static LISTING_BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Younger than this, a listing serves as it is (the live stats ask every 2 s).
const LISTING_FOR: Duration = Duration::from_millis(1500);
/// Younger than this, it still serves while the next one is made in the background.
const LISTING_STALE: Duration = Duration::from_secs(10);

/// After an action of the panel (any POST): the next page lists the containers again.
pub fn forget_listing() {
    LISTING_GENERATION.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}

/// Every container of the server (`all`): the shared listing when it is recent (`fresh`:
/// listed now). A listing older than LISTING_FOR still answers, and the next one is made
/// in the background; one from before the last action never does.
async fn listing(
    d: &Docker,
    fresh: bool,
) -> Option<std::sync::Arc<Vec<bollard::models::ContainerSummary>>> {
    use std::sync::atomic::Ordering;
    if !fresh {
        let generation = LISTING_GENERATION.load(Ordering::SeqCst);
        let kept = LISTING
            .lock()
            .unwrap()
            .as_ref()
            .filter(|l| l.generation == generation)
            .map(|l| (l.at.elapsed(), l.list.clone()));
        match kept {
            Some((age, list)) if age < LISTING_FOR => return Some(list),
            Some((age, list)) if age < LISTING_STALE => {
                if !LISTING_BUSY.swap(true, Ordering::SeqCst) {
                    let d = d.clone();
                    tokio::spawn(async move {
                        list_now(&d).await;
                        LISTING_BUSY.store(false, Ordering::SeqCst);
                    });
                }
                return Some(list);
            }
            _ => {}
        }
    }
    list_now(d).await
}

/// Lists the containers and keeps the listing (unless a newer one is already kept).
async fn list_now(d: &Docker) -> Option<std::sync::Arc<Vec<bollard::models::ContainerSummary>>> {
    let generation = LISTING_GENERATION.load(std::sync::atomic::Ordering::SeqCst);
    let at = std::time::Instant::now();
    let list = std::sync::Arc::new(
        d.list_containers(Some(bollard::query_parameters::ListContainersOptions {
            all: true,
            ..Default::default()
        }))
        .await
        .ok()?,
    );
    let mut held = LISTING.lock().unwrap();
    if held.as_ref().map_or(true, |h| {
        h.generation < generation || (h.generation == generation && h.at < at)
    }) {
        *held = Some(Listing {
            at,
            generation,
            list: list.clone(),
        });
    }
    Some(list)
}

/// Every container of the server except this DevHub's projects (`projects`: their names),
/// DevHub first, then by creation, newest first. `me`: DevHub's own container. From the
/// shared listing (`listing`: a few seconds old at most, never older than the last action
/// of the panel).
pub async fn others(d: &Docker, projects: &[String], me: Option<&str>) -> Vec<Other> {
    others_from(d, projects, me, false).await
}

/// Same, listed just now: before an action that removes or remakes containers.
pub async fn others_now(d: &Docker, projects: &[String], me: Option<&str>) -> Vec<Other> {
    others_from(d, projects, me, true).await
}

async fn others_from(d: &Docker, projects: &[String], me: Option<&str>, fresh: bool) -> Vec<Other> {
    let ours: std::collections::HashSet<String> =
        projects.iter().map(|p| container_name(p)).collect();
    let Some(list) = listing(d, fresh).await else {
        return Vec::new();
    };
    let mut out: Vec<Other> = list
        .iter()
        .cloned()
        .filter_map(|c| {
            let name = c.names?.first()?.trim_start_matches('/').to_string();
            if ours.contains(&name) {
                return None;
            }
            let labels = c.labels.unwrap_or_default();
            let image = c.image.unwrap_or_default();
            let kind = other_kind(&name, &labels, &image, me);
            let mut networks: Vec<String> = c
                .network_settings
                .and_then(|n| n.networks)
                .map(|n| n.into_keys().collect())
                .unwrap_or_default();
            networks.sort();
            let mut ports: Vec<(u16, u16, String)> = c
                .ports
                .unwrap_or_default()
                .into_iter()
                .filter_map(|p| {
                    Some((
                        p.public_port?,
                        p.private_port,
                        p.typ.map(|t| t.to_string()).unwrap_or_else(|| "tcp".into()),
                    ))
                })
                .collect();
            // Docker lists a port once per address family.
            ports.sort();
            ports.dedup();
            Some(Other {
                id: c.id.unwrap_or_default(),
                name,
                image,
                state: c
                    .state
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| "unknown".into()),
                created: c.created.unwrap_or(0),
                ports,
                kind,
                networks,
                service: labels.get("com.docker.compose.service").cloned(),
            })
        })
        .collect();
    out.sort_by_key(|o| (o.kind != OtherKind::DevHub, std::cmp::Reverse(o.created)));
    out
}

/// One of the server's other containers by name, if it isn't a project of this DevHub.
pub async fn other(d: &Docker, projects: &[String], me: Option<&str>, name: &str) -> Option<Other> {
    others(d, projects, me)
        .await
        .into_iter()
        .find(|o| o.name == name)
}

/// Key of another container in the live stats ("@name": project names can't hold "@").
pub fn other_key(name: &str) -> String {
    format!("@{name}")
}

/// What `docker system df -v` counts: the size of all images, and each volume with its size
/// (-1 when Docker doesn't know it).
#[derive(Debug, Default, PartialEq)]
pub struct DiskUsage {
    pub images_bytes: i64,
    pub volumes: Vec<(String, i64)>,
}

/// `/system/df`, asked directly on Docker's socket: its answer changed with API 1.52 (Docker 29),
/// and DevHub must read both (`disk_usage_of`).
pub async fn disk_usage() -> anyhow::Result<DiskUsage> {
    use hyper_util::rt::TokioIo;
    let socket = std::env::var("DOCKER_HOST")
        .ok()
        .and_then(|h| h.strip_prefix("unix://").map(str::to_string))
        .unwrap_or_else(|| "/var/run/docker.sock".into());
    let stream = tokio::net::UnixStream::connect(&socket).await?;
    let (mut sender, conn) =
        hyper::client::conn::http1::handshake::<_, axum::body::Body>(TokioIo::new(stream)).await?;
    tokio::spawn(conn);
    let req = axum::http::Request::get("/system/df?verbose=1")
        .header(axum::http::header::HOST, "docker")
        .body(axum::body::Body::empty())?;
    let resp = sender.send_request(req).await?;
    if !resp.status().is_success() {
        anyhow::bail!("Docker : {}", resp.status());
    }
    let body = axum::body::to_bytes(axum::body::Body::new(resp.into_body()), 64 << 20).await?;
    Ok(disk_usage_of(&serde_json::from_slice(&body)?))
}

/// Before API 1.52: `Images` and `Volumes` lists. Since: `ImageUsage` and `VolumeUsage`,
/// with their `Items` (asked with `verbose`).
fn disk_usage_of(v: &serde_json::Value) -> DiskUsage {
    let items = |new: &str, old: &str| -> Vec<serde_json::Value> {
        v[new]["Items"]
            .as_array()
            .or_else(|| v[old].as_array())
            .cloned()
            .unwrap_or_default()
    };
    let images_bytes = v["ImageUsage"]["TotalSize"].as_i64().unwrap_or_else(|| {
        items("ImageUsage", "Images")
            .iter()
            .filter_map(|i| i["Size"].as_i64())
            .sum()
    });
    let volumes = items("VolumeUsage", "Volumes")
        .iter()
        .filter_map(|i| {
            let name = i["Name"].as_str()?.to_string();
            Some((name, i["UsageData"]["Size"].as_i64().unwrap_or(-1)))
        })
        .collect();
    DiskUsage {
        images_bytes,
        volumes,
    }
}

#[cfg(test)]
mod disk_usage_tests {
    use super::*;

    #[test]
    fn reads_the_answer_before_api_1_52() {
        let v = serde_json::json!({
            "Images": [{"Size": 100}, {"Size": 50}],
            "Volumes": [
                {"Name": "devhub-vol-a", "UsageData": {"Size": 7, "RefCount": 1}},
                {"Name": "devhub-vol-b", "UsageData": {"Size": -1, "RefCount": 0}},
                {"Name": "devhub-vol-c"}
            ]
        });
        assert_eq!(
            disk_usage_of(&v),
            DiskUsage {
                images_bytes: 150,
                volumes: vec![
                    ("devhub-vol-a".into(), 7),
                    ("devhub-vol-b".into(), -1),
                    ("devhub-vol-c".into(), -1)
                ],
            }
        );
    }

    #[test]
    fn reads_the_answer_since_api_1_52() {
        let v = serde_json::json!({
            "ImageUsage": {"TotalSize": 900, "Items": [{"Size": 100}]},
            "VolumeUsage": {
                "TotalSize": 7,
                "Items": [{"Name": "devhub-vol-a", "UsageData": {"Size": 7, "RefCount": 1}}]
            }
        });
        assert_eq!(
            disk_usage_of(&v),
            DiskUsage {
                images_bytes: 900,
                volumes: vec![("devhub-vol-a".into(), 7)],
            }
        );
    }

    #[test]
    fn an_empty_answer_counts_nothing() {
        assert_eq!(disk_usage_of(&serde_json::json!({})), DiskUsage::default());
    }
}

#[cfg(test)]
mod cpu_tests {
    use super::*;

    #[test]
    fn container_cpu_is_share_of_one_core_over_the_clock() {
        // 2.5 s of CPU in 5 s = half a core.
        assert_eq!(
            cpu_pct(1_000_000_000, 3_500_000_000, Duration::from_secs(5)),
            Some(50.0)
        );
        // Two cores busy = 200 %.
        assert_eq!(
            cpu_pct(0, 10_000_000_000, Duration::from_secs(5)),
            Some(200.0)
        );
        // Restarted container (counter reset): no value.
        assert_eq!(cpu_pct(5, 1, Duration::from_secs(5)), None);
        assert_eq!(cpu_pct(0, 1, Duration::ZERO), None);
    }

    #[test]
    fn first_read_has_no_value_then_delta() {
        let t = std::time::Instant::now();
        assert_eq!(cpu_since_last("test-cpu-id", 0, t), None);
        let v = cpu_since_last("test-cpu-id", 1_000_000_000, t + Duration::from_secs(4)).unwrap();
        assert!((v - 25.0).abs() < 1e-9);
    }
}
