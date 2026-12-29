//! The MCP server at /mcp: Claude works in DevHub with the rights of the profile that
//! authorized it (OAuth, see oauth.rs): the whole panel for an administrator, only its
//! projects and rights otherwise. Off by default; the switch on /ia turns it on and
//! off without changing the URL. Passkeys, profiles and authorizations stay out of reach,
//! so Claude can never lock anyone out.

use crate::mcp::{project_tool, text};
use crate::ops::{self, Change};
use crate::{auth, db, docker, mcp_ui, proxy, stacks, updater, AppState};
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::Json;
use axum_extra::extract::CookieJar;
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// Setting: Claude's access is on.
pub const ENABLED: &str = "claude_access";
pub const LAST_USED: &str = "admin_mcp_last_used";

pub fn enabled(st: &AppState) -> bool {
    db::setting(&st.db.lock().unwrap(), ENABLED).is_some()
}

pub async fn handle(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<Value>,
) -> Response {
    let Some((who, client)) = crate::oauth::bearer_profile(&st, &headers) else {
        return crate::oauth::unauthorized(&st, "connexion requise");
    };
    if !enabled(&st) {
        return (StatusCode::FORBIDDEN, Json(json!({ "error": "access_denied", "error_description": "l'accès des assistants IA est coupé dans DevHub" }))).into_response();
    }
    let _ = db::set_setting(
        &st.db.lock().unwrap(),
        LAST_USED,
        Some(&db::now().to_string()),
    );
    let Some(id) = req.get("id").cloned() else {
        return StatusCode::ACCEPTED.into_response();
    };
    let method = req["method"].as_str().unwrap_or("");
    let params = req.get("params").cloned().unwrap_or(json!({}));
    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": params["protocolVersion"].as_str().unwrap_or("2025-06-18"),
            "capabilities": { "tools": {}, "resources": {}, "extensions": { "io.modelcontextprotocol/ui": {} } },
            "serverInfo": { "name": "devhub-admin", "version": env!("CARGO_PKG_VERSION") },
            "instructions": format!(
                "Tu travailles dans DevHub ({}) avec les droits du profil « {} » ({}). Selon ces droits, tu peux créer, configurer, redémarrer et supprimer des projets, \
                 et travailler dans leurs conteneurs (paramètre `project`). Chaque projet est servi sur \
                 https://<projet>.{} (premier port) et https://<projet>-<port>.{}. \
                 Un projet peut regrouper plusieurs conteneurs (front, API, cache, base…) : list_projects les montre sous `containers`, \
                 ils se joignent par leur nom court sur le réseau du projet, et les outils qui agissent sur un conteneur \
                 (logs, set_env, run_command…) prennent son nom complet (<projet>-<nom>). \
                 create_project rend la main tout de suite : l'image se télécharge en arrière-plan, \
                 vérifie avec get_project que l'état passe à running avant d'y lancer des commandes. \
                 Demande confirmation à l'utilisateur avant toute suppression.",
                st.cfg.origin, who.name, who.role(), proxy::base_host(&st), proxy::base_host(&st))
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools_for(&who) })),
        "tools/call" => Ok(call(&st, &who, &db::ai_actor(&client), &params).await),
        "resources/list" => Ok(mcp_ui::list()),
        "resources/templates/list" => Ok(json!({ "resourceTemplates": [] })),
        "resources/read" => {
            let uri = params["uri"].as_str().unwrap_or("");
            mcp_ui::read(uri).ok_or_else(
                || json!({ "code": -32002, "message": format!("resource not found: {uri}") }),
            )
        }
        _ => Err(json!({ "code": -32601, "message": format!("method not found: {method}") })),
    };
    let body = match result {
        Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
        Err(e) => json!({ "jsonrpc": "2.0", "id": id, "error": e }),
    };
    Json(body).into_response()
}

fn project_prop() -> Value {
    json!({ "type": "string", "description": "Nom du projet (pour un conteneur d'un projet de plusieurs conteneurs : son nom complet, ex. boutique-api)" })
}

