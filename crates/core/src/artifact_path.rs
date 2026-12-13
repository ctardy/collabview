//! Confinement des chemins d'artefacts (EXF-ART-003, EXF-ART-004) et marque
//! de provenance (EXF-ART-007, partie pure). Module **pur** : aucune I/O,
//! aucun chemin propre à un système (le résultat est une liste de
//! composants validés ; l'assemblage sous le dossier de sortie est fait par
//! `collabview_engine::collect`).
//!
//! Règles (07 §5, texte révisé en passe 2, objection A-14 ; précisions du
//! 2026-12-12, jalon 5, lot C) :
//! - un chemin distant est relatif à `out/`, composants séparés par `/` ;
//! - chaque composant passe une liste blanche : lettres et chiffres Unicode
//!   (`char::is_alphanumeric`), plus `.`, `_`, `-` et l'espace ;
//! - longueur d'un composant : 1 à 255 **unités UTF-16** (limite de NTFS ;
//!   décision du 2026-12-12) ;
//! - ni point ni espace final (`.` et `..` tombent sous cette règle) ;
//! - aucun nom réservé Windows, avec ou sans extension, casse indifférente :
//!   `CON`, `PRN`, `AUX`, `NUL`, `COM0`–`COM9`, `LPT0`–`LPT9`, et
//!   `COM¹`–`COM³`, `LPT¹`–`LPT³` (exposants, que Windows réserve aussi ;
//!   `COM0` et `LPT0` ajoutés par prudence, décision du 2026-12-12) ; le
//!   radical est la partie avant le premier point, sans espaces finaux ;
//! - profondeur au plus [`MAX_DEPTH`] ;
//! - refus de `..`, des chemins absolus POSIX (`/` initial), des chemins
//!   relatifs à un lecteur (`C:x`), des préfixes `\\?\` et UNC, de `:` (flux
//!   de données alternatifs) et de `\` : tous tombent sous la liste blanche
//!   ou la règle des composants vides, mais chacun a son motif de refus.
//!
//! Collisions (EXF-ART-003, EXF-ART-004) : deux chemins qui ne diffèrent
//! que par la casse reçoivent un suffixe numérique (`a (1).stl`), comme un
//! fichier local déjà présent. La comparaison suit la table de majuscules
//! simple (un caractère pour un caractère), comme NTFS.

use std::collections::BTreeSet;

/// Profondeur maximale d'un chemin d'artefact (EXF-ART-003).
pub const MAX_DEPTH: usize = 16;

/// Longueur maximale d'un composant, en unités UTF-16 (NTFS).
pub const MAX_COMPONENT_UTF16: usize = 255;

/// Motif de refus d'un chemin distant (EXF-ART-003). Le chemin refusé n'est
/// jamais écrit sur le disque ; l'artefact passe `failed`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PathRefusal {
    /// Chemin vide.
    #[error("chemin vide")]
    Empty,
    /// Chemin absolu POSIX (`/` initial) ou UNC (`//serveur`).
    #[error("chemin absolu")]
    Absolute,
    /// Séparateur `\` (préfixe `\\?\`, UNC Windows, séparateur Windows).
    #[error("séparateur \\ interdit")]
    Backslash,
    /// `:` : lecteur (`C:x`) ou flux de données alternatif (`a.txt:flux`).
    #[error("deux-points interdit (lecteur ou flux de données alternatif)")]
    Colon,
    /// Composant vide (`a//b`, `/` final).
    #[error("composant vide")]
    EmptyComponent,
    /// Composant `..`.
    #[error("remontée de dossier (..)")]
    ParentDir,
    /// Composant `.`.
    #[error("composant .")]
    CurrentDir,
    /// Caractère hors de la liste blanche.
    #[error("caractère interdit U+{0:04X}")]
    ForbiddenChar(u32),
    /// Composant de plus de 255 unités UTF-16.
    #[error("composant de plus de 255 unités UTF-16")]
    TooLong,
    /// Point ou espace final.
    #[error("point ou espace final")]
    TrailingDotOrSpace,
    /// Nom réservé Windows (`NUL`, `COM1.txt`…).
    #[error("nom réservé Windows")]
    Reserved,
    /// Plus de 16 composants.
    #[error("profondeur supérieure à 16")]
    TooDeep,
    /// Le nom suffixé (`a (1).stl`) dépasserait 255 unités UTF-16.
    #[error("nom trop long pour recevoir un suffixe")]
    SuffixTooLong,
    /// Nom `.<clé>.part` (casse indifférente) : réservé aux fichiers
    /// temporaires de l'application (07 §5), jamais écrit pour un artefact.
    #[error("nom de fichier temporaire réservé (.*.part)")]
    TemporaryName,
}

