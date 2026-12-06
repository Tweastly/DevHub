//! Project operations shared by the web panel and the admin MCP server,
//! so both go through the same validation and audit trail.

use crate::{db, docker, random_token, AppState};
use std::collections::BTreeMap;
use std::time::Duration;

/// A background build: the step it is at, or why it failed.
#[derive(Clone)]
pub struct Build {
    pub step: String,
    pub error: Option<String>,
}

pub(crate) fn set_step(st: &AppState, name: &str, step: String) {
    st.builds
        .lock()
        .unwrap()
        .insert(name.to_string(), Build { step, error: None });
}

/// Builds the project's container in the background (pulling an image can take minutes),
/// keeping `st.builds` up to date so the panel can show progress, then the error or nothing.
pub fn spawn_build(st: &AppState, p: db::Project) {
    set_step(st, &p.name, "Préparation".into());
    let st = st.clone();
    tokio::spawn(async move {
        let res = build(&st, &p).await;
        let c = st.db.lock().unwrap();
        match res {
            Ok(()) => {
                st.builds.lock().unwrap().remove(&p.name);
                db::audit(&c, "system", "project.ready", &p.name);
            }
            Err(e) if e.is::<Gone>() => {
                st.builds.lock().unwrap().remove(&p.name);
            }
            Err(e) => {
                let msg = format!("{e:#}");
                st.builds.lock().unwrap().insert(
                    p.name.clone(),
                    Build {
                        step: String::new(),
                        error: Some(msg.clone()),
                    },
                );
                db::audit(&c, "system", "project.error", &format!("{}: {msg}", p.name));
            }
        }
    });
}

/// A build stopped because its project was deleted meanwhile.
#[derive(Debug)]
struct Gone;

impl std::fmt::Display for Gone {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("projet supprimé pendant sa construction")
    }
}

impl std::error::Error for Gone {}

/// What to show for a project without a container: "absent" while it builds,
/// "failed" when the build failed, "missing" when nothing is going on (e.g. DevHub restarted mid-build).
pub fn shown_state(st: &AppState, name: &str, state: &str) -> String {
    if state != "absent" {
        return state.to_string();
    }
    match st.builds.lock().unwrap().get(name) {
        Some(b) if b.error.is_some() => "failed".into(),
        Some(_) => "absent".into(),
        None => "missing".into(),
    }
}

/// Current build step or error text for a project, if any.
pub fn build_text(st: &AppState, name: &str) -> Option<String> {
    st.builds
        .lock()
        .unwrap()
        .get(name)
        .map(|b| b.error.clone().unwrap_or_else(|| b.step.clone()))
}

#[derive(Default)]
pub struct NewProject {
    pub name: String,
    /// A key of `docker::TEMPLATES`, or "custom" together with `image`.
    pub template: String,
    pub image: Option<String>,
    pub git_url: Option<String>,
    pub ports: Vec<PortSpec>,
    /// Run the image's own command (see db::Project::service).
    pub service: bool,
    /// Extra volumes, as typed in the form (see `parse_volumes`).
    pub volumes: String,
    /// Without a domain name: the port of the IP for its first web port (else the next free).
    pub web_port: Option<u16>,
    /// Projects to reach by their name (databases…); a database's connection URL is added to
    /// the variables (DATABASE_URL, REDIS_URL) unless already set.
    pub links: Vec<String>,
    /// Imported from a docker-compose.yml: its service name (also a name on its network),
    /// its command, and the other projects of the same import (linked before they exist).
    pub alias: Option<String>,
    pub command: Vec<String>,
    pub entrypoint: Vec<String>,
    pub batch: Vec<String>,
    /// Variables to start with (a docker-compose.yml's `environment`), over the defaults.
    pub env: BTreeMap<String, String>,
    /// Its image is built from a Git repository (docker-compose `build:`) instead of pulled.
    pub build: Option<crate::imagebuild::BuildSpec>,
    /// Added to this project of several containers (see `db::Stack`).
    pub stack: Option<String>,
    /// The name shown (« Le Fournil »); empty = `name`.
    pub title: String,
}

pub enum Change {
    Start,
    Stop,
    Restart,
    Rebuild,
    RotateToken,
    SetPublic(bool),
    Ports(Vec<PortSpec>),
    /// A TCP/UDP port (its `spec`, "25565/tcp") open to all, or only to the addresses opened
    /// from the access page (`portguard`); recreates the container.
    PortGuard {
        spec: String,
        on: bool,
    },
    Env(BTreeMap<String, String>),
    /// Extra volumes, as typed in the form (see `parse_volumes`).
    Volumes(String),
    /// New name: new container and subdomain, same data.
    Rename(String),
    /// The name shown (« Le Fournil »): nothing else changes.
    Title(String),
    Describe(String),
    /// Hue (0–359) of the project's colour (avatar, charts).
    Color(i64),
    /// Icon of a container of a project (`web::stack::CONTAINER_ICONS`); None = its role's.
    Icon(Option<String>),
    Autostart(bool),
    AutoDomain(bool),
    /// Mounts the server's Docker socket in the container (owner only); recreates it.
    DockerAccess(bool),
    Delete {
        keep_data: bool,
    },
    /// `port: None` = the project's first port.
    AddDomain {
        host: String,
        port: Option<u16>,
    },
    RemoveDomain(String),
    /// None = back to the server-wide default.
    Resources {
        memory_mb: Option<i64>,
        cpus: Option<f64>,
    },
    Pin(bool),
    /// Service (image's command) or dev container; recreates the container.
    Launch {
        service: bool,
    },
    /// Reach `target` by its name on its private network; `env`: add its connection URL
    /// (DATABASE_URL, REDIS_URL) to the variables.
    Link {
        target: String,
        env: bool,
    },
    Unlink(String),
}

impl Change {
    fn label(&self) -> &'static str {
        match self {
            Change::Start => "start",
            Change::Stop => "stop",
            Change::Restart => "restart",
            Change::Rebuild => "rebuild",
            Change::RotateToken => "rotate-token",
            Change::SetPublic(_) => "set-public",
            Change::Ports(_) => "ports",
            Change::PortGuard { .. } => "port-guard",
            Change::Env(_) => "env",
            Change::Volumes(_) => "volumes",
            Change::Rename(_) => "rename",
            Change::Title(_) => "title",
            Change::Describe(_) => "describe",
            Change::Color(_) => "color",
            Change::Icon(_) => "icon",
            Change::Autostart(_) => "autostart",
            Change::AutoDomain(_) => "auto-domain",
            Change::DockerAccess(_) => "docker-access",
            Change::Delete { .. } => "delete",
            Change::AddDomain { .. } => "domain-add",
            Change::RemoveDomain(_) => "domain-remove",
            Change::Resources { .. } => "resources",
            Change::Pin(_) => "pin",
            Change::Launch { .. } => "launch",
            Change::Link { .. } => "link",
            Change::Unlink(_) => "unlink",
        }
    }
}

type R<T> = Result<T, String>;

fn internal(e: anyhow::Error) -> String {
    format!("{e:#}")
}

/// A wanted container port: "3000" (HTTP via subdomains), "25565/tcp" (public TCP)
/// or "19132/udp" (public UDP).
#[derive(Clone, Copy, PartialEq)]
pub struct PortSpec {
    pub container: u16,
    pub tcp: bool,
    pub udp: bool,
}

