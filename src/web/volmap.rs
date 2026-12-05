//! « Où sont gardées les données » : a project's containers with the folders their data is
//! kept in, and behind each folder the volume on the server (one volume on several
//! containers: shared). Shown in a project's Volumes tab and on the Volumes page (one project
//! at a time). For a profile that manages the project, the volumes are pieces to drag onto a
//! container (the generic gestures of app.js, `[data-dnd]`): a new volume, the volumes no
//! project mounts (admins), those of the other projects it sees, and the volumes of the
//! picture itself (shared with the container it is dropped on). A folder dragged to
//! « Retirer » is detached: its data stays in the volume. Every gesture opens the window of
//! a form (`#vm-mount`) or asks to confirm one (`#vm-rm-…`): nothing changes before that. On
//! a phone: touch the piece, then the container.

use super::volumes::{uses, Vol};
use super::*;
use crate::docker;
use axum::extract::State;

/// A folder of a container whose content is kept in a volume.
pub(crate) struct Folder {
    /// As shown: « /workspace » (« /workspace, /data » for a game server).
    pub path: String,
    pub volume: String,
    /// The container's own volume, mounted by DevHub: it doesn't come off.
    pub main: bool,
}

pub(crate) struct Ctn<'a> {
    pub p: &'a Project,
    pub name: String,
    pub icon: &'static str,
    pub what: String,
    pub folders: Vec<Folder>,
    /// A folder its image declares and that isn't kept yet: where a new volume would go.
    pub suggest: Option<String>,
    pub manage: bool,
}

/// A volume behind the folders of the picture.
pub(crate) struct Disk {
    pub volume: String,
    pub short: String,
    /// The folders it is mounted on: (container, folder).
    pub users: Vec<(usize, usize)>,
    /// The other projects (that the profile sees) that mount it too.
    pub elsewhere: Vec<String>,
}

/// A volume the project doesn't mount, to drag onto one of its containers.
pub(crate) struct Piece {
    pub volume: String,
    pub short: String,
    /// The project it belongs to; None: no project mounts it (orphan).
    pub from: Option<String>,
    /// The folder it is mounted on there.
    pub path: Option<String>,
}

pub(crate) fn short(volume: &str) -> &str {
    volume
        .strip_prefix(docker::volume_prefix())
        .unwrap_or(volume)
}

fn owner_of(p: &Project) -> &str {
    p.stack.as_deref().unwrap_or(&p.name)
}