/// Chemin d'artefact confiné : composants validés, jamais vide, au plus
/// [`MAX_DEPTH`] composants. Assemblé sous `<dossier de sortie>/<run_id>/`,
/// il ne peut pas en sortir.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ArtifactPath {
    components: Vec<String>,
}

impl ArtifactPath {
    /// Composants, du dossier le plus haut au fichier.
    #[must_use]
    pub fn components(&self) -> &[String] {
        &self.components
    }

    /// Chemin relatif, composants joints par `/`.
    #[must_use]
    pub fn as_relative(&self) -> String {
        self.components.join("/")
    }

    /// Clé de collision : casse repliée par la table de majuscules simple.
    #[must_use]
    pub fn collision_key(&self) -> String {
        self.components
            .iter()
            .map(|c| fold_case(c))
            .collect::<Vec<_>>()
            .join("/")
    }

    /// Même chemin, dernier composant suffixé (`a.stl` → `a (n).stl`) ;
    /// `n = 0` rend le chemin inchangé. Le suffixe est inséré avant la
    /// dernière extension (`a.tar.gz` → `a.tar (1).gz`) ; un nom sans
    /// extension, ou qui commence par son seul point (`.bashrc`), reçoit le
    /// suffixe à la fin.
    ///
    /// # Errors
    /// [`PathRefusal::SuffixTooLong`] si le nom suffixé dépasse 255 unités
    /// UTF-16.
    pub fn with_suffix(&self, n: u32) -> Result<Self, PathRefusal> {
        if n == 0 {
            return Ok(self.clone());
        }
        let mut components = self.components.clone();
        let Some(last) = components.last_mut() else {
            return Err(PathRefusal::Empty);
        };
        let name = suffixed_name(last, n);
        if name.encode_utf16().count() > MAX_COMPONENT_UTF16 {
            return Err(PathRefusal::SuffixTooLong);
        }
        *last = name;
        Ok(Self { components })
    }
}

fn suffixed_name(name: &str, n: u32) -> String {
    match name.rfind('.') {
        Some(dot) if dot > 0 => {
            let (stem, ext) = name.split_at(dot);
            format!("{stem} ({n}){ext}")
        }
        _ => format!("{name} ({n})"),
    }
}

/// Repli de casse caractère par caractère (table simple, comme NTFS) : un
/// caractère dont la majuscule tient en plusieurs caractères (`ß`) reste
/// tel quel.
fn fold_case(s: &str) -> String {
    s.chars()
        .map(|c| {
            let mut up = c.to_uppercase();
            match (up.next(), up.next()) {
                (Some(u), None) => u,
                _ => c,
            }
        })
        .collect()
}

/// Noms réservés Windows (radical, en majuscules).
const RESERVED: [&str; 4] = ["CON", "PRN", "AUX", "NUL"];

fn is_reserved(component: &str) -> bool {
    let stem = component.split('.').next().unwrap_or(component);
    let stem = fold_case(stem.trim_end_matches(' '));
    if RESERVED.contains(&stem.as_str()) {
        return true;
    }
    let mut chars = stem.chars();
    let prefix: String = chars.by_ref().take(3).collect();
    let rest: Vec<char> = chars.collect();
    (prefix == "COM" || prefix == "LPT")
        && rest.len() == 1
        && rest
            .first()
            .is_some_and(|c| c.is_ascii_digit() || matches!(c, '¹' | '²' | '³'))
}

fn allowed_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | ' ')
}

