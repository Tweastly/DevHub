//! Projects of several containers (`db::Stack`): the forms' actions. Grouping containers
//! (« Regrouper »), all of them at once (start, stop, restart), ceilings, entry container,
//! taking the project apart or deleting it.

use super::*;
use crate::{auth, stacks, with_param};
use axum::extract::{Form, Path, State};
use axum::response::Redirect;

/// Where to go back after a form: a page of DevHub (never another site).
fn back(form: &HashMap<String, String>, default: &str) -> String {
    form.get("back")
        .filter(|b| b.starts_with('/') && !b.starts_with("//"))
        .cloned()
        .unwrap_or_else(|| default.to_string())
}

/// POST /stacks: makes a project of several containers from existing ones (`name`, and a
/// `names` field per container). Administrators: it is a new project.
pub async fn create(
    State(st): State<AppState>,
    jar: CookieJar,
    Form(form): Form<Vec<(String, String)>>,
) -> Result<Redirect, Response> {
    let who = auth::require_admin(&st, &jar)?;
    let get = |k: &str| {
        form.iter()
            .find(|(a, _)| a == k)
            .map(|(_, v)| v.trim().to_string())
            .unwrap_or_default()
    };
    let fields: HashMap<String, String> = form.iter().cloned().collect();
    let back = back(&fields, "/projects");
    let names: Vec<String> = form
        .iter()
        .filter(|(k, _)| k == "names")
        .map(|(_, v)| v.clone())
        .collect();
    match stacks::regroup(&st, &get("name"), &names, &who.actor()).await {
        Ok(s) => Ok(Redirect::to(&with_param(
            &stack_page(&back, &s.name),
            "ok",
            &format!(
                "Projet {} créé : {} conteneurs regroupés.",
                s.label(),
                names.len()
            ),
        ))),
        Err(e) => Ok(Redirect::to(&with_param(&back, "err", &e))),
    }
}

/// After the project is made: its page if the form came from one (`back` = "/stacks/new…"),
/// else where it came from.
fn stack_page(back: &str, name: &str) -> String {
    if back.starts_with("/stacks") {
        format!("/stacks/{name}")
    } else {
        back.to_string()
    }
}

