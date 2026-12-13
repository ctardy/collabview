//! Validation des requêtes reçues par le faux runtime contre le contrat
//! Jupyter observé (`crates/colab-api/contract/jupyter-observed/`,
//! ENF-COL-012). Jalon 5, lot A : routes du noyau (`POST /api/kernels`,
//! `GET /api/kernels/{id}`, WebSocket `GET /api/kernels/{id}/channels`
//! avec le paramètre `colab-runtime-proxy-token`).

use std::sync::OnceLock;

use serde_json::Value;

const OBSERVED: &str = include_str!("../../colab-api/contract/jupyter-observed/contract.json");

/// Requête du contrat observé (`id` du fichier).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JupyterRoute {
    Status,
    ContentsGet,
    ContentsPut,
    ContentsDelete,
    FilesGet,
    KernelsCreate,
    KernelGet,
    KernelChannels,
}

#[derive(Debug)]
struct Request {
    route: JupyterRoute,
    method: String,
    path: Option<String>,
    path_prefix: Option<String>,
    /// Chemin à segments, `*` = un segment quelconque non vide.
    path_pattern: Option<String>,
    body_json: bool,
    variants: Vec<Value>,
    /// Champs d'un corps JSON sans variantes (`required`, `allowed`).
    body_fields: Option<Value>,
    /// Paramètres de requête exigés (aucun admis par défaut).
    query: Vec<String>,
}

/// Contrat observé chargé.
#[derive(Debug)]
pub(crate) struct Observed {
    requests: Vec<Request>,
    /// En-tête du jeton du proxy.
    pub token_header: String,
}

pub(crate) fn observed() -> &'static Observed {
    static OBS: OnceLock<Observed> = OnceLock::new();
    OBS.get_or_init(|| match Observed::load(OBSERVED) {
        Ok(o) => o,
        Err(e) => panic!("contrat Jupyter observé illisible : {e}"),
    })
}

fn matches_pattern(pattern: &str, path: &str) -> bool {
    let p: Vec<&str> = pattern.split('/').collect();
    let a: Vec<&str> = path.split('/').collect();
    p.len() == a.len()
        && p.iter()
            .zip(&a)
            .all(|(p, a)| if *p == "*" { !a.is_empty() } else { p == a })
}

impl Observed {
    fn load(text: &str) -> Result<Self, String> {
        let v: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let token_header = v
            .get("proxy_token_header")
            .and_then(Value::as_str)
            .ok_or("proxy_token_header absent")?
            .to_owned();
        let mut requests = Vec::new();
        for r in v
            .get("requests")
            .and_then(Value::as_array)
            .ok_or("requests absent")?
        {
            let s = |k: &str| r.get(k).and_then(Value::as_str).map(str::to_owned);
            let route = match s("id").as_deref() {
                Some("status") => JupyterRoute::Status,
                Some("contents_get") => JupyterRoute::ContentsGet,
                Some("contents_put") => JupyterRoute::ContentsPut,
                Some("contents_delete") => JupyterRoute::ContentsDelete,
                Some("files_get") => JupyterRoute::FilesGet,
                Some("kernels_create") => JupyterRoute::KernelsCreate,
                Some("kernel_get") => JupyterRoute::KernelGet,
                Some("kernel_channels") => JupyterRoute::KernelChannels,
                other => return Err(format!("requête inconnue : {other:?}")),
            };
            requests.push(Request {
                route,
                method: s("method").ok_or("method absent")?,
                path: s("path"),
                path_prefix: s("path_prefix"),
                path_pattern: s("path_pattern"),
                body_json: s("body").as_deref() == Some("json"),
                variants: r
                    .get("variants")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default(),
                body_fields: r.get("body_fields").cloned(),
                query: r
                    .get("query")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default(),
            });
        }
        Ok(Self {
            requests,
            token_header,
        })
    }

