<div align="center">

<h1><img src="docs/images/logo.svg" alt="" width="44" height="44" align="top"> DevHub</h1>

**Your own project host, on your own VPS, in one command.**

One isolated Docker container per project, an automatic HTTPS address for each,<br>
a clean panel to run everything, and an MCP server so **Claude can work directly inside your containers**.

[![GitHub stars](https://img.shields.io/github/stars/Tweastly/DevHub?style=flat&logo=github&label=stars&color=e3b341)](https://github.com/Tweastly/DevHub/stargazers)
[![image](https://github.com/Tweastly/DevHub/actions/workflows/image.yml/badge.svg)](https://github.com/Tweastly/DevHub/actions/workflows/image.yml)
[![License: AGPL-3.0](https://img.shields.io/badge/license-AGPL--3.0-blue)](LICENSE)
![Rust](https://img.shields.io/badge/Rust-axum-b7410e?logo=rust&logoColor=white)
![Docker](https://img.shields.io/badge/100%25-Docker-2496ed?logo=docker&logoColor=white)
![MCP](https://img.shields.io/badge/MCP-Claude%20%26%20co-d97757)

**English** · [Français](README.fr.md)

**[▶ Live demo](https://demo.dev.tweastly.com/en~index.html)** · [Install](#-install) · [Features](#-features) · [How it works](#-how-it-works) · [Configuration](#%EF%B8%8F-configuration) · [Security](#-security-and-secrets)

<br>

<img src="docs/images/en/vue-ensemble.png" alt="DevHub overview: projects online, server CPU, memory and disk, project cards" width="100%">

<sub>⭐ If DevHub looks useful to you, <a href="https://github.com/Tweastly/DevHub/stargazers">a star on GitHub</a> helps other people find it.</sub>

</div>

---

## ✨ At a glance

```bash
docker run --rm -it -v /var/run/docker.sock:/var/run/docker.sock ghcr.io/tweastly/devhub
```

That's it. This command installs DevHub on your server; everything else happens **in your browser**.

|  |  |
|---|---|
| 🐳 **Everything in Docker** | One container for DevHub, one container per project. Nothing is installed or written on the server outside Docker. |
| 🔒 **Isolated and private by default** | Each project gets its own network and its own RAM and CPU limits, and only opens to signed-in people until you make it public. |
| 🌐 **HTTPS without thinking about it** | `project.dev.example.com` for each project, with an automatic certificate. No domain name? One port per project on the server's IP. |
| 🧩 **Multi-container projects** | Front end, API, database and cache in one project, or a `docker-compose.yml` imported in one click. |
| 🤖 **Built for AI** | Claude (or another assistant) connects over MCP with OAuth and acts with your rights: create, configure, read logs, run commands. |
| 📱 **Everywhere** | Dark or light, in English or French, designed for desktop and phone alike. |

### Why DevHub?

If you know Coolify, CapRover, Dokploy or Portainer, DevHub lives in the same family. What it focuses on:

- **Nothing on the host but Docker**: no agent, no systemd service, no package, no folder. DevHub is one container; its data lives in Docker volumes. Remove them and the server is as you found it.
- **Private by default**: a new project is only reachable by signed-in profiles that have access to it. Making it public is one click, per container.
- **An AI assistant as a teammate**: a fixed MCP URL with OAuth 2.1, per-profile rights, one switch to cut access, and a per-project MCP URL limited to a single container.
- **Simple words, not Docker jargon**: the Network page draws the path from visitors to your containers ("who gets in, through where, who talks to whom") instead of listing bridge networks.
- **A small, fast panel**: a single Rust binary (axum, SQLite), pages rendered on the server, no front-end build.

---

## 🖼️ Screenshots

> **[▶ Try the demo](https://demo.dev.tweastly.com/en~index.html)**: the real panel with made-up projects. Click around, create a project, stop it, delete it, sign out, on desktop or phone: it all plays out in your browser, nothing is sent.

<table>
<tr>
<td width="50%"><img src="docs/images/en/projets.png" alt="Project list as cards"><br><sub><b>Projects</b>: live state, CPU and RAM, access, ports, filters and multi-select.</sub></td>
<td width="50%"><img src="docs/images/en/projet-plusieurs-conteneurs.png" alt="A project with several containers"><br><sub><b>One project, several containers</b>: each one reaches the others by name (<code>web</code>, <code>api</code>, <code>db</code>…).</sub></td>
</tr>
<tr>
<td><img src="docs/images/en/fichiers.png" alt="File explorer and editor"><br><sub><b>Files</b>: explorer and editor inside the container, drag-and-drop upload.</sub></td>
<td><img src="docs/images/en/terminal.png" alt="Console and interactive shell"><br><sub><b>Terminal</b>: the app's console and a real interactive shell in the browser.</sub></td>
</tr>
<tr>
<td><img src="docs/images/en/reseau.png" alt="Network page: the project list and one project's network sheet, with the drawing of its path"><br><sub><b>Network</b>: one project at a time, with a drawing of its path (who gets in, through where, who it talks to), which you adjust by dragging pieces onto it.</sub></td>
<td><img src="docs/images/en/nouveau-projet.png" alt="Creating a project"><br><sub><b>New project</b>: a template (Node, Rust, Python, Go, databases, Minecraft…) or any Docker image.</sub></td>
</tr>
<tr>
<td><img src="docs/images/en/projet-apercu.png" alt="Project overview"><br><sub><b>Project page</b>: CPU over 24 h, memory, uptime, console, addresses and activity.</sub></td>
<td><img src="docs/images/en/assistants-ia.png" alt="Connecting AI assistants over MCP"><br><sub><b>AI assistants</b>: one MCP URL to paste into Claude, one switch to turn it all off.</sub></td>
</tr>
</table>

<div align="center">
<img src="docs/images/en/mobile.png" alt="DevHub on a phone: overview, multi-container project and project page" width="88%">
<br><sub>On a phone: a bottom bar, the same pages, the same actions.</sub>
</div>

---

## 🚀 Install

### 1. One command on the server

On a VPS with Docker (root or sudo), no questions asked:

```bash
docker run --rm -it -v /var/run/docker.sock:/var/run/docker.sock ghcr.io/tweastly/devhub
```

No Docker yet? This script installs it first, then runs the same thing:

```bash
curl -fsSL https://raw.githubusercontent.com/Tweastly/DevHub/main/install.sh | sh
```

The DevHub image installs itself: it creates the `devhub-data` and `devhub-caddy` volumes and the `devhub` container, starts DevHub on the **server's IP address**, then prints the setup address and a **setup code**. No file is written on the server. Run the same command later and it updates DevHub, keeping its data and settings.

### 2. The setup guide, in your browser

Open `https://<server IP>/setup` (the browser may warn about the certificate the first time: continue) and type the code.

<img src="docs/images/en/installation.png" alt="Setup guide: choosing a domain name" width="100%">

The guide does the rest, step by step:

- **Domain name**: it shows the two DNS records to create (`dev.example.com` and `*.dev.example.com` pointing to the server's IP), or creates them itself at Cloudflare with a "Zone › DNS › Edit" token pasted once and never stored. It checks them, then restarts DevHub on the domain. Without a domain, DevHub stays on the IP ([see below](#without-a-domain-name)).
- **Your account**: a passkey with a domain, a password without one.
- Then HTTPS, resources, GitHub, updates, AI assistants and your first project.

```mermaid
sequenceDiagram
    autonumber
    actor You
    participant VPS as Server's Docker
    participant I as Installer (temporary)
    participant D as devhub container
    You->>VPS: docker run … ghcr.io/tweastly/devhub
    VPS->>I: starts the image with the Docker socket
    I->>VPS: devhub-data and devhub-caddy volumes
    I->>D: creates and starts the devhub container (server IP)
    I-->>You: /setup address and setup code
    You->>D: https://IP/setup + code
    D-->>You: domain? DNS checked (or created at Cloudflare)
    D->>D: restarts on dev.example.com
    You->>D: create your account (passkey or password)
```

The code works once and survives the switch to the domain (after 20 wrong tries, a new one shows up in `docker logs devhub`). Once setup is done, the guide never comes back: each setting has its own page (**Address and domain**, Resources, Update, AI assistants, My profile).

### 3. The firewall

Open **80** and **443** (plus **20000-20099** without a domain, and your game ports if you host any). DevHub never touches the server's firewall.

<details>
<summary><b>Installer options</b></summary>

Add them at the end of the command, at install time or later to change a setting:

| Option | Effect |
|---|---|
| `--domain dev.example.com` | starts directly on the domain |
| `--ip` | goes back to the IP address |
| `--cloudflare-token …` | turns on the wildcard certificate |
| `--env KEY=VALUE` | sets any variable of the [configuration](#%EF%B8%8F-configuration) |
| `--help` | lists everything |

```bash
docker run --rm -it -v /var/run/docker.sock:/var/run/docker.sock ghcr.io/tweastly/devhub --domain dev.example.com
```
</details>

<details>
<summary><b>Without the installer: one command that creates DevHub directly</b></summary>

The short command runs a temporary installer that creates the `devhub` container, then goes away (`--rm`). This one creates the `devhub` container directly, with everything it needs:

```bash
docker run -d --name devhub --restart unless-stopped --network host --init \
  -v /var/run/docker.sock:/var/run/docker.sock \
  -v devhub-data:/data -v devhub-caddy:/caddy \
  ghcr.io/tweastly/devhub
```

Named `devhub`, the image knows it is the panel: host network, Caddy, DevHub reachable only through Caddy, and the server's public IP found on its own (otherwise `-e DEVHUB_PUBLIC_IP=…`, or `-e DEVHUB_DOMAIN=dev.example.com` for a domain). The setup code: `docker logs devhub | grep CODE`. Updates then happen from the panel.
</details>

<details>
<summary><b>Installed earlier with docker compose in <code>/opt/devhub</code>?</b></summary>

The next update moves DevHub into Docker volumes on its own (its database and certificates are copied, its settings taken from the container), or the Update page offers "Move into Docker". Running the installer again does the same. The folder stays in place: delete it once everything works.
</details>

**Backing up** the database:

```bash
docker run --rm -v devhub-data:/d -v "$PWD":/b debian tar czf /b/devhub-data.tgz -C /d .
```

### Without a domain name

This is how every install starts, and the "No" choice in the guide:

| | With a domain | Without a domain |
|---|---|---|
| Panel address | `https://dev.example.com` | `https://localhost` |
| Sign-in | passkey (or password) | password (12 characters min.) |
| Web projects | `https://project.dev.example.com` | `https://localhost:20000`, `:20001`… |
| Certificate | Let's Encrypt per project, or wildcard | Let's Encrypt for the IP (6 days, renewed on its own), otherwise Caddy's own with a warning |
| Ports to open | 80, 443 | 80, 443 and 20000-20099 |

- Passkeys can't work on an IP (WebAuthn refuses it), hence the password, limited to 5 wrong tries per address per quarter hour. Private projects stay protected: you must be signed in to DevHub to open them.
- A project can still have its own domain name (Network tab: an A record to the IP, HTTPS on the first visit).
- **Moving to a domain later**: the **Address and domain** page, in the browser. Same steps as the guide, projects are kept, and the page takes you to create your passkey. The way back (domain → IP) is on the same page.

### Wildcard certificate (recommended)

By default, each project gets its certificate on its first visit, and an unknown name causes a TLS error. With a `*.dev.example.com` certificate, every subdomain has valid HTTPS: unknown names show DevHub's 404 page and new projects don't wait.

1. Cloudflare → My Profile → API Tokens → Create Token: **Zone → DNS → Edit**, zone `example.com`.
2. Paste it in the guide ("Address and HTTPS › Switch to the wildcard certificate" step), or run the installer again with `--cloudflare-token …`. DevHub restarts with its Caddy in a few seconds.

---

## 🧰 Features

### Projects

- **Create** from a template (Web page, Node.js, Rust, Python, Go, Debian, Minecraft Java and Bedrock, PostgreSQL, Redis, MariaDB), any Docker image or an image from your catalog, with an optional Git repository cloned into `/workspace`.
- **Free-form names**: "Online Shop" shows as is; DevHub makes the `online-shop` identifier from it (address, container, MCP).
- **Two modes** for a custom image: *Service* (the image's command runs, the console writes to its standard input) or *Dev environment* (the container stays on and runs `/workspace/start.sh` if it exists).
- **Project page** with seven tabs: **Overview** (CPU over 24 h, memory, uptime, console, activity), **Network**, **Files** (explorer and editor, Ctrl+S, 200 MB uploads), **Volumes**, **Terminal** (console and xterm.js shell), **Logs** (live, downloadable) and **Settings** (RAM and CPU on the fly, variables, name, icon, deletion).
- **Images without a shell** (distroless, scratch): files read and written through Docker's archive API, without installing anything in the image.
- **Multi-select** to start, stop, restart, recreate or delete several projects at once. **Pinning** a project puts it in the menu.
- **Right-click menu** on project and container cards (long press on a phone).
- **No page reloads**: each button runs in the background, the page updates in place, and deleting data asks you to type the name.

### Multi-container projects

<img src="docs/images/en/projet-reseau.png" alt="Network tab of a multi-container project" width="100%">

- A project groups a front end, an API, a database, a cache… Each container reaches the others by its short name (`db:5432`) on the project's private network.
- The entry container serves the project's address; a **path** (`/api`) can lead to another container.
- **Add a container**: template, Docker image or Git repository. If the project's RAM/CPU ceiling is reached, DevHub offers to raise it just enough.
- **Import a `docker-compose.yml`**: one project, one container per service, with `image`, `ports`, `environment`, `command`, `entrypoint`, `env_file` and named volumes carried over. A `build:` is built from a Git repository. All or nothing: if it fails, nothing is left behind.

### Databases and links

- **PostgreSQL 17**, **Redis 7** and **MariaDB 11** templates: data in a volume, generated password, no open port. The Overview shows how to connect.
- **Linking** a project to another makes it join that project's network, without a restart. For a database, `DATABASE_URL` or `REDIS_URL` is added to the variables, and stays up to date if the database is renamed.
- **Shared networks** and named **network presets** (access, ports, networks, links) applied to a project in one go.

### Network and addresses

- **Automatic subdomains**: `project.dev.example.com` to the first web port, `project-5173.dev.example.com` to a specific port. WebSockets work (Vite or Next HMR).
- **Private by default**: a project only opens to signed-in profiles that have access to it; one click makes it public. DevHub's cookie is never passed to projects.
- **Custom domains** (`app.example.com`) with automatic HTTPS, even for a private project.
- **TCP / UDP ports** (games) published directly on the server's IP; web ports stay behind Caddy.
- **Private TCP / UDP ports**: one switch per port. DevHub then listens on it itself and only lets in the IP addresses opened from its access page (1 h, 24 h or 7 days). A refused player sees « sign in on … » in their own app: Minecraft (disconnect screen and server list, with a QR code), Bedrock (server list), HTTP, PostgreSQL, MySQL/MariaDB, Redis, plain text. Guests without an account get an invitation link from whoever manages the project.
- **Network page**, one project at a time: the project list on the left, the chosen project's network sheet on the right (on a phone, the list then the sheet). At the top, **the path to the project**, drawn with its real containers and in plain words: visitors, DevHub (the front door, which checks who gets in) or a port opened directly, the project's private network, then the projects it talks to. You adjust this drawing **by hand**: above it, pieces ("Open to all", "Sign-in required", "Port", "Domain name", the other projects, shared networks) to drag onto a container, and any element of the drawing (joined project, shared network, open port, domain name) to drag to "Remove"; each gesture asks for confirmation before it applies, and on a phone you tap the piece, then the container. Below, its addresses with a **Public / Private** switch per container, its ports, its links and its shared networks; each addition (domain, port, link, network) opens in a dialog. The server-wide "Who talks to whom" diagram, **shared networks** and **presets** each have their own page, linked at the bottom.

### Server

- **Overview**: projects online, server CPU and memory over 24 h, 7 d or 30 d, disk, activity.
- **Images**: your catalog ("My images") and the server's Docker images, with who uses them, their size and a cleanup.
- **Volumes**: size and where they are mounted; a drawing per project where you mount, share or detach a volume by dragging it onto a container; an orphan volume can be attached to a project or deleted.
- **Containers created outside DevHub** (admins): visible, hideable, and either **followed** in a project without being recreated, or **taken over** (recreated as a DevHub project, data copied).
- **Audit log** of every action, Claude's included, with filters and CSV export.
- **One-click updates** from the panel, or automatic on every pushed commit.

### Access

- **Passkeys** (WebAuthn), several devices per profile; a password without a domain.
- **GitHub account** in My profile: private ghcr.io images, private repositories cloned, repositories suggested when creating a project.
- **Claude and AI assistants (MCP)**: a fixed URL, `https://dev.example.com/mcp`, to add in Claude (Settings → Connectors → Add custom connector). You sign in with your passkey and click "Allow" (OAuth 2.1 + PKCE). The assistant acts with the rights of the profile that allowed it; a switch cuts access without changing the URL, and each connection can be revoked. In Claude, some answers are an interactive card (MCP Apps): ask to see your projects and start, stop or restart them right in the conversation, to see a container's logs, full screen if you like, or how the server is doing.
- **Per-project MCP**: a secret URL limited to a single container (`run_command`, `read_file`, `write_file`, `edit_file`, `list_dir`, `project_info`).
- **English / Français** in one click, in the profile menu. Projects' own pages are never touched.

---

## 🔧 How it works

### Architecture

DevHub is a single Rust binary (axum, maud, SQLite) that drives Docker through its socket. It starts and watches Caddy in its own container: Caddy handles HTTPS, DevHub checks who may open each project and forwards the request, WebSockets included.

```mermaid
flowchart LR
    U["🧑 Browser"]
    AI["🤖 Claude / AI assistant"]

    subgraph S["Server (VPS) · nothing outside Docker"]
        subgraph DH["devhub container · host network"]
            C["Caddy<br/>HTTPS :80 :443"]
            P["DevHub<br/>Rust · axum"]
            C --> P
        end
        DB[("devhub-data<br/>SQLite")]
        CERT[("devhub-caddy<br/>certificates")]
        SOCK{{"Docker socket"}}

        subgraph PR["Project containers"]
            A["devhub-blog"]
            B["devhub-shop-web"]
            BA["devhub-shop-api"]
            BD["devhub-shop-db"]
        end
    end

    U -- "dev.example.com" --> C
    U -- "project.dev.example.com" --> C
    AI -- "/mcp · OAuth" --> C
    P -- "proxy · access checked" --> A
    P -- "proxy · access checked" --> B
    P --- DB
    C --- CERT
    P -- "create, start, logs, files" --> SOCK
    SOCK --> PR
```

### Project isolation

Each project has its own Docker network. Nothing talks until you decide so: containers of the same project share the project's network, a **link** makes a project join another project's network, and a **shared network** only holds the projects you add to it.

```mermaid
flowchart TB
    I(("Internet")) --> CADDY["Caddy + DevHub<br/>HTTPS · access"]

    subgraph N1["devhub-stack-shop · one project, 4 containers"]
        W["web :80"] --> API["api"]
        API --> DB[("db :5432")]
        API --> CA[("cache :6379")]
    end

    subgraph N2["devhub-net-blog"]
        BL["blog :80"]
    end

    subgraph N3["devhub-net-analytics"]
        AN[("analytics :5432")]
    end

    subgraph N4["devhub-net-bot"]
        BOT["bot (service)<br/>no link: isolated"]
    end

    CADDY -- "shop.dev.example.com" --> W
    CADDY -- "blog.dev.example.com" --> BL
    BL -. "link · DATABASE_URL" .-> AN
```

Each container also has its RAM, CPU and process limits, `no-new-privileges` and dropped capabilities. No project gets the Docker socket unless its owner explicitly grants it.

### Updates

```mermaid
sequenceDiagram
    autonumber
    participant G as GitHub
    participant R as ghcr.io/tweastly/devhub
    participant D as DevHub (old)
    participant T as Temporary container
    participant N as DevHub (new)
    G->>G: push to main → tests (cargo test) and image
    G->>R: image published only if the tests pass
    D->>G: checks every 30 min (or on every commit, in automatic mode)
    D->>R: pulls the new commit's image
    D-->>D: tells open pages (waiting page)
    D->>T: starts the replacement
    T->>N: creates the new devhub (same volumes, same settings)
    alt the new one answers
        N-->>T: OK, the old one is removed
    else it doesn't start
        T->>D: the old one is started again
    end
```

The panel and the projects' sites are down for a few seconds; the projects themselves keep running. The Update page follows progress live and picks up on its own when the new DevHub answers.

---

## ⚙️ Configuration

Settings are the variables of the `devhub` container: the installer sets them (`--env KEY=VALUE`, `--domain`, `--cloudflare-token`) and keeps them from one update to the next.

| Variable | Default | Role |
|---|---|---|
| `DEVHUB_DOMAIN` | `localhost` | panel domain (also the WebAuthn ID of passkeys), or an IP |
| `DEVHUB_ORIGIN` | `https://$DOMAIN` | exact origin of the panel |
| `DEVHUB_PORT_RANGE` | `20000-20999` (`20000-20099` without a domain) | range of the projects' host ports |
| `DEVHUB_MEMORY_MB` / `DEVHUB_CPUS` | `4096` / `2` | default project limits (editable in Resources) |
| `DEVHUB_TLS` / `CLOUDFLARE_API_TOKEN` | `ondemand` / — | `wildcard` + a Cloudflare token: one certificate for `*.DEVHUB_DOMAIN` |
| `DEVHUB_BIND_IP` | `0.0.0.0` (`127.0.0.1` installed) | IP where projects' web ports are published |
| `DEVHUB_SELF_CONTAINER` | — (`devhub` installed) | name of the DevHub container; turns on the proxy to project containers |
| `DEVHUB_LISTEN` | `0.0.0.0:8080` (`127.0.0.1:8080` installed) | DevHub's address behind Caddy |
| `DEVHUB_CADDY` | — (`on` installed) | DevHub runs Caddy in its container |
| `DEVHUB_DATA` | `./data` (`/data`, the `devhub-data` volume, in the image) | SQLite database |
| `DEVHUB_APPS_DOMAIN` | parent of `DEVHUB_DOMAIN` | domain for custom subdomains |
| `DEVHUB_GITHUB_TOKEN` | — | read-only token for updates (private repository); otherwise the GitHub account from My profile |
| `DEVHUB_GITHUB_CLIENT_ID` / `DEVHUB_GITHUB_CLIENT_SECRET` | — | GitHub OAuth App for "Sign in with GitHub" (callback: `https://$DOMAIN/github/callback`) |
| `DEVHUB_REVISION` / `DEVHUB_GITHUB_REPO` | set by GitHub in the image | image commit and repository followed for updates |
| `DEVHUB_PUBLIC_HOST` | `DEVHUB_DOMAIN` | name shown to reach game ports (e.g. `mc.example.com`) |
| `HTTP_PORT` | `80` | Caddy's HTTP port if 80 is already taken |

The image (`ghcr.io/tweastly/devhub:latest`, Caddy and the installer included, one tag per commit) is built by GitHub on every push to `main`, once the tests pass; `:install` is an alias that starts directly on the installer.

---

## 🔐 Security and secrets

The repository holds no secret: everything sensitive lives **only in the server's Docker**.

| Where | Content | Published? |
|---|---|---|
| `devhub` container variables | domain, GitHub token, Cloudflare token, OAuth App secret | no |
| `devhub-data` volume (`devhub.sqlite`) | connected GitHub account token, passkeys (public keys), sessions (hashed), profiles, OAuth tokens (hashed), project MCP URLs, audit log, project environment variables | no |
| other Docker volumes | projects' code and data, certificates | no |
| `.env.example` | template without values (older compose installs) | yes |

Per-project MCP URLs contain a 256-bit token: treat them like passwords and regenerate them if they leak. MCP access never touches the server itself: its tools are limited to projects and DevHub's settings.

Found a security issue? Please [open a private security advisory](https://github.com/Tweastly/DevHub/security/advisories/new) rather than a public issue.

---

## 🛠️ Hacking on DevHub

```bash
DEVHUB_ORIGIN=http://localhost:8080 cargo run
```

Browsers accept passkeys on `localhost` without HTTPS, and `project.localhost:8080` subdomains work for public projects. To try the no-domain mode: `DEVHUB_DOMAIN=127.0.0.1 DEVHUB_ORIGIN=http://127.0.0.1:8080 cargo run`.

Tests: `cargo test` (and `cargo test -- --ignored` for those that need Docker).

The panel's code and texts are written in French; English pages come from a dictionary (`src/i18n/en.tsv`). Issues and pull requests are welcome, in English or French.

---

## ⭐ Support DevHub

DevHub is free and open source, built by one person. If it saves you time:

- **[Star the repository](https://github.com/Tweastly/DevHub/stargazers)**: it is the simplest way to help other self-hosters find it.
- **Share it** with a friend, your team, or on your favorite self-hosting community.
- **[Open an issue](https://github.com/Tweastly/DevHub/issues)** for a bug, an idea or a question.

## 📄 License

DevHub is released under the [GNU Affero General Public License v3.0](LICENSE). You can use, modify and share it freely; if you offer a modified version as an online service, you must publish its source code under the same license.

<div align="center">
<br>
<sub>The screenshots in this README come from a demo DevHub, without a domain, on localhost, with made-up projects.</sub>
</div>