/// The picture's facts. `members`: the project's containers, in their order; `everyone`:
/// all the projects of the server (a volume one of them mounts is no orphan, even when the
/// profile doesn't see it); `image_vols`: the folders each member's image declares.
pub(crate) fn facts<'a>(
    ctx: &'a Ctx,
    members: &[&'a Project],
    everyone: &[Project],
    vols: &[Vol],
    image_vols: &[Vec<String>],
) -> (Vec<Ctn<'a>>, Vec<Disk>, Vec<Piece>) {
    use super::stack::{container_icon, Role};
    let stack = members.first().and_then(|p| ctx.stack_of(p));
    let entry: Option<String> = stack.and_then(|s| {
        let owned: Vec<Project> = members.iter().map(|p| (*p).clone()).collect();
        db::stack_entry(s, &owned).map(|e| e.name)
    });
    let ctns: Vec<Ctn> = members
        .iter()
        .zip(image_vols.iter().chain(std::iter::repeat(&Vec::new())))
        .map(|(p, iv)| {
            let role = Role::of(p, entry.as_deref());
            let mut folders = vec![Folder {
                path: crate::ops::reserved_paths(p.is_game()).join(", "),
                volume: p.main_volume(),
                main: true,
            }];
            folders.extend(p.mounts.iter().map(|m| Folder {
                path: m.path.clone(),
                volume: m.volume.clone(),
                main: false,
            }));
            let reserved = crate::ops::reserved_paths(p.is_game());
            let suggest = iv
                .iter()
                .find(|v| {
                    !reserved.contains(&v.as_str()) && !p.mounts.iter().any(|m| &m.path == *v)
                })
                .cloned();
            Ctn {
                p,
                name: if stack.is_some() {
                    p.short_label().to_string()
                } else {
                    ctx.label(&p.name).to_string()
                },
                icon: container_icon(ctx, p, role),
                what: role.label().to_string(),
                folders,
                suggest,
                manage: ctx.profile.manages(&p.name),
            }
        })
        .collect();
    let mine = |name: &str| members.iter().any(|p| p.name == name);
    let mut disks: Vec<Disk> = Vec::new();
    for (i, c) in ctns.iter().enumerate() {
        for (k, f) in c.folders.iter().enumerate() {
            match disks.iter_mut().find(|d| d.volume == f.volume) {
                Some(d) => d.users.push((i, k)),
                None => {
                    let mut elsewhere: Vec<String> = Vec::new();
                    for (n, _) in uses(&ctx.projects, &f.volume)
                        .into_iter()
                        .filter(|(n, _)| !mine(n))
                    {
                        let label = ctx
                            .projects
                            .iter()
                            .find(|p| p.name == n)
                            .map(|p| ctx.label(owner_of(p)).to_string())
                            .unwrap_or_else(|| n.to_string());
                        if !elsewhere.contains(&label) {
                            elsewhere.push(label);
                        }
                    }
                    disks.push(Disk {
                        volume: f.volume.clone(),
                        short: short(&f.volume).to_string(),
                        users: vec![(i, k)],
                        elsewhere,
                    });
                }
            }
        }
    }
    // What may be mounted here (ops::volumes_allowed): the volumes of the projects this
    // profile sees, and for an admin the orphan ones.
    let mut pieces: Vec<Piece> = Vec::new();
    for v in vols {
        if disks.iter().any(|d| d.volume == v.name) {
            continue;
        }
        let all = uses(everyone, &v.name);
        if all.is_empty() {
            if ctx.profile.admin {
                pieces.push(Piece {
                    volume: v.name.clone(),
                    short: short(&v.name).to_string(),
                    from: None,
                    path: None,
                });
            }
            continue;
        }
        if !all.iter().all(|(n, _)| ctx.profile.sees(n)) {
            continue;
        }
        let (n, path) = &all[0];
        let from = ctx
            .projects
            .iter()
            .find(|p| p.name == *n)
            .map(|p| ctx.label(owner_of(p)).to_string())
            .unwrap_or_else(|| n.to_string());
        let path = path.split(", ").next().map(String::from);
        pieces.push(Piece {
            volume: v.name.clone(),
            short: short(&v.name).to_string(),
            from: Some(from),
            path,
        });
    }
    // Orphans first (data waiting for a project), then by project.
    pieces.sort_by(|a, b| {
        (a.from.is_some(), &a.from, &a.short).cmp(&(b.from.is_some(), &b.from, &b.short))
    });
    (ctns, disks, pieces)
}