fn tools() -> Value {
    let p = project_prop();
    let mut list = vec![
        json!({ "name": "list_projects", "description": "Liste tous les projets avec leur état, image, URLs et accès. Un projet de plusieurs conteneurs liste les siens sous containers : nom complet (pour les outils d'un conteneur), nom court (son nom sur le réseau du projet), image et état.",
                "inputSchema": { "type": "object", "properties": {} } }),
        json!({ "name": "show_projects", "description": "Montre à l'utilisateur ses projets dans une carte interactive : état, CPU, RAM, boutons Démarrer, Arrêter et Redémarrer. À utiliser quand il demande à voir ses projets ou leur état ; pour ton propre besoin (noms, images, URLs), prends list_projects. La carte montre déjà la liste : ne la recopie pas, dis seulement ce qui mérite son attention.",
                "inputSchema": { "type": "object", "properties": {} }, "annotations": { "readOnlyHint": true } }),
        json!({ "name": "show_logs", "description": "Montre à l'utilisateur les journaux d'un conteneur dans une carte interactive : dernières lignes, plein écran, filtre des erreurs. À utiliser quand il demande à voir des journaux ou pourquoi un projet est tombé ; pour ton propre besoin, prends logs. Ne recopie pas les lignes : explique ce qu'elles disent.",
                "inputSchema": { "type": "object", "properties": {
                    "project": { "type": "string", "description": "Nom du conteneur, ou d'un projet de plusieurs conteneurs (celui en erreur est alors montré)" }
                }, "required": ["project"] }, "annotations": { "readOnlyHint": true } }),
        json!({ "name": "show_server", "description": "Montre à l'utilisateur l'état du serveur dans une carte : CPU, mémoire, disque et mémoire de chaque projet. À utiliser quand il demande si le serveur tient le coup ou ce qui prend de la place ; les limites et le total alloué sont dans server_resources. La carte montre déjà les chiffres : dis seulement ce qui mérite son attention.",
                "inputSchema": { "type": "object", "properties": {} }, "annotations": { "readOnlyHint": true } }),
        json!({ "name": "get_project", "description": "Détails d'un projet : état, CPU/RAM, ports, URLs, variables d'environnement. Pour un projet de plusieurs conteneurs : son adresse, son conteneur d'entrée, son plafond, ses chemins et ses conteneurs ; container donne le détail de l'un d'eux. Le détail d'un conteneur indique son projet (stack).",
                "inputSchema": { "type": "object", "properties": {
                    "project": p, "container": { "type": "string", "description": "Projet de plusieurs conteneurs : le conteneur à détailler (nom court ou complet)" }
                }, "required": ["project"] } }),
        json!({ "name": "list_templates", "description": "Modèles disponibles pour create_project.",
                "inputSchema": { "type": "object", "properties": {} } }),
        json!({ "name": "create_project",
                "description": "Crée un projet (conteneur isolé). template : un modèle de list_templates, ou \"custom\" avec image. Le modèle \"site\" génère une page web servie sur 8000. Le modèle \"minecraft\" crée un serveur Minecraft Java (Paper) joignable en TCP sur 25565 ; règle TYPE, VERSION, MOTD… avec set_env et la RAM avec set_resources. Le modèle \"pocketmine\" crée un serveur Minecraft Bedrock (PocketMine-MP) joignable en UDP sur 19132 ; ses réglages sont dans /workspace/server.properties et ses plugins (.phar) dans /workspace/plugins (redémarrer après).",
                "inputSchema": { "type": "object", "properties": {
                    "name": { "type": "string", "description": "Identifiant : a-z, 0-9, -, 32 max ; avec project, le nom court du conteneur (api, worker…)" },
                    "title": { "type": "string", "description": "Nom affiché dans DevHub, libre (majuscules, espaces, accents ; 60 max). Optionnel : sinon l'identifiant" },
                    "project": { "type": "string", "description": "Projet de plusieurs conteneurs où ajouter ce conteneur (optionnel) : il s'appelle alors <projet>-<name>, rejoint le réseau du projet et les autres conteneurs le joignent par name" },
                    "template": { "type": "string" },
                    "image": { "type": "string", "description": "Image Docker si template = custom" },
                    "git_url": { "type": "string", "description": "Dépôt cloné dans /workspace (optionnel)" },
                    "service": { "type": "boolean", "description": "Pour template = custom : true (défaut) lance la commande de l'image, sa console est son entrée standard ; false = conteneur de dev qui lance /workspace/start.sh" },
                    "volumes": { "type": "string", "description": "Volumes en plus de /workspace, séparés par des virgules : « /chemin » crée un volume dédié, « volume:/chemin » monte un volume DevHub existant (ex. celui d'un projet supprimé : ancien-projet:/data)" },
                    "ports": { "type": "array", "items": { "type": ["integer", "string"] }, "description": "Ports du conteneur à exposer : 3000 (web, via sous-domaine HTTPS), \"25565/tcp\" (TCP public, Minecraft Java) ou \"19132/udp\" (UDP public, Minecraft Bedrock / PocketMine)" }
                }, "required": ["name", "template"] } }),
        json!({ "name": "project_action", "description": "start, stop, restart ou rebuild (recrée le conteneur, /workspace est conservé). Sur un projet de plusieurs conteneurs, start, stop et restart agissent sur tous ses conteneurs (bases de données d'abord) ; rebuild se fait conteneur par conteneur (nom complet).",
                "inputSchema": { "type": "object", "properties": {
                    "project": p, "action": { "type": "string", "enum": ["start", "stop", "restart", "rebuild"] }
                }, "required": ["project", "action"] } }),
        json!({ "name": "set_ports", "description": "Remplace la liste des ports exposés (rebuild automatique).",
                "inputSchema": { "type": "object", "properties": {
                    "project": p, "ports": { "type": "array", "items": { "type": ["integer", "string"] }, "description": "3000 (web), \"25565/tcp\" (TCP public) ou \"19132/udp\" (UDP public)" }
                }, "required": ["project", "ports"] } }),
        json!({ "name": "set_env", "description": "Remplace toutes les variables d'environnement (rebuild automatique).",
                "inputSchema": { "type": "object", "properties": {
                    "project": p, "env": { "type": "object", "additionalProperties": { "type": "string" } }
                }, "required": ["project", "env"] } }),
        json!({ "name": "set_public", "description": "Rend les sous-domaines du projet publics (true) ou privés, protégés par passkey (false).",
                "inputSchema": { "type": "object", "properties": {
                    "project": p, "public": { "type": "boolean" }
                }, "required": ["project", "public"] } }),
        json!({ "name": "set_resources", "description": "Limites RAM (Mo) et CPU (cœurs, ex. 1.5) du projet, appliquées à chaud. Omettre un champ (ou null) = revenir au défaut. Voir server_resources pour les maximums.",
                "inputSchema": { "type": "object", "properties": {
                    "project": p, "memory_mb": { "type": ["integer", "null"] }, "cpus": { "type": ["number", "null"] }
                }, "required": ["project"] } }),
        json!({ "name": "update_project", "description": "Change les réglages généraux d'un projet ; seuls les champs donnés changent. title : nom affiché (libre). name : change l'identifiant (conteneur recréé, données, volumes et domaines personnalisés gardés, l'adresse automatique change). description : une phrase (140 max). color : teinte 0-359 de l'avatar et des graphiques. autostart : relancé au démarrage du serveur. pinned : épinglé dans la barre latérale (un projet, jamais un conteneur d'un projet de plusieurs conteneurs ; pour celui-ci, seuls title, description et pinned). mode : \"service\" (commande de l'image) ou \"dev\" (conteneur qui lance /workspace/start.sh), recrée le conteneur.",
                "inputSchema": { "type": "object", "properties": {
                    "project": p,
                    "name": { "type": "string", "description": "Nouvel identifiant : a-z, 0-9, -, 32 max (adresse et conteneur changent)" },
                    "title": { "type": "string", "description": "Nom affiché, libre (majuscules, espaces, accents ; 60 max) : rien d'autre ne change" },
                    "description": { "type": "string" },
                    "color": { "type": "integer", "minimum": 0, "maximum": 359 },
                    "autostart": { "type": "boolean" },
                    "pinned": { "type": "boolean" },
                    "mode": { "type": "string", "enum": ["service", "dev"] },
                    "auto_domain": { "type": "boolean", "description": "false : coupe l'adresse automatique <projet>.<domaine> (et <projet>-<port>), seuls les domaines personnalisés répondent" }
                }, "required": ["project"] } }),
        json!({ "name": "set_volumes", "description": "Remplace les volumes montés en plus de /workspace (conteneur recréé). Séparés par des virgules : « /chemin » crée un volume dédié, « volume:/chemin » monte un volume existant (voir list_volumes). Un volume retiré n'est pas effacé.",
                "inputSchema": { "type": "object", "properties": {
                    "project": p, "volumes": { "type": "string", "description": "ex. \"/data, partage:/srv/shared\" ; vide = aucun" }
                }, "required": ["project", "volumes"] } }),
        json!({ "name": "list_volumes", "description": "Volumes DevHub du serveur, avec les projets qui les montent (orphelin = aucun).",
                "inputSchema": { "type": "object", "properties": {} } }),
        json!({ "name": "delete_volume", "description": "Supprime définitivement un volume orphelin (refusé s'il est monté). DEMANDE CONFIRMATION à l'utilisateur avant : les données sont perdues.",
                "inputSchema": { "type": "object", "properties": { "volume": { "type": "string", "description": "Nom complet (devhub-vol-…) ou court" } }, "required": ["volume"] } }),
        json!({ "name": "list_images", "description": "Images Docker : le catalogue « Mes images » (proposé à la création) et celles présentes sur le serveur, avec taille et projets qui les utilisent.",
                "inputSchema": { "type": "object", "properties": {} } }),
        json!({ "name": "pull_image", "description": "Télécharge une image Docker sur le serveur, en arrière-plan (ghcr.io privé : avec le compte GitHub connecté).",
                "inputSchema": { "type": "object", "properties": { "image": { "type": "string" } }, "required": ["image"] } }),
        json!({ "name": "save_catalog_image", "description": "Ajoute ou modifie une image de « Mes images » (téléchargée si absente).",
                "inputSchema": { "type": "object", "properties": {
                    "image": { "type": "string" },
                    "label": { "type": "string", "description": "Nom affiché (défaut : tiré de l'image)" },
                    "ports": { "type": "string", "description": "Ports par défaut, ex. \"3000, 19132/udp\"" },
                    "volumes": { "type": "string", "description": "Chemins à garder dans un volume, ex. \"/data\"" },
                    "service": { "type": "boolean", "default": true }
                }, "required": ["image"] } }),
        json!({ "name": "remove_catalog_image", "description": "Retire une image de « Mes images » (l'image reste sur le serveur).",
                "inputSchema": { "type": "object", "properties": { "image": { "type": "string" } }, "required": ["image"] } }),
        json!({ "name": "github_repos", "description": "Dépôts du compte GitHub connecté dans DevHub (pour git_url de create_project ; les privés sont clonés avec ce compte).",
                "inputSchema": { "type": "object", "properties": {} } }),
        json!({ "name": "server_resources", "description": "Capacité du serveur (cœurs, RAM) et total alloué aux projets.",
                "inputSchema": { "type": "object", "properties": {} } }),
        json!({ "name": "add_domain", "description": "Sert un projet sur un sous-domaine personnalisé : host = juste le nom (ex. \"new\" → new.<domaine racine>, voir l'URL renvoyée). port : un des ports exposés (défaut : le premier).",
                "inputSchema": { "type": "object", "properties": {
                    "project": p, "host": { "type": "string" }, "port": { "type": "integer" }
                }, "required": ["project", "host"] } }),
        json!({ "name": "remove_domain", "description": "Retire un domaine personnalisé d'un projet.",
                "inputSchema": { "type": "object", "properties": {
                    "project": p, "host": { "type": "string" }
                }, "required": ["project", "host"] } }),
        json!({ "name": "delete_project", "description": "Supprime un projet. DEMANDE CONFIRMATION à l'utilisateur avant. keep_data garde le volume /workspace. Un projet de plusieurs conteneurs est supprimé avec tous ses conteneurs ; pour n'en supprimer qu'un, donne son nom complet.",
                "inputSchema": { "type": "object", "properties": {
                    "project": p, "keep_data": { "type": "boolean", "default": false }
                }, "required": ["project"] } }),
        json!({ "name": "group_containers", "description": "Regroupe des conteneurs existants (projets d'un seul conteneur, services d'un ancien import docker-compose) en un projet de plusieurs conteneurs, sans les recréer : ils rejoignent le réseau du projet et s'y joignent par leur nom court.",
                "inputSchema": { "type": "object", "properties": {
                    "name": { "type": "string", "description": "Nom du nouveau projet : a-z, 0-9, -, 32 max" },
                    "containers": { "type": "array", "items": { "type": "string" }, "description": "Noms des conteneurs à regrouper" }
                }, "required": ["name", "containers"] } }),
        json!({ "name": "set_route", "description": "Sert un conteneur d'un projet de plusieurs conteneurs sur un chemin de l'adresse du projet (ex. /api → https://<projet>.<domaine>/api), ou retire ce chemin (remove). strip (défaut true) retire le chemin avant de passer la requête au conteneur.",
                "inputSchema": { "type": "object", "properties": {
                    "project": p, "path": { "type": "string", "description": "ex. /api" },
                    "container": { "type": "string", "description": "Nom court ou complet du conteneur (pas pour remove)" },
                    "port": { "type": "integer", "description": "Un de ses ports web (défaut : le premier)" },
                    "strip": { "type": "boolean", "default": true },
                    "remove": { "type": "boolean", "default": false }
                }, "required": ["project", "path"] } }),
        json!({ "name": "logs", "description": "Dernières lignes de logs du conteneur.",
                "inputSchema": { "type": "object", "properties": {
                    "project": p, "tail": { "type": "integer", "default": 200 }
                }, "required": ["project"] } }),
        json!({ "name": "audit_log", "description": "Journal d'audit de DevHub (actions du propriétaire, de Claude et du système).",
                "inputSchema": { "type": "object", "properties": { "limit": { "type": "integer", "default": 50 } } } }),
        json!({ "name": "devhub_update", "description": "Vérifie ou installe une mise à jour de DevHub. check : compare la version installée avec GitHub. apply : met DevHub à jour (il redémarre).",
                "inputSchema": { "type": "object", "properties": {
                    "action": { "type": "string", "enum": ["check", "apply"] }
                }, "required": ["action"] } }),
    ];
    // In-container tools, same as the per-project server plus a `project` argument.
    if let Value::Array(ts) = crate::mcp::tools() {
        for mut t in ts {
            t["inputSchema"]["properties"]["project"] = project_prop();
            let mut req = t["inputSchema"]["required"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            req.insert(0, json!("project"));
            t["inputSchema"]["required"] = Value::Array(req);
            list.push(t);
        }
    }
    // The tools with a page of their own in the conversation (MCP Apps).
    for t in &mut list {
        if let Some(meta) = mcp_ui::tool_meta(t["name"].as_str().unwrap_or("")) {
            t["_meta"] = meta;
        }
    }
    Value::Array(list)
}

/// What a tool needs from the profile.
enum Need {
    Admin,
    See,
    Manage,
    Shell,
    Nothing,
}

fn need(tool: &str) -> Need {
    match tool {
        "create_project"
        | "delete_project"
        | "devhub_update"
        | "audit_log"
        | "list_templates"
        | "list_volumes"
        | "delete_volume"
        | "list_images"
        | "pull_image"
        | "save_catalog_image"
        | "remove_catalog_image"
        | "github_repos"
        | "group_containers" => Need::Admin,
        "list_projects" | "show_projects" | "show_server" | "server_resources" => Need::Nothing,
        "get_project" | "logs" | "show_logs" => Need::See,
        "project_action" | "set_ports" | "set_env" | "set_public" | "set_resources"
        | "add_domain" | "remove_domain" | "update_project" | "set_volumes" | "set_route" => {
            Need::Manage
        }
        _ => Need::Shell, // in-container tools
    }
}

/// `project` has the server's Docker socket.
fn host_wide(st: &AppState, project: &str) -> bool {
    db::get_project(&st.db.lock().unwrap(), project)
        .ok()
        .flatten()
        .is_some_and(|p| p.docker_access)
}

/// Whether `who` may call `tool` (on `project`, for project tools).
fn allowed(who: &db::Profile, tool: &str, project: &str) -> bool {
    match need(tool) {
        Need::Admin => who.admin,
        Need::Nothing => true,
        Need::See => who.sees(project),
        Need::Manage => who.manages(project),
        Need::Shell => who.shell(project),
    }
}

/// Every tool, grouped by the right it needs, for the Claude page: (group, [(name, description)]).
pub fn catalog() -> Vec<(&'static str, Vec<(String, String)>)> {
    let mut groups: Vec<(&'static str, Vec<(String, String)>)> = [
        "Tout le monde",
        "Voir le projet",
        "Gérer le projet",
        "Terminal et fichiers du projet",
        "Administrateur",
    ]
    .iter()
    .map(|g| (*g, Vec::new()))
    .collect();
    for t in tools().as_array().into_iter().flatten() {
        let name = t["name"].as_str().unwrap_or("").to_string();
        let i = match need(&name) {
            Need::Nothing => 0,
            Need::See => 1,
            Need::Manage => 2,
            Need::Shell => 3,
            Need::Admin => 4,
        };
        groups[i]
            .1
            .push((name, t["description"].as_str().unwrap_or("").to_string()));
    }
    groups
}

/// Only the tools this profile can use at all.
fn tools_for(who: &db::Profile) -> Value {
    let all = tools();
    let keep = |t: &Value| {
        let n = t["name"].as_str().unwrap_or("");
        match need(n) {
            Need::Admin => who.admin,
            Need::Nothing | Need::See => true,
            Need::Manage => who.admin || who.can_manage,
            Need::Shell => who.admin || who.can_shell,
        }
    };
    Value::Array(
        all.as_array()
            .map(|a| a.iter().filter(|t| keep(t)).cloned().collect())
            .unwrap_or_default(),
    )
}

async fn project_json(st: &AppState, p: &db::Project, with_env: bool) -> Value {
    let s = crate::current_status(st, &p.name).await;
    let ports: Vec<Value> = p
        .ports
        .iter()
        .map(|m| {
            if m.is_public() {
                json!({ "container": m.container, "protocol": m.proto(), "address": proxy::public_address(st, m) })
            } else {
                json!({ "container": m.container, "url": proxy::auto_url(st, p, Some(m.container)) })
            }
        })
        .collect();
    let mut v = json!({
        "name": p.name, "title": p.label(), "state": crate::ops::shown_state(st, &p.name, &s.state), "build": crate::ops::build_text(st, &p.name), "template": p.template, "image": p.image, "git_url": p.git_url,
        "public": p.public, "ports": ports, "description": p.description, "autostart": p.autostart, "pinned": p.pinned,
        "mode": if p.is_game() { "jeu" } else if p.service { "service" } else { "dev" },
        "color": db::colors(&st.db.lock().unwrap(), std::slice::from_ref(&p.name)).get(&p.name).copied(),
        "volumes": p.mounts.iter().map(|m| json!({ "volume": m.volume, "path": m.path })).collect::<Vec<_>>(),
        "url": p.first_http().and_then(|_| proxy::auto_url(st, p, None)), "auto_domain": p.auto_domain, "docker_access": p.docker_access,
        "cpu_pct": (s.cpu_pct * 10.0).round() / 10.0, "mem_mb": s.mem_used / 1_048_576,
        "limits": {
            "memory_mb": p.memory_mb.unwrap_or(st.default_mb()),
            "cpus": p.cpus.unwrap_or(st.default_cpus()),
            "custom": p.memory_mb.is_some() || p.cpus.is_some(),
        },
    });
    if let Some(s) = &p.stack {
        v["stack"] = json!(s);
        v["short_name"] = json!(p.short_name());
    }
    if with_env {
        v["env"] = json!(p.env);
    }
    let domains = db::domains_of(&st.db.lock().unwrap(), &p.name);
    let https =
        futures_util::future::join_all(domains.iter().map(|(h, _)| crate::tls::status(h))).await;
    v["domains"] = json!(domains
        .iter()
        .zip(https)
        .map(|((h, port), t)| json!({ "host": h, "port": port, "https": match t { Some(Ok(())) => json!("ok"), Some(Err(e)) => json!(e), None => Value::Null } }))
        .collect::<Vec<_>>());
    v
}

/// A project of several containers, from what is known of it: `states` = each container's
/// state (same order as `members`), `url` = its address. `detail`: its ceilings, paths and
/// each container's ports too (get_project); else the short form (list_projects).
fn stack_summary(
    st: &AppState,
    s: &db::Stack,
    members: &[db::Project],
    states: &[String],
    url: Option<String>,
    routes: &[db::Route],
    detail: bool,
) -> Value {
    let entry = db::stack_entry(s, members);
    let short = |name: &str| {
        members
            .iter()
            .find(|m| m.name == name)
            .map(|m| m.short_name().to_string())
            .unwrap_or_else(|| name.to_string())
    };
    let containers: Vec<Value> = members
        .iter()
        .zip(states)
        .map(|(m, state)| {
            let mut c = json!({ "name": m.name, "short_name": m.short_name(), "title": m.short_label(), "image": m.image, "state": state });
            if detail {
                c["template"] = json!(m.template);
                c["ports"] = json!(m.ports.iter().map(|x| if x.is_public() { format!("{}/{}", x.container, x.proto()) } else { x.container.to_string() }).collect::<Vec<_>>());
                c["database"] = json!(m.is_database());
                c["limits"] = json!({ "memory_mb": m.memory_mb.unwrap_or(st.default_mb()), "cpus": m.cpus.unwrap_or(st.default_cpus()) });
            }
            c
        })
        .collect();
    let mut v = json!({
        "name": s.name, "title": s.label(), "description": s.description, "url": url,
        "entry": entry.as_ref().map(|e| e.short_name().to_string()),
        "containers": containers,
    });
    if detail {
        let (mem, cpus) = stacks::allotted(st, members);
        v["limits"] = json!({ "memory_mb": s.memory_mb, "cpus": s.cpus, "allotted": { "memory_mb": mem, "cpus": cpus } });
        v["routes"] = json!(routes.iter().map(|r| json!({ "path": r.path, "container": short(&r.project), "port": r.port, "strip": r.strip })).collect::<Vec<_>>());
    }
    v
}

/// `stack_summary` of the containers `who` sees (None: none of them).
async fn stack_json(
    st: &AppState,
    who: &db::Profile,
    s: &db::Stack,
    detail: bool,
) -> Option<Value> {
    let (all, routes) = {
        let c = st.db.lock().unwrap();
        (db::stack_members(&c, &s.name), db::routes_of(&c, &s.name))
    };
    let entry = db::stack_entry(s, &all);
    let members: Vec<db::Project> = all.into_iter().filter(|m| who.sees(&m.name)).collect();
    if members.is_empty() {
        return None;
    }
    let mut states = Vec::new();
    for m in &members {
        let state = crate::current_status(st, &m.name).await.state;
        states.push(ops::shown_state(st, &m.name, &state));
    }
    let url = proxy::stack_url(st, &s.name, entry.as_ref());
    Some(stack_summary(
        st, s, &members, &states, url, &routes, detail,
    ))
}

/// `name` is a project of several containers (and no container has its name).
fn is_stack(st: &AppState, name: &str) -> bool {
    let c = st.db.lock().unwrap();
    db::get_stack(&c, name).is_some() && db::get_project(&c, name).ok().flatten().is_none()
}

/// After "projet introuvable" for the name of a project of several containers (no container
/// of that name): its containers' names, for the tools that act on one.
fn container_hint(st: &AppState, name: &str) -> String {
    let c = st.db.lock().unwrap();
    if name.is_empty()
        || db::get_stack(&c, name).is_none()
        || db::get_project(&c, name).ok().flatten().is_some()
    {
        return String::new();
    }
    let names: Vec<String> = db::stack_members(&c, name)
        .into_iter()
        .map(|m| m.name)
        .collect();
    format!(". {name} est un projet de plusieurs conteneurs : donne le nom complet d'un de ses conteneurs ({})", names.join(", "))
}

/// With `project`: the container `name` added to that project of several containers, named
/// "<project>-<short>" (`name` may already be the full name) → (full name, short name).
fn member_name(project: &str, name: &str) -> Result<(String, String), String> {
    let name = name.trim().to_ascii_lowercase();
    let short = name
        .strip_prefix(&format!("{project}-"))
        .unwrap_or(&name)
        .to_string();
    // The same rule as the panel's « Ajouter un conteneur ».
    let full = crate::stacks::member_name(project, &short)?;
    Ok((full, short))
}

fn pretty(v: &Value) -> Value {
    text(serde_json::to_string_pretty(v).unwrap_or_default(), false)
}

async fn call(st: &AppState, who: &db::Profile, actor: &str, params: &Value) -> Value {
    let name = params["name"].as_str().unwrap_or("");
    let a = &params["arguments"];
    let s = |k: &str| a[k].as_str().unwrap_or("").to_string();
    let project = s("project");
    if !allowed(who, name, &project) {
        return text(
            format!(
                "refusé : le profil « {} » n'a pas le droit d'utiliser {name}{}",
                who.name,
                if project.is_empty() {
                    String::new()
                } else {
                    format!(" sur {project}")
                }
            ),
            true,
        );
    }
    // No AI assistant reaches the server itself: a project with the server's Docker is only
    // seen, started, stopped or restarted through it.
    if matches!(need(name), Need::Manage | Need::Shell)
        && name != "project_action"
        && host_wide(st, &project)
    {
        return text(format!("refusé : {project} a accès à Docker du serveur, et les assistants IA n'agissent pas sur le serveur lui-même. Change-le depuis DevHub."), true);
    }
    // Ports: integers (HTTP) or strings like "25565/tcp" (public TCP, game servers).
    let ports = |k: &str| -> Result<Vec<ops::PortSpec>, String> {
        a[k].as_array()
            .map(|v| {
                v.iter()
                    .map(|x| match x {
                        Value::String(s) => ops::parse_port(s),
                        _ => x
                            .as_u64()
                            .and_then(|n| u16::try_from(n).ok())
                            .map(ops::PortSpec::http)
                            .ok_or(format!("port invalide : {x}")),
                    })
                    .collect()
            })
            .unwrap_or(Ok(Vec::new()))
    };

    // Admin tools are audited here; in-container tools audit themselves in project_tool.
    let r: Result<Value, String> = async {
        let audit = |detail: &str| db::audit(&st.db.lock().unwrap(), actor, name, detail);
        Ok(match name {
            "list_projects" => {
                let (ps, multi) = {
                    let c = st.db.lock().unwrap();
                    (db::list_projects(&c).map_err(|e| e.to_string())?, db::list_stacks(&c))
                };
                let mut out = Vec::new();
                // Projects of several containers first, each with its containers.
                for s in &multi {
                    out.extend(stack_json(st, who, s, false).await);
                }
                for p in ps.iter().filter(|p| p.stack.is_none() && who.sees(&p.name)) {
                    out.push(project_json(st, p, false).await);
                }
                pretty(&json!(out))
            }
            "show_projects" => {
                let v = mcp_ui::projects(st, who).await?;
                mcp_ui::answer(serde_json::to_string(&v).unwrap_or_default(), v)
            }
            "show_server" => {
                let v = mcp_ui::server(st, who).await?;
                mcp_ui::answer(serde_json::to_string(&v).unwrap_or_default(), v)
            }
            "show_logs" => {
                let (t, v) = mcp_ui::logs(st, who, &project).await?;
                mcp_ui::answer(t, v)
            }
            // Variables can hold secrets: only for profiles that may change them.
            "get_project" => {
                let stack = db::get_stack(&st.db.lock().unwrap(), &project);
                match (stack, s("container")) {
                    (Some(st_), c) if c.is_empty() => pretty(&stack_json(st, who, &st_, true).await.ok_or_else(|| format!("projet introuvable : {project}"))?),
                    (Some(_), c) => {
                        let members = db::stack_members(&st.db.lock().unwrap(), &project);
                        let m = members.into_iter().find(|m| m.name == c || m.short_name() == c).ok_or_else(|| format!("{c} n'est pas un conteneur de {project}"))?;
                        if !who.sees(&m.name) {
                            return Err(format!("refusé : le profil « {} » ne voit pas {}", who.name, m.name));
                        }
                        pretty(&project_json(st, &m, who.manages(&m.name)).await)
                    }
                    (None, _) => pretty(&project_json(st, &ops::load(st, &project)?, who.manages(&project)).await),
                }
            }
            "list_templates" => pretty(&json!(docker::TEMPLATES
                .iter()
                .map(|(k, img, d)| json!({ "template": k, "image": img, "description": d }))
                .collect::<Vec<_>>())),
            "create_project" => {
                // Into a project of several containers: "<project>-<short>", its short name as alias.
                let into = Some(project.trim().to_string()).filter(|x| !x.is_empty());
                let (cname, alias) = match &into {
                    Some(stack) => {
                        let (full, short) = member_name(stack, &s("name"))?;
                        let c = st.db.lock().unwrap();
                        if db::get_stack(&c, stack).is_none() {
                            return Err(format!("projet introuvable : {stack} (un projet de plusieurs conteneurs ; voir list_projects)"));
                        }
                        if db::stack_members(&c, stack).iter().any(|m| m.short_name() == short) {
                            return Err(format!("{stack} a déjà un conteneur {short}"));
                        }
                        (full, Some(short))
                    }
                    None => (s("name"), None),
                };
                let np = ops::NewProject {
                    name: cname,
                    template: s("template"),
                    image: a["image"].as_str().map(String::from),
                    git_url: a["git_url"].as_str().map(String::from),
                    ports: ports("ports")?,
                    service: a["service"].as_bool().unwrap_or(true),
                    volumes: a["volumes"].as_str().unwrap_or("").to_string(),
                    web_port: None,
                    links: a["links"].as_array().map(|v| v.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default(),
                    alias: alias.clone(),
                    command: Vec::new(),
                    entrypoint: Vec::new(),
                    batch: Vec::new(),
                    env: Default::default(),
                    build: None,
                    stack: into.clone(),
                    title: a["title"].as_str().unwrap_or("").trim().chars().take(60).collect(),
                };
                let p = ops::create(st, np, actor).await?;
                let addr = match (p.first_http(), p.public_ports().next()) {
                    (Some(_), _) => format!("URL : {}", proxy::url_for(st, &p, None)),
                    (None, Some(m)) => format!("adresse des joueurs : {} ({})", proxy::public_address(st, m), m.proto().to_uppercase()),
                    _ => "aucun port".into(),
                };
                match (&into, &alias) {
                    (Some(stack), Some(short)) => text(format!("Conteneur {} ajouté au projet {stack} (nom sur son réseau : {short}), construction en cours. {addr}", p.name), false),
                    _ => text(format!("Projet {} créé, construction en cours. {addr}", p.name), false),
                }
            }
            "project_action" => {
                let c = match s("action").as_str() {
                    "start" => Change::Start,
                    "stop" => Change::Stop,
                    "restart" => Change::Restart,
                    "rebuild" => Change::Rebuild,
                    x => return Err(format!("action inconnue : {x}")),
                };
                // A project of several containers: all its containers at once.
                let all = match c {
                    Change::Start => Some(stacks::Action::Start),
                    Change::Stop => Some(stacks::Action::Stop),
                    Change::Restart => Some(stacks::Action::Restart),
                    _ => None,
                };
                if let Some(what) = all.filter(|_| db::get_stack(&st.db.lock().unwrap(), &project).is_some()) {
                    stacks::action(st, &project, what, actor).await?;
                    return Ok(text(format!("{} : {} fait sur tous ses conteneurs", project, s("action")), false));
                }
                ops::apply(st, &project, c, actor).await?;
                text(format!("{} : {} fait", project, s("action")), false)
            }
            "set_ports" => {
                ops::apply(st, &project, Change::Ports(ports("ports")?), actor).await?;
                pretty(&project_json(st, &ops::load(st, &project)?, false).await)
            }
            "set_env" => {
                let env: BTreeMap<String, String> = a["env"]
                    .as_object()
                    .map(|o| o.iter().map(|(k, v)| (k.clone(), v.as_str().map(String::from).unwrap_or_else(|| v.to_string()))).collect())
                    .unwrap_or_default();
                ops::apply(st, &project, Change::Env(env), actor).await?;
                text(format!("{project} : variables mises à jour"), false)
            }
            "set_public" => {
                let public = a["public"].as_bool().unwrap_or(false);
                ops::apply(st, &project, Change::SetPublic(public), actor).await?;
                text(format!("{project} est maintenant {}", if public { "public" } else { "privé" }), false)
            }
            "set_resources" => {
                let c = Change::Resources { memory_mb: a["memory_mb"].as_i64(), cpus: a["cpus"].as_f64() };
                ops::apply(st, &project, c, actor).await?;
                pretty(&project_json(st, &ops::load(st, &project)?, false).await)
            }
            "update_project" if is_stack(st, &project) => {
                // A project of several containers: its name, description and pin. The rest is
                // set on each of its containers.
                let mut done = Vec::new();
                if let Some(t) = a["title"].as_str() {
                    stacks::set_title(st, &project, t)?;
                    done.push("nom affiché");
                }
                if let Some(d) = a["description"].as_str() {
                    stacks::describe(st, &project, d)?;
                    done.push("description");
                }
                if let Some(on) = a["pinned"].as_bool() {
                    stacks::set_pinned(st, &project, on)?;
                    done.push("épinglage");
                }
                let other: Vec<&str> = ["name", "color", "autostart", "auto_domain", "mode"].into_iter().filter(|k| !a[*k].is_null()).collect();
                if !other.is_empty() {
                    return Err(format!(
                        "{project} est un projet de plusieurs conteneurs : seuls title, description et pinned se changent ici ; {} se règlent sur chacun de ses conteneurs{}",
                        other.join(", "),
                        if done.is_empty() { String::new() } else { format!(" (déjà fait : {})", done.join(", ")) }
                    ));
                }
                if done.is_empty() {
                    return Err("rien à changer : donne au moins un champ".into());
                }
                let s_ = db::get_stack(&st.db.lock().unwrap(), &project).ok_or_else(|| format!("projet introuvable : {project}"))?;
                let mut v = stack_json(st, who, &s_, false).await.unwrap_or_else(|| json!({ "name": project }));
                v["changed"] = json!(done);
                pretty(&v)
            }
            "update_project" => {
                // Each field is its own change; the rename goes last so the others apply
                // to the project under its current name.
                let mut done = Vec::new();
                if let Some(t) = a["title"].as_str() {
                    ops::apply(st, &project, Change::Title(t.to_string()), actor).await?;
                    done.push("nom affiché");
                }
                if let Some(d) = a["description"].as_str() {
                    ops::apply(st, &project, Change::Describe(d.to_string()), actor).await?;
                    done.push("description");
                }
                if let Some(h) = a["color"].as_i64() {
                    ops::apply(st, &project, Change::Color(h), actor).await?;
                    done.push("couleur");
                }
                if let Some(on) = a["autostart"].as_bool() {
                    ops::apply(st, &project, Change::Autostart(on), actor).await?;
                    done.push("démarrage automatique");
                }
                if let Some(on) = a["pinned"].as_bool() {
                    ops::apply(st, &project, Change::Pin(on), actor).await?;
                    done.push("épinglage");
                }
                if let Some(on) = a["auto_domain"].as_bool() {
                    ops::apply(st, &project, Change::AutoDomain(on), actor).await?;
                    done.push("adresse automatique");
                }
                if let Some(m) = a["mode"].as_str() {
                    if m != "service" && m != "dev" {
                        return Err(format!("mode inconnu : {m} (service ou dev)"));
                    }
                    ops::apply(st, &project, Change::Launch { service: m == "service" }, actor).await?;
                    done.push("mode de lancement");
                }
                let mut current = project.clone();
                if let Some(n) = a["name"].as_str().map(|n| n.trim().to_ascii_lowercase()).filter(|n| *n != project) {
                    ops::apply(st, &project, Change::Rename(n.clone()), actor).await?;
                    done.push("nom");
                    current = n;
                }
                if done.is_empty() {
                    return Err("rien à changer : donne au moins un champ".into());
                }
                let mut v = project_json(st, &ops::load(st, &current)?, false).await;
                v["changed"] = json!(done);
                pretty(&v)
            }
            "set_volumes" => {
                ops::volumes_allowed(st, who, &project, &s("volumes"))?;
                ops::apply(st, &project, Change::Volumes(s("volumes")), actor).await?;
                pretty(&project_json(st, &ops::load(st, &project)?, false).await)
            }
            "list_volumes" => {
                let projects = db::list_projects(&st.db.lock().unwrap()).map_err(|e| e.to_string())?;
                let vols = crate::web::volumes::list(st).await;
                pretty(&json!(vols
                    .iter()
                    .map(|v| {
                        let used: Vec<Value> = crate::web::volumes::uses(&projects, &v.name).into_iter().map(|(p, path)| json!({ "project": p, "path": path })).collect();
                        json!({ "volume": v.name, "short": v.name.strip_prefix(docker::volume_prefix()), "created": v.created, "orphan": used.is_empty(), "mounted_by": used })
                    })
                    .collect::<Vec<_>>()))
            }
            "delete_volume" => {
                let v = s("volume");
                let full = if v.starts_with(docker::volume_prefix()) { v } else { format!("{}{v}", docker::volume_prefix()) };
                crate::web::volumes::remove(st, &full).await?;
                audit(&full);
                text(format!("Volume {full} supprimé"), false)
            }
            "list_images" => {
                let projects = db::list_projects(&st.db.lock().unwrap()).map_err(|e| e.to_string())?;
                let catalog = db::catalog(&st.db.lock().unwrap());
                let local = crate::web::images::local(st).await;
                let pulls = st.pulls.lock().unwrap().clone();
                pretty(&json!({
                    "catalog": catalog.iter().map(|c| json!({ "image": c.reference, "label": c.label, "ports": c.ports, "volumes": c.volumes, "service": c.service })).collect::<Vec<_>>(),
                    "on_server": local.iter().map(|i| json!({
                        "tags": i.tags, "size_mb": i.size / 1_048_576, "created": i.created,
                        "system": i.tags.iter().any(|t| crate::web::images::is_system(t)),
                        "used_by": projects.iter().filter(|p| i.tags.contains(&docker::with_tag(&p.image))).map(|p| p.name.clone()).collect::<Vec<_>>(),
                    })).collect::<Vec<_>>(),
                    "downloading": pulls,
                }))
            }
            "pull_image" => {
                let image = crate::web::images::reference(&s("image"))?;
                crate::web::images::start_pull(st, &image);
                audit(&image);
                text(format!("Téléchargement de {image} lancé ; list_images montre l'avancement."), false)
            }
            "save_catalog_image" => {
                let image = crate::web::images::reference(&s("image"))?;
                let ports = s("ports");
                ops::parse_ports(&ports)?;
                let volumes = s("volumes");
                if volumes.contains(':') {
                    return Err("volumes : seulement des chemins, ex. /data".into());
                }
                ops::parse_volumes(&volumes, "x", &["/workspace"])?;
                let volumes = volumes.split(',').map(|v| v.trim().trim_end_matches('/')).filter(|v| !v.is_empty()).collect::<Vec<_>>().join(", ");
                let label = Some(s("label")).filter(|l| !l.trim().is_empty()).unwrap_or_else(|| image.rsplit('/').next().unwrap_or(&image).split([':', '@']).next().unwrap_or(&image).to_string());
                let item = db::CatalogImage { reference: image.clone(), label: label.clone(), ports, service: a["service"].as_bool().unwrap_or(true), volumes };
                db::catalog_save(&st.db.lock().unwrap(), &item).map_err(|e| e.to_string())?;
                audit(&image);
                if st.docker.inspect_image(&docker::with_tag(&image), None::<bollard::query_parameters::InspectImageOptions>).await.is_err() {
                    crate::web::images::start_pull(st, &image);
                }
                text(format!("« {label} » ({image}) enregistrée dans Mes images"), false)
            }
            "remove_catalog_image" => {
                db::catalog_remove(&st.db.lock().unwrap(), &s("image")).map_err(|e| e.to_string())?;
                audit(&s("image"));
                text(format!("{} retirée de Mes images", s("image")), false)
            }
            "github_repos" => match crate::github::cred() {
                None => text("Aucun compte GitHub connecté : connecte-le dans Mon profil de DevHub.", true),
                Some(c) => pretty(&json!({ "account": c.login, "repos": crate::github::repo_list().await })),
            },
            "server_resources" => {
                let (ncpu, mem_total) = docker::host_resources(&st.docker).await;
                let def_mb = st.default_mb();
                let def_cpu = st.default_cpus();
                let ps = db::list_projects(&st.db.lock().unwrap()).map_err(|e| e.to_string())?;
                pretty(&json!({
                    "cpus": ncpu, "memory_mb": mem_total,
                    "defaults": { "memory_mb": def_mb, "cpus": def_cpu },
                    "allocated": {
                        "memory_mb": ps.iter().map(|x| x.memory_mb.unwrap_or(def_mb)).sum::<i64>(),
                        "cpus": ps.iter().map(|x| x.cpus.unwrap_or(def_cpu)).sum::<f64>(),
                    },
                    "https": if who.admin { crate::tls::caddy_report(st).await } else { None },
                }))
            }
            "add_domain" => {
                let port = a["port"].as_u64().map(|n| u16::try_from(n).map_err(|_| format!("port invalide : {n}"))).transpose()?;
                ops::apply(st, &project, Change::AddDomain { host: s("host"), port }, actor).await?;
                let scheme = if st.cfg.origin.starts_with("https") { "https" } else { "http" };
                text(format!("{project} est maintenant servi sur {scheme}://{}", ops::subdomain_host(st, &s("host"))?), false)
            }
            "remove_domain" => {
                ops::apply(st, &project, Change::RemoveDomain(s("host")), actor).await?;
                text(format!("{} retiré de {project}", s("host")), false)
            }
            "delete_project" => {
                if db::get_stack(&st.db.lock().unwrap(), &project).is_some() {
                    let n = db::stack_members(&st.db.lock().unwrap(), &project).len();
                    stacks::delete(st, &project, a["keep_data"].as_bool().unwrap_or(false), actor).await?;
                    return Ok(text(format!("{project} supprimé avec ses {n} conteneurs"), false));
                }
                ops::apply(st, &project, Change::Delete { keep_data: a["keep_data"].as_bool().unwrap_or(false) }, actor).await?;
                text(format!("{project} supprimé"), false)
            }
            "group_containers" => {
                let names: Vec<String> = a["containers"].as_array().map(|v| v.iter().filter_map(|x| x.as_str().map(|x| x.trim().to_string())).collect()).unwrap_or_default();
                let name = s("name").trim().to_ascii_lowercase();
                let made = stacks::regroup(st, &name, &names, actor).await?;
                let mut v = stack_json(st, who, &made, true).await.unwrap_or(Value::Null);
                v["message"] = json!(format!("Projet {name} créé : {} conteneurs regroupés", names.len()));
                pretty(&v)
            }
            "set_route" => {
                stacks::load(st, &project)?;
                if a["remove"].as_bool() == Some(true) {
                    stacks::remove_route(st, &project, &s("path"), actor)?;
                    text(format!("{} retiré de {project}", s("path")), false)
                } else {
                    let port = a["port"].as_u64().map(|n| u16::try_from(n).map_err(|_| format!("port invalide : {n}"))).transpose()?;
                    let r = stacks::add_route(st, &project, &s("path"), &s("container"), port, a["strip"].as_bool().unwrap_or(true), actor)?;
                    let (stack, members) = stacks::load(st, &project)?;
                    let base = proxy::stack_url(st, &project, db::stack_entry(&stack, &members).as_ref());
                    let short = members.iter().find(|m| m.name == r.project).map(|m| m.short_name().to_string()).unwrap_or(r.project.clone());
                    text(match base {
                        Some(u) => format!("{u}{} → {short}:{}", r.path, r.port),
                        None => format!("{project}{} → {short}:{} (le projet n'a pas encore d'adresse : aucun conteneur d'entrée avec un port web)", r.path, r.port),
                    }, false)
                }
            }
            "logs" => {
                ops::load(st, &project)?;
                let tail = a["tail"].as_u64().unwrap_or(200).min(2000) as usize;
                text(docker::logs(&st.docker, &project, tail).await, false)
            }
            "audit_log" => {
                let rows = db::audit_list(&st.db.lock().unwrap(), a["limit"].as_i64().unwrap_or(50).min(500)).map_err(|e| e.to_string())?;
                pretty(&json!(rows.iter().map(|(ts, who, what, d)| json!({ "ts": ts, "actor": who, "action": what, "detail": d })).collect::<Vec<_>>()))
            }
            "devhub_update" => {
                audit(&s("action"));
                if s("action") == "apply" {
                    updater::run_update(st).await.map_err(|e| format!("{e:#}"))?;
                    text("Mise à jour lancée : DevHub va redémarrer dans 1 à 2 minutes, la connexion MCP coupera pendant ce temps.", false)
                } else {
                    updater::check(st).await;
                    let i = st.update.lock().unwrap().clone();
                    pretty(&json!({
                        "installed": i.local, "branch": i.branch, "error": i.error,
                        "pending": i.pending.iter().map(|p| format!("{} {}", p.sha, p.message)).collect::<Vec<_>>(),
                    }))
                }
            }
            _ => {
                // In-container tools.
                let p = ops::load(st, &project)?;
                return Ok(project_tool(st, &p, name, a, actor).await);
            }
        })
    }
    .await;
    r.unwrap_or_else(|e| {
        let hint = if e.starts_with("projet introuvable") {
            container_hint(st, &project)
        } else {
            String::new()
        };
        text(format!("erreur : {e}{hint}"), true)
    })
}

// --- Panel switch: Claude's access on / off (the URL never changes) ---

pub async fn admin_action(
    State(st): State<AppState>,
    jar: CookieJar,
    Path(action): Path<String>,
) -> Result<Redirect, Response> {
    let who = auth::require_admin(&st, &jar)?;
    let on = match action.as_str() {
        "enable" => true,
        "disable" => false,
        _ => return Err((StatusCode::BAD_REQUEST, "action inconnue").into_response()),
    };
    // Turning the assistants on hands them the panel: a recent sign-in first. Off, never.
    if on && !auth::recent(&st, &jar) {
        return Ok(Redirect::to(&auth::confirm_url(&st, "/ia")));
    }
    let c = st.db.lock().unwrap();
    db::set_setting(&c, ENABLED, on.then_some("1"))
        .map_err(|e| crate::AppError(e).into_response())?;
    db::audit(&c, &who.actor(), &format!("claude.{action}"), "");
    Ok(Redirect::to("/ia"))
}

#[cfg(test)]
mod tests {
    use crate::compose::tests::{row, state};
    use crate::db;

    #[test]
    fn a_container_added_to_a_project_is_named_after_it() {
        assert_eq!(
            super::member_name("boutique", "api").unwrap(),
            ("boutique-api".to_string(), "api".to_string())
        );
        assert_eq!(
            super::member_name("boutique", " Boutique-API ").unwrap(),
            ("boutique-api".to_string(), "api".to_string())
        );
        for bad in [
            "",
            "boutique-",
            "a b",
            "-x",
            "x_y",
            "a-very-long-short-name-for-it",
        ] {
            assert!(super::member_name("boutique", bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_project_of_several_containers_lists_them() {
        let st = state(":memory:");
        let s = db::Stack {
            name: "boutique".into(),
            description: "La boutique".into(),
            memory_mb: Some(4096),
            ..Default::default()
        };
        let mut web = db::Project {
            stack: Some("boutique".into()),
            memory_mb: Some(512),
            cpus: Some(1.0),
            ..row("boutique-web")
        };
        web.ports = vec![db::PortMap {
            container: 3000,
            host: 20000,
            tcp: false,
            udp: false,
            ..Default::default()
        }];
        let api = db::Project {
            stack: Some("boutique".into()),
            alias: Some("api".into()),
            memory_mb: Some(256),
            cpus: Some(0.5),
            ..row("boutique-backend")
        };
        let base = db::Project {
            stack: Some("boutique".into()),
            template: "postgres".into(),
            image: "postgres:17".into(),
            memory_mb: Some(1024),
            cpus: Some(1.0),
            ..row("boutique-db")
        };
        let members = vec![web, api, base];
        let states = vec![
            "running".to_string(),
            "exited".to_string(),
            "running".to_string(),
        ];
        let routes = vec![db::Route {
            stack: "boutique".into(),
            path: "/api".into(),
            project: "boutique-backend".into(),
            port: 8080,
            strip: true,
        }];
        let url = Some("https://boutique.example.com".to_string());
        // Short form (list_projects).
        let v = super::stack_summary(&st, &s, &members, &states, url.clone(), &routes, false);
        assert_eq!(v["name"], "boutique");
        assert_eq!(v["url"], "https://boutique.example.com");
        assert_eq!(v["entry"], "web");
        let cs = v["containers"].as_array().unwrap();
        let shown: Vec<(&str, &str, &str)> = cs
            .iter()
            .map(|c| {
                (
                    c["name"].as_str().unwrap(),
                    c["short_name"].as_str().unwrap(),
                    c["state"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            shown,
            [
                ("boutique-web", "web", "running"),
                ("boutique-backend", "api", "exited"),
                ("boutique-db", "db", "running")
            ]
        );
        assert_eq!(cs[2]["image"], "postgres:17");
        assert!(
            v.get("routes").is_none() && v.get("limits").is_none() && cs[0].get("ports").is_none()
        );
        // Detail (get_project): ceilings, paths by short name, ports.
        let v = super::stack_summary(&st, &s, &members, &states, url, &routes, true);
        assert_eq!(v["limits"]["memory_mb"], 4096);
        assert!(v["limits"]["cpus"].is_null());
        assert_eq!(v["limits"]["allotted"]["memory_mb"], 1792);
        assert_eq!(v["limits"]["allotted"]["cpus"], 2.5);
        assert_eq!(v["routes"][0]["container"], "api");
        assert_eq!(v["routes"][0]["path"], "/api");
        assert_eq!(v["containers"][0]["ports"][0], "3000");
        assert_eq!(v["containers"][2]["database"], true);
    }

    #[test]
    fn new_tools_have_their_rights() {
        let all = super::tools();
        let names: Vec<&str> = all
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        for t in ["group_containers", "set_route"] {
            assert!(names.contains(&t), "{t}");
        }
        assert!(matches!(
            super::need("group_containers"),
            super::Need::Admin
        ));
        assert!(matches!(super::need("set_route"), super::Need::Manage));
        let create = all
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "create_project")
            .unwrap();
        assert!(create["inputSchema"]["properties"]["project"].is_object());
        assert_eq!(
            create["inputSchema"]["required"],
            serde_json::json!(["name", "template"]),
            "project stays optional"
        );
        let get = all
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "get_project")
            .unwrap();
        assert!(get["inputSchema"]["properties"]["container"].is_object());
        // A developer manages a project of several containers through its name.
        let dev = db::Profile {
            name: "dev".into(),
            can_manage: true,
            projects: vec!["boutique".into()],
            ..Default::default()
        };
        assert!(super::allowed(&dev, "set_route", "boutique"));
        assert!(super::allowed(&dev, "project_action", "boutique"));
        assert!(!super::allowed(&dev, "group_containers", ""));
        assert!(!super::allowed(&dev, "set_route", "autre"));
    }
}
