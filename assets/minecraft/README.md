# Pack de la porte Java

Fichiers du pack de ressources qu'un joueur Java refusé reçoit (`src/portguard/reply/java/screen.rs`), intégrés au programme.

- `instrument-sans.ttf`, `instrument-sans-bold.ttf`, `jetbrains-mono.ttf` : instances statiques (graisse 400 et 700) des polices de `assets/fonts/` (licence OFL, voir `assets/fonts/OFL-*.txt`), faites avec fontTools : `fonttools varLib.instancer <police>.woff2 wght=400` puis enregistrées en TrueType. Le jeu lit les polices TrueType, pas le WOFF2.
- `step1.png` … `step3.png` : cercles numérotés des étapes, 44 × 44 (11 pixels d'interface à 4 pixels par pixel).
- `logo.png` : le logo de DevHub, comme celui de la porte Bedrock.
- `timer_glyphs.raw` : chiffres 0 à 9 (24 × 32 chacun) puis deux-points (8 × 32), opacité seule sur un octet par pixel, tirés d'Instrument Sans à 36 px (ligne de base à la rangée 28) : DevHub en fait les sprites du compte à rebours sous le QR code (`screen::timer_sprites`).