/// The picture, its pieces and its windows. `back`: where the forms come back to.
pub(crate) fn render(
    ctx: &Ctx,
    title: &str,
    ctns: &[Ctn],
    disks: &[Disk],
    pieces: &[Piece],
    back: &str,
) -> Markup {
    let say = crate::lan::say;
    let manage = ctns.iter().any(|c| c.manage);
    let back_f = html! { input type="hidden" name="back" value=(back); };
    let users_of = |d: &Disk| -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        for (i, _) in &d.users {
            if !v.contains(&ctns[*i].name) {
                v.push(ctns[*i].name.clone());
            }
        }
        v
    };
    let shared = |d: &Disk| users_of(d).len() > 1 || !d.elsewhere.is_empty();
    // In plain words, under the volume's name.
    let note = |d: &Disk| -> String {
        let users = users_of(d);
        let main_of = d
            .users
            .iter()
            .find(|(i, k)| ctns[*i].folders[*k].main)
            .map(|(i, _)| ctns[*i].name.clone());
        let mut s = match (&main_of, users.len()) {
            (_, n) if n > 1 => say(
                format!("partagé : {}", users.join(", ")),
                format!("shared: {}", users.join(", ")),
            ),
            (Some(c), _) => say(format!("fichiers de {c}"), format!("files of {c}")),
            (None, _) => say(
                format!("données de {}", users.join(", ")),
                format!("data of {}", users.join(", ")),
            ),
        };
        if !d.elsewhere.is_empty() {
            s.push_str(&say(
                format!(" · aussi chez {}", d.elsewhere.join(", ")),
                format!(" · also in {}", d.elsewhere.join(", ")),
            ));
        }
        s
    };
    // The containers a volume isn't mounted on yet may receive it (data-has refuses the others).
    let has = |c: &Ctn| {
        c.folders
            .iter()
            .map(|f| format!("vol:{}", f.volume))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let at = |pos: Option<(i32, i32, i32)>| {
        pos.map(|(x, y, w)| format!("left:{x}px;top:{y}px;width:{w}px"))
    };
    let rm_id = |i: usize, k: usize| format!("vm-rm-{i}-{k}");

    let ctn_box = |i: usize, c: &Ctn, pos: Option<(i32, i32, i32)>| {
        let state = crate::ops::shown_state(&ctx.st, &c.p.name, &ctx.status(&c.p.name).state);
        html! {
            div.vm-ctn style=[at(pos)]
                data-node=[c.manage.then_some(c.p.name.as_str())] data-accept=[c.manage.then_some("vol")] data-has=[c.manage.then(|| has(c))]
                data-label=(c.name) data-vm-suggest=[c.suggest.as_deref()] {
                a.vm-ch href={"/projects/" (c.p.name) "/volumes"} {
                    span.ic { (icon(c.icon)) }
                    span.tx {
                        b { span class={"dot " (state)} data-live={(c.p.name) ":dot"} title=(state_label(&state)) {} (c.name) }
                        span { (c.what) }
                    }
                }
                @for (k, f) in c.folders.iter().enumerate() {
                    @let movable = c.manage && !f.main;
                    div class={"vm-f" (if f.main { " own" } else { "" })}
                        data-piece=[movable.then_some("vol")] data-value=[movable.then_some(f.volume.as_str())] data-vm-path=[movable.then_some(f.path.as_str())]
                        data-win=[movable.then_some("vm-mount")] data-node-field=[movable.then_some("container")] data-value-field=[movable.then_some("volume")]
                        data-hint=[movable.then(|| say(format!("{} : pose-le sur un autre conteneur pour le partager, ou dans « Retirer »", f.path), format!("{}: drop it on another container to share it, or on « Remove »", f.path)))]
                        data-rm=[movable.then(|| rm_id(i, k))] data-bin=[movable.then(|| say(format!("Détacher {}", f.path), format!("Detach {}", f.path)))]
                        title=[f.main.then_some("Le volume principal ne se retire pas")] {
                        @if movable { span.grip aria-hidden="true" {} }
                        (icon_c("folder", "sm"))
                        span.mono.p { (f.path) }
                        @if f.main { (icon_c("lock", "sm")) }
                        // On a narrow screen, without cables: the volume it is kept in.
                        span class={"v" (if disks.iter().any(|d| d.volume == f.volume && shared(d)) { " sh" } else { "" })} { "→ " span.mono { (short(&f.volume)) } }
                    }
                }
            }
        }
    };
    let disk_box = |d: &Disk, pos: Option<(i32, i32, i32)>| {
        let path = d
            .users
            .first()
            .map(|(i, k)| {
                ctns[*i].folders[*k]
                    .path
                    .split(", ")
                    .next()
                    .unwrap_or("")
                    .to_string()
            })
            .unwrap_or_default();
        html! {
            div class={"vm-disk" (if shared(d) { " shared" } else if d.users.iter().all(|(i, k)| ctns[*i].folders[*k].main) { " own" } else { "" })} style=[at(pos)]
                data-piece=[manage.then_some("vol")] data-value=[manage.then_some(d.volume.as_str())] data-vm-path=[manage.then_some(path.as_str())]
                data-win=[manage.then_some("vm-mount")] data-node-field=[manage.then_some("container")] data-value-field=[manage.then_some("volume")]
                data-hint=[manage.then(|| say(format!("« {} » : pose-le sur un conteneur pour le partager", d.short), format!("« {} »: drop it on a container to share it", d.short)))] {
                @if manage { span.grip aria-hidden="true" {} }
                span.ic { (icon("disk")) }
                span.tx {
                    b.mono title=(d.volume) { (d.short) }
                    span { (note(d)) }
                }
                span.sz.mono data-vsize=(d.volume) {}
            }
        }
    };

    // ---- Wide: the containers on the left, the volumes on the right, a cable per folder ----
    const ZONE_X: i32 = 0;
    const ZONE_W: i32 = 300;
    const CX: i32 = 12;
    const CW: i32 = 276;
    const HEAD: i32 = 52;
    const ROW: i32 = 30;
    const PAD: i32 = 10;
    const GAP: i32 = 14;
    const DX: i32 = 420;
    const DW: i32 = 250;
    const DH: i32 = 56;
    const WIDTH: i32 = 680;
    const TOP: i32 = 26;
    let card_h = |c: &Ctn| HEAD + c.folders.len() as i32 * ROW + PAD;
    let mut tops: Vec<i32> = Vec::new();
    let mut y = TOP + 24;
    for c in ctns {
        tops.push(y);
        y += card_h(c) + GAP;
    }
    let zone_h = y - GAP + 16 - TOP;
    let row_y = |i: usize, k: usize| tops[i] + HEAD + k as i32 * ROW + ROW / 2;
    // Each volume as near as it can be to the folders it is behind, without overlapping.
    let mut dtops: Vec<i32> = Vec::new();
    let mut next = TOP;
    for d in disks {
        let want = d.users.iter().map(|(i, k)| row_y(*i, *k)).sum::<i32>()
            / d.users.len().max(1) as i32
            - DH / 2;
        let t = want.max(next);
        dtops.push(t);
        next = t + DH + 12;
    }
    let height = (TOP + zone_h).max(next - 12) + 10;
    let curve = |x1: i32, y1: i32, x2: i32, y2: i32| {
        let m = (x1 + x2) / 2;
        format!("M{x1} {y1} C{m} {y1} {m} {y2} {x2} {y2}")
    };
    let mut cables: Vec<(&'static str, String)> = Vec::new();
    for (d, t) in disks.iter().zip(&dtops) {
        let n = d.users.len() as i32;
        for (j, (i, k)) in d.users.iter().enumerate() {
            let class = if shared(d) {
                "shared"
            } else if ctns[*i].folders[*k].main {
                "main"
            } else {
                "data"
            };
            let to = t + DH / 2 + (j as i32 * 2 - (n - 1)) * 5;
            cables.push((class, curve(CX + CW, row_y(*i, *k), DX, to)));
        }
    }
    let zone = if ctns.len() > 1 {
        say(format!("Projet : {title}"), format!("Project: {title}"))
    } else {
        say(
            format!("Conteneur : {title}"),
            format!("Container: {title}"),
        )
    };
    let wide = html! {
        div.rs-scroll {
            div.vm style={"width:" (WIDTH) "px;height:" (height) "px"} {
                span.rs-col style={"left:" (ZONE_X) "px;top:0"} { "Dans les conteneurs" }
                span.rs-col style={"left:" (DX) "px;top:0"} { "Sur le serveur" }
                div.rs-zone style={"left:" (ZONE_X) "px;top:" (TOP) "px;width:" (ZONE_W) "px;height:" (zone_h) "px"} { span.zl { (zone) } }
                svg.rs-wires.vm-wires viewBox={"0 0 " (WIDTH) " " (height)} width=(WIDTH) height=(height) aria-hidden="true" {
                    @for (c, d) in &cables { path class={"c " (c)} d=(d) {} }
                }
                @for (i, c) in ctns.iter().enumerate() { (ctn_box(i, c, Some((CX, tops[i], CW)))) }
                @for (d, t) in disks.iter().zip(&dtops) { (disk_box(d, Some((DX, *t, DW)))) }
            }
        }
    };
    // ---- Narrow: each container with its folders, then the volumes ----
    let tall = html! {
        div.rs-zone {
            span.zl { (zone) }
            @for (i, c) in ctns.iter().enumerate() { (ctn_box(i, c, None)) }
        }
        span.rs-down.two { em.vm { "gardés dans" } }
        div.vm-disks { @for d in disks { (disk_box(d, None)) } }
    };

    let any_shared = disks.iter().any(shared);
    let mountable: Vec<&Ctn> = ctns.iter().filter(|c| c.manage).collect();
    html! {
        div.vmap-wrap data-dnd=(say("Poser ici".into(), "Drop here".into())) data-volume-sizes="/volumes/sizes" {
            @if manage {
                div.vm-kit {
                    div.vm-kith {
                        div {
                            b { (say("Glisse un volume sur un conteneur".into(), "Drag a volume onto a container".into())) }
                            p.muted { "pour le partager, glisse un volume du schéma sur un autre conteneur ; pour détacher un dossier, glisse-le vers « Retirer »" }
                        }
                        button.btn.sm type="button" data-dialog="vm-mount" { (icon_c("plus", "sm")) "Monter un volume" }
                    }
                    div.vm-row {
                        span.vm-lab { "Nouveau" }
                        span.vm-piece.vm-new data-piece="vol" data-win="vm-mount" data-node-field="container" data-value-field="volume" data-value="" data-hint="Nouveau volume : pose-le sur le conteneur qui en a besoin" {
                            span.grip aria-hidden="true" {} (icon_c("plus", "sm")) "Nouveau volume"
                        }
                    }
                    @let orphans: Vec<&Piece> = pieces.iter().filter(|p| p.from.is_none()).collect();
                    @if !orphans.is_empty() {
                        div.vm-row {
                            span.vm-lab { "Orphelins" }
                            @for p in &orphans {
                                span.vm-piece data-piece="vol" data-win="vm-mount" data-node-field="container" data-value-field="volume" data-value=(p.volume) data-hint=(say(format!("« {} » : les données d'un ancien projet, pose-les sur un conteneur", p.short), format!("« {} »: the data of a former project, drop it on a container", p.short))) {
                                    span.grip aria-hidden="true" {} (icon_c("disk", "sm")) span.mono { (p.short) }
                                }
                            }
                        }
                    }
                    @let others: Vec<&Piece> = pieces.iter().filter(|p| p.from.is_some()).collect();
                    @if !others.is_empty() {
                        div.vm-row {
                            span.vm-lab { "Autres projets" }
                            @for p in &others {
                                span.vm-piece data-piece="vol" data-win="vm-mount" data-node-field="container" data-value-field="volume" data-value=(p.volume) data-vm-path=[p.path.as_deref()] data-hint=(say(format!("« {} » de {} : il sera partagé avec ce projet", p.short, p.from.as_deref().unwrap_or("")), format!("« {} » of {}: it will be shared with this project", p.short, p.from.as_deref().unwrap_or("")))) {
                                    span.grip aria-hidden="true" {} (icon_c("disk", "sm")) span.mono { (p.short) } span.from { (p.from.as_deref().unwrap_or("")) }
                                }
                            }
                        }
                    }
                }
            }
            div.vm-wide { (wide) }
            div.vm-tall { (tall) }
            @if manage { div.dnd-bin hidden { (icon_c("x", "sm")) span {} } }
            div.rs-legend {
                span { i.main {} "fichiers du conteneur (toujours gardés)" }
                span { i.link {} "dossier gardé dans un volume" }
                @if any_shared { span { i.pub {} "volume partagé : les mêmes fichiers des deux côtés" } }
            }
            @if manage {
                div.dnd-bar hidden role="status" { span {} button.rm type="button" hidden { "Retirer" } button.no type="button" { "Annuler" } }
                // Detaching, one form per folder (sent by « Retirer », after its confirmation).
                @for (i, c) in ctns.iter().enumerate() {
                    @for (k, f) in c.folders.iter().enumerate().filter(|(_, f)| c.manage && !f.main) {
                        @let alone = disks.iter().find(|d| d.volume == f.volume).is_some_and(|d| d.users.len() == 1 && d.elsewhere.is_empty());
                        form id=(rm_id(i, k)) method="post" action="/volumes/unmount" hidden
                            data-confirm=(say(format!("Détacher {} de {} ?", f.path, c.name), format!("Detach {} from {}?", f.path, c.name)))
                            data-confirm-body=(if alone {
                                say(format!("Les fichiers restent dans le volume « {} » : il passe dans les orphelins, prêt à être remonté. {} redémarre (quelques secondes).", short(&f.volume), c.name), format!("The files stay in the volume « {} »: it goes to the orphans, ready to be mounted again. {} restarts (a few seconds).", short(&f.volume), c.name))
                            } else {
                                say(format!("Les fichiers restent dans le volume « {} », toujours monté ailleurs. {} redémarre (quelques secondes).", short(&f.volume), c.name), format!("The files stay in the volume « {} », still mounted elsewhere. {} restarts (a few seconds).", short(&f.volume), c.name))
                            })
                            data-tone="warn" data-confirm-ok="Détacher" {
                            (back_f)
                            input type="hidden" name="container" value=(c.p.name);
                            input type="hidden" name="path" value=(f.path);
                        }
                    }
                }
                dialog.fdlg #vm-mount {
                    form method="post" action="/volumes/mount" {
                        (back_f)
                        div.fdlg-h {
                            span.fdlg-ic { (icon("disk")) }
                            div { h2 { "Monter un volume" } p { "Son contenu apparaît dans le dossier choisi du conteneur, et survit quand le conteneur est recréé." } }
                        }
                        div.fdlg-b {
                            div.two {
                                label { span.muted { "Conteneur" }
                                    select name="container" required {
                                        @for c in &mountable { option value=(c.p.name) data-vm-suggest=[c.suggest.as_deref()] { (c.name) } }
                                    }
                                }
                                label { span.muted { "Volume" }
                                    select name="volume" {
                                        option value="" { "Nouveau volume (vide)" }
                                        @if !disks.is_empty() {
                                            optgroup label="Dans ce projet" { @for d in disks { option value=(d.volume) data-vm-path=[d.users.first().map(|(i, k)| ctns[*i].folders[*k].path.split(", ").next().unwrap_or("").to_string())] { (d.short) } } }
                                        }
                                        @let orphans: Vec<&Piece> = pieces.iter().filter(|p| p.from.is_none()).collect();
                                        @if !orphans.is_empty() { optgroup label="Orphelins" { @for p in &orphans { option value=(p.volume) { (p.short) } } } }
                                        @let others: Vec<&Piece> = pieces.iter().filter(|p| p.from.is_some()).collect();
                                        @if !others.is_empty() { optgroup label="Autres projets" { @for p in &others { option value=(p.volume) data-vm-path=[p.path.as_deref()] { (p.short) " (" (p.from.as_deref().unwrap_or("")) ")" } } } }
                                    }
                                }
                            }
                            label { span.muted { "Dossier dans le conteneur" }
                                input.mono-input name="path" required placeholder="/data" autocomplete="off" spellcheck="false" pattern="/.*";
                            }
                            p.help { "Le conteneur redémarre (quelques secondes). Un volume monté sur deux conteneurs : ils lisent et écrivent les mêmes fichiers." }
                        }
                        div.fdlg-ft {
                            span.cdlg-esc { "Échap pour fermer" }
                            button.btn.sm type="button" data-close { "Annuler" }
                            button.btn.sm.primary type="submit" { "Monter" }
                        }
                    }
                }
            }
        }
    }
}

