//! Validation des requêtes REST reçues par le faux Colab contre la copie
//! épinglée des documents de découverte (ENF-COL-010, 04 §1 et §8).
//!
//! Règles tirées du contrat machine, sans ajout :
//! - méthode HTTP et chemin (`flatPath`, un segment par variable) ;
//! - paramètres de requête déclarés par la méthode, avec leur type
//!   (`boolean`, `integer`, `google-duration`) ; `requestId` au format UUID4
//!   et `runtimeId` conforme à RFC-1034, comme le disent leurs descriptions ;
//! - corps : seulement si la méthode déclare `request`, objet JSON validé
//!   contre le schéma (champ inconnu, type, valeur d'énumération, champ
//!   « Output only » envoyé, champ « Required. » absent).

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde_json::{Map, Value};

/// Copie épinglée v1beta (runtimes, runtimespecs, subscription).
const V1BETA: &str = include_str!("../../colab-api/contract/colaboratory-v1beta.json");
/// Copie épinglée v1 (operations).
const V1: &str = include_str!("../../colab-api/contract/colaboratory-v1.json");

/// Segment d'un `flatPath` : littéral, ou variable avec préfixe et suffixe
/// (`{operationsId}:wait`).
#[derive(Debug, Clone)]
enum Segment {
    Literal(String),
    Variable { prefix: String, suffix: String },
}

/// Méthode REST du contrat.
#[derive(Debug, Clone)]
pub(crate) struct MethodSpec {
    /// Identifiant du contrat (ex. `colaboratory.runtimes.create`).
    pub id: String,
    http_method: String,
    segments: Vec<Segment>,
    query: BTreeMap<String, Value>,
    request: Option<String>,
    doc: usize,
}

impl MethodSpec {
    fn literal_len(&self) -> usize {
        self.segments
            .iter()
            .map(|s| match s {
                Segment::Literal(l) => l.len(),
                Segment::Variable { prefix, suffix } => prefix.len() + suffix.len(),
            })
            .sum()
    }

    fn matches_path(&self, segments: &[&str]) -> bool {
        self.segments.len() == segments.len()
            && self.segments.iter().zip(segments).all(|(t, s)| match t {
                Segment::Literal(l) => l == s,
                Segment::Variable { prefix, suffix } => {
                    s.len() > prefix.len() + suffix.len()
                        && s.starts_with(prefix.as_str())
                        && s.ends_with(suffix.as_str())
                }
            })
    }
}

/// Contrat épinglé chargé.
#[derive(Debug)]
pub(crate) struct Contract {
    methods: Vec<MethodSpec>,
    schemas: Vec<Map<String, Value>>,
    /// Révision des documents (identique pour v1beta et v1).
    pub revision: String,
}

/// Contrat épinglé, chargé une fois. Une copie illisible est une erreur de
/// construction du dépôt : le test échoue avec le message.
pub(crate) fn pinned() -> &'static Contract {
    static CONTRACT: OnceLock<Contract> = OnceLock::new();
    CONTRACT.get_or_init(|| match Contract::load(&[V1BETA, V1]) {
        Ok(c) => c,
        Err(e) => panic!("copie épinglée du contrat illisible : {e}"),
    })
}

fn parse_flat_path(flat: &str) -> Vec<Segment> {
    flat.split('/')
        .map(|s| match (s.find('{'), s.find('}')) {
            (Some(open), Some(close)) if open < close => Segment::Variable {
                prefix: s[..open].to_owned(),
                suffix: s[close + 1..].to_owned(),
            },
            _ => Segment::Literal(s.to_owned()),
        })
        .collect()
}

fn collect_methods(resources: &Map<String, Value>, doc: usize, out: &mut Vec<MethodSpec>) {
    for resource in resources.values() {
        if let Some(methods) = resource.get("methods").and_then(Value::as_object) {
            for m in methods.values() {
                let get = |k: &str| m.get(k).and_then(Value::as_str).unwrap_or_default();
                let query = m
                    .get("parameters")
                    .and_then(Value::as_object)
                    .map(|p| {
                        p.iter()
                            .filter(|(_, v)| {
                                v.get("location").and_then(Value::as_str) == Some("query")
                            })
                            .map(|(k, v)| (k.clone(), v.clone()))
                            .collect()
                    })
                    .unwrap_or_default();
                out.push(MethodSpec {
                    id: get("id").to_owned(),
                    http_method: get("httpMethod").to_owned(),
                    segments: parse_flat_path(get("flatPath")),
                    query,
                    request: m
                        .get("request")
                        .and_then(|r| r.get("$ref"))
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    doc,
                });
            }
        }
        if let Some(sub) = resource.get("resources").and_then(Value::as_object) {
            collect_methods(sub, doc, out);
        }
    }
}

