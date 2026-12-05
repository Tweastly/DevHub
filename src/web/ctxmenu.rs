//! Right-click menu of a project or a container (a long press on a phone opens it as a
//! sheet at the bottom of the screen). Each card carries `data-ctx="<key>"` and, next to
//! it, a `<template id="ctx-<key>">` with the menu; app.js opens it. The actions are the
//! same forms and links as the rest of the panel. app.js keeps the items that fit the live
//! state of the containers named in `data-of` (`data-when`: "run" when one is running,
//! "stop" when one is stopped), so a menu stays right after a start or a stop.
//!
//! Short menu with submenus (the variant Mathéo chose): open, address, start / restart /
//! stop, then « Aller à » (the tabs), « Copier », the pin (projects only) or the icon
//! (containers only), and « Supprimer… » for an administrator.

use super::projects::Row;
use super::stack::{self, Role};
use super::*;

fn sep() -> Markup {
    html! { div.ctx-sep {} }
}

fn back_field(back: &str) -> Markup {
    html! { input type="hidden" name="back" value=(back); }
}

fn link(ic: &str, label: &str, href: &str) -> Markup {
    html! { a.pmi role="menuitem" href=(href) { (icon_c(ic, "sm")) span { (label) } } }
}

/// A link to an address of the project, in a new tab, while something runs.
fn site(label: &str, url: Option<&str>) -> Markup {
    html! {
        @if let Some(u) = url {
            a.pmi role="menuitem" href=(u) target="_blank" rel="noopener" data-when="run" { (icon_c("external", "sm")) span { (label) } }
        }
    }
}

/// A POST action of the panel. `when`: "run" or "stop" (see the module).
fn action(url: &str, back: &str, ic: &str, label: &str, when: &str) -> Markup {
    html! {
        form.inline method="post" action=(url) data-when=(when) {
            (back_field(back))
            button.pmi role="menuitem" { (icon_c(ic, "sm")) span { (label) } }
        }
    }
}

/// A submenu: opens beside the menu on a computer, unfolds in place in the sheet.
fn sub(ic: &str, label: &str, body: Markup) -> Markup {
    html! {
        div.ctx-has {
            button.pmi type="button" role="menuitem" aria-haspopup="menu" aria-expanded="false" {
                (icon_c(ic, "sm")) span { (label) } span.ctx-chev { (icon_c("chevron-right", "sm")) }
            }
            div.ctx-sub.pmenu role="menu" aria-label=(label) { (body) }
        }
    }
}

fn copy(label: &str, value: &str) -> Markup {
    html! { button.pmi type="button" role="menuitem" data-copy=(value) title=(value) { (icon_c("copy", "sm")) span { (label) } } }
}

/// The tabs of a project's or a container's page, under `base`.
fn tabs(base: &str, settings: bool) -> Markup {
    html! {
        (link("box", "Aperçu", base))
        (link("network", "Réseau", &format!("{base}/network")))
        (link("folder", "Fichiers", &format!("{base}/files")))
        (link("disk", "Volumes", &format!("{base}/volumes")))
        (link("terminal", "Terminal", &format!("{base}/terminal")))
        (link("list", "Journaux", &format!("{base}/logs")))
        @if settings { (link("sliders", "Paramètres", &format!("{base}/settings"))) }
    }
}

/// What the sheet shows at its top (a computer's menu opens on the card, it needs none).
fn head(badge: Markup, title: &str, sub: &str) -> Markup {
    html! { div.ctx-hd { (badge) div { b { (title) } small { (sub) } } } }
}

fn wrap(key: &str, rows: &[&Row], body: Markup) -> Markup {
    let names: Vec<&str> = rows.iter().map(|r| r.p.name.as_str()).collect();
    let states: Vec<&str> = rows.iter().map(|r| r.s.state.as_str()).collect();
    html! { template id={"ctx-" (key)} data-of=(names.join(" ")) data-st=(states.join(" ")) { (body) } }
}

/// « Supprimer… »: the same form as the danger zone of the settings, the name typed in
/// DevHub's dialog; the volumes are kept.
fn delete(url: &str, back: &str, name: &str, body: &str) -> Markup {
    html! {
        form.inline method="post" action=(url) data-confirm={"Supprimer définitivement " (name) " ?"} data-confirm-body=(body) data-tone="danger" data-confirm-ok="Supprimer le projet" data-confirm-type=(name) {
            (back_field(back))
            input type="hidden" name="confirm" value=(name);
            input type="hidden" name="keep_data" value="1";
            button.pmi.danger role="menuitem" { (icon_c("trash", "sm")) span { "Supprimer…" } }
        }
    }
}

pub fn key_solo(name: &str) -> String {
    format!("p-{name}")
}
pub fn key_stack(name: &str) -> String {
    format!("s-{name}")
}
pub fn key_container(name: &str) -> String {
    format!("c-{name}")
}