/// The containers of the project `sel` (a project of several containers, or one alone).
pub(crate) fn members_of<'a>(ctx: &'a Ctx, sel: &str) -> Vec<&'a Project> {
    let mut v: Vec<&Project> = ctx.projects.iter().filter(|p| owner_of(p) == sel).collect();
    if let Some(s) = ctx.stacks.iter().find(|s| s.name == sel) {
        use super::stack::Role;
        let owned: Vec<Project> = v.iter().map(|p| (*p).clone()).collect();
        let entry = db::stack_entry(s, &owned).map(|e| e.name);
        v.sort_by_key(|p| Role::of(p, entry.as_deref()) as u8);
    }
    v
}

/// The whole section, for the project `sel`: what Docker says of its images, then the picture.
pub(crate) async fn section(ctx: &Ctx, sel: &str, vols: &[Vol], back: &str) -> Markup {
    let members = members_of(ctx, sel);
    if members.is_empty() {
        return html! {};
    }
    let everyone = db::list_projects(&ctx.st.db.lock().unwrap()).unwrap_or_default();
    let image_vols = futures_util::future::join_all(
        members
            .iter()
            .map(|p| docker::image_volumes(&ctx.st.docker, &p.image)),
    )
    .await;
    let (ctns, disks, pieces) = facts(ctx, &members, &everyone, vols, &image_vols);
    render(ctx, ctx.label(sel), &ctns, &disks, &pieces, back)
}