    /// Valide une requête faite au runtime (`path` sans le préfixe du
    /// runtime) ; rend la route ou les écarts.
    pub(crate) fn check(
        &self,
        method: &str,
        path: &str,
        query: &[(String, String)],
        range: Option<&str>,
        body: &[u8],
    ) -> Result<JupyterRoute, Vec<String>> {
        let Some(req) = self.requests.iter().find(|r| {
            r.method == method
                && (r.path.as_deref() == Some(path)
                    || r.path_prefix
                        .as_deref()
                        .is_some_and(|p| path.starts_with(p))
                    || r.path_pattern
                        .as_deref()
                        .is_some_and(|p| matches_pattern(p, path)))
        }) else {
            return Err(vec![format!(
                "{method} {path} : absent du contrat Jupyter observé"
            )]);
        };
        let mut out = Vec::new();
        for (k, _) in query {
            if !req.query.contains(k) {
                out.push(format!(
                    "{method} {path} : paramètre de requête « {k} » non observé"
                ));
            }
        }
        for k in &req.query {
            if !query.iter().any(|(q, _)| q == k) {
                out.push(format!(
                    "{method} {path} : paramètre de requête « {k} » absent"
                ));
            }
        }
        if range.is_some() && req.route != JupyterRoute::FilesGet {
            out.push(format!("{method} {path} : en-tête Range hors de /files/"));
        }
        if let Some(r) = range
            && !is_byte_range(r)
        {
            out.push(format!(
                "Range « {r} » : forme bytes=<début>-<fin> attendue"
            ));
        }
        if req.body_json {
            match serde_json::from_slice::<Value>(body) {
                Ok(v) => match &req.body_fields {
                    Some(fields) => check_fields(fields, &v, method, path, &mut out),
                    None => check_variants(&req.variants, &v, &mut out),
                },
                Err(e) => out.push(format!("{method} {path} : corps JSON invalide : {e}")),
            }
        } else if !body.is_empty() {
            out.push(format!("{method} {path} : corps inattendu"));
        }
        if out.is_empty() {
            Ok(req.route)
        } else {
            Err(out)
        }
    }
}

fn check_fields(fields: &Value, v: &Value, method: &str, path: &str, out: &mut Vec<String>) {
    let Some(obj) = v.as_object() else {
        out.push(format!("{method} {path} : objet JSON attendu"));
        return;
    };
    let list = |k: &str| -> Vec<&str> {
        fields
            .get(k)
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default()
    };
    for k in list("required") {
        if !obj.contains_key(k) {
            out.push(format!("{method} {path} : champ `{k}` absent"));
        }
    }
    let allowed = list("allowed");
    for k in obj.keys() {
        if !allowed.contains(&k.as_str()) {
            out.push(format!("{method} {path} : champ `{k}` non observé"));
        }
    }
}

fn check_variants(variants: &[Value], v: &Value, out: &mut Vec<String>) {
    let Some(obj) = v.as_object() else {
        out.push("PUT contents : objet JSON attendu".to_owned());
        return;
    };
    let Some(ty) = obj.get("type").and_then(Value::as_str) else {
        out.push("PUT contents : champ `type` absent".to_owned());
        return;
    };
    let Some(variant) = variants
        .iter()
        .find(|x| x.get("type").and_then(Value::as_str) == Some(ty))
    else {
        out.push(format!("PUT contents : type « {ty} » non observé"));
        return;
    };
    let list = |k: &str| -> Vec<&str> {
        variant
            .get(k)
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default()
    };
    for k in list("required") {
        if !obj.contains_key(k) {
            out.push(format!("PUT contents ({ty}) : champ `{k}` absent"));
        }
    }
    let allowed = list("allowed");
    for k in obj.keys() {
        if !allowed.contains(&k.as_str()) {
            out.push(format!("PUT contents ({ty}) : champ `{k}` non observé"));
        }
    }
    if let Some(f) = obj.get("format") {
        let formats = list("format");
        if !f.as_str().is_some_and(|f| formats.contains(&f)) {
            out.push(format!("PUT contents ({ty}) : format {f} non observé"));
        }
    }
    if let Some(c) = obj.get("chunk")
        && !c.as_i64().is_some_and(|n| n >= 1 || n == -1)
    {
        out.push(format!(
            "PUT contents ({ty}) : chunk {c} hors de 1, 2, … ou -1"
        ));
    }
    if obj.contains_key("content") && !obj.get("content").is_some_and(Value::is_string) {
        out.push(format!(
            "PUT contents ({ty}) : `content` doit être une chaîne"
        ));
    }
}

