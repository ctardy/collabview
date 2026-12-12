"""Sonde de l'étape 0 (jalon 0) : appels en LECTURE SEULE à l'API Colab.

Vérifie :
- EXF-VAL-001 : niveau d'abonnement (GET v1beta/subscription)
- EXF-VAL-002 : types de runtime et éligibilité (GET v1beta/runtimespecs)
- EXF-VAL-010 : liste des runtimes visibles par l'API (GET v1beta/runtimes)
- EXF-VAL-013 : champs de la réponse de jeton (durée du jeton de rafraîchissement ?)
- EXF-VAL-003 : le secret client est-il requis à l'échange du code ?

Principes :
- Bibliothèque standard Python uniquement (3.10+).
- OAuth 2.0 application de bureau : PKCE S256, `state` vérifié, redirection
  loopback 127.0.0.1 sur port éphémère, navigateur du système.
- Les jetons restent en mémoire : jamais écrits ni affichés (masqués).
- Réponses brutes écrites dans --sortie, qui doit être HORS du dépôt Git.
- Fail-fast : toute erreur HTTP ou de protocole arrête la sonde, corps affiché.

Usage :
    python -I sonde_jalon0.py --client <client Desktop .json> --sortie <dossier hors dépôt>
                              [--scope readonly|full] [--avec-secret]

Sans --avec-secret, le code est échangé SANS secret client. Si Google le refuse,
la sonde s'arrête en le disant : relancer avec --avec-secret (le code est à usage unique).
"""

from __future__ import annotations

import argparse
import base64
import datetime as dt
import hashlib
import http.server
import json
import pathlib
import secrets
import sys
import urllib.error
import urllib.parse
import urllib.request
import webbrowser

API = "https://colaboratory.googleapis.com/"
AUTH_URL = "https://accounts.google.com/o/oauth2/v2/auth"
TOKEN_URL = "https://oauth2.googleapis.com/token"
SCOPES = {
    "readonly": "https://www.googleapis.com/auth/colaboratory.readonly",
    "full": "https://www.googleapis.com/auth/colaboratory",
}
SECRET_FIELDS = {"access_token", "refresh_token", "id_token", "token"}
LOGIN_TIMEOUT_S = 300
HTTP_TIMEOUT_S = 30


class SondeError(Exception):
    """Échec explicite de la sonde (fail-fast)."""


def log(event: str, **fields) -> None:
    """Journal structuré JSON sur stderr. Ne jamais y passer de secret."""
    rec = {"ts": dt.datetime.now(dt.timezone.utc).isoformat(), "event": event, **fields}
    print(json.dumps(rec, ensure_ascii=False), file=sys.stderr, flush=True)


def mask(obj):
    if isinstance(obj, dict):
        return {k: (f"<masqué, {len(str(v))} car.>" if k in SECRET_FIELDS else mask(v)) for k, v in obj.items()}
    if isinstance(obj, list):
        return [mask(v) for v in obj]
    return obj


def request_json(req: urllib.request.Request) -> dict:
    try:
        with urllib.request.urlopen(req, timeout=HTTP_TIMEOUT_S) as r:
            return json.loads(r.read() or b"{}")
    except urllib.error.HTTPError as e:
        body = e.read().decode("utf-8", "replace")
        log("http_error", method=req.get_method(), url=req.full_url, status=e.code, body=body[:2000])
        raise SondeError(f"HTTP {e.code} sur {req.get_method()} {req.full_url} :\n{body}") from None


def load_client(path: pathlib.Path) -> tuple[str, str | None]:
    data = json.loads(path.read_text(encoding="utf-8"))
    if "installed" not in data:
        raise SondeError("Ce fichier n'est pas un client OAuth « Desktop app » (clé 'installed' absente).")
    return data["installed"]["client_id"], data["installed"].get("client_secret")


