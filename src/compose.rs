//! Import of a docker-compose.yml: the file becomes ONE project of several containers
//! (`db::Stack`, named like the stack), each service a container "<stack>-<service>" of it,
//! answering to its service name on the project's network, so "db:5432" works as it did with
//! compose. The services can also go into an existing project (`parse_into`). An image to build (`build:`) is built from the
//! Git repository the file comes from (see `imagebuild`). What can't live in DevHub (a folder
//! of the server) is listed, never applied silently. An `env_file` can't be read from the server
//! either: its content is pasted on the import page, next to the file.

use crate::imagebuild::{self, BuildSpec};
use crate::ops::{self, PortSpec};
use crate::{db, docker, AppState};
use serde_yaml::Value;
use std::collections::BTreeMap;

type R<T> = Result<T, String>;

/// One service, as it will be created.
pub struct Service {
    pub service: String,
    pub project: String,
    /// The image to pull; for a service built from Git, the tag it is built under.
    pub image: String,
    /// Built from a Git repository instead of pulled.
    pub build: Option<BuildSpec>,
    pub ports: Vec<PortSpec>,
    pub env: BTreeMap<String, String>,
    pub command: Vec<String>,
    /// Compose `entrypoint`: empty = the image's, [""] = none.
    pub entrypoint: Vec<String>,
    /// The `env_file`s it reads, by their path in the file.
    pub env_files: Vec<String>,
    /// "volume:path" lines for `ops::parse_volumes`.
    pub volumes: Vec<String>,
}

pub struct Plan {
    /// The project the containers make (or join, with `into`).
    pub stack: String,
    /// Into an existing project of several containers instead of a new one.
    pub into: bool,
    pub services: Vec<Service>,
    /// Named volumes of the file, made as DevHub volumes ("devhub-vol-<stack>.<name>").
    pub volumes: Vec<String>,
    /// Every `env_file` of the file, in order: its content is asked for on the import page.
    pub env_files: Vec<String>,
    /// What is left out, one line each.
    pub warnings: Vec<String>,
    /// The new project's name as typed (« La Boutique »); empty = `stack`.
    pub title: String,
}

/// Keys DevHub applies, or that don't change how the service runs here.
const HANDLED: &[&str] = &[
    "image",
    "build",
    "ports",
    "environment",
    "env_file",
    "command",
    "entrypoint",
    "volumes",
    "depends_on",
    "restart",
    "container_name",
    "expose",
    "labels",
    "stdin_open",
    "tty",
    "platform",
    "pull_policy",
    "logging",
];

/// Images that are databases or caches: their ports stay on the private network.
fn internal_image(image: &str) -> bool {
    let base = image
        .rsplit('/')
        .next()
        .unwrap_or(image)
        .split([':', '@'])
        .next()
        .unwrap_or("");
    matches!(
        base,
        "postgres"
            | "postgis"
            | "mysql"
            | "mariadb"
            | "mongo"
            | "redis"
            | "valkey"
            | "memcached"
            | "rabbitmq"
            | "elasticsearch"
            | "clickhouse-server"
    )
}

fn slug(s: &str) -> String {
    let s: String = s
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    s.split('-')
        .filter(|x| !x.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

fn scalar(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Null => Some(String::new()),
        _ => None,
    }
}

/// "a b 'c d'" → ["a", "b", "c d"]: compose's string form of `command`.
fn split_command(s: &str) -> Vec<String> {
    let (mut out, mut cur, mut quote, mut any) = (Vec::new(), String::new(), None::<char>, false);
    for c in s.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => cur.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                any = true;
            }
            (None, c) if c.is_whitespace() => {
                if any || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            (None, c) => cur.push(c),
        }
    }
    if any || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// A .env file: KEY=VALUE lines, `#` comments, `export KEY=…`, quoted values (inline `# …`
/// comments only after an unquoted value). A line without `=` takes its value from the shell
/// in compose: there is none here, it is returned apart.
pub fn parse_env_file(s: &str) -> (BTreeMap<String, String>, Vec<String>) {
    let (mut env, mut bare) = (BTreeMap::new(), Vec::new());
    for line in s.lines() {
        let line = line.trim();
        let line = line
            .strip_prefix("export ")
            .map(str::trim_start)
            .unwrap_or(line);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            bare.push(line.to_string());
            continue;
        };
        let v = v.trim();
        let v = match v.chars().next() {
            Some('\'') => v[1..].split('\'').next().unwrap_or("").to_string(),
            Some('"') => {
                // Up to the closing quote; \" and \n inside.
                let (mut out, mut esc) = (String::new(), false);
                for c in v[1..].chars() {
                    match (esc, c) {
                        (true, 'n') => out.push('\n'),
                        (true, c) => out.push(c),
                        (false, '\\') => {
                            esc = true;
                            continue;
                        }
                        (false, '"') => break,
                        (false, c) => out.push(c),
                    }
                    esc = false;
                }
                out
            }
            _ => v.split(" #").next().unwrap_or("").trim_end().to_string(),
        };
        env.insert(k.trim().to_string(), v);
    }
    (env, bare)
}

/// `command` or `entrypoint`: a list, or a string split as a shell would.
fn words(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Sequence(l)) => l.iter().filter_map(scalar).collect(),
        Some(c) => scalar(c).map(|s| split_command(&s)).unwrap_or_default(),
        None => Vec::new(),
    }
}

/// `env_file`: a path, a list of paths, or of {path, required}.
fn env_file_paths(v: Option<&Value>) -> Vec<(String, bool)> {
    let one = |v: &Value| match v {
        Value::Mapping(m) => m.get("path").and_then(scalar).map(|p| {
            (
                p,
                m.get("required").and_then(Value::as_bool).unwrap_or(true),
            )
        }),
        v => scalar(v).map(|p| (p, true)),
    };
    match v {
        Some(Value::Sequence(l)) => l.iter().filter_map(one).collect(),
        Some(v) => one(v).into_iter().collect(),
        None => Vec::new(),
    }
    .into_iter()
    .filter(|(p, _)| !p.trim().is_empty())
    .collect()
}