impl PortSpec {
    pub fn http(container: u16) -> Self {
        PortSpec {
            container,
            tcp: false,
            udp: false,
        }
    }
    fn same(&self, m: &db::PortMap) -> bool {
        self.container == m.container && self.tcp == m.tcp && self.udp == m.udp
    }
}

pub fn parse_port(x: &str) -> R<PortSpec> {
    let x = x.trim().to_ascii_lowercase();
    let (num, tcp, udp) = match x.split_once('/') {
        Some((n, "tcp")) => (n, true, false),
        Some((n, "udp")) => (n, false, true),
        Some(_) => return Err(format!("port invalide : {x} (/tcp ou /udp)")),
        None => (x.as_str(), false, false),
    };
    let container = num
        .parse::<u16>()
        .ok()
        .filter(|p| *p > 0)
        .ok_or_else(|| format!("port invalide : {x}"))?;
    Ok(PortSpec {
        container,
        tcp,
        udp,
    })
}

pub fn parse_ports(s: &str) -> R<Vec<PortSpec>> {
    let v: Vec<PortSpec> = s
        .split([',', ' '])
        .filter(|x| !x.is_empty())
        .map(parse_port)
        .collect::<R<_>>()?;
    for (i, a) in v.iter().enumerate() {
        // The same number may be both TCP and UDP (19132/tcp + 19132/udp), not twice the same.
        if v[..i].iter().any(|b| {
            b.container == a.container && (b.udp == a.udp || !(a.tcp || a.udp) || !(b.tcp || b.udp))
        }) {
            return Err(format!("le port {} est indiqué deux fois", a.container));
        }
    }
    Ok(v)
}

/// Extra volumes from "path" or "volume:path" entries, separated by commas or new lines.
/// A bare path gets a volume of its own, devhub-vol-<project>.<last segment>; a named one
/// is an existing DevHub volume ("ancien-projet" or "devhub-vol-ancien-projet"), e.g. the
/// data of a deleted project. `reserved`: paths DevHub already mounts (/workspace…).
pub fn parse_volumes(s: &str, project: &str, reserved: &[&str]) -> R<Vec<db::VolumeMount>> {
    let mut out: Vec<db::VolumeMount> = Vec::new();
    for entry in s
        .split([',', '\n'])
        .map(str::trim)
        .filter(|x| !x.is_empty())
    {
        let (vol, path) = match entry.rsplit_once(':') {
            Some((v, p)) => (Some(v.trim()), p.trim()),
            None => (None, entry),
        };
        let path = path.trim_end_matches('/');
        let system = ["/proc", "/sys", "/dev"]
            .iter()
            .any(|s| path == *s || path.starts_with(&format!("{s}/")));
        if !path.starts_with('/')
            || path.len() > 200
            || path.contains(char::is_whitespace)
            || path.split('/').any(|x| x == "..")
            || system
        {
            return Err(format!(
                "chemin de volume invalide : « {entry} » (un chemin absolu, ex. /data)"
            ));
        }
        if reserved.contains(&path) || out.iter().any(|m| m.path == path) {
            return Err(format!("{path} est déjà monté"));
        }
        let volume = match vol.filter(|v| !v.is_empty()) {
            Some(v) => {
                let v = if v.starts_with(docker::volume_prefix()) {
                    v.to_string()
                } else {
                    docker::volume_name(v)
                };
                if !v
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
                {
                    return Err(format!("nom de volume invalide : {v}"));
                }
                v
            }
            None => {
                let last = path.rsplit('/').next().unwrap_or("");
                let slug: String = last
                    .to_ascii_lowercase()
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                    .collect();
                let slug = Some(slug.trim_matches('-').chars().take(32).collect::<String>())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "vol".into());
                let base = format!("{}.{slug}", docker::volume_name(project));
                (1..)
                    .map(|i| {
                        if i == 1 {
                            base.clone()
                        } else {
                            format!("{base}-{i}")
                        }
                    })
                    .find(|n| !out.iter().any(|m| &m.volume == n))
                    .unwrap()
            }
        };
        out.push(db::VolumeMount {
            volume,
            path: path.to_string(),
        });
    }
    Ok(out)
}

/// The form text of a project's volumes (the reverse of `parse_volumes`).
pub fn volumes_text(p: &db::Project) -> String {
    p.mounts
        .iter()
        .map(|m| format!("{}:{}", m.volume, m.path))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Paths DevHub mounts itself in a project's container.
pub fn reserved_paths(game: bool) -> &'static [&'static str] {
    if game {
        &["/workspace", "/data"]
    } else {
        &["/workspace"]
    }
}

/// `who` may mount these volumes in `project`: its own, those of projects it sees, and for
/// an administrator the orphan ones (of a deleted project). Another project's data never
/// reaches a profile that can't see that project.
pub fn volumes_allowed(st: &AppState, who: &db::Profile, project: &str, text: &str) -> R<()> {
    let p = load(st, project)?;
    let mounts = parse_volumes(text, project, reserved_paths(p.is_game()))?;
    let own = format!("{}.", docker::volume_name(project));
    let projects = db::list_projects(&st.db.lock().unwrap()).map_err(internal)?;
    for m in mounts
        .iter()
        .filter(|m| !m.volume.starts_with(&own) && m.volume != p.main_volume())
    {
        let owners: Vec<&db::Project> = projects
            .iter()
            .filter(|o| {
                o.main_volume() == m.volume || o.mounts.iter().any(|x| x.volume == m.volume)
            })
            .collect();
        let ok = if owners.is_empty() {
            who.admin
        } else {
            owners.iter().all(|o| who.sees(&o.name))
        };
        if !ok {
            return Err(format!("volume introuvable : {}", m.volume));
        }
    }
    Ok(())
}

/// Volumes named in `mounts` must exist (a bare path's new volume is created by Docker).
async fn check_volumes(st: &AppState, project: &str, mounts: &[db::VolumeMount]) -> R<()> {
    let own = format!("{}.", docker::volume_name(project));
    for m in mounts.iter().filter(|m| !m.volume.starts_with(&own)) {
        if st.docker.inspect_volume(&m.volume).await.is_err() {
            return Err(format!("volume introuvable : {}", m.volume));
        }
    }
    Ok(())
}