impl Contract {
    fn load(docs: &[&str]) -> Result<Self, String> {
        let mut methods = Vec::new();
        let mut schemas = Vec::new();
        let mut revision = String::new();
        for (i, text) in docs.iter().enumerate() {
            let v: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
            let resources = v
                .get("resources")
                .and_then(Value::as_object)
                .ok_or("`resources` absent")?;
            collect_methods(resources, i, &mut methods);
            schemas.push(
                v.get("schemas")
                    .and_then(Value::as_object)
                    .cloned()
                    .ok_or("`schemas` absent")?,
            );
            v.get("revision")
                .and_then(Value::as_str)
                .ok_or("`revision` absent")?
                .clone_into(&mut revision);
        }
        // Le plus spécifique d'abord : `operations/{id}:wait` avant `operations/{id}`.
        methods.sort_by_key(|m| std::cmp::Reverse(m.literal_len()));
        Ok(Self {
            methods,
            schemas,
            revision,
        })
    }

    /// Valide une requête ; rend la méthode du contrat ou la liste des écarts.
    pub(crate) fn check(
        &self,
        method: &str,
        path: &str,
        query: &[(String, String)],
        body: &[u8],
    ) -> Result<&MethodSpec, Vec<String>> {
        let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        let Some(spec) = self
            .methods
            .iter()
            .find(|m| m.http_method == method && m.matches_path(&segments))
        else {
            return Err(vec![format!(
                "{method} {path} : aucune méthode du contrat épinglé (révision {})",
                self.revision
            )]);
        };
        let mut out = Vec::new();
        for (k, v) in query {
            match spec.query.get(k) {
                None => out.push(format!(
                    "{} : paramètre de requête « {k} » absent du contrat",
                    spec.id
                )),
                Some(p) => check_param(&spec.id, k, v, p, &mut out),
            }
        }
        match (&spec.request, body.is_empty()) {
            (None, true) => {}
            (None, false) => out.push(format!("{} : corps envoyé, le contrat n'en a pas", spec.id)),
            (Some(r), true) => out.push(format!("{} : corps {r} attendu, absent", spec.id)),
            (Some(r), false) => match serde_json::from_slice::<Value>(body) {
                Ok(v) => self.check_ref(spec.doc, r, &v, r, &mut out),
                Err(e) => out.push(format!("{} : corps JSON invalide : {e}", spec.id)),
            },
        }
        if out.is_empty() { Ok(spec) } else { Err(out) }
    }

    fn check_ref(&self, doc: usize, name: &str, v: &Value, at: &str, out: &mut Vec<String>) {
        match self.schemas.get(doc).and_then(|s| s.get(name)) {
            Some(schema) => self.check_schema(doc, schema, v, at, out),
            None => out.push(format!("{at} : schéma {name} absent du contrat")),
        }
    }

    fn check_schema(&self, doc: usize, schema: &Value, v: &Value, at: &str, out: &mut Vec<String>) {
        if let Some(r) = schema.get("$ref").and_then(Value::as_str) {
            return self.check_ref(doc, r, v, at, out);
        }
        let ty = schema.get("type").and_then(Value::as_str).unwrap_or("any");
        match ty {
            "object" => self.check_object(doc, schema, v, at, out),
            "array" => match (v.as_array(), schema.get("items")) {
                (Some(items), Some(item_schema)) => {
                    for (i, item) in items.iter().enumerate() {
                        self.check_schema(doc, item_schema, item, &format!("{at}[{i}]"), out);
                    }
                }
                _ => out.push(format!("{at} : tableau attendu")),
            },
            "string" => match v.as_str() {
                Some(s) => {
                    if let Some(values) = schema.get("enum").and_then(Value::as_array)
                        && !values.iter().any(|e| e.as_str() == Some(s))
                    {
                        out.push(format!(
                            "{at} : valeur « {s} » hors de l'énumération du contrat"
                        ));
                    }
                }
                None => out.push(format!("{at} : chaîne attendue")),
            },
            "boolean" if !v.is_boolean() => out.push(format!("{at} : booléen attendu")),
            "integer" | "number" if !v.is_number() => out.push(format!("{at} : nombre attendu")),
            _ => {}
        }
    }