/// "8080:80", "80", "127.0.0.1:5432:5432/tcp", {target: 80} → the container port and its protocol.
fn port_of(v: &Value) -> Option<(u16, Option<&'static str>)> {
    let (spec, proto) = match v {
        Value::Mapping(m) => (
            scalar(m.get("target")?)?,
            m.get("protocol").and_then(scalar),
        ),
        v => {
            let s = scalar(v)?;
            match s.split_once('/') {
                Some((a, b)) => (a.to_string(), Some(b.to_string())),
                None => (s, None),
            }
        }
    };
    let container = spec
        .rsplit(':')
        .next()?
        .split('-')
        .next()?
        .trim()
        .parse()
        .ok()?;
    Some((
        container,
        match proto.as_deref() {
            Some("udp") => Some("udp"),
            Some("tcp") => Some("tcp"),
            _ => None,
        },
    ))
}

/// "https://host/repo.git#ref:dir" (a Git URL as build context, Docker's syntax) → the spec.
fn git_context(url: &str) -> R<BuildSpec> {
    let (repo, frag) = match url.split_once('#') {
        Some((r, f)) => (r, f),
        None => (url, ""),
    };
    let (r, dir) = frag.split_once(':').unwrap_or((frag, ""));
    let (repo, git_ref) = imagebuild::parse_repo(&if r.is_empty() {
        repo.to_string()
    } else {
        format!("{repo}#{r}")
    })?;
    let context =
        imagebuild::inner_path(dir).ok_or_else(|| format!("dossier « {dir} » hors du dépôt"))?;
    Ok(BuildSpec {
        repo,
        git_ref,
        context,
        ..Default::default()
    })
}

/// A service's `build:`, short ("./api") or long (context, dockerfile, target, args). A
/// relative folder is taken in `repo`, the Git repository the file comes from.
fn build_spec(
    service: &str,
    v: &Value,
    repo: Option<&(String, Option<String>)>,
    warnings: &mut Vec<String>,
) -> R<BuildSpec> {
    let err = |m: String| format!("service « {service} » : {m}");
    let context = match v {
        Value::Mapping(m) => m
            .get("context")
            .and_then(scalar)
            .unwrap_or_else(|| ".".into()),
        v => scalar(v).ok_or_else(|| err("« build » illisible".into()))?,
    };
    let mut spec = if context.starts_with("https://")
        || context.starts_with("git@")
        || context.starts_with("git://")
    {
        git_context(&context).map_err(err)?
    } else {
        let Some((url, git_ref)) = repo else {
            return Err(err(format!("l'image se construit depuis « {context} » : indique le dépôt Git qui contient ce fichier (champ « Dépôt Git »)")));
        };
        let context = imagebuild::inner_path(&context)
            .ok_or_else(|| err(format!("dossier « {context} » hors du dépôt")))?;
        BuildSpec {
            repo: url.clone(),
            git_ref: git_ref.clone(),
            context,
            ..Default::default()
        }
    };
    let Value::Mapping(m) = v else {
        return Ok(spec);
    };
    if m.get("dockerfile_inline").is_some() {
        return Err(err(
            "« dockerfile_inline » non pris en charge : mets le Dockerfile dans le dépôt".into(),
        ));
    }
    if let Some(df) = m
        .get("dockerfile")
        .and_then(scalar)
        .filter(|s| !s.is_empty())
    {
        spec.dockerfile = Some(
            imagebuild::inner_path(&df)
                .filter(|d| !d.is_empty())
                .ok_or_else(|| err(format!("Dockerfile « {df} » hors du dossier")))?,
        );
    }
    if let Some(t) = m.get("target").and_then(scalar).filter(|s| !s.is_empty()) {
        if t.starts_with('-') || t.contains(char::is_whitespace) {
            return Err(err(format!("cible « {t} » invalide")));
        }
        spec.target = Some(t);
    }
    match m.get("args") {
        Some(Value::Mapping(a)) => {
            for (k, val) in a {
                // "KEY:" alone means the value of the machine running compose: none here.
                match (scalar(k), val) {
                    (Some(k), Value::Null) => warnings.push(format!(
                        "{service} : argument de construction « {k} » sans valeur, ignoré"
                    )),
                    (Some(k), val) => {
                        if let Some(val) = scalar(val) {
                            spec.args.insert(k, val);
                        }
                    }
                    _ => {}
                }
            }
        }
        Some(Value::Sequence(l)) => {
            for e in l.iter().filter_map(scalar) {
                match e.split_once('=') {
                    Some((k, val)) => {
                        spec.args.insert(k.to_string(), val.to_string());
                    }
                    None => warnings.push(format!(
                        "{service} : argument de construction « {e} » sans valeur, ignoré"
                    )),
                }
            }
        }
        _ => {}
    }
    if spec.args.keys().any(|k| !ops::valid_env_key(k)) {
        return Err(err("nom d'argument de construction invalide".into()));
    }
    if spec.args.values().any(|v| v.contains("${")) {
        warnings.push(format!("{service} : des arguments de construction utilisent ${{…}} : DevHub ne les remplace pas"));
    }
    for key in [
        "ssh",
        "secrets",
        "cache_from",
        "cache_to",
        "platforms",
        "additional_contexts",
        "network",
        "extra_hosts",
        "labels",
        "shm_size",
        "tags",
    ] {
        if m.get(key).is_some() {
            warnings.push(format!(
                "{service} : « build.{key} » non pris en charge, ignoré"
            ));
        }
    }
    Ok(spec)
}

/// A new project named `stack`, one container per service. `repo`: the Git repository the
/// file comes from ("https://…#branche"), for `build:` with a relative folder; empty when none.
/// `files`: the content of the `env_file`s, by their path in the file (pasted on the page).
/// `stack` is the name typed (« La Boutique »): the identifier is made from it, free among the
/// projects (`taken`), 20 characters at most as its containers' names start with it.
pub fn parse(
    yaml: &str,
    stack: &str,
    repo: &str,
    files: &BTreeMap<String, String>,
    taken: impl Fn(&str) -> bool,
) -> R<Plan> {
    let (id, title) = ops::ident_for(stack, "projet", 20, |id| {
        ops::valid_name(id).is_err() || taken(id)
    })?;
    let mut p = plan(yaml, id, false, repo, files)?;
    p.title = ops::title_for(&p.stack, &title);
    Ok(p)
}

