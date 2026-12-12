//! Prompts paramétrables (07 §2, jalon 4) : schéma des paramètres, rendu
//! d'un modèle `{{nom}}` (EXF-PRM-002), littéraux Python échappés
//! (EXF-PRM-003) et raisons qui empêchent un lancement (EXF-PRJ-003,
//! EXF-PRM-004).
//!
//! Règles fixées le 2026-12-12 (zones d'ombre de 07 §2, décisions écrites
//! dans la spécification) :
//! - **Paramètre** : `{{` suivi d'un identifiant `[A-Za-z_][A-Za-z0-9_]*`
//!   (au plus [`PARAM_NAME_MAX`] caractères) puis `}}`, sans espace. Toute
//!   autre suite `{{…` est du texte (code Python légitime, comme `{{1}}`).
//! - **Valeur absente** : la valeur par défaut du schéma si elle existe,
//!   sinon `Missing`. Une valeur fournie pour un nom absent du schéma est
//!   refusée (`UnexpectedValue`) : aucune valeur ignorée en silence.
//! - **Prompts `code` et `setup`** (Python tous les deux) : chaîne et
//!   énuméré en littéral entre apostrophes, tout caractère de contrôle
//!   échappé (le rendu n'introduit jamais de fin de ligne) ; nombre entre
//!   parenthèses (`(5)`, `(-1.5)`, pour que `{{n}}.real` reste valide) ;
//!   booléen `True`/`False` ; `files` en liste de littéraux. Un paramètre
//!   s'utilise comme une valeur Python (`p = {{f}}`), jamais dans des
//!   guillemets : tout `{{nom}}` hors position d'expression (dans une
//!   chaîne, une f-string ou un commentaire, collé à un nom, juste après
//!   une valeur) est refusé à l'enregistrement et au rendu
//!   ([`check_python_placements`], règle détaillée dans `placement`).
//!   Cette analyse lit le modèle en UTF-8 ; elle ne vaut que si Python le
//!   lit de même. Deux règles l'assurent : toute déclaration d'encodage
//!   PEP 263 autre qu'UTF-8 (lignes 1-2) est refusée à l'enregistrement et
//!   au rendu ([`check_python_encoding`], règle dans `encoding`), et tout
//!   littéral rendu est en **pur ASCII** (caractère non ASCII écrit
//!   `\xNN`, `\uNNNN` ou `\UNNNNNNNN`) : le rendu d'un modèle ASCII est
//!   ASCII, sinon il est exactement le modèle plus des littéraux ASCII.
//!   Sous ces deux conditions, un modèle accepté et valide donne un rendu
//!   valide qui n'appelle rien de plus que le modèle (vérifié par
//!   `ast.parse`, sans exécution, dans les tests).
//! - **Prompt `text`** : la valeur telle quelle (nombre en décimal,
//!   booléen `true`/`false`, fichiers séparés par `, `).
//!
//! Module pur : ni I/O ni horloge (ENF-ARC-002).

use std::collections::BTreeMap;

use crate::repo::{Project, Prompt, PromptKind};

mod encoding;
mod placement;

pub use encoding::EncodingError;
pub use placement::{PlacementError, PlacementReason};

/// Longueur maximale d'un nom de paramètre (décision du 2026-12-12).
pub const PARAM_NAME_MAX: usize = 64;

/// Type d'un paramètre (07 §2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ParamType {
    /// Texte.
    String,
    /// Entier.
    Integer,
    /// Nombre (fini).
    Number,
    /// Booléen.
    Boolean,
    /// Une valeur parmi `values`.
    Enum,
    /// Noms des fichiers envoyés dans `in/`.
    Files,
}

impl ParamType {
    /// Valeur du schéma JSON (`string`, `integer`…).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Integer => "integer",
            Self::Number => "number",
            Self::Boolean => "boolean",
            Self::Enum => "enum",
            Self::Files => "files",
        }
    }

    /// Type d'après sa valeur dans le schéma.
    #[must_use]
    pub fn from_schema(v: &str) -> Option<Self> {
        [
            Self::String,
            Self::Integer,
            Self::Number,
            Self::Boolean,
            Self::Enum,
            Self::Files,
        ]
        .into_iter()
        .find(|t| t.as_str() == v)
    }
}

