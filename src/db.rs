use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PortMap {
    pub container: u16,
    pub host: u16,
    /// Raw TCP published on all interfaces (game servers…) instead of HTTP behind the
    /// subdomain proxy. Its host port is the one players connect to.
    #[serde(default)]
    pub tcp: bool,
    /// Raw UDP published on all interfaces (Minecraft Bedrock / PocketMine, voice…).
    #[serde(default)]
    pub udp: bool,
    /// TCP/UDP only: « Connexion demandée ». Docker doesn't publish it, DevHub listens on the
    /// host port itself and lets through the addresses opened from the access page
    /// (`portguard`, `port_access`), answering the others in their app's protocol.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub guarded: bool,
    /// TCP/UDP only, « Ouvert à tous » on a game server behind the Bedrock gate
    /// (`online-mode=false`, `portguard::gate::fronts`): Docker doesn't publish it either
    /// (the game server announces an address players can't reach, and would let anyone in
    /// under any name), DevHub listens and the gate lets every Xbox account in, without its form.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub everyone: bool,
}

impl PortMap {
    /// "25565/tcp" / "19132/udp" for public ports, "3000" for HTTP ones (the ports field syntax).
    pub fn spec(&self) -> String {
        if self.is_public() {
            format!("{}/{}", self.container, self.proto())
        } else {
            self.container.to_string()
        }
    }
    /// Published as-is on every interface (TCP or UDP), not behind the HTTP proxy.
    pub fn is_public(&self) -> bool {
        self.tcp || self.udp
    }
    /// Listened to by DevHub (`portguard`) rather than published by Docker.
    pub fn listened(&self) -> bool {
        self.guarded || self.everyone
    }
    pub fn proto(&self) -> &'static str {
        if self.udp {
            "udp"
        } else {
            "tcp"
        }
    }
}

#[derive(Clone, Debug)]
pub struct Project {
    pub name: String,
    pub template: String,
    pub image: String,
    pub git_url: Option<String>,
    pub ports: Vec<PortMap>,
    pub env: BTreeMap<String, String>,
    pub mcp_token: String,
    pub created_at: i64,
    /// Subdomains reachable without a DevHub session.
    pub public: bool,
    /// Per-project limits; None = the server-wide defaults (DEVHUB_MEMORY_MB / DEVHUB_CPUS).
    pub memory_mb: Option<i64>,
    pub cpus: Option<f64>,
    /// Shown in the sidebar's « Épinglés ».
    pub pinned: bool,
    /// Last call on the project's own MCP URL.
    pub mcp_last_used: Option<i64>,
    /// Runs the image's own command (its console is its stdin) instead of DevHub's idle
    /// dev container (/workspace/start.sh). Always the case for game servers.
    pub service: bool,
    /// Extra Docker volumes mounted in the container, besides its own /workspace volume.
    pub mounts: Vec<VolumeMount>,
    /// One line about the project, shown under its name.
    pub description: String,
    /// Its /workspace volume when it isn't devhub-vol-<name>: a renamed project keeps its
    /// data (Docker can't rename a volume).
    pub volume: Option<String>,
    /// Docker restarts the container after a crash or a server reboot.
    pub autostart: bool,
    /// Served on <name>.<domain> and <name>-<port>.<domain> (off: custom domains only).
    pub auto_domain: bool,
    /// The server's Docker socket is mounted in the container (owner only): it controls the server.
    pub docker_access: bool,
    /// Projects this one reaches on their private network, by their name (a database…).
    pub links: Vec<String>,
    /// Another name it answers to on its network: its service name, for a project imported
    /// from a docker-compose.yml ("db" for "shop-db").
    pub alias: Option<String>,
    /// The service's command instead of the image's (docker-compose `command`); empty = the image's.
    pub command: Vec<String>,
    /// The service's entrypoint instead of the image's (docker-compose `entrypoint`); empty =
    /// the image's, [""] = none. Like `docker run --entrypoint`, it drops the image's command.
    pub entrypoint: Vec<String>,
    /// Its image is built from a Git repository (docker-compose `build:`), into `image`.
    pub build: Option<crate::imagebuild::BuildSpec>,
    /// The project (several containers) it belongs to, if any: see `Stack`. None = a project of
    /// its own, of one container, as before projects held several.
    pub stack: Option<String>,
    /// Docker networks made outside DevHub that it is also on, with its names there: those of
    /// a container created outside DevHub that DevHub took over (« Reprendre »), so the
    /// containers still run by compose keep reaching it by its service name.
    pub networks: Vec<ExtraNet>,
    /// Taken over from a container of this docker compose project: `docker compose up` there
    /// would make the old container again, next to this one.
    pub taken_from: Option<String>,
    /// The name shown everywhere (« Le Fournil »), free text; empty = its identifier `name`
    /// (projects made before names were free). `name` stays the identifier: Docker names,
    /// subdomains, links, MCP.
    pub title: String,
    /// The variables its project of several containers gives all its containers
    /// (`Stack.env`), read with it, never saved with it. Its own `env` wins on a same name.
    pub stack_env: BTreeMap<String, String>,
}

/// A network made outside DevHub (a compose project's) and the names the container has on it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExtraNet {
    pub network: String,
    pub aliases: Vec<String>,
}

/// A project of several containers (front, API, cache, database…). Each container is a row of
/// `projects` whose `stack` names it; a project of one container has no `Stack` at all.
/// Its containers reach each other by their short name on the project's network
/// (`docker::stack_network`), and its entry container answers on `<name>.<domain>`.
#[derive(Clone, Debug, Default)]
pub struct Stack {
    pub name: String,
    /// The name shown (free text); empty = `name`, its identifier.
    pub title: String,
    pub description: String,
    /// The container served on the project's own address. None = the first one with a web port.
    pub entry: Option<String>,
    /// Optional ceilings for the whole project: the containers' own limits may not add up above.
    pub memory_mb: Option<i64>,
    pub cpus: Option<f64>,
    pub created_at: i64,
    /// Shown in the sidebar's « Épinglés ». Only projects are pinned, never one of their
    /// containers (see `move_container_pins`).
    pub pinned: bool,
    /// Variables given to all its containers (`Project.stack_env`); a container's own win.
    pub env: BTreeMap<String, String>,
}

impl Stack {
    /// The name shown: its own, else its identifier.
    pub fn label(&self) -> &str {
        if self.title.trim().is_empty() {
            &self.name
        } else {
            &self.title
        }
    }
}

/// A Docker volume mounted at `path` in a project's container.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VolumeMount {
    pub volume: String,
    pub path: String,
}

impl Project {
    /// The name shown: its own (« Le Fournil »), else its identifier.
    pub fn label(&self) -> &str {
        if self.title.trim().is_empty() {
            &self.name
        } else {
            &self.title
        }
    }
    /// The variables the container gets: its project's (`stack_env`), then its own, which win.
    pub fn effective_env(&self) -> BTreeMap<String, String> {
        let mut env = self.stack_env.clone();
        env.extend(self.env.iter().map(|(k, v)| (k.clone(), v.clone())));
        env
    }
    /// The name shown inside its project: its own, else its short name ("api").
    pub fn short_label(&self) -> &str {
        if self.title.trim().is_empty() {
            self.short_name()
        } else {
            &self.title
        }
    }
    /// Its name inside its project (and on the project's network): its alias ("api"), else its
    /// name without the project's ("boutique-api" → "api"), else its name.
    pub fn short_name(&self) -> &str {
        if let Some(a) = self.alias.as_deref().filter(|a| !a.is_empty()) {
            return a;
        }
        self.stack
            .as_deref()
            .and_then(|s| self.name.strip_prefix(s).and_then(|r| r.strip_prefix('-')))
            .filter(|r| !r.is_empty())
            .unwrap_or(&self.name)
    }
    /// The Docker volume mounted on /workspace (and /data for game servers).
    pub fn main_volume(&self) -> String {
        self.volume
            .clone()
            .unwrap_or_else(|| crate::docker::volume_name(&self.name))
    }
    /// Ports served over HTTP(S) through the subdomain proxy.
    pub fn http_ports(&self) -> impl Iterator<Item = &PortMap> {
        self.ports.iter().filter(|m| !m.is_public())
    }
    /// Public TCP and UDP ports (game servers…).
    pub fn public_ports(&self) -> impl Iterator<Item = &PortMap> {
        self.ports.iter().filter(|m| m.is_public())
    }
    pub fn first_http(&self) -> Option<&PortMap> {
        self.http_ports().next()
    }
    /// Images that run their own command (game servers) instead of DevHub's idle shell.
    pub fn is_service(&self) -> bool {
        self.service || self.is_game() || self.is_database()
    }
    /// A database template: PostgreSQL, Redis or MariaDB. A service, its data in its volume,
    /// reachable only by the projects linked to it.
    pub fn is_database(&self) -> bool {
        self.data_dir().is_some()
    }
    /// Where a database keeps its data: the project's volume is mounted there.
    pub fn data_dir(&self) -> Option<&'static str> {
        match self.template.as_str() {
            "postgres" => Some("/var/lib/postgresql/data"),
            "redis" => Some("/data"),
            "mariadb" => Some("/var/lib/mysql"),
            _ => None,
        }
    }
    /// How a linked project connects to this database: the variable it usually reads, the
    /// URL (host = this project's name on its network), and the port.
    pub fn connection(&self) -> Option<(&'static str, String, u16)> {
        let e = |k: &str, d: &str| self.env.get(k).cloned().unwrap_or_else(|| d.to_string());
        let n = &self.name;
        match self.template.as_str() {
            "postgres" => Some((
                "DATABASE_URL",
                format!(
                    "postgres://{}:{}@{n}:5432/{}",
                    e("POSTGRES_USER", "postgres"),
                    e("POSTGRES_PASSWORD", ""),
                    e("POSTGRES_DB", &e("POSTGRES_USER", "postgres"))
                ),
                5432,
            )),
            "mariadb" => Some((
                "DATABASE_URL",
                format!(
                    "mysql://root:{}@{n}:3306/{}",
                    e("MARIADB_ROOT_PASSWORD", ""),
                    e("MARIADB_DATABASE", "")
                ),
                3306,
            )),
            "redis" => Some(("REDIS_URL", format!("redis://{n}:6379"), 6379)),
            _ => None,
        }
    }
    /// Minecraft servers: Java (itzg/minecraft-server) or Bedrock (PocketMine-MP).
    pub fn is_game(&self) -> bool {
        matches!(self.template.as_str(), "minecraft" | "pocketmine")
    }
}

