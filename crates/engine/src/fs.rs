//! Dossiers privés (ENF-SEC-005) : dossier de données et journaux créés
//! avec des droits réservés à l'utilisateur.
//!
//! - Linux et macOS : mode `0700` sur chaque dossier créé, et sur le
//!   dossier final même s'il existait déjà.
//! - Windows : l'ACL par défaut du profil de l'utilisateur est gardée telle
//!   quelle (ENF-SEC-005). Si le dossier final donne un accès à un groupe
//!   large (cas d'un `--data-dir` hors du profil, qui hérite par exemple de
//!   `C:\` l'ACE « Utilisateurs »), son ACL est remplacée par une ACL
//!   protégée (sans héritage) qui ne donne accès qu'à l'utilisateur courant,
//!   héritée par tout ce qui est créé dedans. Lecture et écriture de l'ACL
//!   par PowerShell (`Get-Acl`, `SetAccessControl`) : `unsafe` est interdit
//!   dans les crates du dépôt (ENF-QUA-005), et l'API Windows des ACL ne
//!   s'appelle pas sans lui. Échec de PowerShell : erreur explicite, jamais
//!   ignorée.

use std::io;
use std::path::Path;

/// Crée `path` et ses parents manquants avec des droits réservés à
/// l'utilisateur (voir le module).
///
/// # Errors
/// Erreur du système de fichiers ; sous Windows, échec de la lecture ou de
/// la restriction de l'ACL.
pub fn create_private_dir_all(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
    }
    #[cfg(windows)]
    {
        std::fs::create_dir_all(path)?;
        restrict_open_acl(path)
    }
    #[cfg(not(any(unix, windows)))]
    {
        std::fs::create_dir_all(path)
    }
}

/// Groupes larges interdits sur le dossier (SID bien connus, indépendants
/// de la langue) : Everyone, Anonymous, Authenticated Users, Users, Guests.
#[cfg(windows)]
const OPEN_SIDS: &str = "'S-1-1-0','S-1-5-7','S-1-5-11','S-1-5-32-545','S-1-5-32-546'";

/// Si l'ACL de `path` contient un groupe large, la remplace par une ACL
/// protégée alignée sur celle d'un profil Windows par défaut : utilisateur
/// courant, SYSTEM (S-1-5-18) et Administrateurs (S-1-5-32-544). La spec
/// n'interdit que les groupes larges ; garder SYSTEM préserve les outils de
/// sauvegarde. Écrit `restricted` ou `kept`.
#[cfg(windows)]
fn restrict_open_acl(path: &Path) -> io::Result<()> {
    let script = format!(
        "$ErrorActionPreference = 'Stop'; \
         $p = $env:COLLABVIEW_PRIVATE_DIR; \
         $open = @({OPEN_SIDS}); \
         $sids = (Get-Acl -LiteralPath $p).Access | ForEach-Object {{ \
           $_.IdentityReference.Translate([System.Security.Principal.SecurityIdentifier]).Value }}; \
         if (@($sids | Where-Object {{ $open -contains $_ }}).Count -eq 0) {{ 'kept'; exit 0 }}; \
         $me = [System.Security.Principal.WindowsIdentity]::GetCurrent().User; \
         $acl = New-Object System.Security.AccessControl.DirectorySecurity; \
         $acl.SetAccessRuleProtection($true, $false); \
         $acl.AddAccessRule((New-Object System.Security.AccessControl.FileSystemAccessRule( \
           $me, 'FullControl', 'ContainerInherit,ObjectInherit', 'None', 'Allow'))); \
         foreach ($sid in @('S-1-5-18', 'S-1-5-32-544')) {{ \
           $acl.AddAccessRule((New-Object System.Security.AccessControl.FileSystemAccessRule( \
             (New-Object System.Security.Principal.SecurityIdentifier($sid)), \
             'FullControl', 'ContainerInherit,ObjectInherit', 'None', 'Allow'))) }}; \
         (Get-Item -LiteralPath $p).SetAccessControl($acl); \
         'restricted'"
    );
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        // Chemin passé par l'environnement de l'enfant : jamais interprété
        // comme du code PowerShell.
        .env("COLLABVIEW_PRIVATE_DIR", path)
        // Constaté le 2026-12-11 : un `PSModulePath` hérité de PowerShell 7
        // fait charger à Windows PowerShell 5.1 des modules incompatibles
        // (`Get-Acl` introuvable). Sans la variable, 5.1 reconstruit son
        // propre chemin de modules.
        .env_remove("PSModulePath")
        .output()?;
    if !out.status.success() {
        return Err(io::Error::other(format!(
            "ACL de {} : PowerShell a échoué ({}) : {}",
            path.display(),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    if String::from_utf8_lossy(&out.stdout).trim() == "restricted" {
        tracing::warn!(
            op = "private_dir_acl",
            path = %path.display(),
            "ACL ouverte remplacée : accès réservé à l'utilisateur courant"
        );
    }
    Ok(())
}