def wait_for_code(scope: str, client_id: str) -> tuple[str, str, str]:
    """Ouvre le navigateur et attend la redirection. Retourne (code, redirect_uri, verifier)."""
    verifier = secrets.token_urlsafe(64)
    challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).rstrip(b"=").decode()
    state = secrets.token_urlsafe(24)
    received: dict[str, str] = {}

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):  # noqa: N802
            received.update({k: v[0] for k, v in urllib.parse.parse_qs(urllib.parse.urlparse(self.path).query).items()})
            self.send_response(200)
            self.send_header("Content-Type", "text/plain; charset=utf-8")
            self.end_headers()
            self.wfile.write("Connexion reçue. Vous pouvez fermer cet onglet.".encode())

        def log_message(self, *args):  # l'URL contient le code : pas de journal HTTP
            pass

    srv = http.server.HTTPServer(("127.0.0.1", 0), Handler)
    srv.timeout = LOGIN_TIMEOUT_S
    redirect = f"http://127.0.0.1:{srv.server_address[1]}"
    url = AUTH_URL + "?" + urllib.parse.urlencode({
        "client_id": client_id, "redirect_uri": redirect, "response_type": "code",
        "scope": scope, "state": state, "code_challenge": challenge,
        "code_challenge_method": "S256", "access_type": "offline", "prompt": "consent",
    })
    log("login_start", port=srv.server_address[1], scope=scope)
    print(f"\nSi le navigateur ne s'ouvre pas, ouvrez :\n{url}\n", file=sys.stderr)
    webbrowser.open(url)
    try:
        srv.handle_request()
    finally:
        srv.server_close()

    if not received:
        raise SondeError(f"Aucune réponse de Google en {LOGIN_TIMEOUT_S} s.")
    if received.get("state") != state:
        raise SondeError("Paramètre `state` invalide : connexion refusée.")
    if "error" in received:
        raise SondeError(f"Google a refusé la connexion : {received['error']}")
    return received["code"], redirect, verifier


def exchange(code: str, redirect: str, verifier: str, client_id: str, client_secret: str | None) -> dict:
    data = {"code": code, "client_id": client_id, "redirect_uri": redirect,
            "grant_type": "authorization_code", "code_verifier": verifier}
    if client_secret is not None:
        data["client_secret"] = client_secret
    req = urllib.request.Request(TOKEN_URL, data=urllib.parse.urlencode(data).encode(), method="POST")
    req.add_header("Content-Type", "application/x-www-form-urlencoded")
    try:
        tok = request_json(req)
    except SondeError as e:
        if client_secret is None:
            raise SondeError(f"Échange refusé SANS secret client (constat pour EXF-VAL-003). "
                             f"Relancer avec --avec-secret.\n{e}") from None
        raise
    log("token_exchange_ok", with_client_secret=client_secret is not None, fields=sorted(tok))
    return tok


def api_get(path: str, token: str) -> dict:
    req = urllib.request.Request(API + path, method="GET")
    req.add_header("Authorization", f"Bearer {token}")
    body = request_json(req)
    log("api_call_ok", path=path)
    return body


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--client", required=True, type=pathlib.Path, help="Fichier JSON du client OAuth Desktop")
    ap.add_argument("--sortie", required=True, type=pathlib.Path, help="Dossier de sortie, hors du dépôt")
    ap.add_argument("--scope", choices=SCOPES, default="readonly")
    ap.add_argument("--avec-secret", action="store_true", help="Envoyer le secret client à l'échange du code")
    args = ap.parse_args()

    repo = pathlib.Path(__file__).resolve().parents[3]
    out = args.sortie.resolve()
    if (repo / ".git").exists() and (out == repo or repo in out.parents):
        raise SondeError(f"Dossier de sortie dans le dépôt Git ({repo}) : refusé.")
    out.mkdir(parents=True, exist_ok=True)

    client_id, client_secret = load_client(args.client)
    if args.avec_secret and not client_secret:
        raise SondeError("--avec-secret demandé, mais le fichier client n'a pas de secret.")

    code, redirect, verifier = wait_for_code(SCOPES[args.scope], client_id)
    tok = exchange(code, redirect, verifier, client_id, client_secret if args.avec_secret else None)

    stamp = dt.datetime.now().strftime("%Y%m%d-%H%M%S")
    results = {
        "horodatage": stamp,
        "scope": args.scope,
        "secret_client_envoye": args.avec_secret,
        "reponse_jeton_masquee": mask(tok),
        "subscription": api_get("v1beta/subscription", tok["access_token"]),
        "runtimespecs": api_get("v1beta/runtimespecs", tok["access_token"]),
        "runtimes": api_get("v1beta/runtimes", tok["access_token"]),
    }
    f = out / f"sonde-jalon0-{stamp}.json"
    f.write_text(json.dumps(results, ensure_ascii=False, indent=2), encoding="utf-8")
    log("done", fichier=str(f))
    print(json.dumps(results, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8")
    try:
        sys.exit(main())
    except SondeError as e:
        log("sonde_failed", error=str(e).splitlines()[0])
        print(f"\nÉCHEC : {e}", file=sys.stderr)
        sys.exit(1)