/// POSIX-style variable name: letters, digits and _, not starting with a digit.
pub fn valid_env_key(k: &str) -> bool {
    !k.is_empty()
        && k.len() <= 128
        && !k.starts_with(|c: char| c.is_ascii_digit())
        && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub fn parse_env(s: &str) -> BTreeMap<String, String> {
    s.lines()
        .filter_map(|l| l.trim().split_once('='))
        .filter(|(k, _)| !k.trim().is_empty() && !k.trim().starts_with('#'))
        .map(|(k, v)| (k.trim().to_string(), v.to_string()))
        .collect()
}

/// Without a domain name, a web project answers on a port of the IP: is `port` one it can
/// have (in the projects' range, held by no other project)?
pub fn web_port_free(st: &AppState, port: u16) -> R<()> {
    let (lo, hi) = st.cfg.port_range;
    if !(lo..=hi).contains(&port) {
        return Err(format!("port hors de la plage des projets : {lo}–{hi}"));
    }
    let projects = db::list_projects(&st.db.lock().unwrap()).map_err(internal)?;
    match projects
        .iter()
        .find(|p| p.ports.iter().any(|m| m.host == port))
    {
        Some(p) => Err(format!("port déjà pris par « {} »", p.name)),
        None => Ok(()),
    }
}

/// Keeps existing host ports for unchanged ports, allocates the rest. A public TCP port
/// gets the same host port as inside the container when it's free (25565 → 25565),
/// otherwise the next free one (a second Minecraft server lands on 25566).
fn map_ports(
    st: &AppState,
    existing: &[db::PortMap],
    wanted: &[PortSpec],
) -> anyhow::Result<Vec<db::PortMap>> {
    let c = st.db.lock().unwrap();
    let mut out: Vec<db::PortMap> = Vec::new();
    for w in wanted {
        if let Some(m) = existing.iter().find(|m| w.same(m)) {
            out.push(m.clone());
            continue;
        }
        let mut taken: Vec<u16> = out.iter().map(|m| m.host).collect();
        // Ports this project currently holds are about to be released: reuse is fine.
        taken.retain(|h| {
            !existing
                .iter()
                .any(|m| m.host == *h && !wanted.iter().any(|w| w.same(m)))
        });
        let host = if w.tcp || w.udp {
            // The same number in the other protocol is free (Bedrock: TCP and UDP 19132).
            let mut taken: Vec<u16> = out
                .iter()
                .filter(|m| m.udp == w.udp)
                .map(|m| m.host)
                .filter(|h| {
                    !existing.iter().any(|m| {
                        m.host == *h && m.udp == w.udp && !wanted.iter().any(|w| w.same(m))
                    })
                })
                .collect();
            taken.extend(kept_from_projects(w, crate::portguard::gate_udp_port()));
            db::allocate_public_port(&c, w.container, w.udp, &taken, existing)?
        } else {
            db::allocate_port(&c, st.cfg.port_range, &taken)?
        };
        out.push(db::PortMap {
            container: w.container,
            host,
            tcp: w.tcp,
            udp: w.udp,
            ..Default::default()
        });
    }
    Ok(out)
}

/// Host ports a new public port never gets: the Bedrock gate's UDP port belongs to DevHub
/// itself (it listens there on the server's network), so a project asking for it is given
/// the next free one instead of stealing it from the gate.
fn kept_from_projects(w: &PortSpec, gate_udp: u16) -> Vec<u16> {
    if w.udp {
        vec![gate_udp]
    } else {
        Vec::new()
    }
}

pub fn load(st: &AppState, name: &str) -> R<db::Project> {
    db::get_project(&st.db.lock().unwrap(), name)
        .map_err(internal)?
        .ok_or_else(|| format!("projet introuvable : {name}"))
}

/// Validates and records the project, then builds its container in the background
/// (pulling an image can take minutes).
/// a-z, 0-9 and dashes, 32 characters at most: the name is also the subdomain.
pub fn valid_name(name: &str) -> R<()> {
    if name.is_empty()
        || name.len() > 32
        || !name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err("nom invalide (a-z, 0-9, -, 32 caractères max)".into());
    }
    // Taken by the pages /projects/new and /projects/bulk.
    if matches!(name, "new" | "bulk" | "port-check" | "import") {
        return Err(format!("« {name} » est réservé, choisis un autre nom"));
    }
    Ok(())
}

/// "Le Fournil été" → "le-fournil-ete": a-z, 0-9 and single dashes, accents dropped, `max`
/// characters at most, never starting or ending with a dash.
pub fn slug(s: &str, max: usize) -> String {
    let mut out = String::new();
    for c in s.chars().flat_map(char::to_lowercase) {
        let folded = match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' => "a",
            'ç' | 'ć' | 'č' => "c",
            'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ę' | 'ě' => "e",
            'ì' | 'í' | 'î' | 'ï' | 'ī' => "i",
            'ñ' | 'ń' | 'ň' => "n",
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' => "o",
            'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' => "u",
            'ý' | 'ÿ' => "y",
            'ß' => "ss",
            'æ' => "ae",
            'œ' => "oe",
            'š' | 'ś' => "s",
            'ž' | 'ź' | 'ż' => "z",
            'ł' => "l",
            'ř' => "r",
            'ď' => "d",
            'ť' => "t",
            c if c.is_ascii_lowercase() || c.is_ascii_digit() => {
                out.push(c);
                continue;
            }
            _ => "-",
        };
        for f in folded.chars() {
            if !(f == '-' && (out.is_empty() || out.ends_with('-'))) {
                out.push(f);
            }
        }
    }
    let out: String = out.chars().take(max).collect();
    out.trim_matches('-').to_string()
}

/// A free name (« Le Fournil ») and the identifier made from it: its slug, else `fallback`
/// (a name of emoji or of another alphabet), with "-2", "-3"… while `taken` says it is used.
/// The identifier fits in `max` characters. The name itself is trimmed, 60 characters at most.
pub fn ident_for(
    input: &str,
    fallback: &str,
    max: usize,
    taken: impl Fn(&str) -> bool,
) -> R<(String, String)> {
    let title: String = input.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        return Err("choisis un nom".into());
    }
    if title.chars().count() > 60 {
        return Err("nom trop long (60 caractères max)".into());
    }
    // Already an identifier ("my--app"): kept as it is.
    let plain = title.len() <= max
        && !title.starts_with('-')
        && !title.ends_with('-')
        && title
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    let mut base = if plain {
        title.clone()
    } else {
        slug(&title, max)
    };
    if base.is_empty() {
        base = slug(fallback, max);
    }
    for n in 1..1000 {
        let id = if n == 1 {
            base.clone()
        } else {
            let suffix = format!("-{n}");
            let head: String = base
                .chars()
                .take(max.saturating_sub(suffix.len()))
                .collect();
            format!("{}{suffix}", head.trim_end_matches('-'))
        };
        if !taken(&id) {
            return Ok((id, title));
        }
    }
    Err("aucun identifiant libre pour ce nom".into())
}

/// The identifier of a new project (or project of several containers) named `input`: free
/// among the projects and their containers, not a reserved word.
pub fn project_ident(st: &AppState, input: &str) -> R<(String, String)> {
    let c = st.db.lock().unwrap();
    ident_for(input, "projet", 32, |id| {
        valid_name(id).is_err() || db::name_in_use(&c, id).is_some()
    })
}

/// The name to keep for a project named `title` with identifier `id`: nothing when the
/// name is the identifier itself (it is shown anyway).
pub fn title_for(id: &str, title: &str) -> String {
    if title == id {
        String::new()
    } else {
        title.to_string()
    }
}

/// Is `name` free for a new container (or one renamed)? Containers and projects of several
/// containers share the addresses `<name>.<domain>`. `stack`: the project the container is
/// in, whose name it may share (a project made from a container keeps that container's name).
pub fn name_free(st: &AppState, name: &str, stack: Option<&str>) -> R<()> {
    match db::name_in_use(&st.db.lock().unwrap(), name) {
        Some("container") => Err(format!("le projet {name} existe déjà")),
        Some(_) if stack != Some(name) => Err(format!(
            "le projet {name} existe déjà (projet de plusieurs conteneurs)"
        )),
        _ => Ok(()),
    }
}

/// Links asked for: existing projects, other than itself, each once.
fn check_links(st: &AppState, name: &str, wanted: &[String]) -> R<Vec<String>> {
    check_links_in(st, name, wanted, &[])
}