/// A project of one container (its card on the dashboard and the projects page).
pub fn solo(ctx: &Ctx, r: &Row, site_url: Option<&str>, back: &str) -> Markup {
    let p = &r.p;
    let n = &p.name;
    let base = format!("/projects/{n}");
    let manage = ctx.profile.manages(n);
    let mcp = format!("{}/mcp/{}", ctx.st.cfg.origin, p.mcp_token);
    wrap(
        &key_solo(n),
        &[r],
        html! {
            (head(ctx.avatar(n, "", p.is_game().then_some("cube")), p.label(), "Projet"))
            (link("arrow-right", "Ouvrir le projet", &base))
            (site("Ouvrir le site", site_url))
            @if manage {
                (sep())
                (action(&format!("{base}/start"), back, "play", "Démarrer", "stop"))
                (action(&format!("{base}/restart"), back, "restart", "Redémarrer", "run"))
                form.inline method="post" action={(base) "/stop"} data-when="run" data-confirm={"Arrêter " (n) " ?"} data-confirm-body="Le conteneur s'arrête, ses fichiers restent. Ses adresses affichent « Projet arrêté » jusqu'au redémarrage." data-tone="neutral" data-confirm-ok="Arrêter" {
                    (back_field(back))
                    button.pmi.stop role="menuitem" { (icon_c("stop", "sm")) span { "Arrêter" } }
                }
            }
            (sep())
            (sub("layers", "Aller à", tabs(&base, manage)))
            (sub("copy", "Copier", html! {
                @if let Some(u) = site_url { (copy("L'adresse du site", u)) }
                (copy("L'identifiant", n))
                @if manage { (copy("L'URL MCP", &mcp)) }
            }))
            @if manage {
                form.inline method="post" action={(base) (if p.pinned { "/unpin" } else { "/pin" })} {
                    (back_field(back))
                    button.pmi role="menuitem" { (icon_c("pin", "sm")) span { @if p.pinned { "Retirer de la barre" } @else { "Épingler dans la barre" } } }
                }
            }
            @if ctx.profile.admin {
                (sep())
                (delete(&format!("{base}/delete"), back, n, "Le conteneur, son réseau, ses adresses et son URL MCP disparaissent. Ses volumes de données sont gardés."))
            }
        },
    )
}

/// A project of several containers (its card on the dashboard and the projects page).
pub fn stack(ctx: &Ctx, s: &db::Stack, rows: &[Row], url: Option<&str>, back: &str) -> Markup {
    let n = &s.name;
    let base = format!("/stacks/{n}");
    let manage = ctx.profile.manages(n);
    let all: Vec<&Row> = rows.iter().collect();
    wrap(
        &key_stack(n),
        &all,
        html! {
            (head(ctx.avatar(n, "", None), s.label(), &format!("Projet · {}", stack::n_containers(rows.len()))))
            (link("arrow-right", "Ouvrir le projet", &base))
            (site("Ouvrir le site", url))
            @if manage && !rows.is_empty() {
                (sep())
                (action(&format!("{base}/start"), back, "play", "Tout démarrer", "stop"))
                (action(&format!("{base}/restart"), back, "restart", "Tout redémarrer", "run"))
                form.inline method="post" action={(base) "/stop"} data-when="run" data-confirm={"Arrêter tous les conteneurs de " (n) " ?"} data-confirm-body="Ils s'arrêtent tous, leurs fichiers restent. Les adresses du projet affichent « Projet arrêté » jusqu'au redémarrage." data-tone="neutral" data-confirm-ok="Tout arrêter" {
                    (back_field(back))
                    button.pmi.stop role="menuitem" { (icon_c("stop", "sm")) span { "Tout arrêter" } }
                }
            }
            (sep())
            (sub("layers", "Aller à", tabs(&base, manage)))
            (sub("copy", "Copier", html! {
                @if let Some(u) = url { (copy("L'adresse du site", u)) }
                (copy("L'identifiant", n))
            }))
            @if manage {
                form.inline method="post" action={(base) (if s.pinned { "/unpin" } else { "/pin" })} {
                    (back_field(back))
                    button.pmi role="menuitem" { (icon_c("pin", "sm")) span { @if s.pinned { "Retirer de la barre" } @else { "Épingler dans la barre" } } }
                }
            }
            @if ctx.profile.admin {
                (sep())
                (delete(&format!("{base}/delete"), back, n, "Tous ses conteneurs, leurs réseaux, leurs adresses et leurs URL MCP disparaissent. Leurs volumes de données sont gardés."))
            }
        },
    )
}