/// Règles propres au type d'un paramètre.
#[derive(Debug, Clone, PartialEq)]
pub enum ParamRule {
    /// Texte libre.
    String {
        /// Valeur par défaut.
        default: Option<String>,
    },
    /// Entier borné.
    Integer {
        /// Borne basse incluse.
        min: Option<i64>,
        /// Borne haute incluse.
        max: Option<i64>,
        /// Valeur par défaut.
        default: Option<i64>,
    },
    /// Nombre fini borné.
    Number {
        /// Borne basse incluse.
        min: Option<f64>,
        /// Borne haute incluse.
        max: Option<f64>,
        /// Valeur par défaut.
        default: Option<f64>,
    },
    /// Booléen.
    Boolean {
        /// Valeur par défaut.
        default: Option<bool>,
    },
    /// Énuméré.
    Enum {
        /// Valeurs admises (au moins une).
        values: Vec<String>,
        /// Valeur par défaut (une de `values`).
        default: Option<String>,
    },
    /// Fichiers d'entrée (aucune valeur par défaut : ils sont choisis au
    /// lancement).
    Files {
        /// Extensions admises, avec le point (`.jpg`), comparées sans
        /// tenir compte de la casse ; vide : toutes.
        extensions: Vec<String>,
        /// Nombre minimal (défaut 1, décision du 2026-12-12).
        min: u32,
        /// Nombre maximal ; `None` : sans maximum.
        max: Option<u32>,
    },
}

impl ParamRule {
    /// Type du paramètre.
    #[must_use]
    pub fn param_type(&self) -> ParamType {
        match self {
            Self::String { .. } => ParamType::String,
            Self::Integer { .. } => ParamType::Integer,
            Self::Number { .. } => ParamType::Number,
            Self::Boolean { .. } => ParamType::Boolean,
            Self::Enum { .. } => ParamType::Enum,
            Self::Files { .. } => ParamType::Files,
        }
    }

    fn default_value(&self) -> Option<ParamValue> {
        match self {
            Self::String { default } => default.clone().map(ParamValue::Text),
            Self::Integer { default, .. } => default.map(ParamValue::Integer),
            Self::Number { default, .. } => default.map(ParamValue::Number),
            Self::Boolean { default } => default.map(ParamValue::Boolean),
            Self::Enum { default, .. } => default.clone().map(ParamValue::Text),
            Self::Files { .. } => None,
        }
    }
}

/// Un paramètre du schéma.
#[derive(Debug, Clone, PartialEq)]
pub struct ParamSpec {
    /// Type et règles.
    pub rule: ParamRule,
    /// Aide affichée (obligatoire dans 07 §2).
    pub description: String,
}

/// Valeur d'un paramètre.
#[derive(Debug, Clone, PartialEq)]
pub enum ParamValue {
    /// Texte (types `string` et `enum`).
    Text(String),
    /// Entier.
    Integer(i64),
    /// Nombre.
    Number(f64),
    /// Booléen.
    Boolean(bool),
    /// Noms de fichiers.
    Files(Vec<String>),
}

/// Schéma invalide (refusé à l'enregistrement d'une version).
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum SchemaError {
    /// Nom qui n'est pas un identifiant.
    #[error("nom de paramètre invalide : {0:?}")]
    BadName(String),
    /// Énuméré sans valeur.
    #[error("{0} : un énuméré a au moins une valeur")]
    EnumWithoutValues(String),
    /// `min` supérieur à `max`.
    #[error("{0} : min supérieur à max")]
    MinAboveMax(String),
    /// Borne non finie.
    #[error("{0} : borne non finie")]
    NonFiniteBound(String),
    /// Extension sans point initial ou vide.
    #[error("{0} : extension invalide {1:?} (forme `.ext` attendue)")]
    BadExtension(String, String),
    /// Valeur par défaut hors des règles du paramètre.
    #[error("{name} : valeur par défaut refusée ({reason})")]
    BadDefault {
        /// Paramètre.
        name: String,
        /// Règle enfreinte.
        reason: String,
    },
}