/// Same, `batch` being projects created right after (a docker-compose.yml import).
fn check_links_in(
    st: &AppState,
    name: &str,
    wanted: &[String],
    batch: &[String],
) -> R<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for t in wanted.iter().map(|t| t.trim()).filter(|t| !t.is_empty()) {
        if t == name {
            return Err("un projet ne peut pas se lier à lui-même".into());
        }
        if !batch.iter().any(|b| b == t)
            && db::get_project(&st.db.lock().unwrap(), t)
                .map_err(internal)?
                .is_none()
        {
            return Err(format!("projet introuvable : {t}"));
        }
        if !out.iter().any(|o| o == t) {
            out.push(t.to_string());
        }
    }
    Ok(out)
}

pub async fn create(st: &AppState, np: NewProject, actor: &str) -> R<db::Project> {
    create_with(st, np, Extras::default(), actor).await
}

/// What a new container may get besides `NewProject`, set before its first start.
#[derive(Default)]
pub struct Extras {
    /// Its own limits (None = the server-wide defaults).
    pub memory_mb: Option<i64>,
    pub cpus: Option<f64>,
    /// No automatic address: only the containers of its project reach it (or a path).
    pub no_domain: bool,
}

/// `create`, with limits of its own or without an automatic address.
pub async fn create_with(st: &AppState, np: NewProject, x: Extras, actor: &str) -> R<db::Project> {
    let name = np.name.trim().to_string();
    valid_name(&name)?;
    name_free(st, &name, None)?;
    if x.memory_mb.is_some() || x.cpus.is_some() {
        let (ncpu, mem_total) = docker::host_resources(&st.docker).await;
        if let Some(mb) = x.memory_mb {
            if mb < 64 || (mem_total > 0 && mb > mem_total) {
                return Err(format!("RAM invalide : entre 64 et {mem_total} Mo"));
            }
        }
        if let Some(c) = x.cpus {
            if !(0.1..=ncpu as f64).contains(&c) {
                return Err(format!("CPU invalide : entre 0.1 et {ncpu}"));
            }
        }
    }
    if let Some(s) = &np.stack {
        if db::get_stack(&st.db.lock().unwrap(), s).is_none() {
            return Err(format!("projet introuvable : {s}"));
        }
        crate::stacks::check_caps(st, s, &name, x.memory_mb, x.cpus)?;
    }
    let image = if np.build.is_some() {
        crate::imagebuild::tag(&name)
    } else if np.template == "custom" {
        let typed = np
            .image
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or("image requise")?;
        crate::web::images::reference(&typed)?
    } else {
        docker::image_for(&np.template)
            .ok_or_else(|| format!("modèle inconnu : {}", np.template))?
            .to_string()
    };
    let git_url = np
        .git_url
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(u) = &git_url {
        if !(u.starts_with("https://") || u.starts_with("git@")) {
            return Err("URL git invalide".into());
        }
    }
    let mut wanted = np.ports;
    // Game servers and databases don't serve the web: a bare "19132" / "25565" / "5432"
    // means their own protocol, open to the Internet.
    for w in wanted.iter_mut().filter(|w| !w.tcp && !w.udp) {
        match np.template.as_str() {
            "pocketmine" => w.udp = true,
            "minecraft" | "postgres" | "redis" | "mariadb" => w.tcp = true,
            _ => {}
        }
    }
    if np.template == "site" && wanted.is_empty() {
        wanted.push(PortSpec::http(8000));
    }
    if np.template == "minecraft" && wanted.is_empty() {
        wanted.push(PortSpec {
            container: 25565,
            tcp: true,
            udp: false,
        });
    }
    if np.template == "pocketmine" && wanted.is_empty() {
        wanted.push(PortSpec {
            container: 19132,
            tcp: false,
            udp: true,
        });
    }
    let mut env = BTreeMap::new();
    if np.template == "minecraft" {
        // Sensible defaults, all editable in Paramètres → Variables.
        for (k, v) in [
            ("EULA", "TRUE"),
            ("TYPE", "PAPER"),
            ("VERSION", "LATEST"),
            ("DIFFICULTY", "normal"),
            ("MAX_PLAYERS", "20"),
        ] {
            env.insert(k.to_string(), v.to_string());
        }
        env.insert("MOTD".into(), format!("{name} · hébergé avec DevHub"));
    }
    // Databases start with a generated password, shown in their Aperçu tab. Letters and
    // digits only: it goes into a URL as it is.
    match np.template.as_str() {
        "postgres" => {
            env.insert(
                "POSTGRES_PASSWORD".into(),
                random_token(24).replace(['-', '_'], "x"),
            );
        }
        "mariadb" => {
            env.insert(
                "MARIADB_ROOT_PASSWORD".into(),
                random_token(24).replace(['-', '_'], "x"),
            );
            env.insert("MARIADB_DATABASE".into(), "app".into());
        }
        _ => {}
    }
    env.extend(np.env.clone());
    let links = check_links_in(st, &name, &np.links, &np.batch)?;
    for target in &links {
        let Ok(t) = load(st, target) else { continue };
        if let Some((key, url, _)) = t.connection() {
            env.entry(key.to_string()).or_insert(url);
        }
    }
    let mounts = parse_volumes(
        &np.volumes,
        &name,
        reserved_paths(matches!(np.template.as_str(), "minecraft" | "pocketmine")),
    )?;
    check_volumes(st, &name, &mounts).await?;
    if let Some(want) = np.web_port.filter(|_| st.cfg.ip_mode) {
        web_port_free(st, want)?;
    }
    let mut ports = map_ports(st, &[], &wanted).map_err(internal)?;
    if let (Some(want), true) = (np.web_port, st.cfg.ip_mode) {
        if let Some(i) = ports.iter().position(|m| !m.tcp && !m.udp) {
            // Another web port of this project may have been given that one: they swap.
            let before = ports[i].host;
            if let Some(o) = ports.iter_mut().find(|m| m.host == want) {
                o.host = before;
            }
            ports[i].host = want;
        }
    }
    // Only custom images choose; templates are dev containers, game servers and databases
    // always services.
    let service = np.service && np.template == "custom";
    let p = db::Project {
        name,
        template: np.template,
        image,
        git_url,
        ports,
        env,
        mcp_token: random_token(32),
        created_at: db::now(),
        public: false,
        memory_mb: x.memory_mb,
        cpus: x.cpus,
        pinned: false,
        mcp_last_used: None,
        service,
        mounts,
        description: String::new(),
        volume: None,
        autostart: true,
        auto_domain: !x.no_domain,
        docker_access: false,
        links,
        alias: np.alias.clone(),
        command: np.command.clone(),
        entrypoint: np.entrypoint.clone(),
        build: np.build.clone(),
        stack: np.stack.clone(),
        networks: Vec::new(),
        taken_from: None,
        title: np.title.trim().to_string(),
        // A container added to a project gets its project's variables from the start.
        stack_env: np
            .stack
            .as_deref()
            .and_then(|s| db::get_stack(&st.db.lock().unwrap(), s))
            .map(|s| s.env)
            .unwrap_or_default(),
    };
    {
        let c = st.db.lock().unwrap();
        db::save_project(&c, &p).map_err(internal)?;
        db::audit(
            &c,
            actor,
            "project.create",
            &format!("{} ({})", p.name, p.image),
        );
    }
    spawn_build(st, p.clone());
    Ok(p)
}