/// POST /volumes/mount: one more volume on a container (new when `volume` is empty).
pub async fn mount(
    State(st): State<AppState>,
    jar: CookieJar,
    axum::Form(f): axum::Form<HashMap<String, String>>,
) -> Result<axum::response::Redirect, Response> {
    let field = |k: &str| f.get(k).map(|s| s.trim()).unwrap_or("");
    let name = field("container").to_string();
    let who = crate::auth::require_project(&st, &jar, &name, crate::auth::Need::Manage)?;
    let back = back_of(&f, &name);
    let path = field("path").trim_end_matches('/');
    let volume = field("volume");
    let r = async {
        if path.is_empty() {
            return Err(
                "Choisis le dossier du conteneur où monter le volume (par ex. /data).".to_string(),
            );
        }
        let p = crate::ops::load(&st, &name)?;
        let entry = if volume.is_empty() {
            path.to_string()
        } else {
            format!("{volume}:{path}")
        };
        let text = format!("{}\n{entry}", crate::ops::volumes_text(&p));
        crate::ops::volumes_allowed(&st, &who, &name, &text)?;
        crate::ops::apply(&st, &name, crate::ops::Change::Volumes(text), &who.actor()).await?;
        let label = p.short_label().to_string();
        Ok(if volume.is_empty() {
            crate::lan::say(
                format!("Nouveau volume monté sur {path} de {label}, conteneur redémarré."),
                format!("New volume mounted on {path} of {label}, container restarted."),
            )
        } else {
            crate::lan::say(
                format!(
                    "« {} » monté sur {path} de {label}, conteneur redémarré.",
                    short(volume)
                ),
                format!(
                    "« {} » mounted on {path} of {label}, container restarted.",
                    short(volume)
                ),
            )
        })
    }
    .await;
    Ok(axum::response::Redirect::to(&match r {
        Ok(m) => crate::with_param(&back, "ok", &m),
        Err(e) => crate::with_param(&back, "err", &e),
    }))
}