/// Schéma des paramètres d'une version (07 §2), validé.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ParamSchema {
    params: BTreeMap<String, ParamSpec>,
}

/// `true` si `name` est un identifiant de paramètre valide.
#[must_use]
pub fn is_param_name(name: &str) -> bool {
    let mut chars = name.chars();
    name.len() <= PARAM_NAME_MAX
        && chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

impl ParamSchema {
    /// Valide un schéma.
    ///
    /// # Errors
    /// [`SchemaError`] : nom, bornes, énuméré vide, extension, défaut.
    pub fn new(params: BTreeMap<String, ParamSpec>) -> Result<Self, SchemaError> {
        for (name, spec) in &params {
            if !is_param_name(name) {
                return Err(SchemaError::BadName(name.clone()));
            }
            match &spec.rule {
                ParamRule::Integer { min, max, .. } => {
                    if let (Some(a), Some(b)) = (min, max)
                        && a > b
                    {
                        return Err(SchemaError::MinAboveMax(name.clone()));
                    }
                }
                ParamRule::Number { min, max, .. } => {
                    if min.is_some_and(|v| !v.is_finite()) || max.is_some_and(|v| !v.is_finite()) {
                        return Err(SchemaError::NonFiniteBound(name.clone()));
                    }
                    if let (Some(a), Some(b)) = (min, max)
                        && a > b
                    {
                        return Err(SchemaError::MinAboveMax(name.clone()));
                    }
                }
                ParamRule::Enum { values, .. } => {
                    if values.is_empty() {
                        return Err(SchemaError::EnumWithoutValues(name.clone()));
                    }
                }
                ParamRule::Files {
                    extensions,
                    min,
                    max,
                } => {
                    if max.is_some_and(|m| *min > m) {
                        return Err(SchemaError::MinAboveMax(name.clone()));
                    }
                    if let Some(bad) = extensions
                        .iter()
                        .find(|e| e.len() < 2 || !e.starts_with('.') || e[1..].contains('.'))
                    {
                        return Err(SchemaError::BadExtension(name.clone(), bad.clone()));
                    }
                }
                ParamRule::String { .. } | ParamRule::Boolean { .. } => {}
            }
            if let Some(d) = spec.rule.default_value() {
                check_value(name, &spec.rule, &d).map_err(|e| SchemaError::BadDefault {
                    name: name.clone(),
                    reason: e.to_string(),
                })?;
            }
        }
        Ok(Self { params })
    }

    /// Paramètre `name`.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&ParamSpec> {
        self.params.get(name)
    }

    /// Paramètres, par nom.
    #[must_use]
    pub fn params(&self) -> &BTreeMap<String, ParamSpec> {
        &self.params
    }
}