/// POST /stacks/{name}/{action}.
pub async fn action(
    State(st): State<AppState>,
    jar: CookieJar,
    Path((name, action)): Path<(String, String)>,
    Form(form): Form<HashMap<String, String>>,
) -> Result<Redirect, Response> {
    // Taking the project apart or deleting it: administrators. The rest: "manage".
    let who = if matches!(action.as_str(), "ungroup" | "delete") {
        auth::require_project(&st, &jar, &name, auth::Need::See)?;
        auth::require_admin(&st, &jar)?
    } else {
        auth::require_project(&st, &jar, &name, auth::Need::Manage)?
    };
    let back = back(&form, &format!("/stacks/{name}"));
    let field = |k: &str| {
        form.get(k)
            .map(String::as_str)
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let actor = who.actor();
    let res: Result<String, String> = match action.as_str() {
        "start" => stacks::action(&st, &name, stacks::Action::Start, &actor)
            .await
            .map(|_| format!("{name} démarré.")),
        "stop" => stacks::action(&st, &name, stacks::Action::Stop, &actor)
            .await
            .map(|_| format!("{name} arrêté.")),
        "restart" => stacks::action(&st, &name, stacks::Action::Restart, &actor)
            .await
            .map(|_| format!("{name} redémarré.")),
        // The name and the description have a form each: only what the form holds changes.
        "describe" => match form.get("title") {
            Some(t) => stacks::set_title(&st, &name, t),
            None => Ok(()),
        }
        .and_then(|_| match form.get("description") {
            Some(d) => stacks::describe(&st, &name, d),
            None => Ok(()),
        })
        .map(
            |_| match (form.contains_key("title"), form.contains_key("description")) {
                (true, false) => "Nom enregistré.".to_string(),
                (false, true) => "Description enregistrée.".to_string(),
                _ => "Nom et description enregistrés.".to_string(),
            },
        ),
        "pin" => stacks::set_pinned(&st, &name, true).map(|_| format!("{name} épinglé.")),
        "unpin" => {
            stacks::set_pinned(&st, &name, false).map(|_| format!("{name} retiré des épinglés."))
        }
        "entry" => {
            let e = field("entry");
            stacks::set_entry(
                &st,
                &name,
                Some(e.as_str()).filter(|e| !e.is_empty()),
                &actor,
            )
            .map(|_| "Conteneur d'entrée enregistré.".to_string())
        }
        "resources" => {
            let mem = crate::opt_num(&field("memory_mb"));
            let cpus = crate::opt_num(&field("cpus").replace(',', "."));
            match (mem, cpus) {
                (Ok(m), Ok(c)) => stacks::set_caps(&st, &name, m, c, &actor)
                    .map(|_| "Plafond du projet enregistré.".to_string()),
                (Err(e), _) | (_, Err(e)) => Err(e),
            }
        }
        "color" => {
            let hue = field("hue")
                .parse::<i64>()
                .or_else(|_| field("preset").parse::<i64>())
                .map_err(|_| "teinte invalide".to_string());
            hue.and_then(|h| stacks::set_color(&st, &name, h))
                .map(|_| "Couleur enregistrée.".to_string())
        }
        "autostart" => {
            let on = field("on") == "1";
            stacks::set_autostart(&st, &name, on, &actor)
                .await
                .map(|_| {
                    if on {
                        "Démarrage automatique activé pour tout le projet.".to_string()
                    } else {
                        "Démarrage automatique désactivé pour tout le projet.".to_string()
                    }
                })
        }
        "public" => {
            let on = field("on") == "1";
            stacks::set_public(&st, &name, on, &actor).await.map(|_| {
                if on {
                    "Le projet est public.".to_string()
                } else {
                    "Le projet est privé.".to_string()
                }
            })
        }
        "limits" => {
            // One RAM and one CPU field per container: "mem:<container>", "cpu:<container>".
            let members = stacks::load(&st, &name).map(|(_, m)| m).unwrap_or_default();
            let mut wanted = Vec::new();
            let mut bad = None;
            for m in &members {
                let (Some(mem), Some(cpu)) = (
                    form.get(&format!("mem:{}", m.name)),
                    form.get(&format!("cpu:{}", m.name)),
                ) else {
                    continue;
                };
                match (
                    crate::opt_num(mem.trim()),
                    crate::opt_num(&cpu.trim().replace(',', ".")),
                ) {
                    (Ok(a), Ok(b)) => wanted.push((m.name.clone(), a, b)),
                    (Err(e), _) | (_, Err(e)) => bad = Some(format!("{} : {e}", m.short_label())),
                }
            }
            match bad {
                Some(e) => Err(e),
                None => stacks::set_limits(&st, &name, wanted, field("raise") == "1", &actor)
                    .await
                    .map(|(n, raised)| match (n, raised) {
                        (0, _) => "Rien n'a changé.".to_string(),
                        (_, Some(caps)) => format!(
                            "Limites enregistrées, appliquées sans redémarrage. Plafond du projet relevé à {}.",
                            super::stack_add::caps_text(caps)
                        ),
                        _ => "Limites enregistrées, appliquées sans redémarrage.".to_string(),
                    }),
            }
        }
        "env" | "env-set" | "env-remove" => {
            let current = stacks::load(&st, &name)
                .map(|(s, _)| s.env)
                .unwrap_or_default();
            let env = match action.as_str() {
                "env" => Ok(crate::ops::parse_env(
                    form.get("env").map(String::as_str).unwrap_or(""),
                )),
                _ => {
                    let key = field("key");
                    if !crate::ops::valid_env_key(&key) {
                        Err("Nom de variable invalide : lettres, chiffres et _ (sans commencer par un chiffre).".to_string())
                    } else {
                        let mut env = current;
                        if action == "env-set" {
                            env.insert(key, form.get("value").cloned().unwrap_or_default());
                        } else {
                            env.remove(&key);
                        }
                        Ok(env)
                    }
                }
            };
            match env {
                Ok(env) => stacks::set_env(&st, &name, env, &actor)
                    .await
                    .map(|_| "Variables du projet enregistrées, conteneurs recréés.".to_string()),
                Err(e) => Err(e),
            }
        }
        "route-add" => stacks::add_route(
            &st,
            &name,
            &field("path"),
            &field("container"),
            field("port").parse().ok(),
            field("strip") != "0",
            &actor,
        )
        .map(|r| format!("{} ajouté.", r.path)),
        "route-remove" => stacks::remove_route(&st, &name, &field("path"), &actor)
            .map(|_| "Chemin retiré.".to_string()),
        "ungroup" => stacks::ungroup(&st, &name, &actor)
            .await
            .map(|_| format!("{name} séparé : chaque conteneur est un projet à part.")),
        "delete" => {
            if field("confirm") != name {
                Err(format!(
                    "Tape exactement « {name} » pour confirmer la suppression."
                ))
            } else {
                stacks::delete(&st, &name, form.contains_key("keep_data"), &actor)
                    .await
                    .map(|_| format!("{name} supprimé."))
            }
        }
        _ => return Err((axum::http::StatusCode::BAD_REQUEST, "action inconnue").into_response()),
    };
    // The project is gone: its page too.
    let back = if matches!(action.as_str(), "ungroup" | "delete") && res.is_ok() {
        "/projects".to_string()
    } else {
        back
    };
    Ok(Redirect::to(&match res {
        Ok(msg) => with_param(&back, "ok", &msg),
        Err(e) => with_param(&back, "err", &e),
    }))
}
