//! Horloge réelle (port `Clock`), dossiers privés (ENF-SEC-005) et verrou
//! d'instance (ENF-CNC-006, partie « même dossier, deux détenteurs »).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use collabview_core::ports::Clock;
use collabview_engine::clock::SystemClock;
use collabview_engine::fs::create_private_dir_all;
use collabview_engine::instance::{self, InstanceLockError};

#[test]
fn system_clock_is_monotonic_and_close_to_wall_time() {
    let clock = SystemClock::new();
    let a = clock.monotonic();
    std::thread::sleep(Duration::from_millis(20));
    let b = clock.monotonic();
    assert!(b.since_origin() >= a.since_origin() + Duration::from_millis(20));
    let delta = (clock.now() - time::UtcDateTime::now()).abs();
    assert!(delta < time::Duration::seconds(2), "{delta}");
}

#[test]
fn enf_sec_005_private_dirs_are_user_only() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("donnees").join("logs");
    create_private_dir_all(&dir).unwrap();
    assert!(dir.is_dir());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        for d in [dir.parent().unwrap(), dir.as_path()] {
            let mode = std::fs::metadata(d).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "{}", d.display());
        }
    }
    #[cfg(windows)]
    {
        // SID des ACE lus par PowerShell (indépendant de la langue) : ni
        // Everyone (S-1-1-0) ni Users (S-1-5-32-545).
        let script = "(Get-Acl -LiteralPath $env:CV_DIR).Access | ForEach-Object { \
             $_.IdentityReference.Translate([System.Security.Principal.SecurityIdentifier]).Value }";
        let out = std::process::Command::new("powershell")
            // Voir crates/engine/src/fs.rs : jamais le PSModulePath hérité.
            .env_remove("PSModulePath")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .env("CV_DIR", &dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let sids = String::from_utf8_lossy(&out.stdout).to_string();
        assert!(!sids.trim().is_empty(), "aucune ACE lue");
        for forbidden in ["S-1-1-0", "S-1-5-32-545"] {
            assert!(
                !sids.lines().any(|l| l.trim() == forbidden),
                "ACE {forbidden} présente : {sids}"
            );
        }
    }
}

/// SID des ACE d'un dossier (PowerShell, indépendant de la langue).
#[cfg(windows)]
fn ace_sids(dir: &std::path::Path) -> Vec<String> {
    let script = "(Get-Acl -LiteralPath $env:CV_DIR).Access | ForEach-Object {          $_.IdentityReference.Translate([System.Security.Principal.SecurityIdentifier]).Value }";
    let out = std::process::Command::new("powershell")
        // Voir crates/engine/src/fs.rs : jamais le PSModulePath hérité.
        .env_remove("PSModulePath")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("CV_DIR", dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.trim().to_owned())
        .filter(|l| !l.is_empty())
        .collect()
}

/// ENF-SEC-005 : un dossier de données choisi hors du profil (`--data-dir`)
/// hérite d'une ACL ouverte ; simulé ici par une ACE explicite pour
/// Everyone et Users. Après `create_private_dir_all`, seul l'utilisateur
/// courant a accès.
#[cfg(windows)]
#[test]
fn enf_sec_005_open_acl_on_existing_data_dir_is_restricted_to_the_user() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("ouvert");
    std::fs::create_dir(&dir).unwrap();
    let st = std::process::Command::new("icacls")
        .arg(&dir)
        .args([
            "/grant",
            "*S-1-1-0:(OI)(CI)R",
            "/grant",
            "*S-1-5-32-545:(OI)(CI)M",
        ])
        .output()
        .unwrap();
    assert!(
        st.status.success(),
        "{}",
        String::from_utf8_lossy(&st.stderr)
    );
    let before = ace_sids(&dir);
    assert!(
        before.iter().any(|s| s == "S-1-1-0"),
        "préparation : {before:?}"
    );

    create_private_dir_all(&dir).unwrap();

    let after = ace_sids(&dir);
    let me = std::process::Command::new("whoami")
        .args(["/user", "/fo", "csv", "/nh"])
        .output()
        .unwrap();
    let me = String::from_utf8_lossy(&me.stdout);
    let sid = me
        .trim()
        .rsplit(',')
        .next()
        .unwrap()
        .trim_matches('"')
        .to_owned();
    assert!(sid.starts_with("S-1-"), "{me}");
    // ACL d'un profil par défaut : utilisateur, SYSTEM, Administrateurs.
    let allowed = [sid.as_str(), "S-1-5-18", "S-1-5-32-544"];
    assert!(after.contains(&sid), "utilisateur absent : {after:?}");
    assert!(
        after.iter().all(|s| allowed.contains(&s.as_str())),
        "ACE restantes : {after:?}"
    );
    // Un fichier créé ensuite hérite de la restriction.
    let f = dir.join("f.txt");
    std::fs::write(&f, "x").unwrap();
    let inherited = ace_sids(&f);
    assert!(
        inherited.iter().all(|s| allowed.contains(&s.as_str())),
        "{inherited:?}"
    );
}

#[test]
fn enf_cnc_006_second_holder_gets_app_running() {
    let tmp = tempfile::tempdir().unwrap();
    let first = instance::acquire(tmp.path()).unwrap();
    let second = instance::acquire(tmp.path()).unwrap_err();
    assert!(
        matches!(second, InstanceLockError::AppRunning(_)),
        "{second}"
    );
    assert_eq!(second.code(), "APP_RUNNING");
    assert!(second.to_string().starts_with("APP_RUNNING"));
    drop(first);
    // Libéré à la libération : un nouveau détenteur l'obtient.
    let third = instance::acquire(tmp.path()).unwrap();
    assert!(third.path().ends_with(instance::LOCK_FILE));
}