/// The services of the file as new containers of the existing project `stack`.
pub fn parse_into(
    yaml: &str,
    stack: &str,
    repo: &str,
    files: &BTreeMap<String, String>,
) -> R<Plan> {
    ops::valid_name(stack)?;
    plan(yaml, stack.to_string(), true, repo, files)
}

fn plan(
    yaml: &str,
    stack: String,
    into: bool,
    repo: &str,
    files: &BTreeMap<String, String>,
) -> R<Plan> {
    let doc: Value = serde_yaml::from_str(yaml).map_err(|e| format!("fichier illisible : {e}"))?;
    let services = doc
        .get("services")
        .and_then(Value::as_mapping)
        .ok_or("aucune section « services » dans le fichier")?;
    if services.is_empty() || services.len() > 12 {
        return Err("le fichier doit avoir entre 1 et 12 services".into());
    }
    let repo = Some(repo.trim())
        .filter(|r| !r.is_empty())
        .map(imagebuild::parse_repo)
        .transpose()?;
    let mut plan = Plan {
        stack: stack.clone(),
        into,
        services: Vec::new(),
        volumes: Vec::new(),
        env_files: Vec::new(),
        warnings: Vec::new(),
        title: String::new(),
    };
    let named: Vec<String> = doc
        .get("volumes")
        .and_then(Value::as_mapping)
        .map(|m| m.keys().filter_map(scalar).collect())
        .unwrap_or_default();
    for (k, v) in services {
        let service = scalar(k).unwrap_or_default();
        let sname = slug(&service);
        let project = format!("{stack}-{sname}");
        if sname.is_empty() || project.len() > 32 {
            return Err(format!(
                "service « {service} » : nom trop long pour « {stack}-… » (32 caractères au total)"
            ));
        }
        // An image to build wins over `image:` (compose would only name the result with it).
        let build = match v.get("build") {
            Some(b) => Some(build_spec(&service, b, repo.as_ref(), &mut plan.warnings)?),
            None => None,
        };
        let image = match (
            &build,
            v.get("image").and_then(scalar).filter(|s| !s.is_empty()),
        ) {
            (Some(_), _) => imagebuild::tag(&project),
            (None, Some(image)) => image,
            (None, None) => {
                return Err(format!("service « {service} » : ni « image » ni « build »"))
            }
        };
        for key in v
            .as_mapping()
            .into_iter()
            .flat_map(|m| m.keys())
            .filter_map(scalar)
            .filter(|k| !HANDLED.contains(&k.as_str()))
        {
            plan.warnings
                .push(format!("{service} : « {key} » non pris en charge, ignoré"));
        }
        // depends_on: every project starts at once, none waits for another.
        let deps: Vec<String> = match v.get("depends_on") {
            Some(Value::Sequence(l)) => l.iter().filter_map(scalar).collect(),
            Some(Value::Mapping(m)) => m.keys().filter_map(scalar).collect(),
            _ => Vec::new(),
        };
        if !deps.is_empty() {
            plan.warnings.push(format!("{service} : « depends_on » ignoré, il démarre en même temps que {} : il doit savoir attendre qu'ils répondent (ou être redémarré)", deps.join(", ")));
        }
        // env_file first, then environment over it (compose's order).
        let mut env = BTreeMap::new();
        let mut env_files = Vec::new();
        for (path, required) in env_file_paths(v.get("env_file")) {
            if !plan.env_files.contains(&path) {
                plan.env_files.push(path.clone());
            }
            match files.get(&path).filter(|c| !c.trim().is_empty()) {
                Some(content) => {
                    let (vars, bare) = parse_env_file(content);
                    env.extend(vars);
                    for b in bare {
                        plan.warnings.push(format!("{service} : variable « {b} » sans valeur dans {path}, ignorée"));
                    }
                }
                None if required => plan.warnings.push(format!("{service} : colle le contenu de {path} ci-dessous, sinon ses variables manqueront")),
                None => {}
            }
            env_files.push(path);
        }
        // Environment: a map or a list of KEY=VALUE.
        match v.get("environment") {
            Some(Value::Mapping(m)) => {
                for (k, val) in m {
                    if let (Some(k), Some(val)) = (scalar(k), scalar(val)) {
                        env.insert(k, val);
                    }
                }
            }
            Some(Value::Sequence(l)) => {
                for e in l.iter().filter_map(scalar) {
                    if let Some((k, val)) = e.split_once('=') {
                        env.insert(k.to_string(), val.to_string());
                    } else {
                        plan.warnings
                            .push(format!("{service} : variable « {e} » sans valeur, ignorée"));
                    }
                }
            }
            _ => {}
        }
        if env.values().any(|v| v.contains("${")) {
            plan.warnings.push(format!("{service} : des variables utilisent ${{…}} : DevHub ne les remplace pas, vérifie-les dans Paramètres → Variables"));
        }
        let command = words(v.get("command"));
        // `entrypoint: ""` (or []) clears the image's: Docker's [""].
        let entrypoint = match v.get("entrypoint") {
            None => Vec::new(),
            e => Some(words(e))
                .filter(|w| !w.is_empty())
                .unwrap_or_else(|| vec![String::new()]),
        };
        // Ports: a database's stay private (the project's other containers reach it); the others become
        // web addresses, or public TCP/UDP ports when the file says so.
        let mut ports = Vec::new();
        for p in v
            .get("ports")
            .and_then(Value::as_sequence)
            .into_iter()
            .flatten()
        {
            let Some((container, proto)) = port_of(p) else {
                plan.warnings.push(format!(
                    "{service} : port « {} » illisible, ignoré",
                    scalar(p).unwrap_or_default()
                ));
                continue;
            };
            if internal_image(&image) {
                plan.warnings.push(format!(
                    "{service} : port {container} gardé sur le réseau privé (base de données)"
                ));
                continue;
            }
            ports.push(match proto {
                Some("udp") => PortSpec {
                    container,
                    tcp: false,
                    udp: true,
                },
                _ => PortSpec::http(container),
            });
        }
        // Volumes: named ones become DevHub volumes, anonymous ones the project's own; a
        // folder of the server can't be mounted (nothing of DevHub lives outside Docker).
        let mut volumes = Vec::new();
        for m in v
            .get("volumes")
            .and_then(Value::as_sequence)
            .into_iter()
            .flatten()
        {
            let (source, target) = match m {
                Value::Mapping(x) => (
                    x.get("source").and_then(scalar).unwrap_or_default(),
                    x.get("target").and_then(scalar).unwrap_or_default(),
                ),
                m => {
                    let s = scalar(m).unwrap_or_default();
                    let mut parts = s.split(':');
                    match (parts.next(), parts.next()) {
                        (Some(a), Some(b)) => (a.to_string(), b.to_string()),
                        (Some(a), None) => (String::new(), a.to_string()),
                        _ => continue,
                    }
                }
            };
            if source.starts_with('.') || source.starts_with('/') || source.starts_with('~') {
                plan.warnings.push(format!("{service} : dossier du serveur « {source} » non monté ({target} restera vide) : mets son contenu dans le volume du projet"));
            } else if source.is_empty() {
                volumes.push(target);
            } else {
                let name = format!("{}.{}", docker::volume_name(&stack), slug(&source));
                if !named.contains(&source) {
                    plan.warnings.push(format!("{service} : volume « {source} » absent de la section « volumes », créé quand même"));
                }
                if !plan.volumes.contains(&name) {
                    plan.volumes.push(name.clone());
                }
                volumes.push(format!("{name}:{target}"));
            }
        }
        plan.services.push(Service {
            service,
            project,
            image,
            build,
            ports,
            env,
            command,
            entrypoint,
            env_files,
            volumes,
        });
    }
    let mut seen = std::collections::HashSet::new();
    if let Some(d) = plan
        .services
        .iter()
        .find(|s| !seen.insert(s.project.clone()))
    {
        return Err(format!(
            "deux services donnent le même conteneur « {} »",
            d.project
        ));
    }
    Ok(plan)
}

