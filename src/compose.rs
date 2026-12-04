//! Import of a docker-compose.yml: each service becomes a DevHub project "<stack>-<service>",
//! linked to the other services of the file and answering to its service name on its network,
//! so "db:5432" works as it did with compose. An image to build (`build:`) is built from the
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
    pub stack: String,
    pub services: Vec<Service>,
    /// Named volumes of the file, made as DevHub volumes ("devhub-vol-<stack>.<name>").
    pub volumes: Vec<String>,
    /// Every `env_file` of the file, in order: its content is asked for on the import page.
    pub env_files: Vec<String>,
    /// What is left out, one line each.
    pub warnings: Vec<String>,
}

/// Keys DevHub applies, or that don't change how the service runs here.
const HANDLED: &[&str] = &[
    "image", "build", "ports", "environment", "env_file", "command", "entrypoint", "volumes", "depends_on",
    "restart", "container_name", "expose", "labels", "stdin_open", "tty", "platform", "pull_policy", "logging",
];

/// Images that are databases or caches: their ports stay on the private network.
fn internal_image(image: &str) -> bool {
    let base = image.rsplit('/').next().unwrap_or(image).split([':', '@']).next().unwrap_or("");
    matches!(base, "postgres" | "postgis" | "mysql" | "mariadb" | "mongo" | "redis" | "valkey" | "memcached" | "rabbitmq" | "elasticsearch" | "clickhouse-server")
}

fn slug(s: &str) -> String {
    let s: String = s.to_ascii_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    s.split('-').filter(|x| !x.is_empty()).collect::<Vec<_>>().join("-")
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
        let line = line.strip_prefix("export ").map(str::trim_start).unwrap_or(line);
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
        Value::Mapping(m) => m.get("path").and_then(scalar).map(|p| (p, m.get("required").and_then(Value::as_bool).unwrap_or(true))),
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
        Value::Mapping(m) => (scalar(m.get("target")?)?, m.get("protocol").and_then(scalar)),
        v => {
            let s = scalar(v)?;
            match s.split_once('/') {
                Some((a, b)) => (a.to_string(), Some(b.to_string())),
                None => (s, None),
            }
        }
    };
    let container = spec.rsplit(':').next()?.split('-').next()?.trim().parse().ok()?;
    Some((container, match proto.as_deref() { Some("udp") => Some("udp"), Some("tcp") => Some("tcp"), _ => None }))
}

/// "https://host/repo.git#ref:dir" (a Git URL as build context, Docker's syntax) → the spec.
fn git_context(url: &str) -> R<BuildSpec> {
    let (repo, frag) = match url.split_once('#') {
        Some((r, f)) => (r, f),
        None => (url, ""),
    };
    let (r, dir) = frag.split_once(':').unwrap_or((frag, ""));
    let (repo, git_ref) = imagebuild::parse_repo(&if r.is_empty() { repo.to_string() } else { format!("{repo}#{r}") })?;
    let context = imagebuild::inner_path(dir).ok_or_else(|| format!("dossier « {dir} » hors du dépôt"))?;
    Ok(BuildSpec { repo, git_ref, context, ..Default::default() })
}