/// Échec du rendu (EXF-PRM-002) : jamais de substitution par une chaîne
/// vide.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum RenderError {
    /// Le modèle référence un nom absent du schéma.
    #[error("le modèle référence {0:?}, absent du schéma")]
    UnknownPlaceholder(String),
    /// Valeur absente, sans défaut.
    #[error("paramètre {0:?} manquant")]
    Missing(String),
    /// Valeur fournie pour un nom absent du schéma.
    #[error("valeur fournie pour {0:?}, absent du schéma")]
    UnexpectedValue(String),
    /// Valeur d'un autre type.
    #[error("{name:?} : type {expected} attendu")]
    WrongType {
        /// Paramètre.
        name: String,
        /// Type attendu (`ParamType::as_str`).
        expected: &'static str,
    },
    /// Paramètre mal placé dans un prompt Python (EXF-PRM-003).
    #[error(transparent)]
    Placement(#[from] PlacementError),
    /// Déclaration d'encodage autre qu'UTF-8 dans un prompt Python
    /// (EXF-PRM-003).
    #[error(transparent)]
    Encoding(#[from] EncodingError),
    /// Valeur hors bornes, hors de l'énuméré, nombre non fini, nombre ou
    /// noms de fichiers refusés.
    #[error("{name:?} : {reason}")]
    OutOfBounds {
        /// Paramètre.
        name: String,
        /// Règle enfreinte.
        reason: String,
    },
}

fn out(name: &str, reason: impl Into<String>) -> RenderError {
    RenderError::OutOfBounds {
        name: name.to_owned(),
        reason: reason.into(),
    }
}

/// `true` si `n` est un nom de fichier seul (sans dossier) acceptable dans
/// `in/` : non vide, ni `.` ni `..`, sans séparateur ni caractère de
/// contrôle.
fn is_bare_file_name(n: &str) -> bool {
    !n.is_empty()
        && n != "."
        && n != ".."
        && !n
            .chars()
            .any(|c| c == '/' || c == '\\' || c == ':' || c.is_control())
}

/// Vérifie une valeur contre les règles de son paramètre (EXF-PRM-002).
///
/// # Errors
/// `WrongType` ou `OutOfBounds`.
pub fn check_value(name: &str, rule: &ParamRule, value: &ParamValue) -> Result<(), RenderError> {
    let wrong = || RenderError::WrongType {
        name: name.to_owned(),
        expected: rule.param_type().as_str(),
    };
    match (rule, value) {
        (ParamRule::String { .. }, ParamValue::Text(_))
        | (ParamRule::Boolean { .. }, ParamValue::Boolean(_)) => Ok(()),
        (ParamRule::Integer { min, max, .. }, ParamValue::Integer(v)) => {
            if min.is_some_and(|m| *v < m) || max.is_some_and(|m| *v > m) {
                Err(out(name, format!("{v} hors de [{min:?}, {max:?}]")))
            } else {
                Ok(())
            }
        }
        (ParamRule::Number { min, max, .. }, ParamValue::Number(v)) => {
            if !v.is_finite() {
                Err(out(name, "nombre non fini"))
            } else if min.is_some_and(|m| *v < m) || max.is_some_and(|m| *v > m) {
                Err(out(name, format!("{v} hors de [{min:?}, {max:?}]")))
            } else {
                Ok(())
            }
        }
        (ParamRule::Enum { values, .. }, ParamValue::Text(v)) => {
            if values.contains(v) {
                Ok(())
            } else {
                Err(out(name, format!("{v:?} hors de l'énuméré")))
            }
        }
        (
            ParamRule::Files {
                extensions,
                min,
                max,
            },
            ParamValue::Files(names),
        ) => {
            let n = names.len();
            if n < *min as usize || max.is_some_and(|m| n > m as usize) {
                return Err(out(
                    name,
                    format!("{n} fichier(s) hors de [{min}, {max:?}]"),
                ));
            }
            if let Some(bad) = names.iter().find(|f| !is_bare_file_name(f)) {
                return Err(out(name, format!("nom de fichier refusé : {bad:?}")));
            }
            if !extensions.is_empty()
                && let Some(bad) = names.iter().find(|f| {
                    let lower = f.to_lowercase();
                    !extensions
                        .iter()
                        .any(|e| lower.ends_with(&e.to_lowercase()))
                })
            {
                return Err(out(name, format!("extension refusée : {bad:?}")));
            }
            Ok(())
        }
        _ => Err(wrong()),
    }
}

/// Paramètre trouvé dans un modèle : position en octets et nom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placeholder<'a> {
    /// Début de `{{`.
    pub start: usize,
    /// Fin, après `}}`.
    pub end: usize,
    /// Nom.
    pub name: &'a str,
}

/// Paramètres d'un modèle, dans l'ordre (voir la règle du module).
#[must_use]
pub fn placeholders(body: &str) -> Vec<Placeholder<'_>> {
    let bytes = body.as_bytes();
    let mut found = Vec::new();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'{' && bytes[i + 1] == b'{' {
            let name_start = i + 2;
            let mut j = name_start;
            while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                j += 1;
            }
            let name = &body[name_start..j];
            if j + 1 < bytes.len()
                && bytes[j] == b'}'
                && bytes[j + 1] == b'}'
                && is_param_name(name)
            {
                found.push(Placeholder {
                    start: i,
                    end: j + 2,
                    name,
                });
                i = j + 2;
                continue;
            }
        }
        i += 1;
    }
    found
}

