//! Canal entre instances (ENF-SEC-009, 09 §2 point 10) : le plugin
//! d'instance unique de Tauri transmet à la première instance les
//! arguments et le dossier courant de la seconde. Seul le message
//! « premier plan » est accepté : arguments et dossier sont **ignorés** et
//! leur présence est journalisée en `WARN` (leur nombre seulement : un
//! argument peut être un chemin personnel, ENF-PRIV-005).

/// Arguments transmis par une seconde instance, hors le nom du programme.
#[must_use]
pub fn ignored_arguments(argv: &[String]) -> usize {
    argv.len().saturating_sub(1)
}

/// Traite le message d'une seconde instance : journal, puis mise au
/// premier plan par `focus`. Un échec de `focus` est journalisé en `WARN`
/// et rendu.
///
/// # Errors
/// Texte de l'échec de la mise au premier plan.
pub fn on_second_instance(
    argv: &[String],
    focus: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let ignored = ignored_arguments(argv);
    if ignored > 0 {
        tracing::warn!(
            ignored_args = ignored,
            "seconde instance : arguments ignorés (seul le premier plan est accepté)"
        );
    }
    tracing::info!("seconde instance : fenêtre principale mise au premier plan");
    focus().inspect_err(|e| {
        tracing::warn!(detail = %e, "seconde instance : mise au premier plan impossible");
    })
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use collabview_testkit::logs::LogCapture;
    use tracing::Level;

    use super::*;

    fn argv(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn enf_sec_009_arguments_of_second_instance_are_ignored_and_logged_as_warn() {
        let (logs, _g) = LogCapture::install();
        let focused = Cell::new(false);
        on_second_instance(
            &argv(&[
                "collabview-app.exe",
                "--config-dir",
                "C:\\Users\\quelqu'un\\piège",
                "login",
            ]),
            || {
                focused.set(true);
                Ok(())
            },
        )
        .unwrap();
        assert!(focused.get(), "première instance au premier plan");
        let entries = logs.entries();
        let warn = entries
            .iter()
            .find(|e| e.level == Level::WARN)
            .expect("WARN attendu");
        assert_eq!(warn.field("ignored_args"), Some("3"));
        // Aucun argument recopié (chemin personnel possible).
        for e in &entries {
            assert!(!e.as_text().contains("piège"), "{}", e.as_text());
            assert!(!e.as_text().contains("--config-dir"), "{}", e.as_text());
        }
    }

    #[test]
    fn enf_sec_009_plain_second_launch_only_focuses() {
        let (logs, _g) = LogCapture::install();
        on_second_instance(&argv(&["collabview-app.exe"]), || Ok(())).unwrap();
        assert!(logs.entries().iter().all(|e| e.level != Level::WARN));
        let e = on_second_instance(&argv(&["x"]), || Err("fenêtre absente".to_owned()));
        assert_eq!(e.unwrap_err(), "fenêtre absente");
    }
}
