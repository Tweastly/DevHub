//! Import of a docker-compose.yml: each service becomes a DevHub project "<stack>-<service>",
//! linked to the other services of the file and answering to its service name on its network,
//! so "db:5432" works as it did with compose. What can't live in DevHub (an image to build,
//! a folder of the server) is listed, never applied silently.

use crate::ops::{self, PortSpec};
use crate::{db, docker, AppState};
use serde_yaml::Value;
use std::collections::BTreeMap;

type R<T> = Result<T, String>;

/// One service, as it will be created.
pub struct Service {
    pub service: String,
    pub project: String,
    pub image: String,
    pub ports: Vec<PortSpec>,
    pub env: BTreeMap<String, String>,
    pub command: Vec<String>,
    /// "volume:path" lines for `ops::parse_volumes`.
    pub volumes: Vec<String>,
}

pub struct Plan {
    pub stack: String,
    pub services: Vec<Service>,
    /// Named volumes of the file, made as DevHub volumes ("devhub-vol-<stack>.<name>").
    pub volumes: Vec<String>,
    /// What is left out, one line each.
    pub warnings: Vec<String>,
}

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

pub fn parse(yaml: &str, stack: &str) -> R<Plan> {
    let stack = slug(stack);
    if stack.is_empty() || stack.len() > 20 {
        return Err("nom de la pile invalide (a-z, 0-9 et tirets, 20 caractères max)".into());
    }
    let doc: Value = serde_yaml::from_str(yaml).map_err(|e| format!("fichier illisible : {e}"))?;
    let services = doc.get("services").and_then(Value::as_mapping).ok_or("aucune section « services » dans le fichier")?;
    if services.is_empty() || services.len() > 12 {
        return Err("le fichier doit avoir entre 1 et 12 services".into());
    }
    let mut plan = Plan { stack: stack.clone(), services: Vec::new(), volumes: Vec::new(), warnings: Vec::new() };
    let named: Vec<String> = doc.get("volumes").and_then(Value::as_mapping).map(|m| m.keys().filter_map(scalar).collect()).unwrap_or_default();
    let ignored = ["networks", "deploy", "healthcheck", "env_file", "entrypoint", "user", "working_dir", "extra_hosts", "secrets", "configs", "privileged", "cap_add", "devices"];
    for (k, v) in services {
        let service = scalar(k).unwrap_or_default();
        let sname = slug(&service);
        let project = format!("{stack}-{sname}");
        if sname.is_empty() || project.len() > 32 {
            return Err(format!("service « {service} » : nom trop long pour « {stack}-… » (32 caractères au total)"));
        }
        let Some(image) = v.get("image").and_then(scalar).filter(|s| !s.is_empty()) else {
            return Err(format!("service « {service} » : pas d'image. DevHub ne construit pas encore les images (build:) : publie-la (GitHub, Docker Hub) et indique « image: »."));
        };
        if v.get("build").is_some() {
            plan.warnings.push(format!("{service} : « build » ignoré, l'image {image} est utilisée telle quelle"));
        }
        for key in ignored.iter().filter(|k| v.get(**k).is_some()) {
            plan.warnings.push(format!("{service} : « {key} » non pris en charge, ignoré"));
        }
        // Environment: a map or a list of KEY=VALUE.
        let mut env = BTreeMap::new();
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
        let command = match v.get("command") {
            Some(Value::Sequence(l)) => l.iter().filter_map(scalar).collect(),
            Some(c) => scalar(c).map(|s| split_command(&s)).unwrap_or_default(),
            None => Vec::new(),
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
        plan.services.push(Service { service, project, image, ports, env, command, volumes });
    }
    let mut seen = std::collections::HashSet::new();
    if let Some(d) = plan.services.iter().find(|s| !seen.insert(s.project.clone())) {
        return Err(format!("deux services donnent le même projet « {} »", d.project));
    }
    Ok(plan)
}

/// Creates the plan's volumes and projects; each is linked to all the others. Returns the
/// project names. Stops at the first error (the projects already made stay, with their links).
pub async fn import(st: &AppState, plan: &Plan, actor: &str) -> R<Vec<String>> {
    {
        let c = st.db.lock().unwrap();
        if let Some(s) = plan.services.iter().find(|s| db::get_project(&c, &s.project).ok().flatten().is_some()) {
            return Err(format!("le projet {} existe déjà : choisis un autre nom de pile", s.project));
        }
    }
    for v in &plan.volumes {
        let opts = bollard::volume::CreateVolumeOptions { name: v.clone(), ..Default::default() };
        st.docker.create_volume(opts).await.map_err(|e| format!("volume {v} : {e}"))?;
    }
    let names: Vec<String> = plan.services.iter().map(|s| s.project.clone()).collect();
    let mut made = Vec::new();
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
            batch: others,
            env: s.env.clone(),
        };
        ops::create(st, np, actor).await.map_err(|e| format!("{} : {e}", s.service))?;
        made.push(s.project.clone());
    }
    db::audit(&st.db.lock().unwrap(), actor, "project.compose", &format!("{} : {}", plan.stack, made.join(", ")));
    Ok(made)
}

#[cfg(test)]
mod tests {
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
        let p = super::parse(FILE, "Shop").unwrap();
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
        assert!(super::parse("services:\n  app:\n    build: .\n", "x").err().unwrap().contains("build"));
        assert!(super::parse("version: '3'\n", "x").is_err());
        assert!(super::parse(FILE, "").is_err());
    }

    #[test]
    fn commands_keep_quoted_words() {
        assert_eq!(super::split_command(r#"sh -c 'echo "a b"'"#), ["sh", "-c", r#"echo "a b""#]);
    }
}