async fn build(st: &AppState, p: &db::Project) -> anyhow::Result<()> {
    // Projects created before images were checked can hold a pasted "docker pull …": fix it for the retry.
    let fixed;
    let p = match crate::web::images::reference(&p.image) {
        Ok(image) if image != p.image => {
            fixed = db::Project { image, ..p.clone() };
            db::save_project(&st.db.lock().unwrap(), &fixed)?;
            &fixed
        }
        _ => p,
    };
    if let Some(spec) = &p.build {
        let (st2, name) = (st.clone(), p.name.clone());
        crate::imagebuild::run(st, &p.name, spec, &p.image, move |step| {
            set_step(&st2, &name, step)
        })
        .await?;
    } else if st
        .docker
        .inspect_image(
            &p.image,
            None::<bollard::query_parameters::InspectImageOptions>,
        )
        .await
        .is_err()
    {
        set_step(st, &p.name, format!("Téléchargement de {}", p.image));
        let (st2, name, image) = (st.clone(), p.name.clone(), p.image.clone());
        docker::pull_with(&st.docker, &p.image, move |prog| {
            set_step(&st2, &name, format!("Téléchargement de {image} · {prog}"))
        })
        .await?;
    }
    // Deleted while its image downloaded (an import cancelled after another service failed):
    // no container for a project that no longer exists.
    if db::get_project(&st.db.lock().unwrap(), &p.name)?.is_none() {
        return Err(Gone.into());
    }
    set_step(st, &p.name, "Création du conteneur".into());
    docker::create(&st.docker, p, &st.limits()).await?;
    if p.git_url.is_some() {
        set_step(st, &p.name, "Clonage du dépôt Git".into());
    }
    if let Some(url) = &p.git_url {
        // In a short-lived container of its own: a private github.com repository needs the
        // account's token, which the project's image must never see.
        crate::imagebuild::clone_into(st, p, url).await?;
    } else if p.template == "site" {
        seed_site(st, p).await?;
    }
    Ok(())
}

const SITE_TEMPLATE: &str = include_str!("../templates/site.html");

/// Writes the starter page (with the project name) and a start script, then launches it.
async fn seed_site(st: &AppState, p: &db::Project) -> anyhow::Result<()> {
    let d = &st.docker;
    let port = p.first_http().map(|m| m.container).unwrap_or(8000);
    let name = maud::html! { (p.name) }.into_string(); // HTML-escaped
    docker::write_file(
        d,
        &p.name,
        "index.html",
        SITE_TEMPLATE
            .replace("{{PROJECT}}", &name)
            .replace("{{PORT}}", &port.to_string())
            .as_bytes(),
    )
    .await?;
    let start = format!("#!/bin/sh\n# Lancé automatiquement au démarrage du conteneur.\nexec python3 -m http.server {port} --bind 0.0.0.0\n");
    docker::write_file(d, &p.name, "start.sh", start.as_bytes()).await?;
    let cmd = "chmod +x start.sh && (nohup ./start.sh > /tmp/start.log 2>&1 &)";
    docker::exec(d, &p.name, cmd, None, Duration::from_secs(10)).await?;
    Ok(())
}