    fn check_object(&self, doc: usize, schema: &Value, v: &Value, at: &str, out: &mut Vec<String>) {
        let Some(obj) = v.as_object() else {
            out.push(format!("{at} : objet attendu"));
            return;
        };
        if let Some(props) = schema.get("properties").and_then(Value::as_object) {
            for (k, val) in obj {
                let here = format!("{at}.{k}");
                match props.get(k) {
                    None => out.push(format!("{here} : champ inconnu du contrat")),
                    Some(p) if p.get("readOnly").and_then(Value::as_bool) == Some(true) => {
                        out.push(format!("{here} : champ « Output only » envoyé"));
                    }
                    Some(p) => self.check_schema(doc, p, val, &here, out),
                }
            }
            for (k, p) in props {
                let required = p
                    .get("description")
                    .and_then(Value::as_str)
                    .is_some_and(|d| d.starts_with("Required."));
                let output_only = p.get("readOnly").and_then(Value::as_bool) == Some(true);
                if required && !output_only && !obj.contains_key(k) {
                    out.push(format!("{at}.{k} : champ « Required. » absent"));
                }
            }
        } else if let Some(extra) = schema.get("additionalProperties") {
            for (k, val) in obj {
                self.check_schema(doc, extra, val, &format!("{at}.{k}"), out);
            }
        }
    }
}

fn check_param(method: &str, name: &str, value: &str, spec: &Value, out: &mut Vec<String>) {
    let ty = spec.get("type").and_then(Value::as_str).unwrap_or("string");
    let format = spec.get("format").and_then(Value::as_str);
    let ok = match (ty, format) {
        ("boolean", _) => value == "true" || value == "false",
        ("integer", _) => value.parse::<i64>().is_ok(),
        ("string", Some("google-duration")) => is_google_duration(value),
        _ => true,
    };
    if !ok {
        out.push(format!(
            "{method} : paramètre « {name} » = « {value} » non conforme au type {ty}{}",
            format.map(|f| format!(" ({f})")).unwrap_or_default()
        ));
    }
    // Contraintes écrites dans la description des paramètres de `create`.
    if method == "colaboratory.runtimes.create" {
        if name == "requestId" && !is_uuid4(value) {
            out.push(format!(
                "{method} : requestId « {value} » n'est pas un UUID4"
            ));
        }
        if name == "runtimeId" && !is_rfc1034_label(value) {
            out.push(format!(
                "{method} : runtimeId « {value} » non conforme à RFC-1034"
            ));
        }
    }
}

/// `google-duration` en JSON : secondes décimales suivies de `s` (`30s`, `1.5s`).
fn is_google_duration(v: &str) -> bool {
    let Some(num) = v.strip_suffix('s') else {
        return false;
    };
    let mut parts = num.splitn(2, '.');
    let secs = parts.next().unwrap_or_default();
    let frac = parts.next();
    !secs.is_empty()
        && secs.bytes().all(|b| b.is_ascii_digit())
        && frac
            .is_none_or(|f| !f.is_empty() && f.len() <= 9 && f.bytes().all(|b| b.is_ascii_digit()))
}

/// UUID version 4, forme canonique (8-4-4-4-12, minuscules ou majuscules).
fn is_uuid4(v: &str) -> bool {
    let groups: Vec<&str> = v.split('-').collect();
    let lens = [8, 4, 4, 4, 12];
    groups.len() == 5
        && groups
            .iter()
            .zip(lens)
            .all(|(g, n)| g.len() == n && g.bytes().all(|b| b.is_ascii_hexdigit()))
        && groups[2].starts_with('4')
        && groups[3]
            .chars()
            .next()
            .is_some_and(|c| matches!(c.to_ascii_lowercase(), '8' | '9' | 'a' | 'b'))
}

