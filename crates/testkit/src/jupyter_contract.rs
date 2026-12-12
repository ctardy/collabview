//! Validation des requêtes reçues par le faux runtime contre le contrat
//! Jupyter observé (`crates/colab-api/contract/jupyter-observed/`,
//! ENF-COL-012).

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
}

#[derive(Debug)]
struct Request {
    route: JupyterRoute,
    method: String,
    path: Option<String>,
    path_prefix: Option<String>,
    body_json: bool,
    variants: Vec<Value>,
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
                other => return Err(format!("requête inconnue : {other:?}")),
            };
            requests.push(Request {
                route,
                method: s("method").ok_or("method absent")?,
                path: s("path"),
                path_prefix: s("path_prefix"),
                body_json: s("body").as_deref() == Some("json"),
                variants: r
                    .get("variants")
                    .and_then(Value::as_array)
                    .cloned()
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
        range: Option<&str>,
        body: &[u8],
    ) -> Result<JupyterRoute, Vec<String>> {
        let Some(req) = self.requests.iter().find(|r| {
            r.method == method
                && (r.path.as_deref() == Some(path)
                    || r.path_prefix
                        .as_deref()
                        .is_some_and(|p| path.starts_with(p)))
        }) else {
            return Err(vec![format!(
                "{method} {path} : absent du contrat Jupyter observé"
            )]);
        };
        let mut out = Vec::new();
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
                Ok(v) => check_variants(&req.variants, &v, &mut out),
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

    #[test]
    fn enf_col_012_put_without_type_is_a_violation() {
        let errs = observed()
            .check(
                "PUT",
                "/api/contents/content/a.txt",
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
                None,
                br#"{"type":"directory"}"#
            ),
            Ok(JupyterRoute::ContentsPut)
        );
        assert_eq!(
            o.check(
                "PUT",
                "/api/contents/content/a",
                None,
                br#"{"type":"file","format":"base64","content":"QQ==","chunk":-1}"#
            ),
            Ok(JupyterRoute::ContentsPut)
        );
        assert_eq!(
            o.check("GET", "/files/a", Some("bytes=2-5"), b""),
            Ok(JupyterRoute::FilesGet)
        );
        assert_eq!(
            o.check("GET", "/api/contents", None, b""),
            Ok(JupyterRoute::ContentsGet)
        );
        assert_eq!(
            o.check("GET", "/api/status", None, b""),
            Ok(JupyterRoute::Status)
        );
    }

    #[test]
    fn enf_col_012_deviations_are_violations() {
        let o = observed();
        assert!(o.check("POST", "/api/kernels", None, b"{}").is_err());
        assert!(
            o.check(
                "PUT",
                "/api/contents/a",
                None,
                br#"{"type":"file","format":"base64","content":"QQ==","chunk":0}"#
            )
            .is_err()
        );
        assert!(
            o.check(
                "PUT",
                "/api/contents/a",
                None,
                br#"{"type":"directory","content":""}"#
            )
            .is_err()
        );
        assert!(
            o.check(
                "PUT",
                "/api/contents/a",
                None,
                br#"{"type":"file","format":"json","content":"x"}"#
            )
            .is_err()
        );
        assert!(o.check("GET", "/files/a", Some("bytes=-5"), b"").is_err());
        assert!(o.check("DELETE", "/api/contents/a", None, b"x").is_err());
    }
}