pub async fn apply(st: &AppState, name: &str, change: Change, actor: &str) -> R<()> {
    let mut p = load(st, name)?;
    let d = &st.docker;
    let label = change.label();
    let mut detail = name.to_string();
    match change {
        Change::Start => docker::start(d, name).await.map_err(internal)?,
        Change::Stop => docker::stop(d, name).await.map_err(internal)?,
        Change::Restart => docker::restart(d, name).await.map_err(internal)?,
        Change::Rebuild if docker::state(d, name).await == "absent" => {
            if st
                .builds
                .lock()
                .unwrap()
                .get(name)
                .is_some_and(|b| b.error.is_none())
            {
                return Err("construction déjà en cours".into());
            }
            spawn_build(st, p.clone());
            detail = format!("{name} (nouvelle tentative)");
        }
        Change::Rebuild if p.build.is_some() => {
            // Built from Git: the latest commit, in the background (minutes). The container
            // keeps running until the new image is ready, then is replaced.
            if st
                .builds
                .lock()
                .unwrap()
                .get(name)
                .is_some_and(|b| b.error.is_none())
            {
                return Err("construction déjà en cours".into());
            }
            spawn_build(st, p.clone());
            detail = format!("{name} (reconstruction depuis Git)");
        }
        Change::Rebuild => {
            // Recréer takes the image's latest version. An image that only exists here (built
            // locally, registry down) is reused as it is.
            if let Err(e) = docker::pull(d, &p.image).await {
                if d.inspect_image(
                    &docker::with_tag(&p.image),
                    None::<bollard::query_parameters::InspectImageOptions>,
                )
                .await
                .is_err()
                {
                    return Err(format!("{e:#}"));
                }
                tracing::warn!(
                    "{} : image non retéléchargée, version locale gardée : {e:#}",
                    p.name
                );
            }
            docker::create(d, &p, &st.limits())
                .await
                .map_err(internal)?;
        }
        Change::RotateToken => {
            p.mcp_token = random_token(32);
            db::save_project(&st.db.lock().unwrap(), &p).map_err(internal)?;
        }
        Change::SetPublic(public) => {
            p.public = public;
            detail = format!("{name} → {}", if public { "public" } else { "privé" });
            db::save_project(&st.db.lock().unwrap(), &p).map_err(internal)?;
        }
        Change::Ports(wanted) => {
            let before = p.ports.clone();
            p.ports = map_ports(st, &p.ports, &wanted).map_err(internal)?;
            // A new public port of a game server behind the Bedrock gate stays behind it, as
            // « Ouvert à tous » does there (published, nobody could join).
            let added = |m: &db::PortMap| {
                m.is_public() && !before.iter().any(|b| b.host == m.host && b.udp == m.udp)
            };
            if p.ports.iter().any(added)
                && crate::portguard::supported(st)
                && crate::portguard::behind_gate(st, &p.name).await
            {
                for m in p.ports.iter_mut().filter(|m| added(m) && !m.guarded) {
                    m.everyone = true;
                }
            }
            db::save_project(&st.db.lock().unwrap(), &p).map_err(internal)?;
            // DevHub lets a private port go before Docker takes it, and takes one once Docker
            // has let it go.
            crate::portguard::release(st).await;
            docker::create(d, &p, &st.limits())
                .await
                .map_err(internal)?;
            crate::portguard::reconcile(st).await;
        }
        Change::PortGuard { spec, on } => {
            if on && !crate::portguard::supported(st) {
                return Err("cette installation de DevHub ne peut pas garder un port elle-même (DevHub doit être sur le réseau du serveur)".into());
            }
            let fronted = !on
                && crate::portguard::supported(st)
                && crate::portguard::behind_gate(st, &p.name).await;
            let m = p
                .ports
                .iter_mut()
                .find(|m| m.is_public() && m.spec() == spec)
                .ok_or_else(|| format!("port introuvable : {spec}"))?;
            m.guarded = on;
            // Open to all, a game server behind the Bedrock gate stays behind it: every
            // Xbox account comes in through the gate (published, nobody could join).
            m.everyone = !on && fronted;
            detail = format!(
                "{name} {spec} → {}",
                if on {
                    "connexion demandée"
                } else if fronted {
                    "ouvert à tous (par la porte Bedrock)"
                } else {
                    "ouvert à tous"
                }
            );
            db::save_project(&st.db.lock().unwrap(), &p).map_err(internal)?;
            crate::portguard::release(st).await;
            docker::create(d, &p, &st.limits())
                .await
                .map_err(internal)?;
            crate::portguard::reconcile(st).await;
        }
        Change::Env(env) => {
            detail = format!("{name} ({} vars)", env.len());
            p.env = env;
            db::save_project(&st.db.lock().unwrap(), &p).map_err(internal)?;
            docker::create(d, &p, &st.limits())
                .await
                .map_err(internal)?;
        }
        Change::Volumes(text) => {
            let mounts = parse_volumes(&text, name, reserved_paths(p.is_game()))?;
            check_volumes(st, name, &mounts).await?;
            detail = format!("{name} ({} volume(s))", mounts.len());
            // A folder kept from now on starts with what the container has there: it is
            // saved before the container goes, and put back into its new (empty) volume.
            let mut saved = Vec::new();
            if docker::state(d, name).await != "absent" {
                for m in mounts
                    .iter()
                    .filter(|m| !p.mounts.iter().any(|o| o.path == m.path))
                {
                    if d.inspect_volume(&m.volume).await.is_ok() {
                        continue; // existing data (another project's, or an old one) wins
                    }
                    let file =
                        std::env::temp_dir().join(format!("devhub-keep-{}.tar", random_token(8)));
                    match docker::save_dir(d, name, &m.path, &file).await {
                        Ok(true) => saved.push((m.path.clone(), file)),
                        Ok(false) => {}
                        Err(e) => {
                            let _ = std::fs::remove_file(&file);
                            for (_, f) in &saved {
                                let _ = std::fs::remove_file(f);
                            }
                            return Err(format!("copie de {} impossible : {e}", m.path));
                        }
                    }
                }
            }
            p.mounts = mounts;
            db::save_project(&st.db.lock().unwrap(), &p).map_err(internal)?;
            let created = docker::create(d, &p, &st.limits()).await.map_err(internal);
            let mut failed = Vec::new();
            for (path, file) in &saved {
                if created.is_ok() {
                    let parent = path
                        .rsplit_once('/')
                        .map(|x| x.0)
                        .filter(|x| !x.is_empty())
                        .unwrap_or("/");
                    if let Err(e) = docker::restore_dir(d, name, parent, file).await {
                        failed.push(format!("{path} : {e}"));
                    }
                }
                let _ = std::fs::remove_file(file);
            }
            created?;
            if !failed.is_empty() {
                return Err(format!(
                    "volumes appliqués, mais contenu non recopié : {}",
                    failed.join(" · ")
                ));
            }
        }
        Change::Rename(new) => {
            let new = new.trim().to_string();
            if new == *name {
                return Ok(());
            }
            valid_name(&new)?;
            name_free(st, &new, p.stack.as_deref())?;
            if st
                .builds
                .lock()
                .unwrap()
                .get(name)
                .is_some_and(|b| b.error.is_none())
            {
                return Err("construction en cours : attends qu'elle finisse".into());
            }
            // Same data: the volume keeps its name, only the container, its network and
            // the subdomain change.
            let was_running = docker::state(d, name).await == "running";
            docker::destroy(d, name, None).await.map_err(internal)?;
            db::rename_project(&st.db.lock().unwrap(), name, &new).map_err(internal)?;
            st.builds.lock().unwrap().remove(name);
            st.stats.lock().unwrap().remove(name);
            detail = format!("{name} → {new}");
            let p = load(st, &new)?;
            docker::create(d, &p, &st.limits())
                .await
                .map_err(internal)?;
            // Projects linked to it follow it on its new network, and the connection URL they
            // were given (DATABASE_URL…) to its new name: their container is then recreated.
            let old_url = db::Project {
                name: name.to_string(),
                ..p.clone()
            }
            .connection()
            .map(|c| c.1);
            let new_url = load(st, &new)?.connection().map(|c| c.1);
            let linked = db::retarget_links(&st.db.lock().unwrap(), name, Some(&new));
            for other in linked {
                let Ok(mut o) = load(st, &other) else {
                    continue;
                };
                let mut changed = false;
                if let (Some(old), Some(nu)) = (&old_url, &new_url) {
                    for v in o.env.values_mut().filter(|v| *v == old) {
                        *v = nu.clone();
                        changed = true;
                    }
                }
                if changed {
                    let _ = db::save_project(&st.db.lock().unwrap(), &o);
                    let before = docker::state(d, &other).await;
                    if before != "absent" {
                        let _ = docker::create(d, &o, &st.limits()).await;
                        if before != "running" {
                            let _ = docker::stop(d, &other).await;
                        }
                    }
                } else {
                    let _ = docker::link(d, &other, &new).await;
                }
            }
            if !was_running {
                let _ = docker::stop(d, &new).await;
            }
        }
        Change::Title(text) => {
            let (_, title) = ident_for(&text, "", 32, |_| false)?;
            p.title = title_for(&p.name, &title);
            db::save_project(&st.db.lock().unwrap(), &p).map_err(internal)?;
            return Ok(());
        }
        Change::Describe(text) => {
            p.description = text.trim().chars().take(140).collect();
            db::save_project(&st.db.lock().unwrap(), &p).map_err(internal)?;
            return Ok(());
        }
        Change::Color(hue) => {
            db::set_color(&st.db.lock().unwrap(), name, hue).map_err(internal)?;
            return Ok(());
        }
        Change::Icon(icon) => {
            if icon.as_deref().is_some_and(|i| {
                !crate::web::stack::CONTAINER_ICONS
                    .iter()
                    .any(|(k, _)| *k == i)
            }) {
                return Err("icône inconnue".into());
            }
            db::set_container_icon(&st.db.lock().unwrap(), name, icon.as_deref())
                .map_err(internal)?;
            return Ok(());
        }
        Change::AutoDomain(on) => {
            p.auto_domain = on;
            detail = format!(
                "{name} → {}",
                if on {
                    "adresse automatique activée"
                } else {
                    "adresse automatique désactivée"
                }
            );
            db::save_project(&st.db.lock().unwrap(), &p).map_err(internal)?;
        }
        Change::DockerAccess(on) => {
            if p.docker_access == on {
                return Ok(());
            }
            p.docker_access = on;
            detail = format!(
                "{name} → {}",
                if on {
                    "accès à Docker du serveur activé"
                } else {
                    "accès à Docker du serveur retiré"
                }
            );
            db::save_project(&st.db.lock().unwrap(), &p).map_err(internal)?;
            // Absent (still building or failed): the next build mounts it, or not.
            if docker::state(d, name).await != "absent" {
                docker::create(d, &p, &st.limits())
                    .await
                    .map_err(internal)?;
            }
        }
        Change::Autostart(on) => {
            p.autostart = on;
            detail = format!(
                "{name} → {}",
                if on {
                    "démarrage automatique"
                } else {
                    "démarrage manuel"
                }
            );
            db::save_project(&st.db.lock().unwrap(), &p).map_err(internal)?;
            // The restart policy changes in place: no recreation.
            let policy = bollard::models::RestartPolicy {
                name: Some(if on {
                    bollard::models::RestartPolicyNameEnum::UNLESS_STOPPED
                } else {
                    bollard::models::RestartPolicyNameEnum::NO
                }),
                ..Default::default()
            };
            let _ = d
                .update_container(
                    &docker::container_name(name),
                    bollard::models::ContainerUpdateBody {
                        restart_policy: Some(policy),
                        ..Default::default()
                    },
                )
                .await;
        }
        Change::AddDomain { host, port } => {
            // Without a domain name for DevHub, a project may still have its own (a full name).
            let host = subdomain_host(st, &host)?;
            let base = crate::proxy::base_host(st);
            if host == base || host.ends_with(&format!(".{base}")) {
                return Err(format!(
                    "{host} est déjà géré automatiquement (sous-domaine de {base})"
                ));
            }
            let port = match port {
                Some(port) if p.http_ports().any(|m| m.container == port) => port,
                Some(port) if p.public_ports().any(|m| m.container == port) => {
                    return Err(format!("le port {port} est un port TCP public (jeu) : un sous-domaine HTTPS ne peut pas pointer dessus"))
                }
                Some(port) => return Err(format!("le port {port} n'est pas exposé par {name} : ajoute-le d'abord dans ses ports")),
                None => p.first_http().map(|m| m.container).ok_or("ce projet n'expose aucun port web")?,
            };
            let c = st.db.lock().unwrap();
            if let Some((other, _)) = db::domain(&c, &host) {
                return Err(format!("{host} est déjà utilisé par le projet {other}"));
            }
            db::add_domain(&c, &host, name, port).map_err(internal)?;
            detail = format!("{name} ← {host} (port {port})");
        }
        Change::RemoveDomain(host) => {
            let host = subdomain_host(st, &host).or_else(|_| normalize_host(&host))?;
            if !db::remove_domain(&st.db.lock().unwrap(), &host, name).map_err(internal)? {
                return Err(format!("{host} n'est pas un domaine de {name}"));
            }
            detail = format!("{name} ✕ {host}");
        }
        Change::Resources { memory_mb, cpus } => {
            let (ncpu, mem_total) = docker::host_resources(d).await;
            if let Some(mb) = memory_mb {
                if mb < 64 || (mem_total > 0 && mb > mem_total) {
                    return Err(format!("RAM invalide : entre 64 et {mem_total} Mo"));
                }
            }
            if let Some(c) = cpus {
                if !(0.1..=ncpu as f64).contains(&c) {
                    return Err(format!("CPU invalide : entre 0.1 et {ncpu}"));
                }
            }
            if let Some(s) = &p.stack {
                crate::stacks::check_caps(st, s, name, memory_mb, cpus)?;
            }
            p.memory_mb = memory_mb;
            p.cpus = cpus;
            if p.template == "minecraft" && !p.env.contains_key("MEMORY") {
                docker::create(d, &p, &st.limits())
                    .await
                    .map_err(internal)?;
            } else {
                docker::update_limits(d, &p, &st.limits()).await.map_err(|e| {
                    format!("Docker refuse ces limites ({e:#}). La RAM utilisée dépasse peut-être la nouvelle limite : arrête le projet ou choisis plus haut.")
                })?;
            }
            db::save_project(&st.db.lock().unwrap(), &p).map_err(internal)?;
            let show = |v: Option<String>| v.unwrap_or_else(|| "défaut".into());
            detail = format!(
                "{name} : RAM {} Mo, CPU {}",
                show(memory_mb.map(|m| m.to_string())),
                show(cpus.map(|c| c.to_string()))
            );
        }
        Change::Launch { service } => {
            p.service = service;
            detail = format!(
                "{name} → {}",
                if service {
                    "service"
                } else {
                    "environnement de dev"
                }
            );
            db::save_project(&st.db.lock().unwrap(), &p).map_err(internal)?;
            docker::create(d, &p, &st.limits())
                .await
                .map_err(internal)?;
        }
        Change::Pin(pinned) => {
            // Only projects are pinned: a container of a project of several containers isn't.
            if let (true, Some(stack)) = (pinned, &p.stack) {
                return Err(format!(
                    "{name} est un conteneur du projet {stack} : seul le projet s'épingle"
                ));
            }
            db::set_pinned(&st.db.lock().unwrap(), name, pinned).map_err(internal)?;
            // Pins are a UI preference: not worth an audit entry.
            return Ok(());
        }
        Change::Link { target, env } => {
            let target = check_links(st, name, &[target])?
                .pop()
                .ok_or("choisis un projet")?;
            if p.links.contains(&target) {
                return Err(format!("{name} est déjà lié à {target}"));
            }
            p.links.push(target.clone());
            detail = format!("{name} → {target}");
            let mut recreate = false;
            if let (true, Some((key, url, _))) = (env, load(st, &target)?.connection()) {
                if !p.env.contains_key(key) {
                    p.env.insert(key.to_string(), url);
                    recreate = true;
                }
            }
            db::save_project(&st.db.lock().unwrap(), &p).map_err(internal)?;
            // A new variable needs a new container; otherwise it joins the network live.
            match docker::state(d, name).await.as_str() {
                "absent" => {}
                _ if recreate => docker::create(d, &p, &st.limits())
                    .await
                    .map_err(internal)?,
                _ => docker::link(d, name, &target).await.map_err(internal)?,
            }
        }
        Change::Unlink(target) => {
            if !p.links.contains(&target) {
                return Ok(());
            }
            p.links.retain(|l| *l != target);
            detail = format!("{name} ✕ {target}");
            db::save_project(&st.db.lock().unwrap(), &p).map_err(internal)?;
            docker::unlink(d, name, &target).await;
        }
        Change::Delete { keep_data } => {
            docker::destroy(d, name, None).await.map_err(internal)?;
            if p.build.is_some() {
                // Its own image, built for it: nothing else uses it.
                let _ = d
                    .remove_image(
                        &p.image,
                        None::<bollard::query_parameters::RemoveImageOptions>,
                        None,
                    )
                    .await;
            }
            db::retarget_links(&st.db.lock().unwrap(), name, None);
            if !keep_data {
                // Its volumes go too, unless another project still mounts them.
                let others = db::list_projects(&st.db.lock().unwrap()).map_err(internal)?;
                let vols = std::iter::once(p.main_volume())
                    .chain(p.mounts.iter().map(|m| m.volume.clone()));
                for v in vols {
                    let used = others
                        .iter()
                        .filter(|o| o.name != p.name)
                        .any(|o| o.main_volume() == v || o.mounts.iter().any(|x| x.volume == v));
                    if !used {
                        let _ = d
                            .remove_volume(
                                &v,
                                None::<bollard::query_parameters::RemoveVolumeOptions>,
                            )
                            .await;
                    }
                }
            }
            let emptied = {
                let c = st.db.lock().unwrap();
                db::delete_project(&c, name).map_err(internal)?;
                db::rename_in_profiles(&c, name, None);
                db::forget_color(&c, name);
                if p.stack.is_none() {
                    db::port_access_retarget(&c, name, None);
                }
                st.builds.lock().unwrap().remove(name);
                // Its project of several containers goes with its last container.
                p.stack
                    .clone()
                    .filter(|s| db::stack_members(&c, s).is_empty())
            };
            if let Some(s) = emptied {
                crate::stacks::forget(st, &s).await;
            }
            // Its private ports go back to whoever asks for them next.
            crate::portguard::release(st).await;
        }
    }
    db::audit(
        &st.db.lock().unwrap(),
        actor,
        &format!("project.{label}"),
        &detail,
    );
    Ok(())
}