/// A service's `build:`, short ("./api") or long (context, dockerfile, target, args). A
/// relative folder is taken in `repo`, the Git repository the file comes from.
fn build_spec(service: &str, v: &Value, repo: Option<&(String, Option<String>)>, warnings: &mut Vec<String>) -> R<BuildSpec> {
    let err = |m: String| format!("service « {service} » : {m}");
    let context = match v {
        Value::Mapping(m) => m.get("context").and_then(scalar).unwrap_or_else(|| ".".into()),
        v => scalar(v).ok_or_else(|| err("« build » illisible".into()))?,
    };
    let mut spec = if context.starts_with("https://") || context.starts_with("git@") || context.starts_with("git://") {
        git_context(&context).map_err(err)?
    } else {
        let Some((url, git_ref)) = repo else {
            return Err(err(format!("l'image se construit depuis « {context} » : indique le dépôt Git qui contient ce fichier (champ « Dépôt Git »)")));
        };
        let context = imagebuild::inner_path(&context).ok_or_else(|| err(format!("dossier « {context} » hors du dépôt")))?;
        BuildSpec { repo: url.clone(), git_ref: git_ref.clone(), context, ..Default::default() }
    };
    let Value::Mapping(m) = v else { return Ok(spec) };
    if m.get("dockerfile_inline").is_some() {
        return Err(err("« dockerfile_inline » non pris en charge : mets le Dockerfile dans le dépôt".into()));
    }
    if let Some(df) = m.get("dockerfile").and_then(scalar).filter(|s| !s.is_empty()) {
        spec.dockerfile = Some(imagebuild::inner_path(&df).filter(|d| !d.is_empty()).ok_or_else(|| err(format!("Dockerfile « {df} » hors du dossier")))?);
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
                    (Some(k), Value::Null) => warnings.push(format!("{service} : argument de construction « {k} » sans valeur, ignoré")),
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
                    None => warnings.push(format!("{service} : argument de construction « {e} » sans valeur, ignoré")),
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
    for key in ["ssh", "secrets", "cache_from", "cache_to", "platforms", "additional_contexts", "network", "extra_hosts", "labels", "shm_size", "tags"] {
        if m.get(key).is_some() {
            warnings.push(format!("{service} : « build.{key} » non pris en charge, ignoré"));
        }
    }
    Ok(spec)
}

/// `repo`: the Git repository the file comes from ("https://…#branche"), for `build:` with
/// a relative folder; empty when none. `files`: the content of the `env_file`s, by their path
/// in the file (pasted on the page).
pub fn parse(yaml: &str, stack: &str, repo: &str, files: &BTreeMap<String, String>) -> R<Plan> {
    let stack = slug(stack);
    if stack.is_empty() || stack.len() > 20 {
        return Err("nom de la pile invalide (a-z, 0-9 et tirets, 20 caractères max)".into());
    }
    let doc: Value = serde_yaml::from_str(yaml).map_err(|e| format!("fichier illisible : {e}"))?;
    let services = doc.get("services").and_then(Value::as_mapping).ok_or("aucune section « services » dans le fichier")?;
    if services.is_empty() || services.len() > 12 {
        return Err("le fichier doit avoir entre 1 et 12 services".into());
    }
    let repo = Some(repo.trim()).filter(|r| !r.is_empty()).map(imagebuild::parse_repo).transpose()?;
    let mut plan = Plan { stack: stack.clone(), services: Vec::new(), volumes: Vec::new(), env_files: Vec::new(), warnings: Vec::new() };
    let named: Vec<String> = doc.get("volumes").and_then(Value::as_mapping).map(|m| m.keys().filter_map(scalar).collect()).unwrap_or_default();
    for (k, v) in services {
        let service = scalar(k).unwrap_or_default();
        let sname = slug(&service);
        let project = format!("{stack}-{sname}");
        if sname.is_empty() || project.len() > 32 {
            return Err(format!("service « {service} » : nom trop long pour « {stack}-… » (32 caractères au total)"));
        }
        // An image to build wins over `image:` (compose would only name the result with it).
        let build = match v.get("build") {
            Some(b) => Some(build_spec(&service, b, repo.as_ref(), &mut plan.warnings)?),
            None => None,
        };
        let image = match (&build, v.get("image").and_then(scalar).filter(|s| !s.is_empty())) {
            (Some(_), _) => imagebuild::tag(&project),
            (None, Some(image)) => image,
            (None, None) => return Err(format!("service « {service} » : ni « image » ni « build »")),
        };
        for key in v.as_mapping().into_iter().flat_map(|m| m.keys()).filter_map(scalar).filter(|k| !HANDLED.contains(&k.as_str())) {
            plan.warnings.push(format!("{service} : « {key} » non pris en charge, ignoré"));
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
                        plan.warnings.push(format!("{service} : variable « {e} » sans valeur, ignorée"));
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
            e => Some(words(e)).filter(|w| !w.is_empty()).unwrap_or_else(|| vec![String::new()]),
        };
        // Ports: a database's stay private (the linked services reach it); the others become
        // web addresses, or public TCP/UDP ports when the file says so.
        let mut ports = Vec::new();
        for p in v.get("ports").and_then(Value::as_sequence).into_iter().flatten() {
            let Some((container, proto)) = port_of(p) else {
                plan.warnings.push(format!("{service} : port « {} » illisible, ignoré", scalar(p).unwrap_or_default()));
                continue;
            };
            if internal_image(&image) {
                plan.warnings.push(format!("{service} : port {container} gardé sur le réseau privé (base de données)"));
                continue;
            }
            ports.push(match proto {
                Some("udp") => PortSpec { container, tcp: false, udp: true },
                _ => PortSpec::http(container),
            });
        }
        // Volumes: named ones become DevHub volumes, anonymous ones the project's own; a
        // folder of the server can't be mounted (nothing of DevHub lives outside Docker).
        let mut volumes = Vec::new();
        for m in v.get("volumes").and_then(Value::as_sequence).into_iter().flatten() {
            let (source, target) = match m {
                Value::Mapping(x) => (x.get("source").and_then(scalar).unwrap_or_default(), x.get("target").and_then(scalar).unwrap_or_default()),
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
        plan.services.push(Service { service, project, image, build, ports, env, command, entrypoint, env_files, volumes });
    }
    let mut seen = std::collections::HashSet::new();
    if let Some(d) = plan.services.iter().find(|s| !seen.insert(s.project.clone())) {
        return Err(format!("deux services donnent le même projet « {} »", d.project));
    }
    Ok(plan)
}

/// Creates the plan's volumes and projects; each is linked to all the others. Returns the
/// project names. All or nothing: when a service can't be created, the projects and volumes
/// already made by this import are removed (a volume that existed before stays).
pub async fn import(st: &AppState, plan: &Plan, actor: &str) -> R<Vec<String>> {
    {
        let c = st.db.lock().unwrap();
        if let Some(s) = plan.services.iter().find(|s| db::get_project(&c, &s.project).ok().flatten().is_some()) {
            return Err(format!("le projet {} existe déjà : choisis un autre nom de pile", s.project));
        }
    }
    // Volumes this import makes: the file's named ones and each project's own, unless they
    // were already there (data kept from an earlier import), which a cancel never removes.
    let mut fresh = Vec::new();
    let own: Vec<String> = plan.services.iter().map(|s| docker::volume_name(&s.project)).collect();
    for v in plan.volumes.iter().chain(&own) {
        if st.docker.inspect_volume(v).await.is_err() {
            fresh.push(v.clone());
        }
    }
    let mut made = Vec::new();
    let res = create_all(st, plan, actor, &mut made).await;
    if let Err(e) = res {
        cancel(st, &made, &fresh, actor).await;
        if made.is_empty() {
            return Err(e);
        }
        return Err(format!("{e}. Import annulé, projets supprimés : {}", made.join(", ")));
    }
    db::audit(&st.db.lock().unwrap(), actor, "project.compose", &format!("{} : {}", plan.stack, made.join(", ")));
    Ok(made)
}

async fn create_all(st: &AppState, plan: &Plan, actor: &str, made: &mut Vec<String>) -> R<()> {
    for v in &plan.volumes {
        let opts = bollard::volume::CreateVolumeOptions { name: v.clone(), ..Default::default() };
        st.docker.create_volume(opts).await.map_err(|e| format!("volume {v} : {e}"))?;
    }
    let names: Vec<String> = plan.services.iter().map(|s| s.project.clone()).collect();
    for s in &plan.services {
        let others: Vec<String> = names.iter().filter(|n| **n != s.project).cloned().collect();
        let np = ops::NewProject {
            name: s.project.clone(),
            template: "custom".into(),
            image: Some(s.image.clone()),
            git_url: None,
            ports: s.ports.clone(),
            service: true,
            volumes: s.volumes.join("\n"),
            web_port: None,
            links: others.clone(),
            alias: Some(s.service.clone()).filter(|a| *a != s.project),
            command: s.command.clone(),
            entrypoint: s.entrypoint.clone(),
            batch: others,
            env: s.env.clone(),
            build: s.build.clone(),
            stack: None,
        };
        ops::create(st, np, actor).await.map_err(|e| format!("service {} : {e}", s.service))?;
        made.push(s.project.clone());
    }
    Ok(())
}

/// Undoes a failed import: its projects (their container, if their build got that far), then
/// the volumes it made. The others' data is never touched.
async fn cancel(st: &AppState, made: &[String], fresh: &[String], actor: &str) {
    for name in made {
        if let Err(e) = ops::apply(st, name, ops::Change::Delete { keep_data: true }, actor).await {
            tracing::warn!("import annulé : {name} non supprimé : {e}");
        }
    }
    for v in fresh {
        // A build may still be creating the container that holds it: retry for a few seconds.
        for _ in 0..5 {
            match st.docker.remove_volume(v, None).await {
                Ok(()) => break,
                Err(bollard::errors::Error::DockerResponseServerError { status_code: 404, .. }) => break,
                Err(_) => tokio::time::sleep(std::time::Duration::from_secs(1)).await,
            }
        }
    }
}

#[cfg(test)]
mod tests {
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
        let p = super::parse(FILE, "Shop", "", &none()).unwrap();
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
        assert_eq!(db.volumes, ["devhub-vol-shop.pgdata:/var/lib/postgresql/data"]);
        assert_eq!(p.services[2].command, ["redis-server", "--appendonly", "yes"]);
        assert!(p.warnings.iter().any(|w| w.contains("./init.sql")));
    }

    #[test]
    fn refuses_what_it_cant_run() {
        assert!(super::parse("services:\n  app:\n    build: .\n", "x", "", &none()).err().unwrap().contains("dépôt Git"));
        assert!(super::parse("services:\n  app:\n    build: ../other\n", "x", "https://example.com/a.git", &none()).err().unwrap().contains("hors du dépôt"));
        assert!(super::parse("services:\n  app:\n    build:\n      dockerfile_inline: FROM alpine\n", "x", "https://example.com/a.git", &none()).is_err());
        assert!(super::parse("services:\n  app:\n    build: .\n", "x", "git@example.com:a.git", &none()).is_err());
        assert!(super::parse("services:\n  app:\n    restart: always\n", "x", "", &none()).err().unwrap().contains("ni « image »"));
        assert!(super::parse("version: '3'\n", "x", "", &none()).is_err());
        assert!(super::parse(FILE, "", "", &none()).is_err());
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
        let p = super::parse(BUILT, "app", "https://example.com/mono.git#main", &none()).unwrap();
        let api = &p.services[0];
        assert_eq!(api.image, "devhub-build/app-api:latest", "the built image wins over image:");
        let b = api.build.as_ref().unwrap();
        assert_eq!((b.repo.as_str(), b.git_ref.as_deref(), b.context.as_str()), ("https://example.com/mono.git", Some("main"), "api"));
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
        assert_eq!((worker.repo.as_str(), worker.git_ref.as_deref(), worker.context.as_str()), ("https://example.com/worker.git", Some("v2"), "src"));
        let alone = super::parse("services:\n  w:\n    build:\n      context: https://example.com/w.git\n", "x", "", &none()).unwrap();
        assert_eq!(alone.services[0].build.as_ref().unwrap().context, "");
    }

    #[test]
    fn commands_keep_quoted_words() {
        assert_eq!(super::split_command(r#"sh -c 'echo "a b"'"#), ["sh", "-c", r#"echo "a b""#]);
    }

    #[test]
    fn depends_on_and_unknown_keys_are_reported() {
        let p = super::parse(FILE, "shop", "", &none()).unwrap();
        let w = p.warnings.iter().find(|w| w.starts_with("web : « depends_on »")).expect("depends_on is reported");
        assert!(w.contains("db, cache"), "{w}");
        // Long form, and a key DevHub doesn't apply.
        let f = "services:\n  app:\n    image: nginx\n    depends_on:\n      db:\n        condition: service_healthy\n    healthcheck:\n      test: [CMD, true]\n    restart: always\n  db:\n    image: postgres\n";
        let p = super::parse(f, "x", "", &none()).unwrap();
        assert!(p.warnings.iter().any(|w| w.contains("depends_on") && w.contains(" db ")), "{:?}", p.warnings);
        assert!(p.warnings.iter().any(|w| w == "app : « healthcheck » non pris en charge, ignoré"));
        assert!(!p.warnings.iter().any(|w| w.contains("restart")), "restart is DevHub's own (autostart)");
        assert!(!p.warnings.iter().any(|w| w.starts_with("db :")));
    }

    #[test]
    fn entrypoint_is_kept() {
        let f = "services:\n  a:\n    image: alpine\n    entrypoint: /bin/sh -c\n    command: [\"echo hi\"]\n  b:\n    image: alpine\n    entrypoint: [\"tini\", \"--\"]\n  c:\n    image: alpine\n    entrypoint: \"\"\n  d:\n    image: alpine\n";
        let p = super::parse(f, "x", "", &none()).unwrap();
        assert_eq!(p.services[0].entrypoint, ["/bin/sh", "-c"]);
        assert_eq!(p.services[0].command, ["echo hi"]);
        assert_eq!(p.services[1].entrypoint, ["tini", "--"]);
        assert_eq!(p.services[2].entrypoint, [""], "an empty entrypoint clears the image's");
        assert!(p.services[3].entrypoint.is_empty());
        assert!(!p.warnings.iter().any(|w| w.contains("entrypoint")), "{:?}", p.warnings);
    }

    #[test]
    fn env_file_is_read_from_the_page() {
        let f = "services:\n  web:\n    image: nginx\n    env_file: .env\n    environment:\n      MODE: prod\n  worker:\n    image: nginx\n    env_file:\n      - .env\n      - path: ./worker.env\n        required: false\n";
        // Nothing pasted yet: the files are asked for, the required one is reported.
        let p = super::parse(f, "x", "", &none()).unwrap();
        assert_eq!(p.env_files, [".env", "./worker.env"]);
        assert_eq!(p.services[1].env_files, [".env", "./worker.env"]);
        assert!(p.warnings.iter().any(|w| w.starts_with("web : colle le contenu de .env")));
        assert!(!p.warnings.iter().any(|w| w.contains("worker.env")), "optional file");
        assert!(!p.warnings.iter().any(|w| w.contains("« env_file »")));
        // Pasted: read, environment wins over it, later files over earlier ones.
        let files = BTreeMap::from([
            (".env".to_string(), "# base\nMODE=dev\nexport TOKEN=\"a b\" \nURL=http://x # comment\nHOME\n".to_string()),
            ("./worker.env".to_string(), "TOKEN='c#d'\n".to_string()),
        ]);
        let p = super::parse(f, "x", "", &files).unwrap();
        let web = &p.services[0].env;
        assert_eq!(web["MODE"], "prod");
        assert_eq!(web["TOKEN"], "a b");
        assert_eq!(web["URL"], "http://x");
        assert!(!web.contains_key("HOME"));
        assert!(p.warnings.iter().any(|w| w.contains("« HOME » sans valeur dans .env")));
        assert_eq!(p.services[1].env["TOKEN"], "c#d");
        assert_eq!(p.services[1].env["MODE"], "dev");
        assert!(!p.warnings.iter().any(|w| w.contains("colle le contenu")));
    }

    #[test]
    fn env_file_syntax() {
        let (env, bare) = super::parse_env_file("A=1\n\n  # x\nB = two words \nC=\"line\\nnext \\\"q\\\"\" # c\nD=\nE=x=y\n");
        assert_eq!(env["A"], "1");
        assert_eq!(env["B"], "two words");
        assert_eq!(env["C"], "line\nnext \"q\"");
        assert_eq!(env["D"], "");
        assert_eq!(env["E"], "x=y");
        assert!(bare.is_empty());
    }

    #[test]
    fn warnings_in_english() {
        let p = super::parse(FILE, "shop", "", &none()).unwrap();
        let w = p.warnings.iter().find(|w| w.contains("depends_on")).unwrap();
        assert_eq!(crate::i18n::dict().plain(w), "web : “depends_on” ignored, it starts at the same time as db, cache: it must wait for them to answer on its own (or be restarted)");
    }

    /// Needs a Docker daemon: `cargo test -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn import_is_all_or_nothing() {
        use std::sync::{Arc, Mutex};
        let docker = bollard::Docker::connect_with_local_defaults().unwrap();
        let path = std::env::temp_dir().join(format!("devhub-compose-{}.db", std::process::id()));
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
        let webauthn = webauthn_rs::WebauthnBuilder::new("localhost", &webauthn_rs::prelude::Url::parse("http://localhost").unwrap()).unwrap().build().unwrap();
        let st = crate::AppState {
            db: Arc::new(Mutex::new(crate::db::open(path.to_str().unwrap()).unwrap())),
            docker: docker.clone(),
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
        };
        // Data kept from an earlier import: a cancel must leave it.
        let kept = crate::docker::volume_name("rbk") + ".old";
        let opts = bollard::volume::CreateVolumeOptions { name: kept.clone(), ..Default::default() };
        docker.create_volume(opts).await.unwrap();
        // "b" can't be created (its image name is invalid) once "a" is.
        let f = "services:\n  a:\n    image: alpine\n    volumes: [fresh:/x, old:/y]\n  b:\n    image: not valid\n";
        let plan = super::parse(f, "rbk", "", &none()).unwrap();
        let err = super::import(&st, &plan, "test").await.unwrap_err();
        assert!(err.contains("service b") && err.contains("projets supprimés : rbk-a"), "{err}");
        assert!(crate::db::list_projects(&st.db.lock().unwrap()).unwrap().is_empty());
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        assert!(docker.inspect_container(&crate::docker::container_name("rbk-a"), None).await.is_err(), "no container left");
        assert!(docker.inspect_volume(&(crate::docker::volume_name("rbk") + ".fresh")).await.is_err(), "new volume removed");
        assert!(docker.inspect_volume(&crate::docker::volume_name("rbk-a")).await.is_err(), "project volume removed");
        assert!(docker.inspect_volume(&kept).await.is_ok(), "earlier data kept");
        let _ = docker.remove_volume(&kept, None).await;
        let _ = std::fs::remove_file(path);
    }
}