/// Are the plan's names free? A new project needs its own name and its containers' (they
/// share the addresses `<name>.<domain>`); an existing one must be there, without a container
/// of the same short name (two containers can't answer to one name on its network).
pub fn check_names(c: &rusqlite::Connection, plan: &Plan) -> R<()> {
    let stack = &plan.stack;
    if plan.into {
        if db::get_stack(c, stack).is_none() {
            return Err(format!("projet introuvable : {stack}"));
        }
        let members = db::stack_members(c, stack);
        if let Some(s) = plan
            .services
            .iter()
            .find(|s| members.iter().any(|m| m.short_name() == s.service))
        {
            return Err(format!(
                "{stack} a déjà un conteneur {} : renomme ce service dans le fichier",
                s.service
            ));
        }
    } else if db::name_in_use(c, stack).is_some() {
        return Err(format!(
            "le projet {stack} existe déjà : choisis un autre nom"
        ));
    }
    if let Some(s) = plan
        .services
        .iter()
        .find(|s| db::name_in_use(c, &s.project).is_some())
    {
        return Err(format!(
            "le conteneur {} existe déjà : choisis un autre nom",
            s.project
        ));
    }
    Ok(())
}

/// Creates the project (unless it goes into an existing one), the plan's volumes and its
/// containers. Returns the containers' names. All or nothing: when a service can't be created,
/// the containers, the project and the volumes already made by this import are removed (a
/// volume that existed before stays, so does a project imported into).
pub async fn import(st: &AppState, plan: &Plan, actor: &str) -> R<Vec<String>> {
    check_names(&st.db.lock().unwrap(), plan)?;
    // Volumes this import makes: the file's named ones and each container's own, unless they
    // were already there (data kept from an earlier import), which a cancel never removes.
    let mut fresh = Vec::new();
    let own: Vec<String> = plan
        .services
        .iter()
        .map(|s| docker::volume_name(&s.project))
        .collect();
    for v in plan.volumes.iter().chain(&own) {
        // Only one Docker says is absent: one it couldn't look at is never removed.
        if let Err(bollard::errors::Error::DockerResponseServerError {
            status_code: 404, ..
        }) = st.docker.inspect_volume(v).await
        {
            fresh.push(v.clone());
        }
    }
    let mut made = Vec::new();
    let res = create_all(st, plan, actor, &mut made).await;
    if let Err(e) = res {
        cancel(st, plan, &made, &fresh, actor).await;
        if made.is_empty() {
            return Err(e);
        }
        return Err(format!(
            "{e}. Import annulé, conteneurs supprimés : {}",
            made.join(", ")
        ));
    }
    db::audit(
        &st.db.lock().unwrap(),
        actor,
        "project.compose",
        &format!("{} : {}", plan.stack, made.join(", ")),
    );
    Ok(made)
}

/// The project the import makes: named like the stack, nothing else set (its entry is the
/// first web container, see `db::stack_entry`).
pub fn new_stack(plan: &Plan) -> db::Stack {
    db::Stack {
        name: plan.stack.clone(),
        title: plan.title.clone(),
        created_at: db::now(),
        ..Default::default()
    }
}

/// Each service as a container of the project: its service name is its short name (and its
/// name on the project's network, which joins them all: no links between them).
pub fn new_container(plan: &Plan, s: &Service) -> ops::NewProject {
    ops::NewProject {
        name: s.project.clone(),
        template: "custom".into(),
        image: Some(s.image.clone()),
        ports: s.ports.clone(),
        service: true,
        volumes: s.volumes.join("\n"),
        alias: Some(s.service.clone()),
        command: s.command.clone(),
        entrypoint: s.entrypoint.clone(),
        env: s.env.clone(),
        build: s.build.clone(),
        stack: Some(plan.stack.clone()),
        ..Default::default()
    }
}

async fn create_all(st: &AppState, plan: &Plan, actor: &str, made: &mut Vec<String>) -> R<()> {
    if !plan.into {
        let c = st.db.lock().unwrap();
        db::save_stack(&c, &new_stack(plan)).map_err(|e| format!("{e:#}"))?;
        db::audit(
            &c,
            actor,
            "stack.create",
            &format!("{} (docker-compose.yml)", plan.stack),
        );
    }
    for v in &plan.volumes {
        let opts = bollard::models::VolumeCreateRequest {
            name: Some(v.clone()),
            ..Default::default()
        };
        st.docker
            .create_volume(opts)
            .await
            .map_err(|e| format!("volume {v} : {e}"))?;
    }
    for s in &plan.services {
        ops::create(st, new_container(plan, s), actor)
            .await
            .map_err(|e| format!("service {} : {e}", s.service))?;
        made.push(s.project.clone());
    }
    Ok(())
}

