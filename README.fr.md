<div align="center">

<h1><img src="docs/images/logo.svg" alt="" width="44" height="44" align="top"> DevHub</h1>

**Ton propre hébergeur de projets, sur ton VPS, en une commande.**

Un conteneur Docker isolé par projet, une adresse HTTPS automatique,<br>
un panel clair pour tout piloter, et un accès MCP pour que **Claude travaille directement dans tes conteneurs**.

[![Étoiles GitHub](https://img.shields.io/github/stars/Tweastly/DevHub?style=flat&logo=github&label=%C3%A9toiles&color=e3b341)](https://github.com/Tweastly/DevHub/stargazers)
[![image](https://github.com/Tweastly/DevHub/actions/workflows/image.yml/badge.svg)](https://github.com/Tweastly/DevHub/actions/workflows/image.yml)
[![Licence : AGPL-3.0](https://img.shields.io/badge/licence-AGPL--3.0-blue)](LICENSE)
![Rust](https://img.shields.io/badge/Rust-axum-b7410e?logo=rust&logoColor=white)
![Docker](https://img.shields.io/badge/100%25-Docker-2496ed?logo=docker&logoColor=white)
![MCP](https://img.shields.io/badge/MCP-Claude%20%26%20co-d97757)

[English](README.md) · **Français**

**[▶ Démo en ligne](https://demo.dev.tweastly.com/)** · [Installation](#-installation) · [Fonctionnalités](#-fonctionnalités) · [Comment ça marche](#-comment-ça-marche) · [Configuration](#%EF%B8%8F-configuration) · [Sécurité](#-sécurité-et-secrets)

<br>

<img src="docs/images/vue-ensemble.png" alt="Vue d'ensemble de DevHub : projets en ligne, CPU, mémoire et disque du serveur, cartes des projets" width="100%">

<sub>⭐ Si DevHub te plaît, <a href="https://github.com/Tweastly/DevHub/stargazers">une étoile sur GitHub</a> aide d'autres personnes à le découvrir.</sub>

</div>

---

## ✨ En bref

```bash
docker run --rm -it -v /var/run/docker.sock:/var/run/docker.sock ghcr.io/tweastly/devhub
```

C'est tout. Cette commande installe DevHub sur ton serveur, puis le reste se fait **dans le navigateur**.

|  |  |
|---|---|
| 🐳 **Tout dans Docker** | Un seul conteneur pour DevHub, un conteneur par projet. Rien n'est installé ni écrit sur le serveur en dehors de Docker. |
| 🔒 **Isolé et privé par défaut** | Chaque projet a son réseau, ses limites de RAM et de CPU, et ne s'ouvre qu'aux personnes connectées tant que tu ne le rends pas public. |
| 🌐 **HTTPS sans y penser** | `projet.dev.example.com` pour chaque projet, avec un certificat automatique. Sans nom de domaine, un port par projet sur l'IP du serveur. |
| 🧩 **Projets de plusieurs conteneurs** | Front, API, base et cache dans un même projet, ou un `docker-compose.yml` importé en un clic. |
| 🤖 **Fait pour l'IA** | Claude (ou un autre assistant) se connecte par MCP avec OAuth et agit avec tes droits : créer, configurer, lire les journaux, lancer des commandes. |
| 📱 **Partout** | Interface sombre ou claire, en français ou en anglais, pensée pour le bureau comme pour le téléphone. |

### Pourquoi DevHub ?

Si tu connais Coolify, CapRover, Dokploy ou Portainer, DevHub est de la même famille. Ce qu'il soigne :

- **Rien sur le serveur à part Docker** : pas d'agent, de service systemd, de paquet ni de dossier. DevHub est un conteneur, ses données sont dans des volumes Docker. Supprime-les et le serveur redevient comme avant.
- **Privé par défaut** : un nouveau projet ne s'ouvre qu'aux profils connectés qui y ont accès. Le rendre public, c'est un clic, conteneur par conteneur.
- **Un assistant IA comme coéquipier** : une URL MCP fixe avec OAuth 2.1, les droits du profil, un interrupteur pour tout couper, et une URL MCP par projet limitée à un seul conteneur.
- **Des mots simples plutôt que le jargon Docker** : la page Réseau dessine le chemin des visiteurs jusqu'à tes conteneurs (« qui entre, par où, qui parle à qui ») au lieu de lister des réseaux bridge.
- **Un panel léger et rapide** : un seul binaire Rust (axum, SQLite), des pages rendues par le serveur, aucune compilation de front.

---

## 🖼️ Aperçu

> **[▶ Essayer la démo](https://demo.dev.tweastly.com/)** : le vrai panel avec de faux projets. Navigue partout, crée un projet, arrête-le, supprime-le, déconnecte-toi, sur ordinateur ou sur téléphone : tout se joue dans ton navigateur, rien n'est envoyé.

<table>
<tr>
<td width="50%"><img src="docs/images/projets.png" alt="Liste des projets en cartes"><br><sub><b>Projets</b> : état, CPU et RAM en direct, accès, ports, filtres et sélection multiple.</sub></td>
<td width="50%"><img src="docs/images/projet-plusieurs-conteneurs.png" alt="Projet de plusieurs conteneurs"><br><sub><b>Un projet, plusieurs conteneurs</b> : chacun joint les autres par son nom (<code>web</code>, <code>api</code>, <code>db</code>…).</sub></td>
</tr>
<tr>
<td><img src="docs/images/fichiers.png" alt="Explorateur et éditeur de fichiers"><br><sub><b>Fichiers</b> : explorateur et éditeur dans le conteneur, envoi par glisser-déposer.</sub></td>
<td><img src="docs/images/terminal.png" alt="Console et shell interactif"><br><sub><b>Terminal</b> : la console de l'app et un vrai shell interactif dans le navigateur.</sub></td>
</tr>
<tr>
<td><img src="docs/images/reseau.png" alt="Page Réseau : la liste des projets et la fiche réseau d'un projet, avec le schéma de son chemin"><br><sub><b>Réseau</b> : un projet à la fois, avec le schéma de son chemin (qui entre, par où, à qui il parle), qui se règle en glissant des pièces dessus.</sub></td>
<td><img src="docs/images/nouveau-projet.png" alt="Création d'un projet"><br><sub><b>Nouveau projet</b> : un modèle (Node, Rust, Python, Go, bases de données, Minecraft…) ou n'importe quelle image.</sub></td>
</tr>
<tr>
<td><img src="docs/images/projet-apercu.png" alt="Aperçu d'un projet"><br><sub><b>Page d'un projet</b> : CPU sur 24 h, mémoire, disponibilité, console, adresses et activité.</sub></td>
<td><img src="docs/images/assistants-ia.png" alt="Connexion des assistants IA par MCP"><br><sub><b>Assistants IA</b> : une URL MCP à coller dans Claude, un interrupteur pour tout couper.</sub></td>
</tr>
</table>

<div align="center">
<img src="docs/images/mobile.png" alt="DevHub sur téléphone : vue d'ensemble, projet de plusieurs conteneurs et page d'un projet" width="88%">
<br><sub>Sur téléphone : une barre en bas, les mêmes pages, les mêmes actions.</sub>
</div>

---

## 🚀 Installation

### 1. Une commande sur le serveur

Sur un VPS avec Docker (root ou sudo), sans aucune question :

```bash
docker run --rm -it -v /var/run/docker.sock:/var/run/docker.sock ghcr.io/tweastly/devhub
```

Pas encore de Docker ? Ce script l'installe d'abord, puis lance la même chose :

```bash
curl -fsSL https://raw.githubusercontent.com/Tweastly/DevHub/main/install.sh | sh
```

L'image de DevHub s'installe elle-même : elle crée les volumes `devhub-data` et `devhub-caddy` et le conteneur `devhub`, démarre DevHub sur l'**adresse IP du serveur**, puis affiche l'adresse du guide et un **code d'installation**. Aucun fichier n'est écrit sur le serveur. Relancée plus tard, la même commande met DevHub à jour en gardant ses données et ses réglages.

### 2. Le guide dans le navigateur

Ouvre `https://<IP du serveur>/setup` (le navigateur peut avertir du certificat la première fois : continue) et tape le code.

<img src="docs/images/installation.png" alt="Guide d'installation : choix d'un nom de domaine" width="100%">

Le guide fait tout le reste, étape par étape :

- **Nom de domaine** : il affiche les deux enregistrements DNS à créer (`dev.example.com` et `*.dev.example.com` vers l'IP du serveur), ou les crée lui-même chez Cloudflare avec un jeton « Zone › DNS › Modifier » collé une fois et jamais gardé. Il les vérifie, puis fait redémarrer DevHub sur le domaine. Sans domaine, DevHub reste sur l'IP ([voir plus bas](#sans-nom-de-domaine)).
- **Ton compte** : un passkey avec un domaine, un mot de passe sans.
- Puis le HTTPS, les ressources, GitHub, les mises à jour, les assistants IA et ton premier projet.

```mermaid
sequenceDiagram
    autonumber
    actor Toi
    participant VPS as Docker du serveur
    participant I as Installateur (temporaire)
    participant D as Conteneur devhub
    Toi->>VPS: docker run … ghcr.io/tweastly/devhub
    VPS->>I: démarre l'image avec le socket Docker
    I->>VPS: volumes devhub-data et devhub-caddy
    I->>D: crée et démarre le conteneur devhub (IP du serveur)
    I-->>Toi: adresse de /setup et code d'installation
    Toi->>D: https://IP/setup + code
    D-->>Toi: domaine ? DNS vérifié (ou créé chez Cloudflare)
    D->>D: redémarre sur dev.example.com
    Toi->>D: crée ton compte (passkey ou mot de passe)
```

Le code ne sert qu'une fois et survit au passage sur le domaine (après 20 essais faux, un nouveau s'affiche dans `docker logs devhub`). Une fois l'installation finie, le guide ne revient plus : chaque réglage a sa page (**Adresse et domaine**, Ressources, Mise à jour, Assistants IA, Mon profil).

### 3. Le pare-feu

Ouvre **80** et **443** (plus **20000-20099** sans domaine, et les ports de tes jeux si tu en héberges). DevHub ne touche jamais au pare-feu du serveur.

<details>
<summary><b>Options de l'installateur</b></summary>

Elles s'ajoutent à la fin de la commande, à l'installation comme plus tard pour changer un réglage :

| Option | Effet |
|---|---|
| `--domain dev.example.com` | démarre directement sur le domaine |
| `--ip` | revient à l'adresse IP |
| `--cloudflare-token …` | active le certificat joker |
| `--env CLÉ=VALEUR` | règle n'importe quelle variable de la [configuration](#%EF%B8%8F-configuration) |
| `--help` | liste tout |

```bash
docker run --rm -it -v /var/run/docker.sock:/var/run/docker.sock ghcr.io/tweastly/devhub --domain dev.example.com
```
</details>

<details>
<summary><b>Sans installateur : une seule commande qui crée directement DevHub</b></summary>

La commande courte lance un installateur temporaire qui crée le conteneur `devhub` puis disparaît (`--rm`). Celle-ci crée directement le conteneur `devhub`, avec tout ce qu'il lui faut :

```bash
docker run -d --name devhub --restart unless-stopped --network host --init \
  -v /var/run/docker.sock:/var/run/docker.sock \
  -v devhub-data:/data -v devhub-caddy:/caddy \
  ghcr.io/tweastly/devhub
```

Nommée `devhub`, l'image se reconnaît comme le panel : réseau du serveur, Caddy, DevHub joignable seulement par Caddy, et l'adresse IP publique du serveur trouvée toute seule (sinon `-e DEVHUB_PUBLIC_IP=…`, ou `-e DEVHUB_DOMAIN=dev.example.com` pour un domaine). Le code d'installation : `docker logs devhub | grep CODE`. Les mises à jour se font ensuite depuis le panel.
</details>

<details>
<summary><b>Installé avant, avec docker compose dans <code>/opt/devhub</code> ?</b></summary>

La mise à jour suivante fait passer DevHub dans les volumes Docker tout seul (sa base et ses certificats sont copiés, ses réglages repris du conteneur), ou la page Mise à jour propose « Passer dans Docker ». Relancer l'installateur fait de même. Le dossier reste en place : supprime-le une fois que tout va bien.
</details>

**Sauvegarde** de la base :

```bash
docker run --rm -v devhub-data:/d -v "$PWD":/b debian tar czf /b/devhub-data.tgz -C /d .
```

### Sans nom de domaine

C'est le mode de départ de toute installation, et le choix « Non » du guide :

| | Avec un domaine | Sans domaine |
|---|---|---|
| Adresse du panel | `https://dev.example.com` | `https://localhost` |
| Connexion | passkey (ou mot de passe) | mot de passe (12 caractères min.) |
| Projets web | `https://projet.dev.example.com` | `https://localhost:20000`, `:20001`… |
| Certificat | Let's Encrypt par projet, ou joker | Let's Encrypt pour l'IP (6 jours, renouvelé seul), sinon celui de Caddy avec un avertissement |
| Ports à ouvrir | 80, 443 | 80, 443 et 20000-20099 |

- Les passkeys sont impossibles sur une IP (WebAuthn la refuse), d'où le mot de passe, limité à 5 essais faux par adresse et par quart d'heure. Les projets privés restent protégés : il faut être connecté à DevHub pour les ouvrir.
- Un projet peut quand même avoir son propre nom de domaine (onglet Réseau : un enregistrement A vers l'IP, HTTPS à la première visite).
- **Passer plus tard à un domaine** : page **Adresse et domaine**, dans le navigateur. Mêmes étapes que le guide, les projets sont gardés, et la page t'emmène créer ton passkey. Le chemin inverse (domaine → IP) est sur la même page.

### Certificat joker (recommandé)

Par défaut, chaque projet reçoit son certificat à sa première visite, et un nom inconnu provoque une erreur TLS. Avec un certificat `*.dev.example.com`, tout sous-domaine a un HTTPS valide : les noms inconnus affichent la page 404 de DevHub et les nouveaux projets n'attendent plus.

1. Cloudflare → Mon profil → Jetons d'API → Créer un jeton : **Zone → DNS → Modifier**, zone `example.com`.
2. Colle-le dans le guide (étape « Adresse et HTTPS › Passer au certificat joker »), ou relance l'installateur avec `--cloudflare-token …`. DevHub redémarre avec son Caddy en quelques secondes.

---

## 🧰 Fonctionnalités

### Projets

- **Création** à partir d'un modèle (Page web, Node.js, Rust, Python, Go, Debian, Minecraft Java et Bedrock, PostgreSQL, Redis, MariaDB), de n'importe quelle image Docker ou d'une image de ton catalogue, avec un dépôt Git optionnel cloné dans `/workspace`.
- **Noms libres** : « Boutique en ligne » s'affiche tel quel, DevHub en fait l'identifiant `boutique-en-ligne` (adresse, conteneur, MCP).
- **Deux modes** pour une image perso : *Service* (la commande de l'image tourne, la console écrit sur son entrée standard) ou *Environnement de dev* (le conteneur reste allumé et lance `/workspace/start.sh` s'il existe).
- **Page d'un projet** avec sept onglets : **Aperçu** (CPU sur 24 h, mémoire, disponibilité, console, activité), **Réseau**, **Fichiers** (explorateur et éditeur, Ctrl+S, envoi de 200 Mo), **Volumes**, **Terminal** (console et shell xterm.js), **Journaux** (en direct, téléchargeables) et **Paramètres** (RAM et CPU à chaud, variables, nom, icône, suppression).
- **Images sans shell** (distroless, scratch) : fichiers lus et écrits par l'API d'archive de Docker, sans rien installer dans l'image.
- **Sélection multiple** pour démarrer, arrêter, redémarrer, recréer ou supprimer plusieurs projets d'un coup. **Épingler** un projet le met dans le menu.
- **Actions sans rechargement** : chaque bouton s'exécute en arrière-plan, la page se met à jour sur place, et les suppressions de données demandent de taper le nom.

### Projets de plusieurs conteneurs

<img src="docs/images/projet-reseau.png" alt="Onglet Réseau d'un projet de plusieurs conteneurs" width="100%">

- Un projet regroupe un front, une API, une base, un cache… Chaque conteneur joint les autres par son nom court (`db:5432`) sur le réseau privé du projet.
- Le conteneur d'entrée sert l'adresse du projet ; un **chemin** (`/api`) peut mener à un autre conteneur.
- **Ajouter un conteneur** : modèle, image Docker ou dépôt Git. Si le plafond RAM/CPU du projet est atteint, DevHub propose de le relever juste assez.
- **Import d'un `docker-compose.yml`** : un projet, un conteneur par service, `image`, `ports`, `environment`, `command`, `entrypoint`, `env_file` et volumes nommés repris. Un `build:` se construit depuis un dépôt Git. Tout ou rien : en cas d'échec, rien ne reste.

### Bases de données et liaisons

- Modèles **PostgreSQL 17**, **Redis 7** et **MariaDB 11** : données dans un volume, mot de passe généré, aucun port ouvert. L'Aperçu montre comment s'y connecter.
- **Lier** un projet à un autre le fait rejoindre son réseau, sans redémarrage. Pour une base, `DATABASE_URL` ou `REDIS_URL` est ajouté aux variables, et reste à jour si la base est renommée.
- **Réseaux partagés** et **configurations réseau** nommées (accès, ports, réseaux, liaisons) qui s'appliquent à un projet en une fois.

### Réseau et adresses

- **Sous-domaines automatiques** : `projet.dev.example.com` vers le premier port web, `projet-5173.dev.example.com` vers un port précis. Les WebSockets passent (HMR de Vite ou Next).
- **Privé par défaut** : un projet ne s'ouvre qu'aux profils connectés qui y ont accès ; un clic le rend public. Le cookie de DevHub n'est jamais transmis aux projets.
- **Domaines personnalisés** (`app.example.com`) avec HTTPS automatique, même pour un projet privé.
- **Ports TCP / UDP** (jeux) publiés directement sur l'IP du serveur ; les ports web restent derrière Caddy.
- **Ports TCP / UDP privés** : un interrupteur par port. DevHub écoute alors le port lui-même et ne laisse entrer que les adresses IP ouvertes depuis sa page d'accès (1 h, 24 h ou 7 jours). Un joueur refusé voit « connecte-toi sur … » dans sa propre app : Minecraft (écran de déconnexion et liste des serveurs, avec un QR code), Bedrock (liste des serveurs), HTTP, PostgreSQL, MySQL/MariaDB, Redis, texte brut. Les invités sans compte reçoivent un lien d'invitation de qui gère le projet.
- **Page Réseau**, un projet à la fois : la liste des projets à gauche, la fiche réseau du projet choisi à droite (sur téléphone, la liste puis la fiche). En tête de la fiche, **le chemin jusqu'au projet**, dessiné avec ses vrais conteneurs et en mots simples : les visiteurs, DevHub (la porte d'entrée, qui vérifie qui entre) ou un port ouvert directement, le réseau privé du projet, puis les projets auxquels il parle. Ce schéma se règle **à la main** : au-dessus, des pièces (« Ouvert à tous », « Connexion demandée », « Port », « Nom de domaine », les autres projets, les réseaux partagés) à glisser sur un conteneur, et tout élément du schéma (projet joint, réseau partagé, port ouvert, nom de domaine) à glisser vers « Retirer » ; chaque geste demande une confirmation avant de s'appliquer, et sur téléphone on touche la pièce puis le conteneur. Dessous, ses adresses avec un interrupteur **Public / Privé** par conteneur, ses ports, ses liaisons et ses réseaux partagés ; chaque ajout (domaine, port, liaison, réseau) s'ouvre dans une fenêtre. Le schéma « Qui parle à qui » de tout le serveur, les **réseaux partagés** et les **configurations** (réglages réseau nommés, appliqués à un projet en une fois) ont chacun leur page, en lien en bas.

### Serveur

- **Vue d'ensemble** : projets en ligne, CPU et mémoire du serveur sur 24 h, 7 j ou 30 j, disque, activité.
- **Images** : ton catalogue (« Mes images ») et les images Docker du serveur, avec qui les utilise, leur taille et un nettoyage.
- **Volumes** : taille, où ils sont montés ; un schéma par projet où l'on monte, partage ou détache un volume en le glissant sur un conteneur ; un volume orphelin se rattache à un projet ou se supprime.
- **Conteneurs créés hors DevHub** (administrateurs) : visibles, masquables, et soit **suivis** dans un projet sans être recréés, soit **repris** (recréés comme projet DevHub, données copiées).
- **Journal** de chaque action, Claude compris, avec filtres et export CSV.
- **Mises à jour en un clic** depuis le panel, ou automatiques à chaque commit poussé.

### Accès

- **Passkeys** (WebAuthn), plusieurs appareils par profil ; mot de passe sans domaine.
- **Compte GitHub** dans Mon profil : images ghcr.io privées, dépôts privés clonés, dépôts proposés à la création d'un projet.
- **Claude et les assistants IA (MCP)** : une URL fixe, `https://dev.example.com/mcp`, à ajouter dans Claude (Réglages → Connecteurs → Ajouter un connecteur personnalisé). On se connecte avec son passkey et on clique sur « Autoriser » (OAuth 2.1 + PKCE). L'assistant agit avec les droits du profil qui l'a autorisé ; un interrupteur coupe l'accès sans changer l'URL, et chaque connexion se révoque. Dans Claude, certaines réponses sont une carte interactive (MCP Apps) : demande à voir tes projets, puis démarre, arrête ou redémarre-les sans quitter la conversation, à voir les journaux d'un conteneur, en plein écran si tu veux, ou l'état du serveur.
- **MCP par projet** : une URL secrète limitée à un seul conteneur (`run_command`, `read_file`, `write_file`, `edit_file`, `list_dir`, `project_info`).
- **Français / English** d'un clic, dans le menu du profil. Les pages des projets ne sont jamais touchées.

---

## 🔧 Comment ça marche

### Architecture

DevHub est un seul binaire Rust (axum, maud, SQLite) qui pilote Docker par son socket. Il lance et surveille Caddy dans son propre conteneur : Caddy s'occupe du HTTPS, DevHub vérifie qui a le droit d'ouvrir chaque projet et lui transmet la requête, WebSockets compris.

```mermaid
flowchart LR
    U["🧑 Navigateur"]
    AI["🤖 Claude / assistant IA"]

    subgraph S["Serveur (VPS) · rien hors de Docker"]
        subgraph DH["Conteneur devhub · réseau du serveur"]
            C["Caddy<br/>HTTPS :80 :443"]
            P["DevHub<br/>Rust · axum"]
            C --> P
        end
        DB[("devhub-data<br/>SQLite")]
        CERT[("devhub-caddy<br/>certificats")]
        SOCK{{"Socket Docker"}}

        subgraph PR["Conteneurs des projets"]
            A["devhub-blog"]
            B["devhub-boutique-web"]
            BA["devhub-boutique-api"]
            BD["devhub-boutique-db"]
        end
    end

    U -- "dev.example.com" --> C
    U -- "projet.dev.example.com" --> C
    AI -- "/mcp · OAuth" --> C
    P -- "proxy · accès vérifié" --> A
    P -- "proxy · accès vérifié" --> B
    P --- DB
    C --- CERT
    P -- "créer, démarrer, journaux, fichiers" --> SOCK
    SOCK --> PR
```

### Isolement des projets

Chaque projet a son propre réseau Docker. Rien ne se parle tant que tu ne le décides pas : les conteneurs d'un même projet partagent le réseau du projet, une **liaison** fait rejoindre le réseau d'un autre projet, et un **réseau partagé** ne contient que les projets que tu y ajoutes.

```mermaid
flowchart TB
    I(("Internet")) --> CADDY["Caddy + DevHub<br/>HTTPS · accès"]

    subgraph N1["devhub-stack-boutique · un projet, 4 conteneurs"]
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
        BOT["bot (service)<br/>aucune liaison : isolé"]
    end

    CADDY -- "boutique.dev.example.com" --> W
    CADDY -- "blog.dev.example.com" --> BL
    BL -. "liaison · DATABASE_URL" .-> AN
```

Chaque conteneur a aussi ses limites de RAM, de CPU et de processus, `no-new-privileges` et des capabilities retirées. Aucun projet n'a accès au socket Docker, sauf si son propriétaire le lui donne explicitement.

### Mises à jour

```mermaid
sequenceDiagram
    autonumber
    participant G as GitHub
    participant R as ghcr.io/tweastly/devhub
    participant D as DevHub (ancien)
    participant T as Conteneur temporaire
    participant N as DevHub (nouveau)
    G->>G: push sur main → tests (cargo test) et image
    G->>R: image publiée seulement si les tests passent
    D->>G: vérifie toutes les 30 min (ou à chaque commit, en automatique)
    D->>R: télécharge l'image du nouveau commit
    D-->>D: prévient les pages ouvertes (page d'attente)
    D->>T: lance le remplacement
    T->>N: crée le nouveau devhub (mêmes volumes, mêmes réglages)
    alt le nouveau répond
        N-->>T: OK, l'ancien est supprimé
    else il ne démarre pas
        T->>D: l'ancien est remis en route
    end
```

Le panel et les sites des projets sont coupés quelques secondes ; les projets eux-mêmes continuent de tourner. La page Mise à jour suit la progression en direct et reprend seule quand le nouveau DevHub répond.

---

## ⚙️ Configuration

Les réglages sont les variables du conteneur `devhub` : l'installateur les pose (`--env CLÉ=VALEUR`, `--domain`, `--cloudflare-token`) et les garde d'une mise à jour à l'autre.

| Variable | Défaut | Rôle |
|---|---|---|
| `DEVHUB_DOMAIN` | `localhost` | domaine du panel (aussi l'identifiant WebAuthn des passkeys), ou une IP |
| `DEVHUB_ORIGIN` | `https://$DOMAIN` | origine exacte du panel |
| `DEVHUB_PORT_RANGE` | `20000-20999` (`20000-20099` sans domaine) | plage des ports hôte des projets |
| `DEVHUB_MEMORY_MB` / `DEVHUB_CPUS` | `4096` / `2` | limites par défaut des projets (modifiables dans Ressources) |
| `DEVHUB_TLS` / `CLOUDFLARE_API_TOKEN` | `ondemand` / — | `wildcard` + un jeton Cloudflare : un certificat pour `*.DEVHUB_DOMAIN` |
| `DEVHUB_BIND_IP` | `0.0.0.0` (`127.0.0.1` installé) | IP où les ports web des projets sont publiés |
| `DEVHUB_SELF_CONTAINER` | — (`devhub` installé) | nom du conteneur DevHub ; active le proxy vers les conteneurs des projets |
| `DEVHUB_LISTEN` | `0.0.0.0:8080` (`127.0.0.1:8080` installé) | adresse de DevHub derrière Caddy |
| `DEVHUB_CADDY` | — (`on` installé) | DevHub lance Caddy dans son conteneur |
| `DEVHUB_DATA` | `./data` (`/data`, le volume `devhub-data`, dans l'image) | base SQLite |
| `DEVHUB_APPS_DOMAIN` | parent de `DEVHUB_DOMAIN` | domaine des sous-domaines personnalisés |
| `DEVHUB_GITHUB_TOKEN` | — | jeton lecture seule pour les mises à jour (dépôt privé) ; sinon le compte GitHub de Mon profil |
| `DEVHUB_GITHUB_CLIENT_ID` / `DEVHUB_GITHUB_CLIENT_SECRET` | — | OAuth App GitHub pour « Se connecter avec GitHub » (retour : `https://$DOMAIN/github/callback`) |
| `DEVHUB_REVISION` / `DEVHUB_GITHUB_REPO` | posés par GitHub dans l'image | commit de l'image et dépôt suivi pour les mises à jour |
| `DEVHUB_PUBLIC_HOST` | `DEVHUB_DOMAIN` | nom affiché pour rejoindre les ports de jeu (ex. `mc.example.com`) |
| `HTTP_PORT` | `80` | port HTTP de Caddy s'il est déjà pris |

L'image (`ghcr.io/tweastly/devhub:latest`, Caddy et l'installateur compris, une étiquette par commit) est construite par GitHub à chaque push sur `main`, une fois les tests passés ; `:install` en est un alias qui démarre directement sur l'installateur. Le paquet doit être public pour qu'un serveur le télécharge sans compte (GitHub › Packages › devhub › Package settings › Change visibility).

---

## 🔐 Sécurité et secrets

Le dépôt ne contient aucun secret : tout ce qui est sensible vit **uniquement dans le Docker du serveur**.

| Où | Contenu | Publié ? |
|---|---|---|
| variables du conteneur `devhub` | domaine, jeton GitHub, jeton Cloudflare, secret de l'OAuth App | non |
| volume `devhub-data` (`devhub.sqlite`) | jeton du compte GitHub connecté, passkeys (clés publiques), sessions, profils, jetons OAuth (hachés), URL MCP des projets, journal, variables d'environnement des projets | non |
| autres volumes Docker | code et données des projets, certificats | non |
| `.env.example` | modèle sans valeurs (anciennes installations par compose) | oui |

Avant de publier ou de pousser :
- ne mets jamais de vraie valeur dans `.env.example`, le README ou le code ;
- `git status` ne doit jamais lister `.env` ni `data/` (dev local, anciennes installations) ;
- si un jeton a été partagé ailleurs (chat, capture, ticket), révoque-le et recrée-le.

Une faille de sécurité ? Signale-la en privé par une [alerte de sécurité](https://github.com/Tweastly/DevHub/security/advisories/new) plutôt que dans une issue publique.

Les URL MCP par projet contiennent un jeton de 256 bits : traite-les comme des mots de passe et régénère-les si elles fuient. L'accès MCP ne touche jamais le serveur lui-même : ses outils restent limités aux projets et aux réglages de DevHub.

---

## 🛠️ Développer DevHub

```bash
DEVHUB_ORIGIN=http://localhost:8080 cargo run
```

Les navigateurs acceptent les passkeys sur `localhost` sans HTTPS, et les sous-domaines `projet.localhost:8080` fonctionnent pour les projets publics. Pour essayer le mode sans domaine : `DEVHUB_DOMAIN=127.0.0.1 DEVHUB_ORIGIN=http://127.0.0.1:8080 cargo run`.

Les tests : `cargo test` (et `cargo test -- --ignored` pour ceux qui ont besoin de Docker).

Les issues et les pull requests sont les bienvenues, en français ou en anglais.

---

## ⭐ Soutenir DevHub

DevHub est libre et open source, fait par une seule personne. S'il te fait gagner du temps :

- **[Mets une étoile au dépôt](https://github.com/Tweastly/DevHub/stargazers)** : c'est le moyen le plus simple d'aider d'autres personnes à le trouver.
- **Parles-en** à un ami, à ton équipe ou sur ta communauté d'auto-hébergement préférée.
- **[Ouvre une issue](https://github.com/Tweastly/DevHub/issues)** pour un bug, une idée ou une question.

## 📄 Licence

DevHub est publié sous la [licence publique générale GNU Affero v3.0](LICENSE) (AGPL-3.0). Tu peux l'utiliser, le modifier et le partager librement ; si tu proposes une version modifiée comme service en ligne, tu dois publier son code sous la même licence.

<div align="center">
<br>
<sub>Les captures de ce README viennent d'un DevHub de démonstration, sans domaine, sur localhost, avec des projets fictifs.</sub>
</div>