fn check_component(c: &str) -> Result<(), PathRefusal> {
    match c {
        "" => return Err(PathRefusal::EmptyComponent),
        "." => return Err(PathRefusal::CurrentDir),
        ".." => return Err(PathRefusal::ParentDir),
        _ => {}
    }
    if let Some(bad) = c.chars().find(|ch| !allowed_char(*ch)) {
        return Err(PathRefusal::ForbiddenChar(u32::from(bad)));
    }
    if c.encode_utf16().count() > MAX_COMPONENT_UTF16 {
        return Err(PathRefusal::TooLong);
    }
    if c.ends_with('.') || c.ends_with(' ') {
        return Err(PathRefusal::TrailingDotOrSpace);
    }
    if is_reserved(c) {
        return Err(PathRefusal::Reserved);
    }
    if is_temporary_name(c) {
        return Err(PathRefusal::TemporaryName);
    }
    Ok(())
}

/// Nom `.<clé>.part`, casse indifférente : forme des fichiers temporaires
/// de l'application (07 §5).
fn is_temporary_name(c: &str) -> bool {
    const SUFFIX: &str = ".part";
    c.starts_with('.')
        && c.len() >= SUFFIX.len()
        && c.get(c.len() - SUFFIX.len()..)
            .is_some_and(|end| end.eq_ignore_ascii_case(SUFFIX))
}

/// Confine un chemin distant relatif à `out/` (voir le module).
///
/// # Errors
/// [`PathRefusal`] : premier motif de refus rencontré.
pub fn confine(remote: &str) -> Result<ArtifactPath, PathRefusal> {
    if remote.is_empty() {
        return Err(PathRefusal::Empty);
    }
    if remote.contains('\\') {
        return Err(PathRefusal::Backslash);
    }
    if remote.starts_with('/') {
        return Err(PathRefusal::Absolute);
    }
    if remote.contains(':') {
        return Err(PathRefusal::Colon);
    }
    let parts: Vec<&str> = remote.split('/').collect();
    if parts.len() > MAX_DEPTH {
        return Err(PathRefusal::TooDeep);
    }
    for p in &parts {
        check_component(p)?;
    }
    Ok(ArtifactPath {
        components: parts.into_iter().map(str::to_owned).collect(),
    })
}

/// Nom local prévu pour un artefact : chemin confiné et premier suffixe à
/// essayer (0 : aucun). Le moteur essaie ce suffixe, puis les suivants si
/// un fichier local existe déjà (EXF-ART-004).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedName {
    /// Chemin confiné.
    pub path: ArtifactPath,
    /// Premier suffixe à essayer.
    pub suffix: u32,
}

impl PlannedName {
    /// Chemin local relatif à essayer en premier.
    ///
    /// # Errors
    /// [`PathRefusal::SuffixTooLong`].
    pub fn first_choice(&self) -> Result<ArtifactPath, PathRefusal> {
        self.path.with_suffix(self.suffix)
    }
}

/// Noms locaux de chemins confinés, dans l'ordre donné : le premier de
/// chaque groupe de chemins égaux à la casse près garde son nom, les
/// suivants reçoivent `(1)`, `(2)`… de sorte que deux noms prévus ne
/// coïncident jamais à la casse près (EXF-ART-003).
///
/// # Errors
/// [`PathRefusal::SuffixTooLong`] pour un chemin dont le nom suffixé serait
/// trop long (les autres sont rendus normalement).
#[must_use]
pub fn plan_local_names(paths: &[ArtifactPath]) -> Vec<Result<PlannedName, PathRefusal>> {
    let mut taken: BTreeSet<String> = BTreeSet::new();
    paths
        .iter()
        .map(|p| {
            let mut n: u32 = 0;
            loop {
                let candidate = p.with_suffix(n)?;
                if taken.insert(candidate.collision_key()) {
                    return Ok(PlannedName {
                        path: p.clone(),
                        suffix: n,
                    });
                }
                n = n.checked_add(1).ok_or(PathRefusal::SuffixTooLong)?;
            }
        })
        .collect()
}

/// Système de destination d'un artefact (EXF-ART-007).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetOs {
    /// Windows : flux `Zone.Identifier`.
    Windows,
    /// macOS : attribut étendu `com.apple.quarantine` (reporté, 07 §5).
    MacOs,
    /// Linux et autres : aucun mécanisme standard (09 §3).
    Other,
}

