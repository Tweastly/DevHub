# Pack de la porte Java

Fichiers du pack de ressources qu'un joueur Java refusé reçoit (`src/portguard/reply/java/screen.rs`), intégrés au programme.

- `instrument-sans.ttf`, `instrument-sans-bold.ttf`, `jetbrains-mono.ttf` : instances statiques (graisse 400 et 700) des polices de `assets/fonts/` (licence OFL, voir `assets/fonts/OFL-*.txt`), faites avec fontTools : `fonttools varLib.instancer <police>.woff2 wght=400` puis enregistrées en TrueType. Le jeu lit les polices TrueType, pas le WOFF2.
- `step1.png` … `step3.png` : cercles numérotés des étapes, 44 × 44 (11 pixels d'interface à 4 pixels par pixel).
- `logo.png` : le logo de DevHub, comme celui de la porte Bedrock.
- `timer_m.png`, `timer_t.png`, `timer_o.png` : chiffres du compte à rebours sous le QR code (minutes ; deux-points et dizaines ; unités), 10 images de 32 × 32 l'une sous l'autre, tirées d'Instrument Sans ; sprites animés par le jeu.
