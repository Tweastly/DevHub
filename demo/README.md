# Démo en lecture seule

La démo publiée sur Cloudflare Pages est faite de vraies pages de DevHub, enregistrées depuis un DevHub lancé à part avec de faux projets. Elle ne touche aucun serveur réel : aucune adresse IP, aucun domaine ni secret d'une installation en service ne peut s'y retrouver.

## Comment elle est faite

Le workflow `.github/workflows/demo.yml` tourne après chaque image publiée de `main` :

1. il lance le binaire DevHub de ce commit sur la machine de GitHub, sans nom de domaine (`DEVHUB_DOMAIN=127.0.0.1`) ;
2. `build.js` termine l'installation dans le navigateur (compte « Camille », mot de passe aléatoire), branche le MCP comme le ferait Claude, puis crée les projets de démo avec les mêmes outils qu'un assistant : un projet de plusieurs conteneurs importé d'un `docker-compose.yml` (nginx, API Node.js, PostgreSQL, Redis), un site public, un bot, une base et un projet arrêté ;
3. il ajoute 30 jours d'historique CPU et mémoire, enregistre toutes les pages (en français et en anglais), puis les réécrit en fichiers statiques ;
4. il remplace `127.0.0.1` par `localhost` et s'arrête si une adresse IP publique reste dans les fichiers ;
5. il publie le dossier sur Cloudflare Pages (`wrangler pages deploy`), avec les secrets du dépôt `CLOUDFLARE_API_TOKEN` (droit « Cloudflare Pages : Modifier ») et `CLOUDFLARE_ACCOUNT_ID`. Le projet Pages (`devhub-demo`, ou la variable `CLOUDFLARE_PAGES_PROJECT`) est créé au premier passage, et la variable `DEMO_DOMAIN` lui ajoute son domaine. Sans ces secrets, la démo est construite mais pas publiée.

## Ce que fait la démo

`demo.js` est chargé avant `app.js` sur chaque page :

- la navigation, les onglets, le thème et la langue marchent comme dans DevHub ;
- aucun formulaire n'est envoyé : chaque action affiche « Démo en lecture seule » ;
- les chiffres en direct rejouent quelques mesures enregistrées ;
- le terminal est un faux shell qui ne lance rien.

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