/// POST /volumes/unmount: a folder of a container no longer kept in its volume (the volume
/// and its files stay).
pub async fn unmount(
    State(st): State<AppState>,
    jar: CookieJar,
    axum::Form(f): axum::Form<HashMap<String, String>>,
) -> Result<axum::response::Redirect, Response> {
    let field = |k: &str| f.get(k).map(|s| s.trim()).unwrap_or("");
    let name = field("container").to_string();
    let who = crate::auth::require_project(&st, &jar, &name, crate::auth::Need::Manage)?;
    let back = back_of(&f, &name);
    let path = field("path").to_string();
    let r = async {
        let mut p = crate::ops::load(&st, &name)?;
        let before = p.mounts.len();
        p.mounts.retain(|m| m.path != path);
        if p.mounts.len() == before {
            return Err(crate::lan::say(
                format!("{path} n'est pas monté sur ce conteneur."),
                format!("{path} isn't mounted on this container."),
            ));
        }
        let text = crate::ops::volumes_text(&p);
        crate::ops::apply(&st, &name, crate::ops::Change::Volumes(text), &who.actor()).await?;
        Ok(crate::lan::say(
            format!(
                "{path} détaché de {}, ses fichiers restent dans le volume.",
                p.short_label()
            ),
            format!(
                "{path} detached from {}, its files stay in the volume.",
                p.short_label()
            ),
        ))
    }
    .await;
    Ok(axum::response::Redirect::to(&match r {
        Ok(m) => crate::with_param(&back, "ok", &m),
        Err(e) => crate::with_param(&back, "err", &e),
    }))
}