/// A container of a project of several (its card on the project's page, its line on the
/// project's card). Not pinned: only projects are.
pub fn container(ctx: &Ctx, r: &Row, role: Role, url: Option<&str>, back: &str) -> Markup {
    let p = &r.p;
    let n = &p.name;
    let base = format!("/projects/{n}");
    let manage = ctx.profile.manages(n);
    let current = stack::container_icon(ctx, p, role);
    let chosen = ctx.icons.contains_key(n);
    let short = p.short_name();
    let net = stack::net_port(p)
        .map(|port| format!("{short}:{port}"))
        .unwrap_or_else(|| short.to_string());
    wrap(
        &key_container(n),
        &[r],
        html! {
            (head(html! { span.cic { (icon(current)) } }, p.short_label(), &format!("Conteneur · {}", role.label())))
            (link("arrow-right", "Ouvrir le conteneur", &base))
            (site("Ouvrir l'adresse", url))
            @if manage {
                (sep())
                (action(&format!("{base}/start"), back, "play", "Démarrer", "stop"))
                (action(&format!("{base}/restart"), back, "restart", "Redémarrer", "run"))
                form.inline method="post" action={(base) "/stop"} data-when="run" data-confirm={"Arrêter " (n) " ?"} data-confirm-body="Le conteneur s'arrête, ses fichiers restent. Ses adresses affichent « Projet arrêté » jusqu'au redémarrage." data-tone="neutral" data-confirm-ok="Arrêter" {
                    (back_field(back))
                    button.pmi.stop role="menuitem" { (icon_c("stop", "sm")) span { "Arrêter" } }
                }
            }
            (sep())
            (sub("layers", "Aller à", tabs(&base, manage)))
            (sub("copy", "Copier", html! {
                (copy("Le nom sur le réseau", &net))
                @if let Some(u) = url { (copy("L'adresse", u)) }
                (copy("Le nom du conteneur Docker", &crate::docker::container_name(n)))
            }))
            @if manage {
                div.ctx-has {
                    button.pmi type="button" role="menuitem" aria-haspopup="menu" aria-expanded="false" {
                        (icon_c(current, "sm")) span { "Changer l'icône" } span.ctx-chev { (icon_c("chevron-right", "sm")) }
                    }
                    form.ctx-sub.pmenu.icon-menu method="post" action={(base) "/icon"} role="menu" aria-label="Changer l'icône" {
                        (back_field(back))
                        // Filled when the menu opens (app.js), from the page's `icon_grid`.
                        div.icon-grid role="group" aria-label="Icônes" data-icon-grid=(current) {}
                        button.pmi type="submit" name="icon" value="" disabled[!chosen] {
                            (icon_c("refresh", "sm")) "Selon le rôle (" (role.label()) ")"
                        }
                    }
                }
            }
        },
    )
}

/// The icons a container can wear, once per page: the menu of each container shows them
/// (app.js copies them in when it opens, the current one marked). Drawn in every menu,
/// they made a third of the dashboard's weight.
pub fn icon_grid() -> Markup {
    html! {
        template #icon-grid {
            @for (k, label) in stack::CONTAINER_ICONS {
                button type="submit" name="icon" value=(k) title=(label) aria-label=(label) aria-pressed="false" { (icon(k)) }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_sends_the_typed_name_and_keeps_the_volumes() {
        let h = delete("/projects/blog/delete", "/", "blog", "…").into_string();
        assert!(h.contains(r#"name="confirm" value="blog""#));
        assert!(h.contains(r#"name="keep_data" value="1""#));
        assert!(h.contains(r#"data-confirm-type="blog""#));
        assert!(h.contains(r#"name="back" value="/""#));
    }

    #[test]
    fn items_say_when_they_fit() {
        assert!(
            action("/projects/blog/start", "/", "play", "Démarrer", "stop")
                .into_string()
                .contains(r#"data-when="stop""#)
        );
        assert!(site("Ouvrir le site", None).into_string().is_empty());
        let s = site("Ouvrir le site", Some("https://blog.example.com")).into_string();
        assert!(s.contains(r#"data-when="run""#) && s.contains(r#"target="_blank""#));
    }

    #[test]
    fn the_icons_are_drawn_once_per_page() {
        let g = icon_grid().into_string();
        assert!(g.starts_with(r#"<template id="icon-grid">"#));
        for (k, label) in stack::CONTAINER_ICONS {
            assert!(
                g.contains(&format!(r#"value="{k}" title="{label}""#)),
                "{k}"
            );
        }
    }

    #[test]
    fn submenus_are_menus() {
        let h = sub("copy", "Copier", copy("L'identifiant", "blog")).into_string();
        assert!(
            h.contains(r#"aria-haspopup="menu""#)
                && h.contains(r#"class="ctx-sub pmenu" role="menu""#)
        );
        assert!(h.contains(r#"data-copy="blog""#));
    }
}