/// RFC-1034 tel que décrit par le contrat : 1 à 63 caractères, minuscules,
/// chiffres et tirets, commence par une lettre, finit par une lettre ou un chiffre.
fn is_rfc1034_label(v: &str) -> bool {
    let b = v.as_bytes();
    !b.is_empty()
        && b.len() <= 63
        && b.iter()
            .all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        && b[0].is_ascii_lowercase()
        && b[b.len() - 1] != b'-'
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    const UUID: &str = "0b7c2a5e-3f1d-4c2b-9a7e-1d2c3b4a5f60";
    const BODY: &str = r#"{"runtimeSpec":{"variant":"VARIANT_CPU","accelerator":"NONE","shape":"SHAPE_STANDARD"}}"#;

    #[test]
    fn enf_col_010_valid_create_passes() {
        let c = pinned();
        assert_eq!(c.revision, "20261210");
        let spec = c
            .check(
                "POST",
                "/v1beta/runtimes",
                &q(&[("runtimeId", "cv-abc"), ("requestId", UUID)]),
                BODY.as_bytes(),
            )
            .unwrap();
        assert_eq!(spec.id, "colaboratory.runtimes.create");
    }

    #[test]
    fn enf_col_010_unknown_body_field_is_a_violation() {
        let body = r#"{"runtimeSpec":{"variant":"VARIANT_CPU","accelerator":"NONE","shape":"SHAPE_STANDARD"},"gpuCount":1}"#;
        let errs = pinned()
            .check(
                "POST",
                "/v1beta/runtimes",
                &q(&[("requestId", UUID)]),
                body.as_bytes(),
            )
            .unwrap_err();
        assert!(
            errs.iter()
                .any(|e| e.contains("gpuCount") && e.contains("inconnu")),
            "{errs:?}"
        );
    }

    #[test]
    fn enf_col_010_unknown_query_param_bad_uuid_output_only_and_missing_required() {
        let c = pinned();
        let errs = c
            .check(
                "DELETE",
                "/v1beta/runtimes/cv-a",
                &q(&[("force", "true")]),
                b"",
            )
            .unwrap_err();
        assert!(errs[0].contains("force"), "{errs:?}");
        let errs = c
            .check(
                "POST",
                "/v1beta/runtimes",
                &q(&[("requestId", "pas-un-uuid")]),
                BODY.as_bytes(),
            )
            .unwrap_err();
        assert!(errs[0].contains("UUID4"), "{errs:?}");
        let body =
            r#"{"runtimeSpec":{"variant":"VARIANT_CPU","accelerator":"NONE"},"connectionInfo":{}}"#;
        let errs = c
            .check("POST", "/v1beta/runtimes", &[], body.as_bytes())
            .unwrap_err();
        assert!(
            errs.iter()
                .any(|e| e.contains("shape") && e.contains("Required")),
            "{errs:?}"
        );
        assert!(
            errs.iter()
                .any(|e| e.contains("connectionInfo") && e.contains("Output only")),
            "{errs:?}"
        );
        let errs = c
            .check("POST", "/v1beta/runtimes", &[], br#"{"runtimeSpec":{"variant":"VARIANT_QPU","accelerator":"NONE","shape":"SHAPE_STANDARD"}}"#)
            .unwrap_err();
        assert!(errs[0].contains("VARIANT_QPU"), "{errs:?}");
    }

    #[test]
    fn enf_col_010_paths_and_wait_duration() {
        let c = pinned();
        assert_eq!(
            c.check(
                "GET",
                "/v1/operations/abc:wait",
                &q(&[("timeout", "30s")]),
                b""
            )
            .unwrap()
            .id,
            "colaboratory.operations.wait"
        );
        assert_eq!(
            c.check("GET", "/v1/operations/abc", &[], b"").unwrap().id,
            "colaboratory.operations.get"
        );
        assert!(
            c.check(
                "GET",
                "/v1/operations/abc:wait",
                &q(&[("timeout", "30")]),
                b""
            )
            .is_err()
        );
        assert!(c.check("GET", "/v1beta/runtimes/a/b", &[], b"").is_err());
        assert!(c.check("PATCH", "/v1beta/runtimes/a", &[], b"").is_err());
        assert!(c.check("GET", "/v1beta/subscription", &[], b"{}").is_err());
    }
}