/// Lowercase host name, optional :port (local dev), without scheme or path.
pub fn normalize_host(input: &str) -> R<String> {
    let h = input
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_ascii_lowercase();
    let (name, port) = h
        .split_once(':')
        .map_or((h.as_str(), None), |(n, p)| (n, Some(p)));
    let label_ok = |l: &str| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    };
    let ok = name.contains('.')
        && name.len() <= 253
        && name.split('.').all(label_ok)
        && port.is_none_or(|p| p.parse::<u16>().is_ok());
    if ok {
        Ok(h)
    } else {
        Err(format!("domaine invalide : {input}"))
    }
}

/// "new" → "new.example.com". Custom domains are limited to one-level subdomains of
/// the apps domain; with no apps domain configured (local dev), any host is accepted.
pub fn subdomain_host(st: &AppState, input: &str) -> R<String> {
    let Some(apps) = &st.cfg.apps_domain else {
        return normalize_host(input);
    };
    let raw = input.trim().to_ascii_lowercase();
    let label = raw.strip_suffix(&format!(".{apps}")).unwrap_or(&raw);
    if label.is_empty() || label.contains('.') || label.contains(':') {
        return Err(format!(
            "sous-domaine invalide : indique seulement le nom, par ex. « new » pour new.{apps}"
        ));
    }
    normalize_host(&format!("{label}.{apps}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bedrock_gate_keeps_its_udp_port() {
        let udp = PortSpec {
            container: 19140,
            tcp: false,
            udp: true,
        };
        let tcp = PortSpec {
            container: 19140,
            tcp: true,
            udp: false,
        };
        assert_eq!(kept_from_projects(&udp, 19140), [19140]);
        assert!(kept_from_projects(&tcp, 19140).is_empty());
        assert!(kept_from_projects(&PortSpec::http(19140), 19140).is_empty());
    }

    /// A Bedrock server needs TCP and UDP 19132: the UDP one doesn't push the TCP one to 19133.
    #[test]
    fn tcp_and_udp_share_a_port_number() {
        let c = db::open(":memory:").unwrap();
        let mut p = crate::compose::tests::row("bedrock");
        p.ports = vec![db::PortMap {
            container: 19132,
            host: 19132,
            udp: true,
            ..Default::default()
        }];
        db::save_project(&c, &p).unwrap();
        assert_eq!(
            db::allocate_public_port(&c, 19132, false, &[], &[]).unwrap(),
            19132
        );
        assert_eq!(
            db::allocate_public_port(&c, 19132, true, &[], &[]).unwrap(),
            19133
        );
    }

    #[test]
    fn bare_paths_get_their_own_volume() {
        let v = parse_volumes(
            "/var/lib/postgresql/data/, /config\n/srv/data",
            "db",
            &["/workspace"],
        )
        .unwrap();
        let names: Vec<&str> = v.iter().map(|m| m.volume.as_str()).collect();
        assert_eq!(
            names,
            [
                "devhub-vol-db.data",
                "devhub-vol-db.config",
                "devhub-vol-db.data-2"
            ]
        );
        assert_eq!(v[0].path, "/var/lib/postgresql/data");
    }

    #[test]
    fn named_volumes_are_devhub_ones() {
        let v = parse_volumes(
            "ancien:/data, devhub-vol-x.cfg:/etc/app",
            "db",
            &["/workspace"],
        )
        .unwrap();
        assert_eq!(v[0].volume, "devhub-vol-ancien");
        assert_eq!(v[1].volume, "devhub-vol-x.cfg");
    }

    #[test]
    fn bad_paths_are_refused() {
        for bad in [
            "data",
            "/workspace",
            "/proc/x",
            "/a/../b",
            "/a, /a",
            "x y:/data",
        ] {
            assert!(parse_volumes(bad, "db", &["/workspace"]).is_err(), "{bad}");
        }
    }

    #[test]
    fn identifiers_from_free_names() {
        assert_eq!(slug("Le Fournil", 32), "le-fournil");
        assert_eq!(slug("  Crème brûlée & Cœur ", 32), "creme-brulee-coeur");
        assert_eq!(slug("Straße 2024!", 32), "strasse-2024");
        assert_eq!(slug("日本", 32), "");
        assert_eq!(slug(&"Très long nom ".repeat(5), 20).len(), 20);
        assert!(!slug("abc def ghi jkl", 8).ends_with('-'));
        let free = |_: &str| false;
        assert_eq!(
            ident_for("Le  Fournil ", "projet", 32, free).unwrap(),
            ("le-fournil".into(), "Le Fournil".into())
        );
        // Already an identifier: kept as it is.
        assert_eq!(
            ident_for("my--app", "projet", 32, free).unwrap().0,
            "my--app"
        );
        // Nothing usable in the name: the fallback.
        assert_eq!(
            ident_for("🍞🥐", "projet", 32, free).unwrap(),
            ("projet".into(), "🍞🥐".into())
        );
        // Taken: a number after it, still within the length.
        let taken = ["le-fournil", "le-fournil-2"];
        assert_eq!(
            ident_for("Le Fournil", "projet", 32, |id| taken.contains(&id))
                .unwrap()
                .0,
            "le-fournil-3"
        );
        let long = "x".repeat(32);
        assert_eq!(
            ident_for(&long, "projet", 32, |id| id == long).unwrap().0,
            format!("{}-2", "x".repeat(30))
        );
        assert!(ident_for("   ", "projet", 32, free).is_err());
        assert!(ident_for(&"a".repeat(61), "projet", 32, free).is_err());
        assert_eq!(title_for("blog", "blog"), "");
        assert_eq!(title_for("le-fournil", "Le Fournil"), "Le Fournil");
    }

    #[test]
    fn a_new_project_gets_a_free_identifier() {
        let st = crate::compose::tests::state(":memory:");
        assert_eq!(
            project_ident(&st, "Le Fournil").unwrap(),
            ("le-fournil".into(), "Le Fournil".into())
        );
        {
            let c = st.db.lock().unwrap();
            let p = db::Project {
                name: "le-fournil".into(),
                title: "Le Fournil".into(),
                mcp_token: "t1".into(),
                ..crate::compose::tests::blank()
            };
            db::save_project(&c, &p).unwrap();
            db::save_stack(
                &c,
                &db::Stack {
                    name: "boutique".into(),
                    title: "La Boutique".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        }
        // Projects and projects of several containers share the identifiers; reserved words too.
        assert_eq!(project_ident(&st, "le fournil").unwrap().0, "le-fournil-2");
        assert_eq!(project_ident(&st, "Boutique").unwrap().0, "boutique-2");
        assert_eq!(project_ident(&st, "New").unwrap().0, "new-2");
        // Stored and read back; an old project (no name of its own) shows its identifier.
        let c = st.db.lock().unwrap();
        let p = db::get_project(&c, "le-fournil").unwrap().unwrap();
        assert_eq!((p.label(), p.name.as_str()), ("Le Fournil", "le-fournil"));
        assert_eq!(
            db::get_stack(&c, "boutique").unwrap().label(),
            "La Boutique"
        );
        let old = db::Project {
            name: "blog".into(),
            ..p.clone()
        };
        assert_eq!(
            db::Project {
                title: String::new(),
                ..old
            }
            .label(),
            "blog"
        );
    }
}