fn back_of(f: &HashMap<String, String>, name: &str) -> String {
    f.get("back")
        // "/\\evil.example" is read as "//evil.example" by browsers.
        .filter(|b| b.starts_with('/') && !b.starts_with("//") && !b.contains('\\'))
        .cloned()
        .unwrap_or_else(|| format!("/projects/{name}/volumes"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compose::tests::{row, state};

    fn vol(name: &str) -> Vol {
        Vol {
            name: docker::volume_name(name),
            created: None,
        }
    }

    #[test]
    fn where_the_data_of_a_project_is_kept() {
        let st = state(":memory:");
        let m = |v: &str, path: &str| db::VolumeMount {
            volume: docker::volume_name(v),
            path: path.into(),
        };
        {
            let c = st.db.lock().unwrap();
            db::create_session(&c, "t", 3600, None, Some(1)).unwrap();
            db::save_stack(
                &c,
                &db::Stack {
                    name: "shop".into(),
                    ..Default::default()
                },
            )
            .unwrap();
            let mut front = row("shop-front");
            front.stack = Some("shop".into());
            front.mounts = vec![m("shop.uploads", "/usr/share/nginx/html/uploads")];
            front.ports = vec![db::PortMap {
                container: 80,
                host: 20001,
                tcp: false,
                udp: false,
                ..Default::default()
            }];
            let mut api = row("shop-api");
            api.stack = Some("shop".into());
            api.mounts = vec![
                m("shop.uploads", "/app/uploads"),
                m("shop.cache", "/app/cache"),
            ];
            let mut blog = row("blog");
            blog.mounts = vec![
                m("blog.media", "/var/www/media"),
                m("shop.uploads", "/srv/shop"),
            ];
            for p in [front, api, blog] {
                db::save_project(&c, &p).unwrap();
            }
        }
        let jar = CookieJar::new().add(axum_extra::extract::cookie::Cookie::new(
            crate::auth::COOKIE,
            "t",
        ));
        let ctx = super::super::ctx(&st, &jar).map_err(|_| "denied").unwrap();
        let everyone = db::list_projects(&st.db.lock().unwrap()).unwrap();
        let vols: Vec<Vol> = [
            "shop-front",
            "shop-api",
            "shop.uploads",
            "shop.cache",
            "blog",
            "blog.media",
            "old.data",
        ]
        .into_iter()
        .map(vol)
        .collect();
        let members = members_of(&ctx, "shop");
        let (ctns, disks, pieces) = facts(
            &ctx,
            &members,
            &everyone,
            &vols,
            &[vec!["/data".into()], vec![]],
        );
        // Each container with its own files first (they don't come off), then its folders.
        assert_eq!(
            ctns.iter()
                .map(|c| c
                    .folders
                    .iter()
                    .map(|f| (f.path.as_str(), f.main))
                    .collect::<Vec<_>>())
                .collect::<Vec<_>>(),
            vec![
                vec![
                    ("/workspace", true),
                    ("/usr/share/nginx/html/uploads", false)
                ],
                vec![
                    ("/workspace", true),
                    ("/app/uploads", false),
                    ("/app/cache", false)
                ],
            ]
        );
        assert_eq!(
            ctns[0].suggest.as_deref(),
            Some("/data"),
            "the folder its image declares"
        );
        // One box per volume: the uploads behind two folders, and used by Blog too.
        let up = disks.iter().find(|d| d.short == "shop.uploads").unwrap();
        assert_eq!(
            (up.users.clone(), up.elsewhere.clone()),
            (vec![(0, 1), (1, 1)], vec!["blog".to_string()])
        );
        assert_eq!(disks.len(), 4);
        // To drag in: the orphan first (admin), then the other projects' volumes, never its own.
        assert_eq!(
            pieces
                .iter()
                .map(|p| (p.short.as_str(), p.from.as_deref()))
                .collect::<Vec<_>>(),
            vec![
                ("old.data", None),
                ("blog", Some("blog")),
                ("blog.media", Some("blog"))
            ]
        );
        assert_eq!(pieces[2].path.as_deref(), Some("/var/www/media"));
        // Drawn wide and narrow, with the pieces, a form per folder that comes off, and the window.
        let html =
            render(&ctx, "Shop", &ctns, &disks, &pieces, "/stacks/shop/volumes").into_string();
        assert!(html.contains("vm-wide") && html.contains("vm-tall") && html.contains("data-dnd"));
        assert_eq!(
            html.matches(r#"action="/volumes/unmount""#).count(),
            3,
            "three folders that come off, none of /workspace"
        );
        assert!(
            html.contains(r#"id="vm-mount""#)
                && html.contains(r#"data-value="devhub-vol-old.data""#)
        );
        assert!(
            html.contains(r#"data-has="vol:devhub-vol-shop-front vol:devhub-vol-shop.uploads""#),
            "a volume already there is refused"
        );
        assert_eq!(
            html.matches(r#"class="c shared""#).count(),
            2,
            "the shared volume's two cables"
        );
    }
}