/// Undoes a failed import: its containers (if their build got that far), the project it made,
/// then the volumes it made. The others' data is never touched.
async fn cancel(st: &AppState, plan: &Plan, made: &[String], fresh: &[String], actor: &str) {
    for name in made {
        if let Err(e) = ops::apply(st, name, ops::Change::Delete { keep_data: true }, actor).await {
            tracing::warn!("import annulé : {name} non supprimé : {e}");
        }
    }
    // Deleting its last container removes the project too; not when none was made.
    if !plan.into {
        crate::stacks::forget(st, &plan.stack).await;
    }
    for v in fresh {
        // A build may still be creating the container that holds it: retry for a few seconds.
        for _ in 0..5 {
            match st
                .docker
                .remove_volume(v, None::<bollard::query_parameters::RemoveVolumeOptions>)
                .await
            {
                Ok(()) => break,
                Err(bollard::errors::Error::DockerResponseServerError {
                    status_code: 404, ..
                }) => break,
                Err(_) => tokio::time::sleep(std::time::Duration::from_secs(1)).await,
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeMap;

    fn none() -> BTreeMap<String, String> {
        BTreeMap::new()
    }
    const FILE: &str = r#"
services:
  web:
    image: ghcr.io/example/app:1.2
    ports: ["8080:3000"]
    environment:
      DATABASE_URL: postgres://app:secret@db:5432/app
      REDIS_URL: redis://cache:6379
    depends_on: [db, cache]
  db:
    image: postgres:17
    ports: ["5432:5432"]
    environment:
      - POSTGRES_PASSWORD=secret
      - POSTGRES_USER=app
    volumes:
      - pgdata:/var/lib/postgresql/data
      - ./init.sql:/docker-entrypoint-initdb.d/init.sql
  cache:
    image: redis:7
    command: redis-server --appendonly yes
volumes:
  pgdata:
"#;

    #[test]
    fn services_become_projects() {
        let p = super::parse(FILE, "Shop", "", &none(), |_| false).unwrap();
        assert_eq!(p.stack, "shop");
        let names: Vec<_> = p.services.iter().map(|s| s.project.as_str()).collect();
        assert_eq!(names, ["shop-web", "shop-db", "shop-cache"]);
        let web = &p.services[0];
        assert_eq!(web.ports.len(), 1);
        assert_eq!(web.ports[0].container, 3000);
        assert_eq!(web.env["REDIS_URL"], "redis://cache:6379");
        let db = &p.services[1];
        assert!(db.ports.is_empty(), "a database's port stays private");
        assert_eq!(db.env["POSTGRES_USER"], "app");
        assert_eq!(
            db.volumes,
            ["devhub-vol-shop.pgdata:/var/lib/postgresql/data"]
        );
        assert_eq!(
            p.services[2].command,
            ["redis-server", "--appendonly", "yes"]
        );
        assert!(p.warnings.iter().any(|w| w.contains("./init.sql")));
    }

    #[test]
    fn the_file_becomes_one_project() {
        let p = super::parse(FILE, "Shop", "", &none(), |_| false).unwrap();
        assert!(!p.into);
        let s = super::new_stack(&p);
        assert_eq!(
            (s.name.as_str(), s.entry.as_deref(), s.memory_mb, s.cpus),
            ("shop", None, None, None)
        );
        let made: Vec<_> = p
            .services
            .iter()
            .map(|s| super::new_container(&p, s))
            .collect();
        for (np, sv) in made.iter().zip(&p.services) {
            assert_eq!(np.name, sv.project);
            assert_eq!(
                np.stack.as_deref(),
                Some("shop"),
                "{} is a container of the project",
                np.name
            );
            assert_eq!(
                np.alias.as_deref(),
                Some(sv.service.as_str()),
                "its service name is its short name"
            );
            assert!(
                np.links.is_empty() && np.batch.is_empty(),
                "the project's network joins them, no links"
            );
            assert_eq!((np.template.as_str(), np.service), ("custom", true));
            assert_eq!(np.image.as_deref(), Some(sv.image.as_str()));
        }
        assert_eq!(
            made[1].volumes,
            "devhub-vol-shop.pgdata:/var/lib/postgresql/data"
        );
        assert_eq!(made[2].command, ["redis-server", "--appendonly", "yes"]);
        // Its short names, as the panel shows them once created.
        let short: Vec<String> = made
            .iter()
            .map(|np| {
                crate::db::Project {
                    name: np.name.clone(),
                    alias: np.alias.clone(),
                    stack: np.stack.clone(),
                    ..blank()
                }
                .short_name()
                .to_string()
            })
            .collect();
        assert_eq!(short, ["web", "db", "cache"]);
        // The names a page of DevHub takes can't be a project's.
        // Its identifier is made free instead: never the page's name.
        assert_eq!(
            super::parse(FILE, "new", "", &none(), |_| false)
                .unwrap()
                .stack,
            "new-2"
        );
        // 20 characters at most (its containers' names start with it).
        let long = super::parse(FILE, "a-name-longer-than-20", "", &none(), |_| false).unwrap();
        assert!(
            long.stack.len() <= 20
                && long
                    .services
                    .iter()
                    .all(|s| crate::ops::valid_name(&s.project).is_ok())
        );
        // A free name (« La Boutique ») keeps its look; the identifier is made from it.
        let named = super::parse(FILE, "La Boutique été", "", &none(), |id| {
            id == "la-boutique-ete"
        })
        .unwrap();
        assert_eq!(
            (named.stack.as_str(), named.title.as_str()),
            ("la-boutique-ete-2", "La Boutique été")
        );
        assert_eq!(super::new_stack(&named).title, "La Boutique été");
    }

    #[test]
    fn names_must_be_free() {
        use crate::db;
        let c = db::open(":memory:").unwrap();
        let p = super::parse(FILE, "shop", "", &none(), |_| false).unwrap();
        assert!(super::check_names(&c, &p).is_ok());
        // A project of that name, of one container or several.
        db::save_project(&c, &row("shop")).unwrap();
        assert!(super::check_names(&c, &p)
            .err()
            .unwrap()
            .contains("le projet shop existe déjà"));
        db::delete_project(&c, "shop").unwrap();
        db::save_stack(
            &c,
            &db::Stack {
                name: "shop".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(super::check_names(&c, &p)
            .err()
            .unwrap()
            .contains("le projet shop existe déjà"));
        db::delete_stack(&c, "shop").unwrap();
        // A container of a stack imported before (its projects are still named shop-…).
        db::save_project(
            &c,
            &crate::db::Project {
                alias: Some("db".into()),
                ..row("shop-db")
            },
        )
        .unwrap();
        assert!(super::check_names(&c, &p)
            .err()
            .unwrap()
            .contains("le conteneur shop-db existe déjà"));
    }

    #[test]
    fn services_go_into_an_existing_project() {
        use crate::db;
        let c = db::open(":memory:").unwrap();
        let f = "services:\n  worker:\n    image: alpine\n  cache:\n    image: redis:7\n";
        let p = super::parse_into(f, "boutique", "", &none()).unwrap();
        assert!(p.into);
        let names: Vec<_> = p.services.iter().map(|s| s.project.as_str()).collect();
        assert_eq!(names, ["boutique-worker", "boutique-cache"]);
        assert!(super::check_names(&c, &p)
            .err()
            .unwrap()
            .contains("projet introuvable : boutique"));
        db::save_stack(
            &c,
            &db::Stack {
                name: "boutique".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let web = crate::db::Project {
            stack: Some("boutique".into()),
            ..row("boutique")
        };
        db::save_project(&c, &web).unwrap();
        assert!(
            super::check_names(&c, &p).is_ok(),
            "the project's own name is not in the way"
        );
        // Two containers can't answer to "cache" on its network.
        let redis = crate::db::Project {
            alias: Some("cache".into()),
            stack: Some("boutique".into()),
            ..row("boutique-redis")
        };
        db::save_project(&c, &redis).unwrap();
        assert!(super::check_names(&c, &p)
            .err()
            .unwrap()
            .contains("boutique a déjà un conteneur cache"));
        db::delete_project(&c, "boutique-redis").unwrap();
        db::save_project(&c, &row("boutique-worker")).unwrap();
        assert!(super::check_names(&c, &p)
            .err()
            .unwrap()
            .contains("le conteneur boutique-worker existe déjà"));
        let np = super::new_container(&p, &p.services[0]);
        assert_eq!(
            (np.name.as_str(), np.stack.as_deref(), np.alias.as_deref()),
            ("boutique-worker", Some("boutique"), Some("worker"))
        );
        assert!(super::parse_into(f, "new", "", &none()).is_err());
    }

    /// Without Docker: what lives in DevHub's database is made, and undone when a service
    /// can't be created (its image name is checked before anything reaches Docker).
    #[tokio::test]
    async fn import_makes_the_project_or_nothing() {
        use crate::db;
        let st = state(":memory:");
        let bad = "services:\n  a:\n    image: not valid\n";
        let plan = super::parse(bad, "rb", "", &none(), |_| false).unwrap();
        let err = super::import(&st, &plan, "test").await.unwrap_err();
        assert!(err.starts_with("service a : image invalide"), "{err}");
        assert!(
            db::get_stack(&st.db.lock().unwrap(), "rb").is_none(),
            "no project left behind"
        );
        // Into an existing project: it stays.
        db::save_stack(
            &st.db.lock().unwrap(),
            &db::Stack {
                name: "kept".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let plan = super::parse_into(bad, "kept", "", &none()).unwrap();
        assert!(super::import(&st, &plan, "test").await.is_err());
        assert!(db::get_stack(&st.db.lock().unwrap(), "kept").is_some());
        // Made: one project, its containers in it (their image downloads in the background).
        let plan = super::parse("services:\n  web:\n    image: nginx\n    ports: [\"80\"]\n  db:\n    image: postgres:17\n", "ok", "", &none(), |_| false).unwrap();
        let made = super::import(&st, &plan, "test").await.unwrap();
        assert_eq!(made, ["ok-web", "ok-db"]);
        let c = st.db.lock().unwrap();
        let s = db::get_stack(&c, "ok").expect("the project is made");
        let members = db::stack_members(&c, "ok");
        let mut short: Vec<&str> = members.iter().map(|m| m.short_name()).collect();
        short.sort();
        assert_eq!(short, ["db", "web"]);
        assert!(members.iter().all(|m| m.links.is_empty()));
        assert_eq!(db::stack_entry(&s, &members).unwrap().name, "ok-web");
        drop(c);
        // A second import of the same name is refused before anything is made.
        assert!(super::import(&st, &plan, "test")
            .await
            .unwrap_err()
            .contains("le projet ok existe déjà"));
    }

    #[test]
    fn refuses_what_it_cant_run() {
        assert!(super::parse(
            "services:\n  app:\n    build: .\n",
            "x",
            "",
            &none(),
            |_| false
        )
        .err()
        .unwrap()
        .contains("dépôt Git"));
        assert!(super::parse(
            "services:\n  app:\n    build: ../other\n",
            "x",
            "https://example.com/a.git",
            &none(),
            |_| false
        )
        .err()
        .unwrap()
        .contains("hors du dépôt"));
        assert!(super::parse(
            "services:\n  app:\n    build:\n      dockerfile_inline: FROM alpine\n",
            "x",
            "https://example.com/a.git",
            &none(),
            |_| false
        )
        .is_err());
        assert!(super::parse(
            "services:\n  app:\n    build: .\n",
            "x",
            "git@example.com:a.git",
            &none(),
            |_| false
        )
        .is_err());
        assert!(super::parse(
            "services:\n  app:\n    restart: always\n",
            "x",
            "",
            &none(),
            |_| false
        )
        .err()
        .unwrap()
        .contains("ni « image »"));
        assert!(super::parse("version: '3'\n", "x", "", &none(), |_| false).is_err());
        assert!(super::parse(FILE, "", "", &none(), |_| false).is_err());
    }

    const BUILT: &str = r#"
services:
  api:
    build: ./api/
    image: ghcr.io/example/api
  web:
    build:
      context: apps/web
      dockerfile: docker/Dockerfile.prod
      target: runner
      args:
        NODE_ENV: production
        FROM_HOST:
      ssh: [default]
    ports: ["3000:3000"]
  worker:
    build: https://example.com/worker.git#v2:src
"#;

    #[test]
    fn services_are_built_from_git() {
        let p = super::parse(
            BUILT,
            "app",
            "https://example.com/mono.git#main",
            &none(),
            |_| false,
        )
        .unwrap();
        let api = &p.services[0];
        assert_eq!(
            api.image, "devhub-build/app-api:latest",
            "the built image wins over image:"
        );
        let b = api.build.as_ref().unwrap();
        assert_eq!(
            (b.repo.as_str(), b.git_ref.as_deref(), b.context.as_str()),
            ("https://example.com/mono.git", Some("main"), "api")
        );
        let web = p.services[1].build.as_ref().unwrap();
        assert_eq!(web.context, "apps/web");
        assert_eq!(web.dockerfile.as_deref(), Some("docker/Dockerfile.prod"));
        assert_eq!(web.target.as_deref(), Some("runner"));
        assert_eq!(web.args.len(), 1);
        assert_eq!(web.args["NODE_ENV"], "production");
        assert!(p.warnings.iter().any(|w| w.contains("FROM_HOST")));
        assert!(p.warnings.iter().any(|w| w.contains("build.ssh")));
        assert_eq!(p.services[1].ports[0].container, 3000);
        // A Git URL as context doesn't need the form's repository.
        let worker = p.services[2].build.as_ref().unwrap();
        assert_eq!(
            (
                worker.repo.as_str(),
                worker.git_ref.as_deref(),
                worker.context.as_str()
            ),
            ("https://example.com/worker.git", Some("v2"), "src")
        );
        let alone = super::parse(
            "services:\n  w:\n    build:\n      context: https://example.com/w.git\n",
            "x",
            "",
            &none(),
            |_| false,
        )
        .unwrap();
        assert_eq!(alone.services[0].build.as_ref().unwrap().context, "");
    }

    #[test]
    fn commands_keep_quoted_words() {
        assert_eq!(
            super::split_command(r#"sh -c 'echo "a b"'"#),
            ["sh", "-c", r#"echo "a b""#]
        );
    }

    #[test]
    fn depends_on_and_unknown_keys_are_reported() {
        let p = super::parse(FILE, "shop", "", &none(), |_| false).unwrap();
        let w = p
            .warnings
            .iter()
            .find(|w| w.starts_with("web : « depends_on »"))
            .expect("depends_on is reported");
        assert!(w.contains("db, cache"), "{w}");
        // Long form, and a key DevHub doesn't apply.
        let f = "services:\n  app:\n    image: nginx\n    depends_on:\n      db:\n        condition: service_healthy\n    healthcheck:\n      test: [CMD, true]\n    restart: always\n  db:\n    image: postgres\n";
        let p = super::parse(f, "x", "", &none(), |_| false).unwrap();
        assert!(
            p.warnings
                .iter()
                .any(|w| w.contains("depends_on") && w.contains(" db ")),
            "{:?}",
            p.warnings
        );
        assert!(p
            .warnings
            .iter()
            .any(|w| w == "app : « healthcheck » non pris en charge, ignoré"));
        assert!(
            !p.warnings.iter().any(|w| w.contains("restart")),
            "restart is DevHub's own (autostart)"
        );
        assert!(!p.warnings.iter().any(|w| w.starts_with("db :")));
    }

    #[test]
    fn entrypoint_is_kept() {
        let f = "services:\n  a:\n    image: alpine\n    entrypoint: /bin/sh -c\n    command: [\"echo hi\"]\n  b:\n    image: alpine\n    entrypoint: [\"tini\", \"--\"]\n  c:\n    image: alpine\n    entrypoint: \"\"\n  d:\n    image: alpine\n";
        let p = super::parse(f, "x", "", &none(), |_| false).unwrap();
        assert_eq!(p.services[0].entrypoint, ["/bin/sh", "-c"]);
        assert_eq!(p.services[0].command, ["echo hi"]);
        assert_eq!(p.services[1].entrypoint, ["tini", "--"]);
        assert_eq!(
            p.services[2].entrypoint,
            [""],
            "an empty entrypoint clears the image's"
        );
        assert!(p.services[3].entrypoint.is_empty());
        assert!(
            !p.warnings.iter().any(|w| w.contains("entrypoint")),
            "{:?}",
            p.warnings
        );
    }

    #[test]
    fn env_file_is_read_from_the_page() {
        let f = "services:\n  web:\n    image: nginx\n    env_file: .env\n    environment:\n      MODE: prod\n  worker:\n    image: nginx\n    env_file:\n      - .env\n      - path: ./worker.env\n        required: false\n";
        // Nothing pasted yet: the files are asked for, the required one is reported.
        let p = super::parse(f, "x", "", &none(), |_| false).unwrap();
        assert_eq!(p.env_files, [".env", "./worker.env"]);
        assert_eq!(p.services[1].env_files, [".env", "./worker.env"]);
        assert!(p
            .warnings
            .iter()
            .any(|w| w.starts_with("web : colle le contenu de .env")));
        assert!(
            !p.warnings.iter().any(|w| w.contains("worker.env")),
            "optional file"
        );
        assert!(!p.warnings.iter().any(|w| w.contains("« env_file »")));
        // Pasted: read, environment wins over it, later files over earlier ones.
        let files = BTreeMap::from([
            (
                ".env".to_string(),
                "# base\nMODE=dev\nexport TOKEN=\"a b\" \nURL=http://x # comment\nHOME\n"
                    .to_string(),
            ),
            ("./worker.env".to_string(), "TOKEN='c#d'\n".to_string()),
        ]);
        let p = super::parse(f, "x", "", &files, |_| false).unwrap();
        let web = &p.services[0].env;
        assert_eq!(web["MODE"], "prod");
        assert_eq!(web["TOKEN"], "a b");
        assert_eq!(web["URL"], "http://x");
        assert!(!web.contains_key("HOME"));
        assert!(p
            .warnings
            .iter()
            .any(|w| w.contains("« HOME » sans valeur dans .env")));
        assert_eq!(p.services[1].env["TOKEN"], "c#d");
        assert_eq!(p.services[1].env["MODE"], "dev");
        assert!(!p.warnings.iter().any(|w| w.contains("colle le contenu")));
    }

    #[test]
    fn env_file_syntax() {
        let (env, bare) = super::parse_env_file(
            "A=1\n\n  # x\nB = two words \nC=\"line\\nnext \\\"q\\\"\" # c\nD=\nE=x=y\n",
        );
        assert_eq!(env["A"], "1");
        assert_eq!(env["B"], "two words");
        assert_eq!(env["C"], "line\nnext \"q\"");
        assert_eq!(env["D"], "");
        assert_eq!(env["E"], "x=y");
        assert!(bare.is_empty());
    }

    #[test]
    fn warnings_in_english() {
        let p = super::parse(FILE, "shop", "", &none(), |_| false).unwrap();
        let w = p
            .warnings
            .iter()
            .find(|w| w.contains("depends_on"))
            .unwrap();
        assert_eq!(crate::i18n::dict().plain(w), "web : “depends_on” ignored, it starts at the same time as db, cache: it must wait for them to answer on its own (or be restarted)");
    }

    /// A container row, every field empty: tests set what they need.
    pub(crate) fn blank() -> crate::db::Project {
        crate::db::Project {
            name: String::new(),
            template: "custom".into(),
            image: "alpine".into(),
            git_url: None,
            ports: vec![],
            env: Default::default(),
            mcp_token: String::new(),
            created_at: 0,
            public: false,
            memory_mb: None,
            cpus: None,
            pinned: false,
            mcp_last_used: None,
            service: true,
            mounts: vec![],
            description: String::new(),
            volume: None,
            autostart: true,
            auto_domain: true,
            docker_access: false,
            links: vec![],
            alias: None,
            command: vec![],
            entrypoint: vec![],
            build: None,
            stack: None,
            networks: vec![],
            taken_from: None,
            title: String::new(),
            stack_env: Default::default(),
        }
    }

    pub(crate) fn row(name: &str) -> crate::db::Project {
        crate::db::Project {
            name: name.into(),
            mcp_token: format!("t-{name}"),
            ..blank()
        }
    }

    /// A panel without a domain, its database in `path` (":memory:" for none), its Docker
    /// daemon the machine's: requests fail when there is none.
    pub(crate) fn state(path: &str) -> crate::AppState {
        use std::sync::{Arc, Mutex};
        // No socket: a port where nothing answers, so every request fails at once.
        let docker = bollard::Docker::connect_with_local_defaults()
            .or_else(|_| {
                bollard::Docker::connect_with_http(
                    "http://127.0.0.1:9",
                    2,
                    bollard::API_DEFAULT_VERSION,
                )
            })
            .unwrap();
        let cfg = crate::Config {
            domain: "203.0.113.1".into(),
            origin: "https://203.0.113.1".into(),
            port_range: (20000, 20999),
            memory_bytes: 0,
            nano_cpus: 0,
            bind_ip: "127.0.0.1".into(),
            self_container: None,
            apps_domain: None,
            ip_mode: true,
            host_network: false,
        };
        let webauthn = webauthn_rs::WebauthnBuilder::new(
            "localhost",
            &webauthn_rs::prelude::Url::parse("http://localhost").unwrap(),
        )
        .unwrap()
        .build()
        .unwrap();
        crate::AppState {
            db: Arc::new(Mutex::new(crate::db::open(path).unwrap())),
            docker,
            webauthn: Arc::new(webauthn),
            cfg: Arc::new(cfg),
            setup_token: Default::default(),
            reg_states: Default::default(),
            auth_states: Default::default(),
            update: Default::default(),
            stats: Default::default(),
            handoffs: Default::default(),
            host: Default::default(),
            builds: Default::default(),
            pulls: Default::default(),
            images: Default::default(),
            data_dir: Arc::new(String::new()),
        }
    }

    /// Needs a Docker daemon: `cargo test -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn import_is_all_or_nothing() {
        let docker = bollard::Docker::connect_with_local_defaults().unwrap();
        let path = std::env::temp_dir().join(format!("devhub-compose-{}.db", std::process::id()));
        let st = state(path.to_str().unwrap());
        // Data kept from an earlier import: a cancel must leave it.
        let kept = crate::docker::volume_name("rbk") + ".old";
        let opts = bollard::models::VolumeCreateRequest {
            name: Some(kept.clone()),
            ..Default::default()
        };
        docker.create_volume(opts).await.unwrap();
        // "b" can't be created (its image name is invalid) once "a" is.
        let f = "services:\n  a:\n    image: alpine\n    volumes: [fresh:/x, old:/y]\n  b:\n    image: not valid\n";
        let plan = super::parse(f, "rbk", "", &none(), |_| false).unwrap();
        let err = super::import(&st, &plan, "test").await.unwrap_err();
        assert!(
            err.contains("service b") && err.contains("conteneurs supprimés : rbk-a"),
            "{err}"
        );
        assert!(crate::db::list_projects(&st.db.lock().unwrap())
            .unwrap()
            .is_empty());
        assert!(
            crate::db::get_stack(&st.db.lock().unwrap(), "rbk").is_none(),
            "the project made by the import is removed"
        );
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        assert!(
            docker
                .inspect_container(&crate::docker::container_name("rbk-a"), None)
                .await
                .is_err(),
            "no container left"
        );
        assert!(
            docker
                .inspect_volume(&(crate::docker::volume_name("rbk") + ".fresh"))
                .await
                .is_err(),
            "new volume removed"
        );
        assert!(
            docker
                .inspect_volume(&crate::docker::volume_name("rbk-a"))
                .await
                .is_err(),
            "project volume removed"
        );
        assert!(
            docker.inspect_volume(&kept).await.is_ok(),
            "earlier data kept"
        );
        let _ = docker
            .remove_volume(
                &kept,
                None::<bollard::query_parameters::RemoveVolumeOptions>,
            )
            .await;
        let _ = std::fs::remove_file(path);
    }
}