/// Noms référencés par le modèle et absents du schéma (vérifiés aussi à
/// l'enregistrement d'une version).
#[must_use]
pub fn unknown_placeholders(body: &str, schema: &ParamSchema) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    placeholders(body)
        .into_iter()
        .filter(|p| schema.get(p.name).is_none() && seen.insert(p.name))
        .map(|p| p.name.to_owned())
        .collect()
}

/// Corps avec ses fins de ligne en LF : CRLF et CR seul deviennent LF
/// (07 §2, décision du 2026-12-12). Appliqué à l'enregistrement d'une
/// version : deux versions ne diffèrent jamais par leurs seules fins de
/// ligne, invisibles dans la comparaison. Sans effet sur un programme
/// Python (l'interpréteur lit déjà CRLF et CR comme LF).
#[must_use]
pub fn normalize_line_endings(body: &str) -> String {
    body.replace("\r\n", "\n").replace('\r', "\n")
}

/// Vérifie que chaque `{{nom}}` d'un prompt Python (`code`, `setup`) est en
/// position d'expression (EXF-PRM-003, décision du 2026-12-12) ; à appeler
/// à l'enregistrement d'une version. Sans effet pour un prompt `text`
/// (rendu brut).
///
/// # Errors
/// [`PlacementError`] : premier paramètre mal placé, avec sa ligne.
pub fn check_python_placements(kind: PromptKind, body: &str) -> Result<(), PlacementError> {
    match kind {
        PromptKind::Code | PromptKind::Setup => placement::check(body, &placeholders(body)),
        PromptKind::Text => Ok(()),
    }
}

/// Vérifie qu'un prompt Python (`code`, `setup`) ne déclare aucun encodage
/// autre qu'UTF-8 en ligne 1 ou 2 (PEP 263 ; EXF-PRM-003, décision du
/// 2026-12-12) ; à appeler à l'enregistrement d'une version, avec
/// [`check_python_placements`]. Sans effet pour un prompt `text`.
///
/// # Errors
/// [`EncodingError`] : déclaration refusée, avec sa ligne.
pub fn check_python_encoding(kind: PromptKind, body: &str) -> Result<(), EncodingError> {
    match kind {
        PromptKind::Code | PromptKind::Setup => encoding::check(body),
        PromptKind::Text => Ok(()),
    }
}

/// Littéral de chaîne Python entre apostrophes, en **pur ASCII** : ASCII
/// imprimable tel quel (sauf `\`, `'`, `"`, échappés), tout autre
/// caractère échappé (`\n`, `\r`, `\t`, `\xNN`, `\uNNNN`, et `\UNNNNNNNN`
/// au-delà du plan de base, jamais en paire de substituts). Le littéral
/// tient sur une ligne, se lit de même dans tout encodage compatible ASCII
/// et se relit comme la valeur d'origine (EXF-PRM-003).
#[must_use]
pub fn python_str(value: &str) -> String {
    let mut s = String::with_capacity(value.len() + 2);
    s.push('\'');
    for c in value.chars() {
        match c {
            '\\' => s.push_str("\\\\"),
            '\'' => s.push_str("\\'"),
            '"' => s.push_str("\\\""),
            '\n' => s.push_str("\\n"),
            '\r' => s.push_str("\\r"),
            '\t' => s.push_str("\\t"),
            ' '..='~' => s.push(c),
            c => {
                let n = u32::from(c);
                if n <= 0xff {
                    s.push_str(&format!("\\x{n:02x}"));
                } else if n <= 0xffff {
                    s.push_str(&format!("\\u{n:04x}"));
                } else {
                    s.push_str(&format!("\\U{n:08x}"));
                }
            }
        }
    }
    s.push('\'');
    s
}

/// Nombre fini en texte relu à l'identique par Python (`float`).
fn number_text(v: f64) -> String {
    format!("{v:?}")
}

/// Valeur insérée dans un prompt Python (`code`, `setup`), en pur ASCII.
#[must_use]
pub fn python_literal(value: &ParamValue) -> String {
    match value {
        ParamValue::Text(t) => python_str(t),
        ParamValue::Integer(v) => format!("({v})"),
        ParamValue::Number(v) => format!("({})", number_text(*v)),
        ParamValue::Boolean(b) => if *b { "True" } else { "False" }.to_owned(),
        ParamValue::Files(names) => {
            let items: Vec<String> = names.iter().map(|n| python_str(n)).collect();
            format!("[{}]", items.join(", "))
        }
    }
}

