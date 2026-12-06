# Démo de DevHub

La démo publiée sur Cloudflare Pages est faite de vraies pages de DevHub, enregistrées depuis un DevHub lancé à part avec de faux projets. Elle ne touche aucun serveur réel : aucune adresse IP, aucun domaine ni secret d'une installation en service ne peut s'y retrouver.

## Comment elle est faite

Le workflow `.github/workflows/demo.yml` tourne après chaque image publiée de `main` :

1. il lance le binaire DevHub de ce commit sur la machine de GitHub, sans nom de domaine (`DEVHUB_DOMAIN=127.0.0.1`) ;
2. `build.js` termine l'installation dans le navigateur (compte « Camille », mot de passe aléatoire), branche le MCP comme le ferait Claude, puis crée les projets de démo avec les mêmes outils qu'un assistant : un projet de plusieurs conteneurs importé d'un `docker-compose.yml` (nginx, API Node.js, PostgreSQL, Redis), un site public, un bot, une base et un projet arrêté ;
3. il ajoute 30 jours d'historique CPU et mémoire, enregistre toutes les pages (en français et en anglais), puis les réécrit en fichiers statiques ;
4. il remplace `127.0.0.1` par `localhost` et s'arrête si une adresse IP publique reste dans les fichiers ;
5. il publie le dossier sur Cloudflare Pages (`wrangler pages deploy`), avec les secrets du dépôt `CLOUDFLARE_API_TOKEN` (droit « Cloudflare Pages : Modifier ») et `CLOUDFLARE_ACCOUNT_ID`. Le projet Pages (`devhub-demo`, ou la variable `CLOUDFLARE_PAGES_PROJECT`) est créé au premier passage, et la variable `DEMO_DOMAIN` lui ajoute son domaine. Sans ces secrets, la démo est construite mais pas publiée.

## Ce que fait la démo

`demo.js` est chargé avant `app.js` sur chaque page (et `demo-ready.js`, différé, juste avant lui) :

- la navigation, les onglets, le thème et la langue marchent comme dans DevHub ;
- rien n'est jamais envoyé : quelques actions sont jouées dans le navigateur, avec un état gardé dans `localStorage` (clé `devhub-demo`) d'où chaque page est redessinée :
  - créer un projet (« Nouveau projet ») : sa carte apparaît dans les listes et sa page est celle d'un projet enregistré du même genre (site, service ou base), renommée (`projects~vitrine.html?as=<projet>`) ;
  - démarrer, arrêter, redémarrer un projet ou tous les conteneurs d'un projet, changer son nom affiché ou sa description, le supprimer ;
  - se déconnecter : la page de connexion (enregistrée déconnecté) accepte n'importe quel mot de passe ;
- les autres formulaires affichent « cette action n'est pas simulée » ;
- le badge « Démo » ouvre un menu : remettre la démo à zéro, voir la page de connexion, installer DevHub ;
- les chiffres en direct rejouent quelques mesures enregistrées, corrigées par l'état de la démo (projet arrêté à zéro, projet créé comme son modèle) ;
- le terminal est un faux shell qui ne lance rien.

Les projets créés reprennent les pages de `vitrine`, `bot-discord` et `analytique` : `TPL` dans `demo.js` doit suivre ce que `seed()` crée dans `build.js`.

## La régénérer à la main

Avec Docker, Node.js et Playwright (`npm install playwright`) :

```bash
DEVHUB_DOMAIN=127.0.0.1 DEVHUB_DATA=/tmp/demo-data DEVHUB_ORIGIN=http://127.0.0.1:8080 devhub &
node demo/build.js --code <code d'installation affiché> --data /tmp/demo-data --out /tmp/demo-site
```

Puis servir `/tmp/demo-site` (par exemple `python3 -m http.server`). Sur GitHub : onglet Actions, workflow « demo », « Run workflow ».

## Les captures du README

`screenshots.js` prend les captures des deux README dans une démo construite (`docs/images/en` pour `README.md`, en anglais ; `docs/images` pour `README.fr.md`) et l'image de partage du dépôt (`docs/images/social-preview.png`, à poser dans GitHub › Settings › Social preview) :

```bash
python3 -m http.server 8090 -d /tmp/demo-site &
node demo/screenshots.js --lang en --out docs/images/en
node demo/screenshots.js --lang fr --out docs/images
```

`installation.png` (le guide) ne vient pas de la démo : il se prend sur un DevHub tout neuf, après le code d'installation.

## Moteurs de recherche

Les deux pages d'accueil (`index.html`, `en~index.html`) ont un titre et une description qui disent ce qu'est DevHub, et toutes les pages ont l'image de partage (`social-preview.png`). Les autres pages (les faux projets) sont suivies sans être indexées (`noindex, follow`). Avec l'adresse de la démo (`--site-url`, ou `DEMO_SITE_URL` que le workflow tire de `DEMO_DOMAIN`), elle ajoute les liens `canonical` et `hreflang`, `robots.txt` et `sitemap.xml`, à déclarer dans Google Search Console.