pub fn open(path: &str) -> anyhow::Result<Connection> {
    let c = Connection::open(path)?;
    c.execute_batch(
        "PRAGMA journal_mode=WAL;
         CREATE TABLE IF NOT EXISTS projects(
            name TEXT PRIMARY KEY, template TEXT NOT NULL, image TEXT NOT NULL,
            git_url TEXT, ports TEXT NOT NULL, env TEXT NOT NULL,
            mcp_token TEXT NOT NULL UNIQUE, created_at INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS passkeys(
            id INTEGER PRIMARY KEY, name TEXT NOT NULL, data TEXT NOT NULL, created_at INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS domains(host TEXT PRIMARY KEY, project TEXT NOT NULL, port INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS deploys(id INTEGER PRIMARY KEY, sha TEXT NOT NULL, message TEXT NOT NULL, started_at INTEGER NOT NULL,
            finished_at INTEGER, ok INTEGER, method TEXT NOT NULL DEFAULT '', error TEXT NOT NULL DEFAULT '');
         CREATE TABLE IF NOT EXISTS project_colors(name TEXT PRIMARY KEY, hue INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS images(ref TEXT PRIMARY KEY, label TEXT NOT NULL, ports TEXT NOT NULL DEFAULT '', service INTEGER NOT NULL DEFAULT 1, created_at INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS sessions(token TEXT PRIMARY KEY, expires INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS audit(
            id INTEGER PRIMARY KEY, ts INTEGER NOT NULL, actor TEXT NOT NULL,
            action TEXT NOT NULL, detail TEXT NOT NULL);",
    )?;
    // How long each part of an update took, to estimate the next ones (update page ETA):
    // waiting for GitHub to build the image, downloading it, restarting DevHub.
    for col in ["wait_s", "pull_s", "restart_s"] {
        let _ = c.execute(&format!("ALTER TABLE deploys ADD COLUMN {col} INTEGER"), []);
    }
    // Migration: column added after the first release.
    let _ = c.execute(
        "ALTER TABLE projects ADD COLUMN public INTEGER NOT NULL DEFAULT 0",
        [],
    );
    let _ = c.execute("ALTER TABLE projects ADD COLUMN memory_mb INTEGER", []);
    let _ = c.execute("ALTER TABLE projects ADD COLUMN cpus REAL", []);
    let _ = c.execute(
        "ALTER TABLE projects ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0",
        [],
    );
    let _ = c.execute("ALTER TABLE projects ADD COLUMN mcp_last_used INTEGER", []);
    let _ = c.execute(
        "ALTER TABLE projects ADD COLUMN service INTEGER NOT NULL DEFAULT 0",
        [],
    );
    let _ = c.execute(
        "ALTER TABLE projects ADD COLUMN mounts TEXT NOT NULL DEFAULT '[]'",
        [],
    );
    let _ = c.execute(
        "ALTER TABLE projects ADD COLUMN description TEXT NOT NULL DEFAULT ''",
        [],
    );
    let _ = c.execute("ALTER TABLE projects ADD COLUMN volume TEXT", []);
    let _ = c.execute(
        "ALTER TABLE projects ADD COLUMN autostart INTEGER NOT NULL DEFAULT 1",
        [],
    );
    let _ = c.execute(
        "ALTER TABLE projects ADD COLUMN auto_domain INTEGER NOT NULL DEFAULT 1",
        [],
    );
    let _ = c.execute(
        "ALTER TABLE projects ADD COLUMN docker_access INTEGER NOT NULL DEFAULT 0",
        [],
    );
    let _ = c.execute(
        "ALTER TABLE projects ADD COLUMN links TEXT NOT NULL DEFAULT '[]'",
        [],
    );
    let _ = c.execute("ALTER TABLE projects ADD COLUMN alias TEXT", []);
    let _ = c.execute(
        "ALTER TABLE projects ADD COLUMN command TEXT NOT NULL DEFAULT '[]'",
        [],
    );
    let _ = c.execute(
        "ALTER TABLE projects ADD COLUMN entrypoint TEXT NOT NULL DEFAULT '[]'",
        [],
    );
    let _ = c.execute("ALTER TABLE projects ADD COLUMN build TEXT", []);
    // Projects of several containers: the containers stay rows of `projects` (nothing of the
    // projects of one container changes), the project itself is a row of `stacks`.
    let _ = c.execute("ALTER TABLE projects ADD COLUMN stack TEXT", []);
    // Containers created outside DevHub: those it follows in a project (« Suivre »), by their
    // Docker name, and what the ones it took over (« Reprendre ») kept of their old life.
    let _ = c.execute(
        "ALTER TABLE projects ADD COLUMN networks TEXT NOT NULL DEFAULT '[]'",
        [],
    );
    let _ = c.execute("ALTER TABLE projects ADD COLUMN taken_from TEXT", []);
    // Addresses let through the private TCP/UDP ports of a project (`portguard`): `ip` is an
    // IPv4 address or an IPv6 /64, `project` the project (or container alone) they open.
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS port_access(
            id INTEGER PRIMARY KEY, ip TEXT NOT NULL, project TEXT NOT NULL, profile_id INTEGER NOT NULL,
            actor TEXT NOT NULL, created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL)",
    )?;
    // Invitations for people without a DevHub profile: a link (`token` = its sha256) that lets
    // its holder open a project's private ports to their own address, until it ends or is
    // taken back (its openings go with it: `port_access.invite`).
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS port_invites(
            id INTEGER PRIMARY KEY, token TEXT NOT NULL UNIQUE, project TEXT NOT NULL, label TEXT NOT NULL,
            profile_id INTEGER NOT NULL, actor TEXT NOT NULL, created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL)",
    )?;
    let _ = c.execute("ALTER TABLE port_access ADD COLUMN invite INTEGER", []);
    c.execute_batch("CREATE TABLE IF NOT EXISTS followed(container TEXT PRIMARY KEY, project TEXT NOT NULL, created_at INTEGER NOT NULL)")?;
    // Containers created outside DevHub that an administrator hid from the projects list.
    c.execute_batch("CREATE TABLE IF NOT EXISTS hidden_containers(container TEXT PRIMARY KEY)")?;
    // Networks made from the Réseau page, that the projects chosen join, and the named network
    // configurations applied to projects (see src/lan.rs).
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS shared_networks(name TEXT PRIMARY KEY, description TEXT NOT NULL DEFAULT '', created_at INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS net_presets(name TEXT PRIMARY KEY, data TEXT NOT NULL, created_at INTEGER NOT NULL)",
    )?;
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS stacks(
            name TEXT PRIMARY KEY, description TEXT NOT NULL DEFAULT '', entry TEXT,
            memory_mb INTEGER, cpus REAL, created_at INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS stack_routes(
            stack TEXT NOT NULL, path TEXT NOT NULL, project TEXT NOT NULL, port INTEGER NOT NULL,
            strip INTEGER NOT NULL DEFAULT 1, PRIMARY KEY(stack, path))",
    )?;
    // Free names (« Le Fournil ») shown instead of the identifiers, which stay as they were.
    for t in ["projects", "stacks", "shared_networks"] {
        let _ = c.execute(
            &format!("ALTER TABLE {t} ADD COLUMN title TEXT NOT NULL DEFAULT ''"),
            [],
        );
    }
    // Only projects are pinned: a container of a project of several containers gives its pin
    // to its project (pins made before, containers that joined a project).
    let _ = c.execute(
        "ALTER TABLE stacks ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0",
        [],
    );
    // Variables given to all the containers of a project (`Stack.env`).
    let _ = c.execute(
        "ALTER TABLE stacks ADD COLUMN env TEXT NOT NULL DEFAULT '{}'",
        [],
    );
    move_container_pins(&c)?;
    // Without a domain ("IP seule"), sign-in is by password: the session then names the profile.
    c.execute_batch("CREATE TABLE IF NOT EXISTS passwords(profile_id INTEGER PRIMARY KEY, hash TEXT NOT NULL, updated INTEGER NOT NULL)")?;
    let _ = c.execute("ALTER TABLE sessions ADD COLUMN profile_id INTEGER", []);
    c.execute_batch("CREATE TABLE IF NOT EXISTS project_logos(name TEXT PRIMARY KEY, data BLOB NOT NULL, type TEXT NOT NULL, ver INTEGER NOT NULL)")?;
    // Icon chosen for a container of a project (else its role's).
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS container_icons(name TEXT PRIMARY KEY, icon TEXT NOT NULL)",
    )?;
    let _ = c.execute(
        "ALTER TABLE images ADD COLUMN volumes TEXT NOT NULL DEFAULT ''",
        [],
    );
    let _ = c.execute("ALTER TABLE passkeys ADD COLUMN last_used INTEGER", []);
    let _ = c.execute("ALTER TABLE sessions ADD COLUMN passkey_id INTEGER", []);
    // A session opened on a project's own domain (proxy.rs handoff) lives as long as the
    // DevHub session it came from: signing out of DevHub closes it too. Those opened before
    // can't be told apart: when the column arrives, everyone signs in again once.
    if c.execute("ALTER TABLE sessions ADD COLUMN parent TEXT", [])
        .is_ok()
    {
        c.execute("DELETE FROM sessions", [])?;
    }
    // Such a session only opens its own domain (`host`), never the dashboard: a code that
    // reached the wrong server gives nothing more than that domain. Those opened before
    // had no host: they go, and the domain asks DevHub again.
    if c.execute("ALTER TABLE sessions ADD COLUMN host TEXT", [])
        .is_ok()
    {
        c.execute("DELETE FROM sessions WHERE parent IS NOT NULL", [])?;
    }
    // When the session was opened: the riskiest actions want a recent sign-in (`auth::recent`).
    let _ = c.execute("ALTER TABLE sessions ADD COLUMN created INTEGER", []);
    // Sessions are kept by the sha256 of their cookie (`session_key`): a copy of the base
    // opens nothing. Those kept before are hashed in place, once.
    if setting(&c, "sessions_hashed").is_none() {
        let rows: Vec<(String, Option<String>)> = {
            let mut q = c.prepare("SELECT token, parent FROM sessions")?;
            let r = q
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .filter_map(Result::ok)
                .collect();
            r
        };
        let tx = c.unchecked_transaction()?;
        for (token, parent) in rows {
            tx.execute(
                "UPDATE sessions SET token=?1, parent=?2 WHERE token=?3",
                params![
                    session_key(&token),
                    parent.as_deref().map(session_key),
                    token
                ],
            )?;
        }
        tx.execute(
            "INSERT OR REPLACE INTO settings(key, value) VALUES ('sessions_hashed', '1')",
            [],
        )?;
        tx.commit()?;
    }
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS metrics(ts INTEGER NOT NULL, scope TEXT NOT NULL, cpu REAL NOT NULL, mem INTEGER NOT NULL);
         CREATE INDEX IF NOT EXISTS metrics_scope_ts ON metrics(scope, ts);
         CREATE INDEX IF NOT EXISTS audit_ts ON audit(ts);
         CREATE TABLE IF NOT EXISTS profiles(
            id INTEGER PRIMARY KEY, name TEXT NOT NULL, admin INTEGER NOT NULL DEFAULT 0,
            all_projects INTEGER NOT NULL DEFAULT 0, projects TEXT NOT NULL DEFAULT '[]',
            can_manage INTEGER NOT NULL DEFAULT 0, can_shell INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS invites(token TEXT PRIMARY KEY, profile_id INTEGER NOT NULL, expires INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS oauth_clients(id TEXT PRIMARY KEY, name TEXT NOT NULL, redirect_uris TEXT NOT NULL, created_at INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS oauth_codes(
            code TEXT PRIMARY KEY, client_id TEXT NOT NULL, profile_id INTEGER NOT NULL,
            redirect_uri TEXT NOT NULL, challenge TEXT NOT NULL, expires INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS oauth_tokens(
            id INTEGER PRIMARY KEY, client_id TEXT NOT NULL, profile_id INTEGER NOT NULL,
            access_hash TEXT NOT NULL UNIQUE, access_expires INTEGER NOT NULL,
            refresh_hash TEXT NOT NULL UNIQUE, refresh_expires INTEGER NOT NULL,
            created_at INTEGER NOT NULL, last_used INTEGER);",
    )?;
    // Profile pictures: the image itself, its type, and a version for cache busting (0 = none).
    let _ = c.execute("ALTER TABLE profiles ADD COLUMN avatar BLOB", []);
    let _ = c.execute("ALTER TABLE profiles ADD COLUMN avatar_type TEXT", []);
    let _ = c.execute(
        "ALTER TABLE profiles ADD COLUMN avatar_ver INTEGER NOT NULL DEFAULT 0",
        [],
    );
    // The admin MCP used to be a secret URL; it is now OAuth on a fixed URL. An install that
    // had it enabled keeps Claude's access enabled.
    if setting(&c, "admin_mcp_token").is_some() {
        set_setting(&c, "claude_access", Some("1"))?;
        set_setting(&c, "admin_mcp_token", None)?;
    }
    // Profiles arrived after single-user installs: the existing passkeys belong to the owner (profile 1).
    let _ = c.execute(
        "ALTER TABLE passkeys ADD COLUMN profile_id INTEGER NOT NULL DEFAULT 1",
        [],
    );
    c.execute(
        "INSERT OR IGNORE INTO profiles(id, name, admin, all_projects, can_manage, can_shell, created_at) VALUES (1, 'Propriétaire', 1, 1, 1, 1, ?1)",
        [now()],
    )?;
    // Updates from GitHub of containers built from a repository (`gitwatch`).
    crate::gitwatch::migrate(&c)?;
    Ok(c)
}

// ---------- Profiles ----------

/// Who may do what. Profile 1 is the owner: administrator, cannot be removed or restricted.
#[derive(Clone, Debug, Default)]
pub struct Profile {
    pub id: i64,
    pub name: String,
    /// Settings (Claude, journal, update, profiles), project creation and deletion, every project.
    pub admin: bool,
    pub all_projects: bool,
    pub projects: Vec<String>,
    /// Start / stop / restart / rebuild, ports, variables, resources, domains, visibility.
    pub can_manage: bool,
    /// Terminal and file changes.
    pub can_shell: bool,
    /// Version of the profile picture, 0 = none (see `avatar`).
    pub avatar_ver: i64,
    /// Project of several containers of each container that is in one (container → project):
    /// a profile that may see a project sees all its containers.
    pub stacks: BTreeMap<String, String>,
}

pub const OWNER: i64 = 1;

impl Profile {
    pub fn is_owner(&self) -> bool {
        self.id == OWNER
    }
    /// `project`: a container (a row of `projects`) or a project of several containers.
    pub fn sees(&self, project: &str) -> bool {
        let has = |n: &str| self.projects.iter().any(|p| p == n);
        self.admin
            || self.all_projects
            || has(project)
            || self.stacks.get(project).is_some_and(|s| has(s))
    }
    pub fn manages(&self, project: &str) -> bool {
        self.sees(project) && (self.admin || self.can_manage)
    }
    pub fn shell(&self, project: &str) -> bool {
        self.sees(project) && (self.admin || self.can_shell)
    }
    /// Name written in the audit log: "owner" for the owner (as before profiles), the profile name otherwise.
    pub fn actor(&self) -> String {
        if self.is_owner() {
            "owner".into()
        } else {
            self.name.clone()
        }
    }
    pub fn role(&self) -> &'static str {
        if self.is_owner() {
            "Propriétaire"
        } else if self.admin {
            "Administrateur"
        } else if self.can_shell {
            "Développeur"
        } else if self.can_manage {
            "Opérateur"
        } else {
            "Lecture seule"
        }
    }
}

fn row_to_profile(r: &rusqlite::Row) -> rusqlite::Result<Profile> {
    let projects: String = r.get(4)?;
    Ok(Profile {
        id: r.get(0)?,
        name: r.get(1)?,
        admin: r.get::<_, i64>(2)? != 0,
        all_projects: r.get::<_, i64>(3)? != 0,
        projects: serde_json::from_str(&projects).unwrap_or_default(),
        can_manage: r.get::<_, i64>(5)? != 0,
        can_shell: r.get::<_, i64>(6)? != 0,
        avatar_ver: r.get(8)?,
        stacks: BTreeMap::new(),
    })
}

/// Container → project of several containers, for `Profile::stacks`.
fn stack_map(c: &Connection) -> BTreeMap<String, String> {
    let Ok(mut s) = c.prepare("SELECT name, stack FROM projects WHERE stack IS NOT NULL") else {
        return BTreeMap::new();
    };
    s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
}

const PROFILE_COLS: &str =
    "id, name, admin, all_projects, projects, can_manage, can_shell, created_at, avatar_ver";

pub fn profiles(c: &Connection) -> Vec<Profile> {
    let Ok(mut s) = c.prepare(&format!("SELECT {PROFILE_COLS} FROM profiles ORDER BY id")) else {
        return Vec::new();
    };
    let stacks = stack_map(c);
    s.query_map([], row_to_profile)
        .map(|rows| {
            rows.filter_map(Result::ok)
                .map(|p| Profile {
                    stacks: stacks.clone(),
                    ..p
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn profile(c: &Connection, id: i64) -> Option<Profile> {
    let p = c
        .query_row(
            &format!("SELECT {PROFILE_COLS} FROM profiles WHERE id=?1"),
            [id],
            row_to_profile,
        )
        .ok()?;
    Some(Profile {
        stacks: stack_map(c),
        ..p
    })
}

/// Inserts (id 0) or updates a profile; the owner always keeps every right.
pub fn save_profile(c: &Connection, p: &Profile) -> anyhow::Result<i64> {
    let owner = p.id == OWNER;
    let projects = serde_json::to_string(&p.projects)?;
    let flags = (
        owner || p.admin,
        owner || p.all_projects,
        owner || p.can_manage,
        owner || p.can_shell,
    );
    if p.id == 0 {
        c.execute(
            "INSERT INTO profiles(name, admin, all_projects, projects, can_manage, can_shell, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![p.name, flags.0 as i64, flags.1 as i64, projects, flags.2 as i64, flags.3 as i64, now()],
        )?;
        Ok(c.last_insert_rowid())
    } else {
        c.execute(
            "UPDATE profiles SET name=?1, admin=?2, all_projects=?3, projects=?4, can_manage=?5, can_shell=?6 WHERE id=?7",
            params![p.name, flags.0 as i64, flags.1 as i64, projects, flags.2 as i64, flags.3 as i64, p.id],
        )?;
        Ok(p.id)
    }
}

/// Drops a deleted or renamed project from every profile's list.
pub fn rename_in_profiles(c: &Connection, old: &str, new: Option<&str>) {
    for mut p in profiles(c) {
        if p.projects.iter().any(|x| x == old) {
            p.projects.retain(|x| x != old);
            if let Some(n) = new {
                p.projects.push(n.to_string());
            }
            let _ = save_profile(c, &p);
        }
    }
}

/// Profile an unexpired invitation is for.
pub fn invite_profile(c: &Connection, token: &str) -> Option<(i64, i64)> {
    c.query_row(
        "SELECT profile_id, expires FROM invites WHERE token=?1 AND expires > ?2",
        params![token, now()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .ok()
}

pub fn delete_invite(c: &Connection, token: &str) {
    let _ = c.execute("DELETE FROM invites WHERE token=?1", [token]);
}

/// Profile behind a dashboard session (never one opened for a project's own domain).
/// What the base keeps of a session cookie: its sha256, never the cookie itself.
fn session_key(token: &str) -> String {
    sha256_hex(token)
}

pub fn session_profile(c: &Connection, token: &str) -> Option<Profile> {
    session_profile_on(c, token, None)
}

/// Profile behind a session on `host`: the dashboard's sessions (shared with the project
/// subdomains), and on a project's own domain the session opened for that domain only.
pub fn session_profile_on(c: &Connection, token: &str, host: Option<&str>) -> Option<Profile> {
    // A session belongs to the passkey that opened it, or for a password sign-in to its
    // profile. A deleted passkey (or neither) means no session, never the owner by default.
    let pid: i64 = c
        .query_row(
            "SELECT COALESCE(p.profile_id, s.profile_id) FROM sessions s LEFT JOIN passkeys p ON p.id = s.passkey_id
             WHERE s.token=?1 AND s.expires > ?2 AND (p.id IS NOT NULL OR (s.passkey_id IS NULL AND s.profile_id IS NOT NULL))
               AND (s.host IS NULL OR s.host = ?3)
               AND (s.parent IS NULL OR EXISTS (SELECT 1 FROM sessions o WHERE o.token = s.parent AND o.expires > ?2))",
            params![session_key(token), now(), host],
            |r| r.get(0),
        )
        .ok()?;
    profile(c, pid)
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

fn row_to_project(r: &rusqlite::Row) -> rusqlite::Result<Project> {
    let ports: String = r.get(4)?;
    let env: String = r.get(5)?;
    Ok(Project {
        name: r.get(0)?,
        template: r.get(1)?,
        image: r.get(2)?,
        git_url: r.get(3)?,
        ports: serde_json::from_str(&ports).unwrap_or_default(),
        env: serde_json::from_str(&env).unwrap_or_default(),
        mcp_token: r.get(6)?,
        created_at: r.get(7)?,
        public: r.get::<_, i64>(8)? != 0,
        memory_mb: r.get(9)?,
        cpus: r.get(10)?,
        pinned: r.get::<_, i64>(11)? != 0,
        mcp_last_used: r.get(12)?,
        service: r.get::<_, i64>(13)? != 0,
        mounts: serde_json::from_str(&r.get::<_, String>(14)?).unwrap_or_default(),
        description: r.get(15)?,
        volume: r.get(16)?,
        autostart: r.get::<_, i64>(17)? != 0,
        auto_domain: r.get::<_, i64>(18)? != 0,
        docker_access: r.get::<_, i64>(19)? != 0,
        links: serde_json::from_str(&r.get::<_, String>(20)?).unwrap_or_default(),
        alias: r.get(21)?,
        command: serde_json::from_str(&r.get::<_, String>(22)?).unwrap_or_default(),
        entrypoint: serde_json::from_str(&r.get::<_, String>(23)?).unwrap_or_default(),
        build: r
            .get::<_, Option<String>>(24)?
            .and_then(|b| serde_json::from_str(&b).ok()),
        stack: r.get(25)?,
        networks: serde_json::from_str(&r.get::<_, String>(26)?).unwrap_or_default(),
        taken_from: r.get(27)?,
        title: r.get(28)?,
        stack_env: serde_json::from_str(&r.get::<_, String>(29)?).unwrap_or_default(),
    })
}

const COLS: &str = "name, template, image, git_url, ports, env, mcp_token, created_at, public, memory_mb, cpus, pinned, mcp_last_used, service, mounts, description, volume, autostart, auto_domain, docker_access, links, alias, command, entrypoint, build, stack, networks, taken_from, title, \
    COALESCE((SELECT s.env FROM stacks s WHERE s.name = projects.stack), '{}')";

pub fn list_projects(c: &Connection) -> anyhow::Result<Vec<Project>> {
    let mut s = c.prepare(&format!("SELECT {COLS} FROM projects ORDER BY name"))?;
    let v = s.query_map([], row_to_project)?.collect::<Result<_, _>>()?;
    Ok(v)
}

pub fn get_project(c: &Connection, name: &str) -> anyhow::Result<Option<Project>> {
    Ok(c.query_row(
        &format!("SELECT {COLS} FROM projects WHERE name=?1"),
        [name],
        row_to_project,
    )
    .optional()?)
}

pub fn project_by_token(c: &Connection, token: &str) -> anyhow::Result<Option<Project>> {
    Ok(c.query_row(
        &format!("SELECT {COLS} FROM projects WHERE mcp_token=?1"),
        [token],
        row_to_project,
    )
    .optional()?)
}

pub fn save_project(c: &Connection, p: &Project) -> anyhow::Result<()> {
    c.execute(
        "INSERT OR REPLACE INTO projects(name, template, image, git_url, ports, env, mcp_token, created_at, public, memory_mb, cpus, pinned, mcp_last_used, service, mounts, description, volume, autostart, auto_domain, docker_access, links, alias, command, entrypoint, build, stack, networks, taken_from, title)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,?28,?29)",
        params![
            p.name,
            p.template,
            p.image,
            p.git_url,
            serde_json::to_string(&p.ports)?,
            serde_json::to_string(&p.env)?,
            p.mcp_token,
            p.created_at,
            p.public as i64,
            p.memory_mb,
            p.cpus,
            p.pinned as i64,
            p.mcp_last_used,
            p.service as i64,
            serde_json::to_string(&p.mounts)?,
            p.description,
            p.volume,
            p.autostart as i64,
            p.auto_domain as i64,
            p.docker_access as i64,
            serde_json::to_string(&p.links)?,
            p.alias,
            serde_json::to_string(&p.command)?,
            serde_json::to_string(&p.entrypoint)?,
            p.build.as_ref().map(serde_json::to_string).transpose()?,
            p.stack,
            serde_json::to_string(&p.networks)?,
            p.taken_from,
            p.title
        ],
    )?;
    Ok(())
}

pub fn delete_project(c: &Connection, name: &str) -> anyhow::Result<()> {
    c.execute("UPDATE stacks SET entry=NULL WHERE entry=?1", [name])?;
    c.execute("DELETE FROM stack_routes WHERE project=?1", [name])?;
    c.execute("DELETE FROM projects WHERE name=?1", [name])?;
    c.execute("DELETE FROM domains WHERE project=?1", [name])?;
    // A container may bear its project's name: the project's logo stays.
    c.execute(
        "DELETE FROM project_logos WHERE name=?1 AND name NOT IN (SELECT name FROM stacks)",
        [name],
    )?;
    c.execute("DELETE FROM container_icons WHERE name=?1", [name])?;
    c.execute("DELETE FROM followed WHERE project=?1", [name])?;
    crate::gitwatch::retarget(c, name, None);
    Ok(())
}

/// Renames a project everywhere it is stored: its row (keeping its volume), its custom
/// domains, colour, logo and the profiles that may see it.
pub fn rename_project(c: &Connection, old: &str, new: &str) -> anyhow::Result<()> {
    let tx = c.unchecked_transaction()?;
    tx.execute(
        "UPDATE projects SET name=?2, volume=COALESCE(volume, ?3) WHERE name=?1",
        params![old, new, crate::docker::volume_name(old)],
    )?;
    tx.execute(
        "UPDATE domains SET project=?2 WHERE project=?1",
        params![old, new],
    )?;
    // A container named like its project leaves the project its colour and logo.
    tx.execute(
        "UPDATE project_colors SET name=?2 WHERE name=?1 AND name NOT IN (SELECT name FROM stacks)",
        params![old, new],
    )?;
    tx.execute(
        "UPDATE project_logos SET name=?2 WHERE name=?1 AND name NOT IN (SELECT name FROM stacks)",
        params![old, new],
    )?;
    tx.execute(
        "UPDATE container_icons SET name=?2 WHERE name=?1",
        params![old, new],
    )?;
    tx.execute(
        "UPDATE metrics SET scope=?2 WHERE scope=?1",
        params![old, new],
    )?;
    tx.execute(
        "UPDATE stacks SET entry=?2 WHERE entry=?1",
        params![old, new],
    )?;
    tx.execute(
        "UPDATE stack_routes SET project=?2 WHERE project=?1",
        params![old, new],
    )?;
    tx.execute(
        "UPDATE followed SET project=?2 WHERE project=?1",
        params![old, new],
    )?;
    // The openings of its private ports follow it (a container of a project leaves its
    // project's, even under the same name).
    tx.execute("UPDATE port_access SET project=?2 WHERE project=?1 AND NOT EXISTS (SELECT 1 FROM projects WHERE name=?2 AND stack IS NOT NULL)", params![old, new])?;
    tx.commit()?;
    crate::gitwatch::retarget(c, old, Some(new));
    rename_in_profiles(c, old, Some(new));
    Ok(())
}

/// The projects linked to `old` now point to `new` (a rename), or no more (None, a
/// deletion). Returns the projects that were linked to it.
pub fn retarget_links(c: &Connection, old: &str, new: Option<&str>) -> Vec<String> {
    let mut changed = Vec::new();
    for mut p in list_projects(c).unwrap_or_default() {
        if !p.links.iter().any(|l| l == old) {
            continue;
        }
        p.links.retain(|l| l != old);
        if let Some(n) = new {
            p.links.push(n.to_string());
        }
        if save_project(c, &p).is_ok() {
            changed.push(p.name);
        }
    }
    changed
}

// ---------- Projects of several containers ----------

fn row_to_stack(r: &rusqlite::Row) -> rusqlite::Result<Stack> {
    Ok(Stack {
        name: r.get(0)?,
        description: r.get(1)?,
        entry: r.get(2)?,
        memory_mb: r.get(3)?,
        cpus: r.get(4)?,
        created_at: r.get(5)?,
        title: r.get(6)?,
        pinned: r.get::<_, i64>(7)? != 0,
        env: serde_json::from_str(&r.get::<_, String>(8)?).unwrap_or_default(),
    })
}

const STACK_COLS: &str =
    "name, description, entry, memory_mb, cpus, created_at, title, pinned, env";

pub fn list_stacks(c: &Connection) -> Vec<Stack> {
    let Ok(mut s) = c.prepare(&format!("SELECT {STACK_COLS} FROM stacks ORDER BY name")) else {
        return Vec::new();
    };
    s.query_map([], row_to_stack)
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
}

pub fn get_stack(c: &Connection, name: &str) -> Option<Stack> {
    c.query_row(
        &format!("SELECT {STACK_COLS} FROM stacks WHERE name=?1"),
        [name],
        row_to_stack,
    )
    .ok()
}

pub fn save_stack(c: &Connection, s: &Stack) -> anyhow::Result<()> {
    c.execute(
        "INSERT OR REPLACE INTO stacks(name, description, entry, memory_mb, cpus, created_at, title, pinned, env) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        params![s.name, s.description, s.entry, s.memory_mb, s.cpus, s.created_at, s.title, s.pinned as i64, serde_json::to_string(&s.env)?],
    )?;
    Ok(())
}

/// Removes the project of several containers; its containers become projects of their own.
pub fn delete_stack(c: &Connection, name: &str) -> anyhow::Result<()> {
    c.execute("UPDATE projects SET stack=NULL WHERE stack=?1", [name])?;
    c.execute("DELETE FROM stack_routes WHERE stack=?1", [name])?;
    c.execute("DELETE FROM stacks WHERE name=?1", [name])?;
    c.execute("DELETE FROM followed WHERE project=?1", [name])?;
    c.execute(
        "DELETE FROM project_colors WHERE name=?1 AND name NOT IN (SELECT name FROM projects)",
        [name],
    )?;
    c.execute(
        "DELETE FROM project_logos WHERE name=?1 AND name NOT IN (SELECT name FROM projects)",
        [name],
    )?;
    Ok(())
}

// ---------- Containers created outside DevHub, followed in a project ----------

/// Every followed container (its Docker name) and the project it is shown in.
pub fn followed(c: &Connection) -> Vec<(String, String)> {
    let Ok(mut s) = c.prepare("SELECT container, project FROM followed ORDER BY container") else {
        return Vec::new();
    };
    s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
}

/// The project a container created outside DevHub is followed in, if any.
pub fn followed_in(c: &Connection, container: &str) -> Option<String> {
    c.query_row(
        "SELECT project FROM followed WHERE container=?1",
        [container],
        |r| r.get(0),
    )
    .ok()
}

pub fn follow(c: &Connection, container: &str, project: &str) -> anyhow::Result<()> {
    c.execute(
        "INSERT OR REPLACE INTO followed(container, project, created_at) VALUES (?1,?2,?3)",
        params![container, project, now()],
    )?;
    Ok(())
}

pub fn unfollow(c: &Connection, container: &str) {
    let _ = c.execute("DELETE FROM followed WHERE container=?1", [container]);
}

/// Containers created outside DevHub hidden from the projects list.
pub fn hidden_containers(c: &Connection) -> std::collections::HashSet<String> {
    let Ok(mut s) = c.prepare("SELECT container FROM hidden_containers") else {
        return Default::default();
    };
    s.query_map([], |r| r.get(0))
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
}

pub fn set_hidden(c: &Connection, container: &str, hidden: bool) -> anyhow::Result<()> {
    if hidden {
        c.execute(
            "INSERT OR IGNORE INTO hidden_containers(container) VALUES (?1)",
            [container],
        )?;
    } else {
        c.execute(
            "DELETE FROM hidden_containers WHERE container=?1",
            [container],
        )?;
    }
    Ok(())
}

/// A network made from the Réseau page (`docker::lan_network`): the projects chosen join it
/// and reach each other there by their names. Its members are the projects whose `networks`
/// hold it.
#[derive(Clone, Debug, PartialEq)]
pub struct SharedNet {
    pub name: String,
    pub description: String,
    pub created_at: i64,
    /// The name shown (free text); empty = `name`, the identifier in `devhub-lan-<name>`.
    pub title: String,
}

impl SharedNet {
    pub fn label(&self) -> &str {
        if self.title.trim().is_empty() {
            &self.name
        } else {
            &self.title
        }
    }
}

pub fn shared_networks(c: &Connection) -> Vec<SharedNet> {
    let Ok(mut s) =
        c.prepare("SELECT name, description, created_at, title FROM shared_networks ORDER BY name")
    else {
        return Vec::new();
    };
    s.query_map([], |r| {
        Ok(SharedNet {
            name: r.get(0)?,
            description: r.get(1)?,
            created_at: r.get(2)?,
            title: r.get(3)?,
        })
    })
    .map(|rows| rows.filter_map(Result::ok).collect())
    .unwrap_or_default()
}

pub fn add_shared_network(c: &Connection, n: &SharedNet) -> anyhow::Result<()> {
    c.execute(
        "INSERT INTO shared_networks(name, description, created_at, title) VALUES (?1,?2,?3,?4)",
        params![n.name, n.description, n.created_at, n.title],
    )?;
    Ok(())
}

pub fn remove_shared_network(c: &Connection, name: &str) -> anyhow::Result<()> {
    c.execute("DELETE FROM shared_networks WHERE name=?1", [name])?;
    Ok(())
}

/// A named network configuration, applied to a project in one go: its access, its automatic
/// address, the shared networks it joins and the projects it links to. None = left as it is.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct NetPreset {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub public: Option<bool>,
    #[serde(default)]
    pub auto_domain: Option<bool>,
    #[serde(default)]
    pub networks: Vec<String>,
    #[serde(default)]
    pub links: Vec<String>,
    /// Linking a database also adds its connection URL to the variables.
    #[serde(default)]
    pub link_env: bool,
    /// Ports opened if missing ("3000", "25565/tcp"); the project's other ports stay.
    #[serde(default)]
    pub ports: Vec<String>,
}

pub fn net_presets(c: &Connection) -> Vec<NetPreset> {
    let Ok(mut s) = c.prepare("SELECT data FROM net_presets ORDER BY name") else {
        return Vec::new();
    };
    s.query_map([], |r| r.get::<_, String>(0))
        .map(|rows| {
            rows.filter_map(Result::ok)
                .filter_map(|d| serde_json::from_str(&d).ok())
                .collect()
        })
        .unwrap_or_default()
}

pub fn net_preset(c: &Connection, name: &str) -> Option<NetPreset> {
    let d: String = c
        .query_row("SELECT data FROM net_presets WHERE name=?1", [name], |r| {
            r.get(0)
        })
        .ok()?;
    serde_json::from_str(&d).ok()
}

/// Adds the configuration, or replaces the one of the same name.
pub fn save_net_preset(c: &Connection, p: &NetPreset) -> anyhow::Result<()> {
    c.execute(
        "INSERT INTO net_presets(name, data, created_at) VALUES (?1,?2,?3) ON CONFLICT(name) DO UPDATE SET data=excluded.data",
        params![p.name, serde_json::to_string(p)?, now()],
    )?;
    Ok(())
}

pub fn remove_net_preset(c: &Connection, name: &str) -> anyhow::Result<()> {
    c.execute("DELETE FROM net_presets WHERE name=?1", [name])?;
    Ok(())
}

/// The containers of a project of several containers, by name.
pub fn stack_members(c: &Connection, stack: &str) -> Vec<Project> {
    list_projects(c)
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.stack.as_deref() == Some(stack))
        .collect()
}

/// The container served on the project's address: the one chosen, else the first one with a
/// web port (a front before an API: "web", "front", "app" first).
pub fn stack_entry(stack: &Stack, members: &[Project]) -> Option<Project> {
    if let Some(e) = stack
        .entry
        .as_deref()
        .and_then(|e| members.iter().find(|m| m.name == e))
    {
        return Some(e.clone());
    }
    let web = |m: &&Project| m.first_http().is_some();
    members
        .iter()
        .filter(web)
        .find(|m| {
            matches!(
                m.short_name(),
                "web" | "front" | "frontend" | "app" | "site"
            )
        })
        .or_else(|| members.iter().find(web))
        .cloned()
}

/// A path on the project's address served by one of its containers: `<projet>.<domaine>/api`
/// → `api:8080`. `strip`: the path is taken off before it reaches the container.
#[derive(Clone, Debug, PartialEq)]
pub struct Route {
    pub stack: String,
    pub path: String,
    pub project: String,
    pub port: u16,
    pub strip: bool,
}

/// The project's paths, longest first (the one that matches first).
pub fn routes_of(c: &Connection, stack: &str) -> Vec<Route> {
    let Ok(mut s) = c.prepare("SELECT stack, path, project, port, strip FROM stack_routes WHERE stack=?1 ORDER BY length(path) DESC, path") else { return Vec::new() };
    s.query_map([stack], |r| {
        Ok(Route {
            stack: r.get(0)?,
            path: r.get(1)?,
            project: r.get(2)?,
            port: r.get(3)?,
            strip: r.get::<_, i64>(4)? != 0,
        })
    })
    .map(|rows| rows.filter_map(Result::ok).collect())
    .unwrap_or_default()
}

pub fn add_route(c: &Connection, r: &Route) -> anyhow::Result<()> {
    c.execute(
        "INSERT INTO stack_routes(stack, path, project, port, strip) VALUES (?1,?2,?3,?4,?5)",
        params![r.stack, r.path, r.project, r.port, r.strip as i64],
    )?;
    Ok(())
}

pub fn remove_route(c: &Connection, stack: &str, path: &str) -> anyhow::Result<bool> {
    Ok(c.execute(
        "DELETE FROM stack_routes WHERE stack=?1 AND path=?2",
        params![stack, path],
    )? > 0)
}

/// The route a request path goes to, if any: "/api" matches "/api" and "/api/…", not "/apis".
pub fn route_for<'a>(routes: &'a [Route], path: &str) -> Option<&'a Route> {
    routes.iter().find(|r| {
        path == r.path
            || path
                .strip_prefix(r.path.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

/// The path the container sees: without the route's prefix when it strips it ("/api/x" → "/x").
pub fn routed_path(r: &Route, path: &str) -> String {
    if !r.strip {
        return path.to_string();
    }
    let rest = path.strip_prefix(r.path.as_str()).unwrap_or(path);
    if rest.is_empty() {
        "/".into()
    } else {
        rest.to_string()
    }
}

/// What already holds a name that a new project or container wants: a container, or a project
/// of several containers (they share the addresses `<name>.<domain>`).
pub fn name_in_use(c: &Connection, name: &str) -> Option<&'static str> {
    if get_project(c, name).ok().flatten().is_some() {
        Some("container")
    } else if get_stack(c, name).is_some() {
        Some("stack")
    } else {
        None
    }
}

pub fn set_color(c: &Connection, name: &str, hue: i64) -> anyhow::Result<()> {
    c.execute(
        "INSERT OR REPLACE INTO project_colors(name, hue) VALUES (?1,?2)",
        params![name, hue.rem_euclid(360)],
    )?;
    Ok(())
}

/// Version of each project's logo (bumped on change, for caching), by project.
pub fn logo_versions(c: &Connection) -> std::collections::HashMap<String, i64> {
    let Ok(mut s) = c.prepare("SELECT name, ver FROM project_logos") else {
        return Default::default();
    };
    s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
}

/// Icon chosen for each container that has one (`web::stack::CONTAINER_ICONS`).
pub fn container_icons(c: &Connection) -> std::collections::HashMap<String, String> {
    let Ok(mut s) = c.prepare("SELECT name, icon FROM container_icons") else {
        return Default::default();
    };
    s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
}

/// None: back to the icon of its role.
pub fn set_container_icon(c: &Connection, name: &str, icon: Option<&str>) -> anyhow::Result<()> {
    match icon {
        Some(i) => c.execute(
            "INSERT OR REPLACE INTO container_icons(name, icon) VALUES (?1,?2)",
            params![name, i],
        )?,
        None => c.execute("DELETE FROM container_icons WHERE name=?1", [name])?,
    };
    Ok(())
}

pub fn logo(c: &Connection, name: &str) -> Option<(Vec<u8>, String)> {
    c.query_row(
        "SELECT data, type FROM project_logos WHERE name=?1",
        [name],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .ok()
}

pub fn set_logo(c: &Connection, name: &str, image: Option<(&[u8], &str)>) -> anyhow::Result<()> {
    match image {
        Some((data, typ)) => c.execute(
            "INSERT OR REPLACE INTO project_logos(name, data, type, ver) VALUES (?1,?2,?3,?4)",
            params![name, data, typ, now()],
        )?,
        None => c.execute("DELETE FROM project_logos WHERE name=?1", [name])?,
    };
    Ok(())
}

/// Host port for a public TCP port: the container port itself if no project uses it,
/// else the next free one above. `releasing` = this project's current ports, reusable.
///
/// A TCP port and a UDP port can have the same number (a Bedrock server needs both on
/// 19132): only the ports of the same protocol count (HTTP ones are TCP).
pub fn allocate_public_port(
    c: &Connection,
    wanted: u16,
    udp: bool,
    extra_used: &[u16],
    releasing: &[PortMap],
) -> anyhow::Result<u16> {
    let mut used: Vec<u16> = extra_used.to_vec();
    for p in list_projects(c)? {
        used.extend(
            p.ports
                .iter()
                .filter(|m| m.udp == udp)
                .map(|m| m.host)
                .filter(|h| !releasing.iter().any(|r| r.host == *h && r.udp == udp)),
        );
    }
    (wanted..=u16::MAX)
        .find(|p| !used.contains(p))
        .ok_or_else(|| anyhow::anyhow!("aucun port libre au-dessus de {wanted}"))
}

/// Lowest free host port in the range, ignoring ports already handed out.
pub fn allocate_port(c: &Connection, range: (u16, u16), extra_used: &[u16]) -> anyhow::Result<u16> {
    let mut used: Vec<u16> = extra_used.to_vec();
    for p in list_projects(c)? {
        used.extend(p.ports.iter().map(|m| m.host));
    }
    (range.0..=range.1)
        .find(|p| !used.contains(p))
        .ok_or_else(|| anyhow::anyhow!("no free port left in range"))
}

pub fn audit(c: &Connection, actor: &str, action: &str, detail: &str) {
    let _ = c.execute(
        "INSERT INTO audit(ts, actor, action, detail) VALUES (?1,?2,?3,?4)",
        params![now(), actor, action, detail],
    );
}

pub fn audit_list(
    c: &Connection,
    limit: i64,
) -> anyhow::Result<Vec<(i64, String, String, String)>> {
    let mut s =
        c.prepare("SELECT ts, actor, action, detail FROM audit ORDER BY id DESC LIMIT ?1")?;
    let v = s
        .query_map([limit], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?
        .collect::<Result<_, _>>()?;
    Ok(v)
}

pub fn passkeys(c: &Connection) -> anyhow::Result<Vec<(i64, String, String)>> {
    let mut s = c.prepare("SELECT id, name, data FROM passkeys ORDER BY id")?;
    let v = s
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    Ok(v)
}

pub fn add_passkey(c: &Connection, name: &str, data: &str, profile_id: i64) -> anyhow::Result<i64> {
    c.execute(
        "INSERT INTO passkeys(name, data, created_at, profile_id) VALUES (?1,?2,?3,?4)",
        params![name, data, now(), profile_id],
    )?;
    Ok(c.last_insert_rowid())
}

pub fn update_passkey(c: &Connection, id: i64, data: &str) -> anyhow::Result<()> {
    c.execute("UPDATE passkeys SET data=?1 WHERE id=?2", params![data, id])?;
    Ok(())
}

pub fn delete_passkey(c: &Connection, id: i64) -> anyhow::Result<()> {
    c.execute("DELETE FROM sessions WHERE passkey_id=?1", [id])?;
    c.execute("DELETE FROM passkeys WHERE id=?1", [id])?;
    Ok(())
}

/// A session opened with a passkey (`passkey_id`) or, without a domain, a password (`profile_id`).
pub fn create_session(
    c: &Connection,
    token: &str,
    ttl: i64,
    passkey_id: Option<i64>,
    profile_id: Option<i64>,
) -> anyhow::Result<()> {
    create_session_from(c, token, ttl, passkey_id, profile_id, None)
}

/// A session of a project's own domain `host`: it ends with `parent` (see the `parent`
/// column) and opens nothing but that domain.
pub fn create_session_from(
    c: &Connection,
    token: &str,
    ttl: i64,
    passkey_id: Option<i64>,
    profile_id: Option<i64>,
    parent: Option<(&str, &str)>,
) -> anyhow::Result<()> {
    c.execute("DELETE FROM sessions WHERE expires < ?1", [now()])?;
    c.execute("DELETE FROM sessions WHERE parent IS NOT NULL AND parent NOT IN (SELECT token FROM sessions)", [])?;
    c.execute(
        "INSERT INTO sessions(token, expires, passkey_id, profile_id, parent, host, created) VALUES (?1,?2,?3,?4,?5,?6,?7)",
        params![session_key(token), now() + ttl, passkey_id, profile_id, parent.map(|p| session_key(p.0)), parent.map(|p| p.1), now()],
    )?;
    Ok(())
}

pub fn set_password(c: &Connection, profile_id: i64, hash: &str) -> anyhow::Result<()> {
    c.execute(
        "INSERT INTO passwords(profile_id, hash, updated) VALUES (?1,?2,?3)
         ON CONFLICT(profile_id) DO UPDATE SET hash=excluded.hash, updated=excluded.updated",
        params![profile_id, hash, now()],
    )?;
    Ok(())
}

/// (profile, hash) of every profile that has a password.
pub fn passwords(c: &Connection) -> Vec<(i64, String)> {
    let Ok(mut s) = c.prepare("SELECT profile_id, hash FROM passwords ORDER BY profile_id") else {
        return Vec::new();
    };
    s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
}

/// When updated (None = no password).
pub fn password_updated(c: &Connection, profile_id: i64) -> Option<i64> {
    c.query_row(
        "SELECT updated FROM passwords WHERE profile_id=?1",
        [profile_id],
        |r| r.get(0),
    )
    .ok()
}

/// A new password signs out the profile's other password sessions.
pub fn drop_password_sessions(c: &Connection, profile_id: i64, keep: &str) -> anyhow::Result<()> {
    c.execute(
        "DELETE FROM sessions WHERE passkey_id IS NULL AND profile_id=?1 AND token != ?2",
        params![profile_id, session_key(keep)],
    )?;
    Ok(())
}

/// The passkey (id, name) that opened this session, if known.
pub fn session_passkey(c: &Connection, token: &str) -> Option<(i64, String)> {
    c.query_row(
        "SELECT p.id, p.name FROM sessions s JOIN passkeys p ON p.id = s.passkey_id WHERE s.token=?1 AND s.host IS NULL",
        [session_key(token)],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .ok()
}

pub fn session_valid(c: &Connection, token: &str) -> bool {
    c.query_row(
        "SELECT 1 FROM sessions WHERE token=?1 AND expires > ?2 AND host IS NULL",
        params![session_key(token), now()],
        |_| Ok(()),
    )
    .is_ok()
}

/// When the dashboard session was opened (None: before DevHub noted it, or no such session).
pub fn session_created(c: &Connection, token: &str) -> Option<i64> {
    c.query_row(
        "SELECT created FROM sessions WHERE token=?1 AND expires > ?2 AND host IS NULL",
        params![session_key(token), now()],
        |r| r.get(0),
    )
    .ok()
    .flatten()
}

pub fn delete_session(c: &Connection, token: &str) {
    let _ = c.execute(
        "DELETE FROM sessions WHERE token=?1 OR parent=?1",
        [session_key(token)],
    );
}

pub fn setting(c: &Connection, key: &str) -> Option<String> {
    c.query_row("SELECT value FROM settings WHERE key=?1", [key], |r| {
        r.get(0)
    })
    .ok()
}

pub fn set_setting(c: &Connection, key: &str, value: Option<&str>) -> anyhow::Result<()> {
    match value {
        Some(v) => c.execute(
            "INSERT OR REPLACE INTO settings(key, value) VALUES (?1,?2)",
            params![key, v],
        )?,
        None => c.execute("DELETE FROM settings WHERE key=?1", [key])?,
    };
    Ok(())
}

/// Custom domains (e.g. app.example.com) pointing at one port of a project.
pub fn domains_of(c: &Connection, project: &str) -> Vec<(String, u16)> {
    let Ok(mut s) = c.prepare("SELECT host, port FROM domains WHERE project=?1 ORDER BY host")
    else {
        return Vec::new();
    };
    s.query_map([project], |r| Ok((r.get(0)?, r.get(1)?)))
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
}

pub fn domain(c: &Connection, host: &str) -> Option<(String, u16)> {
    c.query_row(
        "SELECT project, port FROM domains WHERE host=?1",
        [host],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .ok()
}

pub fn add_domain(c: &Connection, host: &str, project: &str, port: u16) -> anyhow::Result<()> {
    c.execute(
        "INSERT INTO domains(host, project, port) VALUES (?1,?2,?3)",
        params![host, project, port],
    )?;
    Ok(())
}

pub fn remove_domain(c: &Connection, host: &str, project: &str) -> anyhow::Result<bool> {
    Ok(c.execute(
        "DELETE FROM domains WHERE host=?1 AND project=?2",
        params![host, project],
    )? > 0)
}

pub struct PasskeyRow {
    pub id: i64,
    pub name: String,
    pub created_at: i64,
    pub last_used: Option<i64>,
    pub profile_id: i64,
}

pub fn passkey_rows(c: &Connection) -> Vec<PasskeyRow> {
    let Ok(mut s) =
        c.prepare("SELECT id, name, created_at, last_used, profile_id FROM passkeys ORDER BY id")
    else {
        return Vec::new();
    };
    s.query_map([], |r| {
        Ok(PasskeyRow {
            id: r.get(0)?,
            name: r.get(1)?,
            created_at: r.get(2)?,
            last_used: r.get(3)?,
            profile_id: r.get(4)?,
        })
    })
    .map(|rows| rows.filter_map(Result::ok).collect())
    .unwrap_or_default()
}

pub fn passkey_used(c: &Connection, id: i64) {
    let _ = c.execute(
        "UPDATE passkeys SET last_used=?1 WHERE id=?2",
        params![now(), id],
    );
}

pub fn set_pinned(c: &Connection, name: &str, pinned: bool) -> anyhow::Result<()> {
    c.execute(
        "UPDATE projects SET pinned=?1 WHERE name=?2",
        params![pinned as i64, name],
    )?;
    Ok(())
}

pub fn set_stack_pinned(c: &Connection, name: &str, pinned: bool) -> anyhow::Result<()> {
    c.execute(
        "UPDATE stacks SET pinned=?1 WHERE name=?2",
        params![pinned as i64, name],
    )?;
    Ok(())
}

/// Only projects are pinned, not the containers of a project of several containers: a pinned
/// container pins its project instead (it was pinned before, or it joined a project).
pub fn move_container_pins(c: &Connection) -> anyhow::Result<()> {
    c.execute(
        "UPDATE stacks SET pinned=1 WHERE name IN (SELECT stack FROM projects WHERE pinned=1 AND stack IS NOT NULL AND stack != '')",
        [],
    )?;
    c.execute(
        "UPDATE projects SET pinned=0 WHERE pinned=1 AND stack IS NOT NULL AND stack != ''",
        [],
    )?;
    Ok(())
}

pub fn touch_mcp(c: &Connection, name: &str) {
    let _ = c.execute(
        "UPDATE projects SET mcp_last_used=?1 WHERE name=?2",
        params![now(), name],
    );
}

// --- Metrics history: one sample per minute per scope ("" = the whole server) ---

pub fn metrics_insert(c: &Connection, ts: i64, rows: &[(String, f64, i64)]) {
    for (scope, cpu, mem) in rows {
        let _ = c.execute(
            "INSERT INTO metrics(ts, scope, cpu, mem) VALUES (?1,?2,?3,?4)",
            params![ts, scope, cpu, mem],
        );
    }
    let _ = c.execute("DELETE FROM metrics WHERE ts < ?1", [ts - 31 * 86400]);
}

/// Average CPU per bucket of `span` seconds from `since` (None = no sample), plus the
/// peak sample (cpu, ts).
pub fn metrics_series(
    c: &Connection,
    scope: &str,
    since: i64,
    span: i64,
    buckets: i64,
) -> (Vec<Option<f64>>, Option<(f64, i64)>) {
    series_of(c, "cpu", scope, since, span, buckets)
}

/// Same for the memory used (Mo).
pub fn metrics_series_mem(
    c: &Connection,
    scope: &str,
    since: i64,
    span: i64,
    buckets: i64,
) -> (Vec<Option<f64>>, Option<(f64, i64)>) {
    series_of(c, "mem", scope, since, span, buckets)
}

/// `col`: "cpu" or "mem" (never from a request).
fn series_of(
    c: &Connection,
    col: &'static str,
    scope: &str,
    since: i64,
    span: i64,
    buckets: i64,
) -> (Vec<Option<f64>>, Option<(f64, i64)>) {
    let mut out = vec![None; buckets as usize];
    if let Ok(mut s) = c.prepare(&format!("SELECT (ts - ?2) / ?3 AS b, AVG({col}) FROM metrics WHERE scope=?1 AND ts >= ?2 GROUP BY b")) {
        if let Ok(rows) = s.query_map(params![scope, since, span.max(1)], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?))) {
            for (b, v) in rows.flatten() {
                if (0..buckets).contains(&b) {
                    out[b as usize] = Some(v);
                }
            }
        }
    }
    let peak = c
        .query_row(
            &format!("SELECT CAST({col} AS REAL), ts FROM metrics WHERE scope=?1 AND ts >= ?2 ORDER BY {col} DESC LIMIT 1"),
            params![scope, since],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok();
    (out, peak)
}

/// Project using the most CPU at a given minute (to explain a server peak).
pub fn metrics_top_at(c: &Connection, ts: i64) -> Option<String> {
    c.query_row(
        "SELECT scope FROM metrics WHERE ts=?1 AND scope != '' ORDER BY cpu DESC LIMIT 1",
        [ts],
        |r| r.get(0),
    )
    .ok()
}

// --- Audit queries for the journal page ---

pub struct AuditRow {
    pub ts: i64,
    pub actor: String,
    pub action: String,
    pub detail: String,
}

#[derive(Default)]
pub struct AuditFilter {
    /// "fail" groups refused logins (actor "?").
    pub actor: Option<String>,
    /// Matches entries whose action or detail starts with the project name.
    pub project: Option<String>,
    pub since: Option<i64>,
}

fn audit_where(f: &AuditFilter) -> (String, Vec<rusqlite::types::Value>) {
    use rusqlite::types::Value as V;
    let mut w = vec!["1=1".to_string()];
    let mut p: Vec<V> = Vec::new();
    if let Some(a) = &f.actor {
        if a == "ia" {
            // Every AI assistant ("ia:…", and the older "claude" / "claude-admin").
            w.push("(actor LIKE 'ia:%' OR actor IN ('claude', 'claude-admin'))".into());
        } else {
            p.push(V::Text(if a == "fail" { "?".into() } else { a.clone() }));
            w.push(format!("actor = ?{}", p.len()));
        }
    }
    if let Some(name) = &f.project {
        p.push(V::Text(format!("{name}:%")));
        let a = p.len();
        p.push(V::Text(format!("{name}%")));
        let b = p.len();
        w.push(format!("(action LIKE ?{a} OR detail LIKE ?{b})"));
    }
    if let Some(s) = f.since {
        p.push(V::Integer(s));
        w.push(format!("ts >= ?{}", p.len()));
    }
    (w.join(" AND "), p)
}

pub fn audit_query(
    c: &Connection,
    f: &AuditFilter,
    limit: i64,
    offset: i64,
) -> (Vec<AuditRow>, i64) {
    let (w, p) = audit_where(f);
    let total = c
        .query_row(
            &format!("SELECT COUNT(*) FROM audit WHERE {w}"),
            rusqlite::params_from_iter(p.iter()),
            |r| r.get(0),
        )
        .unwrap_or(0);
    let sql = format!("SELECT ts, actor, action, detail FROM audit WHERE {w} ORDER BY ts DESC, id DESC LIMIT {limit} OFFSET {offset}");
    let rows = c
        .prepare(&sql)
        .and_then(|mut s| {
            s.query_map(rusqlite::params_from_iter(p.iter()), |r| {
                Ok(AuditRow {
                    ts: r.get(0)?,
                    actor: r.get(1)?,
                    action: r.get(2)?,
                    detail: r.get(3)?,
                })
            })
            .map(|rows| rows.filter_map(Result::ok).collect())
        })
        .unwrap_or_default();
    (rows, total)
}

/// Entry count per actor for the filter chips (same project/period filter, any actor).
pub fn audit_actor_counts(c: &Connection, f: &AuditFilter) -> Vec<(String, i64)> {
    let f = AuditFilter {
        actor: None,
        project: f.project.clone(),
        since: f.since,
    };
    let (w, p) = audit_where(&f);
    c.prepare(&format!(
        "SELECT actor, COUNT(*) FROM audit WHERE {w} GROUP BY actor"
    ))
    .and_then(|mut s| {
        s.query_map(rusqlite::params_from_iter(p.iter()), |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
    })
    .unwrap_or_default()
}

// ---------- OAuth (MCP authorization) ----------

pub fn sha256_hex(s: &str) -> String {
    openssl::sha::sha256(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub struct OAuthClient {
    pub id: String,
    pub name: String,
    pub redirect_uris: Vec<String>,
}

pub fn add_oauth_client(
    c: &Connection,
    id: &str,
    name: &str,
    redirect_uris: &[String],
) -> anyhow::Result<()> {
    // Registrations nobody authorized within a day are dropped (anyone may register a client).
    c.execute(
        "DELETE FROM oauth_clients WHERE created_at < ?1 AND id NOT IN (SELECT client_id FROM oauth_tokens)",
        [now() - 86400],
    )?;
    c.execute(
        "INSERT INTO oauth_clients(id, name, redirect_uris, created_at) VALUES (?1,?2,?3,?4)",
        params![id, name, serde_json::to_string(redirect_uris)?, now()],
    )?;
    Ok(())
}

/// Clients registered within a day that nobody authorized yet.
pub fn pending_oauth_clients(c: &Connection) -> i64 {
    c.query_row(
        "SELECT COUNT(*) FROM oauth_clients WHERE created_at >= ?1 AND id NOT IN (SELECT client_id FROM oauth_tokens)",
        [now() - 86400],
        |r| r.get(0),
    )
    .unwrap_or(0)
}

pub fn oauth_client(c: &Connection, id: &str) -> Option<OAuthClient> {
    c.query_row(
        "SELECT id, name, redirect_uris FROM oauth_clients WHERE id=?1",
        [id],
        |r| {
            let uris: String = r.get(2)?;
            Ok(OAuthClient {
                id: r.get(0)?,
                name: r.get(1)?,
                redirect_uris: serde_json::from_str(&uris).unwrap_or_default(),
            })
        },
    )
    .ok()
}

pub fn add_oauth_code(
    c: &Connection,
    code: &str,
    client_id: &str,
    profile_id: i64,
    redirect_uri: &str,
    challenge: &str,
) -> anyhow::Result<()> {
    c.execute("DELETE FROM oauth_codes WHERE expires < ?1", [now()])?;
    c.execute(
        "INSERT INTO oauth_codes(code, client_id, profile_id, redirect_uri, challenge, expires) VALUES (?1,?2,?3,?4,?5,?6)",
        params![sha256_hex(code), client_id, profile_id, redirect_uri, challenge, now() + 120],
    )?;
    Ok(())
}

/// Consumes a code (single use): (client_id, profile_id, redirect_uri, challenge).
pub fn take_oauth_code(c: &Connection, code: &str) -> Option<(String, i64, String, String)> {
    let h = sha256_hex(code);
    let row = c
        .query_row(
            "SELECT client_id, profile_id, redirect_uri, challenge FROM oauth_codes WHERE code=?1 AND expires > ?2",
            params![h, now()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .ok();
    let _ = c.execute("DELETE FROM oauth_codes WHERE code=?1", [h]);
    row
}

/// New connection (id 0) or rotation of an existing one: a fresh access and refresh token.
pub fn save_oauth_tokens(
    c: &Connection,
    id: i64,
    client_id: &str,
    profile_id: i64,
    access: &str,
    access_ttl: i64,
    refresh: &str,
    refresh_ttl: i64,
) -> anyhow::Result<()> {
    let (a, r, t) = (sha256_hex(access), sha256_hex(refresh), now());
    if id == 0 {
        c.execute(
            "INSERT INTO oauth_tokens(client_id, profile_id, access_hash, access_expires, refresh_hash, refresh_expires, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![client_id, profile_id, a, t + access_ttl, r, t + refresh_ttl, t],
        )?;
    } else {
        c.execute(
            "UPDATE oauth_tokens SET access_hash=?1, access_expires=?2, refresh_hash=?3, refresh_expires=?4 WHERE id=?5",
            params![a, t + access_ttl, r, t + refresh_ttl, id],
        )?;
    }
    Ok(())
}

/// Connection behind a refresh token: (id, client_id, profile_id).
pub fn oauth_refresh(c: &Connection, refresh: &str) -> Option<(i64, String, i64)> {
    c.query_row(
        "SELECT id, client_id, profile_id FROM oauth_tokens WHERE refresh_hash=?1 AND refresh_expires > ?2",
        params![sha256_hex(refresh), now()],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .ok()
}

/// Profile behind a valid access token; records the use.
/// The profile behind an access token, and the name its client registered with
/// ("Claude", "ChatGPT"…).
pub fn oauth_access(c: &Connection, access: &str) -> Option<(Profile, String)> {
    let (id, pid, client): (i64, i64, Option<String>) = c
        .query_row(
            "SELECT t.id, t.profile_id, k.name FROM oauth_tokens t LEFT JOIN oauth_clients k ON k.id = t.client_id
             WHERE t.access_hash=?1 AND t.access_expires > ?2",
            params![sha256_hex(access), now()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .ok()?;
    let _ = c.execute(
        "UPDATE oauth_tokens SET last_used=?1 WHERE id=?2",
        params![now(), id],
    );
    Some((profile(c, pid)?, client.unwrap_or_default()))
}

/// Audit actor of an AI assistant: "ia:<its name>" (older entries: "claude", "claude-admin").
pub fn ai_actor(client: &str) -> String {
    let name: String = client
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(40)
        .collect();
    format!("ia:{}", if name.is_empty() { "assistant" } else { &name })
}

/// The assistant's name when `actor` is one, for display.
pub fn ai_name(actor: &str) -> Option<&str> {
    match actor {
        "claude" | "claude-admin" => Some("Claude"),
        a => a.strip_prefix("ia:"),
    }
}

pub struct OAuthConnection {
    pub id: i64,
    pub client: String,
    pub profile: String,
    pub profile_id: i64,
    pub created_at: i64,
    pub last_used: Option<i64>,
}

pub fn oauth_connections(c: &Connection) -> Vec<OAuthConnection> {
    let Ok(mut s) = c.prepare(
        "SELECT t.id, COALESCE(c.name, '?'), COALESCE(p.name, '?'), t.created_at, t.last_used, t.profile_id
         FROM oauth_tokens t LEFT JOIN oauth_clients c ON c.id = t.client_id LEFT JOIN profiles p ON p.id = t.profile_id
         WHERE t.refresh_expires > ?1 ORDER BY COALESCE(t.last_used, t.created_at) DESC",
    ) else {
        return Vec::new();
    };
    s.query_map([now()], |r| {
        Ok(OAuthConnection {
            id: r.get(0)?,
            client: r.get(1)?,
            profile: r.get(2)?,
            profile_id: r.get(5)?,
            created_at: r.get(3)?,
            last_used: r.get(4)?,
        })
    })
    .map(|rows| rows.filter_map(Result::ok).collect())
    .unwrap_or_default()
}

/// Revokes one connection, or every one (None); with `profile`, only that profile's.
pub fn revoke_oauth(c: &Connection, id: Option<i64>, profile: Option<i64>) {
    let _ = c.execute(
        "DELETE FROM oauth_tokens WHERE (?1 IS NULL OR id=?1) AND (?2 IS NULL OR profile_id=?2)",
        params![id, profile],
    );
}

/// Profile picture: (bytes, content type).
pub fn avatar(c: &Connection, profile_id: i64) -> Option<(Vec<u8>, String)> {
    c.query_row(
        "SELECT avatar, avatar_type FROM profiles WHERE id=?1 AND avatar IS NOT NULL",
        [profile_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .ok()
}

/// Sets (Some) or removes (None) a profile picture.
pub fn set_avatar(
    c: &Connection,
    profile_id: i64,
    image: Option<(&[u8], &str)>,
) -> anyhow::Result<()> {
    match image {
        Some((bytes, typ)) => c.execute(
            "UPDATE profiles SET avatar=?1, avatar_type=?2, avatar_ver=?3 WHERE id=?4",
            params![bytes, typ, now(), profile_id],
        )?,
        None => c.execute(
            "UPDATE profiles SET avatar=NULL, avatar_type=NULL, avatar_ver=0 WHERE id=?1",
            [profile_id],
        )?,
    };
    Ok(())
}

/// An image of the catalog: offered as a tile when creating a project.
#[derive(Clone)]
pub struct CatalogImage {
    pub reference: String,
    pub label: String,
    /// Default ports, as typed in the new-project form ("3000, 19132/udp").
    pub ports: String,
    pub service: bool,
    /// Default volume paths, as typed in the new-project form ("/data, /config").
    pub volumes: String,
}

pub fn catalog(c: &Connection) -> Vec<CatalogImage> {
    let Ok(mut s) = c.prepare(
        "SELECT ref, label, ports, service, volumes FROM images ORDER BY label COLLATE NOCASE",
    ) else {
        return vec![];
    };
    s.query_map([], |r| {
        Ok(CatalogImage {
            reference: r.get(0)?,
            label: r.get(1)?,
            ports: r.get(2)?,
            service: r.get::<_, i64>(3)? != 0,
            volumes: r.get(4)?,
        })
    })
    .map(|rows| rows.flatten().collect())
    .unwrap_or_default()
}

pub fn catalog_save(c: &Connection, i: &CatalogImage) -> anyhow::Result<()> {
    c.execute(
        "INSERT INTO images(ref, label, ports, service, created_at, volumes) VALUES (?1,?2,?3,?4,?5,?6)
         ON CONFLICT(ref) DO UPDATE SET label=?2, ports=?3, service=?4, volumes=?6",
        params![i.reference, i.label, i.ports, i.service as i64, now(), i.volumes],
    )?;
    Ok(())
}

pub fn catalog_remove(c: &Connection, reference: &str) -> anyhow::Result<()> {
    c.execute("DELETE FROM images WHERE ref=?1", [reference])?;
    Ok(())
}

/// Hue (0–359) of each project, picked at random the first time a project is seen and
/// kept. A new one goes as far as possible from the hues already taken.
pub fn colors(c: &Connection, names: &[String]) -> std::collections::HashMap<String, i64> {
    use rand::RngExt;
    let mut map: std::collections::HashMap<String, i64> = std::collections::HashMap::new();
    if let Ok(mut s) = c.prepare("SELECT name, hue FROM project_colors") {
        if let Ok(rows) = s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))) {
            map.extend(rows.flatten());
        }
    }
    let mut rng = rand::rng();
    for n in names {
        if map.contains_key(n) {
            continue;
        }
        let taken: Vec<i64> = map.values().copied().collect();
        let dist = |h: i64| {
            taken
                .iter()
                .map(|t| {
                    let d = (h - t).rem_euclid(360);
                    d.min(360 - d)
                })
                .min()
                .unwrap_or(180)
        };
        let start: i64 = rng.random_range(0..360);
        let hue = (0..24)
            .map(|i| (start + i * 15) % 360)
            .max_by_key(|h| dist(*h))
            .unwrap_or(start);
        let _ = c.execute(
            "INSERT OR REPLACE INTO project_colors(name, hue) VALUES (?1,?2)",
            params![n, hue],
        );
        map.insert(n.clone(), hue);
    }
    map
}

pub fn forget_color(c: &Connection, name: &str) {
    let _ = c.execute("DELETE FROM project_colors WHERE name=?1", [name]);
}

/// One DevHub update: started from the Mise à jour page or the automatic deployment.
#[derive(Clone)]
pub struct Deploy {
    pub id: i64,
    pub sha: String,
    pub message: String,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub ok: Option<bool>,
    /// "binaire GitHub" or "compilé".
    pub method: String,
    pub error: String,
}

/// How the error of an update replaced by a newer one begins (`updater::pull_when_built`):
/// GitHub stops building an image once a newer commit arrives, and the newer one is installed.
pub const SUPERSEDED: &str = "une version plus récente";

impl Deploy {
    /// Not installed because a newer version came meanwhile: replaced, not failed.
    pub fn superseded(&self) -> bool {
        self.ok == Some(false) && self.error.starts_with(SUPERSEDED)
    }
}

pub fn deploy_start(c: &Connection, sha: &str, message: &str) -> anyhow::Result<()> {
    c.execute(
        "INSERT INTO deploys(sha, message, started_at) VALUES (?1,?2,?3)",
        params![sha, message, now()],
    )?;
    Ok(())
}

/// Records how long a part of the update took: "wait_s", "pull_s" or "restart_s".
pub fn deploy_timing(c: &Connection, id: i64, part: &str, secs: i64) {
    if matches!(part, "wait_s" | "pull_s" | "restart_s") {
        let _ = c.execute(
            &format!("UPDATE deploys SET {part}=?2 WHERE id=?1"),
            params![id, secs.max(0)],
        );
    }
}

/// Typical durations of the parts of an update (median of the latest successful ones), and
/// of a whole update, from those that recorded them.
#[derive(Clone, Copy, Default)]
pub struct DeployTimes {
    pub wait: Option<i64>,
    pub pull: Option<i64>,
    pub restart: Option<i64>,
    pub total: Option<i64>,
}

pub fn deploy_times(c: &Connection) -> DeployTimes {
    let median = |sql: &str| -> Option<i64> {
        let mut s = c.prepare(sql).ok()?;
        let mut v: Vec<i64> = s
            .query_map([], |r| r.get::<_, i64>(0))
            .ok()?
            .filter_map(Result::ok)
            .collect();
        v.sort_unstable();
        v.get(v.len() / 2).copied()
    };
    let recent = |col: &str| {
        format!(
            "SELECT {col} FROM deploys WHERE ok=1 AND {col} IS NOT NULL ORDER BY id DESC LIMIT 9"
        )
    };
    DeployTimes {
        // Only the updates that did wait: most don't, and a zero says nothing of how long.
        wait: median("SELECT wait_s FROM deploys WHERE ok=1 AND wait_s > 0 ORDER BY id DESC LIMIT 9"),
        pull: median(&recent("pull_s")),
        restart: median(&recent("restart_s")),
        total: median("SELECT finished_at - started_at FROM deploys WHERE ok=1 AND finished_at IS NOT NULL AND method != 'compose' ORDER BY id DESC LIMIT 9"),
    }
}

pub fn deploy_finish(
    c: &Connection,
    id: i64,
    finished_at: i64,
    ok: bool,
    method: &str,
    error: &str,
) -> anyhow::Result<()> {
    c.execute(
        "UPDATE deploys SET finished_at=?2, ok=?3, method=?4, error=?5 WHERE id=?1",
        params![id, finished_at, ok as i64, method, error],
    )?;
    Ok(())
}

/// The latest update to this commit (short or full sha) did not succeed: it failed, put the
/// former version back, or was cut before its end. Automatic deployment doesn't try it again.
pub fn deploy_failed(c: &Connection, sha: &str) -> bool {
    let short = &sha[..7.min(sha.len())];
    c.query_row(
        "SELECT ok FROM deploys WHERE sha=?1 ORDER BY id DESC LIMIT 1",
        [short],
        |r| r.get::<_, Option<i64>>(0),
    )
    .map(|ok| ok != Some(1))
    .unwrap_or(false)
}

pub fn deploys(c: &Connection, limit: i64) -> Vec<Deploy> {
    let Ok(mut s) = c.prepare("SELECT id, sha, message, started_at, finished_at, ok, method, error FROM deploys ORDER BY id DESC LIMIT ?1") else { return vec![] };
    s.query_map([limit], |r| {
        Ok(Deploy {
            id: r.get(0)?,
            sha: r.get(1)?,
            message: r.get(2)?,
            started_at: r.get(3)?,
            finished_at: r.get(4)?,
            ok: r.get::<_, Option<i64>>(5)?.map(|v| v != 0),
            method: r.get(6)?,
            error: r.get(7)?,
        })
    })
    .map(|rows| rows.flatten().collect())
    .unwrap_or_default()
}

#[cfg(test)]
mod deploy_tests {
    use super::*;

    #[test]
    fn an_update_replaced_by_a_newer_one_is_not_a_failure() {
        let c = open(":memory:").unwrap();
        deploy_start(&c, "df6fb81", "x").unwrap();
        let id = deploys(&c, 1)[0].id;
        let error = format!("{SUPERSEDED} (3d2c453) est arrivée pendant l'attente");
        deploy_finish(&c, id, now(), false, "image GitHub", &error).unwrap();
        assert!(deploys(&c, 1)[0].superseded());
        deploy_start(&c, "3d2c453", "y").unwrap();
        let id = deploys(&c, 1)[0].id;
        deploy_finish(
            &c,
            id,
            now(),
            false,
            "image GitHub",
            "la nouvelle version ne répond pas",
        )
        .unwrap();
        assert!(!deploys(&c, 1)[0].superseded());
    }

    #[test]
    fn a_failed_or_cut_update_is_not_tried_again() {
        let c = open(":memory:").unwrap();
        let last = |c: &Connection| deploys(c, 1)[0].id;
        assert!(!deploy_failed(&c, "abcdef0123456789"), "jamais tentée");
        deploy_start(&c, "abcdef0", "x").unwrap();
        assert!(deploy_failed(&c, "abcdef0123456789"), "coupée avant la fin");
        deploy_finish(
            &c,
            last(&c),
            now(),
            false,
            "image GitHub",
            "la nouvelle version ne répond pas",
        )
        .unwrap();
        assert!(deploy_failed(&c, "abcdef0123456789"));
        // Tried again by hand, and it worked.
        deploy_start(&c, "abcdef0", "x").unwrap();
        deploy_finish(&c, last(&c), now(), true, "image GitHub", "").unwrap();
        assert!(!deploy_failed(&c, "abcdef0"));
        assert!(!deploy_failed(&c, "1234567"));
    }
}

#[cfg(test)]
mod hidden_tests {
    use super::*;

    #[test]
    fn containers_hidden_one_by_one() {
        let c = open(":memory:").unwrap();
        assert!(hidden_containers(&c).is_empty());
        set_hidden(&c, "lefournil-dev-db-1", true).unwrap();
        set_hidden(&c, "lefournil-dev-db-1", true).unwrap();
        set_hidden(&c, "solo", true).unwrap();
        set_hidden(&c, "solo", false).unwrap();
        assert_eq!(
            hidden_containers(&c).into_iter().collect::<Vec<_>>(),
            vec!["lefournil-dev-db-1".to_string()]
        );
    }
}

#[cfg(test)]
mod icon_tests {
    use super::*;

    #[test]
    fn container_icon_follows_rename_and_goes_with_delete() {
        let c = open(":memory:").unwrap();
        set_container_icon(&c, "shop-worker", Some("clock")).unwrap();
        set_container_icon(&c, "shop-db", Some("database")).unwrap();
        set_container_icon(&c, "shop-db", None).unwrap();
        assert_eq!(
            container_icons(&c).get("shop-worker").map(String::as_str),
            Some("clock")
        );
        assert!(!container_icons(&c).contains_key("shop-db"));
        rename_project(&c, "shop-worker", "shop-jobs").unwrap();
        assert_eq!(
            container_icons(&c).get("shop-jobs").map(String::as_str),
            Some("clock")
        );
        delete_project(&c, "shop-jobs").unwrap();
        assert!(container_icons(&c).is_empty());
    }

    #[test]
    fn a_project_of_several_containers_keeps_its_logo() {
        let c = open(":memory:").unwrap();
        save_stack(
            &c,
            &Stack {
                name: "shop".into(),
                ..Default::default()
            },
        )
        .unwrap();
        set_logo(&c, "shop", Some((b"png", "image/png"))).unwrap();
        set_color(&c, "shop", 200).unwrap();
        assert!(logo_versions(&c).contains_key("shop"));
        // Its container named like it is renamed, then removed: the project's logo stays.
        rename_project(&c, "shop", "shop-web").unwrap();
        delete_project(&c, "shop-web").unwrap();
        delete_project(&c, "shop").unwrap();
        assert_eq!(logo(&c, "shop").map(|l| l.1), Some("image/png".to_string()));
        assert_eq!(colors(&c, &[]).get("shop"), Some(&200));
        // The project gone, its logo goes too.
        delete_stack(&c, "shop").unwrap();
        assert!(logo(&c, "shop").is_none());
        // A project of one container still takes its logo along when renamed.
        set_logo(&c, "blog", Some((b"png", "image/png"))).unwrap();
        rename_project(&c, "blog", "journal").unwrap();
        assert!(logo(&c, "journal").is_some() && logo(&c, "blog").is_none());
    }

    #[test]
    fn memory_history_like_the_cpu() {
        let c = open(":memory:").unwrap();
        metrics_insert(&c, 1000, &[(String::new(), 10.0, 500)]);
        metrics_insert(&c, 1060, &[(String::new(), 30.0, 700)]);
        metrics_insert(&c, 4000, &[(String::new(), 20.0, 900)]);
        let (series, peak) = metrics_series_mem(&c, "", 0, 3600, 2);
        assert_eq!(series, vec![Some(600.0), Some(900.0)]);
        assert_eq!(peak, Some((900.0, 4000)));
        let (_, cpu_peak) = metrics_series(&c, "", 0, 3600, 2);
        assert_eq!(cpu_peak, Some((30.0, 1060)));
    }
}

#[cfg(test)]
mod session_tests {
    use super::*;

    #[test]
    fn a_project_domain_session_opens_only_that_domain() {
        let c = open(":memory:").unwrap();
        create_session(&c, "dash", 3600, None, Some(OWNER)).unwrap();
        create_session_from(
            &c,
            "app",
            3600,
            None,
            Some(OWNER),
            Some(("dash", "app.example.com")),
        )
        .unwrap();
        // The dashboard's session: the dashboard, its subdomains and the project's domains.
        assert!(session_profile(&c, "dash").is_some() && session_valid(&c, "dash"));
        assert!(session_created(&c, "dash").is_some_and(|t| now() - t < 5));
        assert!(session_created(&c, "app").is_none());
        assert!(session_profile_on(&c, "dash", Some("app.example.com")).is_some());
        // The project domain's session: that domain only, never the dashboard.
        assert!(session_profile_on(&c, "app", Some("app.example.com")).is_some());
        assert!(session_profile_on(&c, "app", Some("other.example.net")).is_none());
        assert!(session_profile(&c, "app").is_none() && !session_valid(&c, "app"));
        // Signing out of DevHub closes it too.
        delete_session(&c, "dash");
        assert!(session_profile_on(&c, "app", Some("app.example.com")).is_none());
    }

    #[test]
    fn the_base_keeps_no_session_cookie() {
        let path = std::env::temp_dir().join(format!("devhub-sessions-{}.db", std::process::id()));
        let path = path.to_str().unwrap();
        {
            let c = open(path).unwrap();
            create_session(&c, "fresh", 3600, None, Some(OWNER)).unwrap();
            let kept: String = c
                .query_row("SELECT token FROM sessions", [], |r| r.get(0))
                .unwrap();
            assert_ne!(kept, "fresh");
            assert!(session_profile(&c, "fresh").is_some());
            c.execute("DELETE FROM sessions", []).unwrap();
            // Sessions kept in clear by an older DevHub.
            c.execute(
                "INSERT INTO sessions(token, expires, profile_id) VALUES ('old', ?1, ?2)",
                params![now() + 3600, OWNER],
            )
            .unwrap();
            c.execute("INSERT INTO sessions(token, expires, profile_id, parent, host) VALUES ('oldapp', ?1, ?2, 'old', 'app.example.com')", params![now() + 3600, OWNER]).unwrap();
            c.execute("DELETE FROM settings WHERE key='sessions_hashed'", [])
                .unwrap();
        }
        let c = open(path).unwrap();
        assert!(session_profile(&c, "old").is_some());
        assert!(session_profile_on(&c, "oldapp", Some("app.example.com")).is_some());
        let clear: i64 = c.query_row("SELECT COUNT(*) FROM sessions WHERE token IN ('fresh','old','oldapp') OR parent='old'", [], |r| r.get(0)).unwrap();
        assert_eq!(clear, 0);
        drop(c);
        for ext in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{path}{ext}"));
        }
    }
}

/// An address let through the private TCP/UDP ports of a project (see `portguard`).
#[derive(Clone, Debug)]
pub struct PortAccess {
    pub id: i64,
    pub ip: String,
    pub project: String,
    pub profile_id: i64,
    pub actor: String,
    pub created_at: i64,
    pub expires_at: i64,
}

/// Who opens an address: a profile, or the holder of an invitation (`port_invites`).
pub struct Opener {
    pub profile_id: i64,
    pub actor: String,
    pub invite: Option<i64>,
}

impl Opener {
    pub fn profile(p: &Profile) -> Self {
        Opener {
            profile_id: p.id,
            actor: p.actor(),
            invite: None,
        }
    }
    pub fn guest(i: &PortInvite) -> Self {
        Opener {
            profile_id: 0,
            actor: format!("invité « {} »", i.label),
            invite: Some(i.id),
        }
    }
}

/// Opens `project`'s private ports to `ip` until `expires_at`; the same address opened again
/// keeps one line, with the later end.
pub fn port_access_grant(
    c: &Connection,
    ip: &str,
    project: &str,
    who: &Opener,
    expires_at: i64,
) -> anyhow::Result<()> {
    let n = c.execute(
        "UPDATE port_access SET expires_at = MAX(expires_at, ?3), profile_id = ?4, actor = ?5, invite = ?6 WHERE ip = ?1 AND project = ?2",
        params![ip, project, expires_at, who.profile_id, who.actor, who.invite],
    )?;
    if n == 0 {
        c.execute(
            "INSERT INTO port_access(ip, project, profile_id, actor, created_at, expires_at, invite) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![ip, project, who.profile_id, who.actor, now(), expires_at, who.invite],
        )?;
    }
    Ok(())
}

/// `ip` may open a new connection to `project`'s private ports.
pub fn port_access_ok(c: &Connection, ip: &str, project: &str) -> bool {
    c.query_row(
        "SELECT 1 FROM port_access WHERE ip = ?1 AND project = ?2 AND expires_at > ?3",
        params![ip, project, now()],
        |_| Ok(()),
    )
    .optional()
    .ok()
    .flatten()
    .is_some()
}

/// When `ip`'s access to `project` ends, if it is open (the fronts keep it, `portguard::front`).
pub fn port_access_until(c: &Connection, ip: &str, project: &str) -> Option<i64> {
    c.query_row(
        "SELECT MAX(expires_at) FROM port_access WHERE ip = ?1 AND project = ?2 AND expires_at > ?3",
        params![ip, project, now()],
        |r| r.get::<_, Option<i64>>(0),
    )
    .ok()
    .flatten()
}

/// Whether the address still has a line for the project, expired or not (tests).
#[cfg(test)]
pub fn port_access_kept(c: &Connection, ip: &str, project: &str) -> bool {
    c.query_row(
        "SELECT 1 FROM port_access WHERE ip = ?1 AND project = ?2",
        params![ip, project],
        |_| Ok(()),
    )
    .optional()
    .ok()
    .flatten()
    .is_some()
}

pub fn port_access_list(c: &Connection, project: &str) -> Vec<PortAccess> {
    let Ok(mut s) = c.prepare("SELECT id, ip, project, profile_id, actor, created_at, expires_at FROM port_access WHERE project = ?1 AND expires_at > ?2 ORDER BY expires_at DESC") else { return vec![] };
    s.query_map(params![project, now()], |r| {
        Ok(PortAccess {
            id: r.get(0)?,
            ip: r.get(1)?,
            project: r.get(2)?,
            profile_id: r.get(3)?,
            actor: r.get(4)?,
            created_at: r.get(5)?,
            expires_at: r.get(6)?,
        })
    })
    .map(|rows| rows.flatten().collect())
    .unwrap_or_default()
}

pub fn port_access_get(c: &Connection, id: i64) -> Option<PortAccess> {
    c.query_row("SELECT id, ip, project, profile_id, actor, created_at, expires_at FROM port_access WHERE id = ?1", [id], |r| {
        Ok(PortAccess { id: r.get(0)?, ip: r.get(1)?, project: r.get(2)?, profile_id: r.get(3)?, actor: r.get(4)?, created_at: r.get(5)?, expires_at: r.get(6)? })
    })
    .optional()
    .ok()
    .flatten()
}

/// Closes the address's access to `project` (a player's « /logout » in game).
pub fn port_access_close(c: &Connection, ip: &str, project: &str) -> bool {
    c.execute(
        "DELETE FROM port_access WHERE ip = ?1 AND project = ?2",
        params![ip, project],
    )
    .is_ok_and(|n| n > 0)
}

pub fn port_access_revoke(c: &Connection, id: i64) {
    let _ = c.execute("DELETE FROM port_access WHERE id = ?1", [id]);
}

/// Lines ended long enough ago that no game started before their end is still running.
pub fn port_access_prune(c: &Connection) {
    let _ = c.execute(
        "DELETE FROM port_access WHERE expires_at < ?1",
        [now() - 12 * 3600],
    );
    let _ = c.execute("DELETE FROM port_invites WHERE expires_at < ?1", [now()]);
}

/// A project renamed or deleted: its openings follow it, or go.
pub fn port_access_retarget(c: &Connection, old: &str, new: Option<&str>) {
    let _ = match new {
        Some(n) => c.execute(
            "UPDATE port_access SET project = ?2 WHERE project = ?1",
            params![old, n],
        ),
        None => c.execute("DELETE FROM port_access WHERE project = ?1", [old]),
    };
    let _ = match new {
        Some(n) => c.execute(
            "UPDATE port_invites SET project = ?2 WHERE project = ?1",
            params![old, n],
        ),
        None => c.execute("DELETE FROM port_invites WHERE project = ?1", [old]),
    };
    // The language of its refusals (`portguard::lang_key`).
    let _ = match new {
        Some(n) => c.execute(
            "UPDATE OR REPLACE settings SET key = ?2 WHERE key = ?1",
            params![format!("port_lang:{old}"), format!("port_lang:{n}")],
        ),
        None => c.execute(
            "DELETE FROM settings WHERE key = ?1",
            [format!("port_lang:{old}")],
        ),
    };
}

/// An invitation to open a project's private ports without a DevHub profile.
#[derive(Clone, Debug)]
pub struct PortInvite {
    pub id: i64,
    pub project: String,
    /// Who it is for (« Lucas »), shown in the openings and the journal.
    pub label: String,
    pub actor: String,
    pub created_at: i64,
    pub expires_at: i64,
}

const INVITE_COLS: &str = "id, project, label, actor, created_at, expires_at";

fn invite_row(r: &rusqlite::Row) -> rusqlite::Result<PortInvite> {
    Ok(PortInvite {
        id: r.get(0)?,
        project: r.get(1)?,
        label: r.get(2)?,
        actor: r.get(3)?,
        created_at: r.get(4)?,
        expires_at: r.get(5)?,
    })
}

/// A new invitation; `token` is the link's secret (only its sha256 is kept).
pub fn port_invite_create(
    c: &Connection,
    token: &str,
    project: &str,
    label: &str,
    who: &Profile,
    expires_at: i64,
) -> anyhow::Result<()> {
    c.execute(
        "INSERT INTO port_invites(token, project, label, profile_id, actor, created_at, expires_at) VALUES (?1,?2,?3,?4,?5,?6,?7)",
        params![sha256_hex(token), project, label, who.id, who.actor(), now(), expires_at],
    )?;
    Ok(())
}

/// The invitation of a link, while it is valid.
pub fn port_invite_by_token(c: &Connection, token: &str) -> Option<PortInvite> {
    c.query_row(
        &format!("SELECT {INVITE_COLS} FROM port_invites WHERE token = ?1 AND expires_at > ?2"),
        params![sha256_hex(token), now()],
        invite_row,
    )
    .optional()
    .ok()
    .flatten()
}

pub fn port_invite_get(c: &Connection, id: i64) -> Option<PortInvite> {
    c.query_row(
        &format!("SELECT {INVITE_COLS} FROM port_invites WHERE id = ?1"),
        [id],
        invite_row,
    )
    .optional()
    .ok()
    .flatten()
}

pub fn port_invites(c: &Connection, project: &str) -> Vec<PortInvite> {
    let Ok(mut s) = c.prepare(&format!("SELECT {INVITE_COLS} FROM port_invites WHERE project = ?1 AND expires_at > ?2 ORDER BY created_at DESC")) else { return vec![] };
    s.query_map(params![project, now()], invite_row)
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
}

/// Takes an invitation back, with the addresses it opened.
pub fn port_invite_revoke(c: &Connection, id: i64) {
    let _ = c.execute("DELETE FROM port_access WHERE invite = ?1", [id]);
    let _ = c.execute("DELETE FROM port_invites WHERE id = ?1", [id]);
}