/// Valeur insérée dans un prompt `text`.
#[must_use]
pub fn text_value(value: &ParamValue) -> String {
    match value {
        ParamValue::Text(t) => t.clone(),
        ParamValue::Integer(v) => v.to_string(),
        ParamValue::Number(v) => number_text(*v),
        ParamValue::Boolean(b) => b.to_string(),
        ParamValue::Files(names) => names.join(", "),
    }
}

/// Rend `body` avec `values` (EXF-PRM-002, EXF-PRM-003).
///
/// # Errors
/// [`RenderError`] : nom inconnu du schéma, valeur manquante, inattendue,
/// de mauvais type ou hors bornes. Rien n'est rendu en cas d'erreur.
pub fn render(
    kind: PromptKind,
    body: &str,
    schema: &ParamSchema,
    values: &BTreeMap<String, ParamValue>,
) -> Result<String, RenderError> {
    if let Some(name) = values.keys().find(|n| schema.get(n).is_none()) {
        return Err(RenderError::UnexpectedValue(name.clone()));
    }
    let mut resolved: BTreeMap<&str, ParamValue> = BTreeMap::new();
    for (name, spec) in schema.params() {
        let v = match values.get(name) {
            Some(v) => v.clone(),
            None => match spec.rule.default_value() {
                Some(d) => d,
                None => continue,
            },
        };
        check_value(name, &spec.rule, &v)?;
        resolved.insert(name, v);
    }
    check_python_encoding(kind, body)?;
    check_python_placements(kind, body)?;
    let mut out = String::with_capacity(body.len());
    let mut last = 0;
    for p in placeholders(body) {
        if schema.get(p.name).is_none() {
            return Err(RenderError::UnknownPlaceholder(p.name.to_owned()));
        }
        let v = resolved
            .get(p.name)
            .ok_or_else(|| RenderError::Missing(p.name.to_owned()))?;
        out.push_str(&body[last..p.start]);
        match kind {
            PromptKind::Code | PromptKind::Setup => out.push_str(&python_literal(v)),
            PromptKind::Text => out.push_str(&text_value(v)),
        }
        last = p.end;
    }
    out.push_str(&body[last..]);
    // Un paramètre du schéma sans valeur ni défaut est manquant même si le
    // modèle ne le référence pas : le formulaire l'exige (EXF-RUN-013).
    if let Some(name) = schema
        .params()
        .keys()
        .find(|n| !resolved.contains_key(n.as_str()))
    {
        return Err(RenderError::Missing(name.clone()));
    }
    // Un littéral n'introduit ni fin de ligne ni `#` : le rendu déclare le
    // même encodage que le modèle. Vérifié de nouveau, par prudence, sur ce
    // qui sera écrit dans `main.py`.
    check_python_encoding(kind, &out)?;
    Ok(out)
}

/// Raison qui empêche de lancer un prompt (EXF-PRJ-003, EXF-PRM-004).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LaunchBlocker {
    /// Le projet n'a pas de dossier de sortie (EXF-PRJ-003).
    OutputDirMissing,
    /// Prompt `text` sans exécuteur désigné dans son projet (EXF-PRM-004).
    NoExecutor,
    /// Prompt ou projet archivé.
    Archived,
}

/// Raisons qui empêchent de lancer `prompt` dans `project`, dans un ordre
/// stable ; vide : lançable du point de vue du projet et du prompt.
#[must_use]
pub fn launch_blockers(project: &Project, prompt: &Prompt) -> Vec<LaunchBlocker> {
    let mut out = Vec::new();
    if project.output_dir.is_none() {
        out.push(LaunchBlocker::OutputDirMissing);
    }
    if prompt.kind == PromptKind::Text && project.executor_prompt_id.is_none() {
        out.push(LaunchBlocker::NoExecutor);
    }
    if project.archived_at.is_some() || prompt.archived_at.is_some() {
        out.push(LaunchBlocker::Archived);
    }
    out
}