fn is_byte_range(r: &str) -> bool {
    let Some(spec) = r.strip_prefix("bytes=") else {
        return false;
    };
    let Some((a, b)) = spec.split_once('-') else {
        return false;
    };
    let digits = |s: &str| s.bytes().all(|c| c.is_ascii_digit());
    !a.is_empty() && digits(a) && digits(b)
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

    #[test]
    fn enf_col_012_put_without_type_is_a_violation() {
        let errs = observed()
            .check(
                "PUT",
                "/api/contents/content/a.txt",
                &[],
                None,
                br#"{"format":"base64","content":"QQ=="}"#,
            )
            .unwrap_err();
        assert!(errs[0].contains("`type` absent"), "{errs:?}");
    }

    #[test]
    fn enf_col_012_observed_requests_pass() {
        let o = observed();
        assert_eq!(o.token_header, "X-Colab-Runtime-Proxy-Token");
        assert_eq!(
            o.check(
                "PUT",
                "/api/contents/content/d",
                &[],
                None,
                br#"{"type":"directory"}"#
            ),
            Ok(JupyterRoute::ContentsPut)
        );
        assert_eq!(
            o.check(
                "PUT",
                "/api/contents/content/a",
                &[],
                None,
                br#"{"type":"file","format":"base64","content":"QQ==","chunk":-1}"#
            ),
            Ok(JupyterRoute::ContentsPut)
        );
        assert_eq!(
            o.check("GET", "/files/a", &[], Some("bytes=2-5"), b""),
            Ok(JupyterRoute::FilesGet)
        );
        assert_eq!(
            o.check("GET", "/api/contents", &[], None, b""),
            Ok(JupyterRoute::ContentsGet)
        );
        assert_eq!(
            o.check("GET", "/api/status", &[], None, b""),
            Ok(JupyterRoute::Status)
        );
        assert_eq!(
            o.check("POST", "/api/kernels", &[], None, br#"{"name":"python3"}"#),
            Ok(JupyterRoute::KernelsCreate)
        );
        assert_eq!(
            o.check("GET", "/api/kernels/k-1", &[], None, b""),
            Ok(JupyterRoute::KernelGet)
        );
        assert_eq!(
            o.check(
                "GET",
                "/api/kernels/k-1/channels",
                &q(&[("colab-runtime-proxy-token", "t")]),
                None,
                b""
            ),
            Ok(JupyterRoute::KernelChannels)
        );
    }

    #[test]
    fn enf_col_012_deviations_are_violations() {
        let o = observed();
        assert!(o.check("POST", "/api/kernels", &[], None, b"{}").is_err());
        assert!(
            o.check(
                "POST",
                "/api/kernels",
                &[],
                None,
                br#"{"name":"python3","path":"x"}"#
            )
            .is_err()
        );
        assert!(
            o.check("GET", "/api/kernels/k-1/channels", &[], None, b"")
                .unwrap_err()[0]
                .contains("absent"),
            "jeton en paramètre exigé"
        );
        assert!(
            o.check("GET", "/api/contents/a", &q(&[("content", "0")]), None, b"")
                .is_err()
        );
        assert!(
            o.check(
                "PUT",
                "/api/contents/a",
                &[],
                None,
                br#"{"type":"file","format":"base64","content":"QQ==","chunk":0}"#
            )
            .is_err()
        );
        assert!(
            o.check(
                "PUT",
                "/api/contents/a",
                &[],
                None,
                br#"{"type":"directory","content":""}"#
            )
            .is_err()
        );
        assert!(
            o.check(
                "PUT",
                "/api/contents/a",
                &[],
                None,
                br#"{"type":"file","format":"json","content":"x"}"#
            )
            .is_err()
        );
        assert!(
            o.check("GET", "/files/a", &[], Some("bytes=-5"), b"")
                .is_err()
        );
        assert!(
            o.check("DELETE", "/api/contents/a", &[], None, b"x")
                .is_err()
        );
    }
}