/// Marque de provenance à poser sur un artefact téléchargé (EXF-ART-007).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProvenanceMark {
    /// Flux de données alternatif NTFS `<fichier>:<stream>`.
    AlternateStream {
        /// Nom du flux.
        stream: &'static str,
        /// Contenu du flux.
        content: &'static str,
    },
    /// Attribut étendu (macOS).
    ExtendedAttribute {
        /// Nom de l'attribut.
        name: &'static str,
    },
}

/// Contenu du flux `Zone.Identifier` : zone Internet (`ZoneId=3`).
pub const ZONE_IDENTIFIER_CONTENT: &str = "[ZoneTransfer]\r\nZoneId=3\r\n";

/// Marque de provenance pour `os` ; `None` sous Linux (aucun mécanisme
/// standard, limite écrite en 09 §3).
#[must_use]
pub fn provenance_mark(os: TargetOs) -> Option<ProvenanceMark> {
    match os {
        TargetOs::Windows => Some(ProvenanceMark::AlternateStream {
            stream: "Zone.Identifier",
            content: ZONE_IDENTIFIER_CONTENT,
        }),
        TargetOs::MacOs => Some(ProvenanceMark::ExtendedAttribute {
            name: "com.apple.quarantine",
        }),
        TargetOs::Other => None,
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Component, Path, PathBuf};

    use proptest::prelude::*;

    use super::*;

    /// Préfixe verbatim de Windows, construit par le test (07 §5 : jamais
    /// écrit en clair dans la spec).
    fn verbatim_prefix() -> String {
        format!("{0}{0}?{0}", '\\')
    }

    #[test]
    fn exf_art_003_explicit_cases_of_the_spec_are_refused() {
        let drive_verbatim = format!("{}C:{}x", verbatim_prefix(), '\\');
        let cases: Vec<(String, PathRefusal)> = vec![
            ("../../x".into(), PathRefusal::ParentDir),
            ("C:x".into(), PathRefusal::Colon),
            (drive_verbatim, PathRefusal::Backslash),
            ("a.txt:flux".into(), PathRefusal::Colon),
            ("NUL.txt".into(), PathRefusal::Reserved),
            ("a.".into(), PathRefusal::TrailingDotOrSpace),
            ("/etc/passwd".into(), PathRefusal::Absolute),
            ("//serveur/partage/x".into(), PathRefusal::Absolute),
            (
                format!("{0}{0}serveur{0}partage", '\\'),
                PathRefusal::Backslash,
            ),
            ("a\\b".into(), PathRefusal::Backslash),
            ("a//b".into(), PathRefusal::EmptyComponent),
            ("a/".into(), PathRefusal::EmptyComponent),
            ("./a".into(), PathRefusal::CurrentDir),
            ("a/../b".into(), PathRefusal::ParentDir),
            ("".into(), PathRefusal::Empty),
            ("a ".into(), PathRefusal::TrailingDotOrSpace),
            ("a*b".into(), PathRefusal::ForbiddenChar(u32::from('*'))),
            ("a?b".into(), PathRefusal::ForbiddenChar(u32::from('?'))),
            ("a\u{0}b".into(), PathRefusal::ForbiddenChar(0)),
            ("a\nb".into(), PathRefusal::ForbiddenChar(0x0a)),
            ("a(1)".into(), PathRefusal::ForbiddenChar(u32::from('('))),
            ("a~1".into(), PathRefusal::ForbiddenChar(u32::from('~'))),
            (
                "a\u{202e}gpj.exe".into(),
                PathRefusal::ForbiddenChar(0x202e),
            ),
        ];
        for (raw, want) in cases {
            assert_eq!(confine(&raw), Err(want), "{raw:?}");
        }
    }

    #[test]
    fn exf_art_003_reserved_windows_names_with_or_without_extension() {
        for name in [
            "CON",
            "con",
            "Prn",
            "aux.txt",
            "NUL.tar.gz",
            "COM1",
            "com9.log",
            "LPT1",
            "lpt9",
            "COM0",
            "LPT0",
            "COM¹",
            "lpt³.txt",
            "NUL .txt",
            "con  ",
        ] {
            let got = confine(name);
            assert!(
                matches!(
                    got,
                    Err(PathRefusal::Reserved | PathRefusal::TrailingDotOrSpace)
                ),
                "{name:?} : {got:?}"
            );
            assert!(confine(&format!("dossier/{name}")).is_err(), "{name:?}");
        }
        for ok in [
            "CONSOLE", "COM10", "LPT", "NULL.txt", "xCON", "COMA", "aux_1",
        ] {
            assert!(confine(ok).is_ok(), "{ok:?}");
        }
    }

    #[test]
    fn exf_art_003_unicode_letters_and_digits_are_accepted() {
        for ok in [
            "modèle.stl",
            "фигура 1.obj",
            "模型-v2_final.glb",
            "Ελληνικά.txt",
            "٣.png",
            "sous dossier/encore/fichier.bin",
            ".cache",
        ] {
            let p = confine(ok).unwrap();
            assert_eq!(p.as_relative(), ok);
        }
        // Marque combinante (forme décomposée) : hors liste blanche.
        assert!(confine("e\u{301}.txt").is_err());
    }

    #[test]
    fn exf_art_003_long_components_and_depth_are_bounded() {
        let at = "a".repeat(MAX_COMPONENT_UTF16);
        assert!(confine(&at).is_ok());
        assert_eq!(
            confine(&"a".repeat(MAX_COMPONENT_UTF16 + 1)),
            Err(PathRefusal::TooLong)
        );
        // 255 caractères hors du plan de base = 510 unités UTF-16 : refusé.
        let astral = "𝐀".repeat(200);
        assert_eq!(confine(&astral), Err(PathRefusal::TooLong));
        let deep = vec!["d"; MAX_DEPTH].join("/");
        assert!(confine(&deep).is_ok());
        let deeper = vec!["d"; MAX_DEPTH + 1].join("/");
        assert_eq!(confine(&deeper), Err(PathRefusal::TooDeep));
        // Chemin long (16 × 255) admis : Rust écrit les chemins longs sous
        // Windows (préfixe verbatim ajouté par la bibliothèque standard).
        let long = vec![at.as_str(); MAX_DEPTH].join("/");
        assert_eq!(confine(&long).unwrap().components().len(), MAX_DEPTH);
    }

    #[test]
    fn exf_art_003_case_collisions_receive_a_suffix() {
        let paths: Vec<ArtifactPath> =
            ["A.txt", "a.txt", "b/x.stl", "B/X.STL", "a.TXT", "a (1).txt"]
                .iter()
                .filter_map(|p| confine(p).ok())
                .collect();
        // `a (1).txt` contient des parenthèses : refusé par la liste
        // blanche, il ne peut donc pas entrer en collision avec un suffixe.
        assert_eq!(paths.len(), 5);
        let plan = plan_local_names(&paths);
        let names: Vec<String> = plan
            .iter()
            .map(|p| p.as_ref().unwrap().first_choice().unwrap().as_relative())
            .collect();
        assert_eq!(
            names,
            ["A.txt", "a (1).txt", "b/x.stl", "B/X (1).STL", "a (2).TXT"]
        );
    }

    /// Noms `.<clé>.part` réservés aux fichiers temporaires de
    /// l'application (07 §5, revue du lot C) : refusés à tout niveau, quelle
    /// que soit la casse (NTFS replie la casse) ; `a.part` reste admis.
    #[test]
    fn partial_art_003_app_temporary_names_are_refused() {
        for bad in [
            ".01m9j1vf005n12r38r07v3zmg1.part",
            ".x.part",
            ".part",
            ".X.PART",
            ".x.Part",
            "d/.x.part",
            ".x.part/a.stl",
        ] {
            assert_eq!(confine(bad), Err(PathRefusal::TemporaryName), "{bad}");
        }
        for ok in ["a.part", "x.part.stl", ".bashrc", ".x.parts", "part"] {
            assert!(confine(ok).is_ok(), "{ok}");
        }
    }

    #[test]
    fn exf_art_004_suffix_goes_before_the_last_extension() {
        let s = |p: &str, n| confine(p).unwrap().with_suffix(n).unwrap().as_relative();
        assert_eq!(s("a.stl", 1), "a (1).stl");
        assert_eq!(s("a.stl", 0), "a.stl");
        assert_eq!(s("d/a.tar.gz", 2), "d/a.tar (2).gz");
        assert_eq!(s("sans_extension", 3), "sans_extension (3)");
        assert_eq!(s(".bashrc", 1), ".bashrc (1)");
        let max = "a".repeat(MAX_COMPONENT_UTF16);
        assert_eq!(
            confine(&max).unwrap().with_suffix(1),
            Err(PathRefusal::SuffixTooLong)
        );
    }

    #[test]
    fn partial_art_007_provenance_mark_per_os() {
        assert_eq!(
            provenance_mark(TargetOs::Windows),
            Some(ProvenanceMark::AlternateStream {
                stream: "Zone.Identifier",
                content: "[ZoneTransfer]\r\nZoneId=3\r\n",
            })
        );
        assert_eq!(
            provenance_mark(TargetOs::MacOs),
            Some(ProvenanceMark::ExtendedAttribute {
                name: "com.apple.quarantine"
            })
        );
        assert_eq!(provenance_mark(TargetOs::Other), None);
    }

    /// Assemble un chemin confiné sous une racine, comme le moteur.
    fn under(root: &Path, p: &ArtifactPath) -> PathBuf {
        let mut out = root.to_path_buf();
        for c in p.components() {
            out.push(c);
        }
        out
    }

    fn assert_confined(p: &ArtifactPath) {
        assert!(!p.components().is_empty() && p.components().len() <= MAX_DEPTH);
        for c in p.components() {
            assert!(check_component(c).is_ok(), "{c:?}");
            assert!(!c.contains(['/', '\\', ':']));
        }
        // Lecture par le système courant : uniquement des composants
        // normaux, jamais de racine, de préfixe ni de `..`.
        let rel = PathBuf::from(p.as_relative());
        assert!(rel.is_relative());
        assert!(
            rel.components().all(|c| matches!(c, Component::Normal(_))),
            "{rel:?}"
        );
        let root = Path::new("racine").join("01JF0000000000000000000000");
        let full = under(&root, p);
        assert!(full.starts_with(&root) && full != root, "{full:?}");
    }

    /// Composants tirés d'un alphabet qui mêle caractères admis et pièges.
    fn hostile_path() -> impl Strategy<Value = String> {
        let piece = prop_oneof![
            Just("..".to_owned()),
            Just(".".to_owned()),
            Just(String::new()),
            Just("C:".to_owned()),
            Just("NUL".to_owned()),
            Just("com1.txt".to_owned()),
            Just(verbatim_prefix()),
            Just("a.".to_owned()),
            Just("a ".to_owned()),
            "[a-zA-Z0-9._ \\-éЖ模:\\\\/*?<>|\u{0}\u{202e}~]{1,12}",
        ];
        prop::collection::vec(piece, 1..20).prop_map(|v| v.join("/"))
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(2000))]

        #[test]
        fn exf_art_003_property_accepted_paths_never_leave_the_run_dir(raw in hostile_path()) {
            if let Ok(p) = confine(&raw) {
                assert_confined(&p);
                prop_assert_eq!(p.as_relative(), raw);
            }
        }

        #[test]
        fn exf_art_003_property_any_string_is_refused_or_confined(raw in any::<String>()) {
            if let Ok(p) = confine(&raw) {
                assert_confined(&p);
            }
        }

        #[test]
        fn exf_art_003_property_planned_names_are_unique_and_confined(
            raws in prop::collection::vec("[aAbB]{1,2}(\\.[tT][xX])?(/[aAbB]{1,2})?", 1..30)
        ) {
            let paths: Vec<ArtifactPath> = raws.iter().filter_map(|r| confine(r).ok()).collect();
            let plan = plan_local_names(&paths);
            let mut keys = BTreeSet::new();
            for (planned, original) in plan.iter().zip(&paths) {
                let planned = planned.as_ref().unwrap();
                prop_assert_eq!(&planned.path, original);
                let local = planned.first_choice().unwrap();
                // Seul le dernier composant change ; le résultat reste confiné
                // (le suffixe est produit par l'application, hors liste blanche).
                prop_assert_eq!(
                    &local.components()[..local.components().len() - 1],
                    &original.components()[..original.components().len() - 1]
                );
                let rel = PathBuf::from(local.as_relative());
                prop_assert!(rel.components().all(|c| matches!(c, Component::Normal(_))));
                prop_assert!(keys.insert(local.collision_key()), "collision : {}", local.as_relative());
            }
        }
    }
}
