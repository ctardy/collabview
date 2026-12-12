"""Sonde de l'étape 0 sur un VRAI runtime Colab (consomme des crédits).

Vérifie EXF-VAL-005 (durée de création, erreurs), 006 (Jupyter : status, contents,
chunk, files + Range, 404), 007 (WebSocket du noyau via le proxy), 008 (processus
détaché qui survit à la fermeture du noyau), 010 (liste des runtimes), et pour le
mode t4 la présence du GPU.

Garde-fous (non négociables) :
- durée maximale par mode (cpu : 30 min, t4 : 10 min) appliquée par un minuteur
  qui supprime le runtime puis termine le processus ;
- suppression du runtime dans un `finally`, quelle que soit l'issue ;
- vérification finale par `runtimes.list` qu'aucun runtime créé par la sonde ne reste.

Jetons : le jeton de rafraîchissement est rangé dans le coffre du système (keyring),
jamais sur disque en clair ni dans les journaux.

Dépendances : websocket-client, keyring (environnement isolé hors du dépôt).

Usage :
    python sonde_runtime.py --client <client.json> --sortie <dossier hors dépôt> --mode cpu|t4|liste
"""

from __future__ import annotations

import argparse
import datetime as dt
import json
import os
import pathlib
import secrets
import sys
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid

import keyring
import websocket

sys.path.insert(0, str(pathlib.Path(__file__).parent))
from sonde_jalon0 import (  # noqa: E402
    SCOPES, TOKEN_URL, SondeError, exchange, load_client, log, mask, wait_for_code,
)

API = "https://colaboratory.googleapis.com/"
KEYRING_SERVICE = "collabview-jalon0"
MAX_DURATION_S = {"cpu": 30 * 60, "t4": 10 * 60, "liste": 0}
SPECS = {
    "cpu": {"variant": "VARIANT_CPU", "accelerator": "NONE", "shape": "SHAPE_STANDARD"},
    "t4": {"variant": "VARIANT_GPU", "accelerator": "T4", "shape": "SHAPE_STANDARD"},
}
PROXY_HEADER = "X-Colab-Runtime-Proxy-Token"
JWT_RE = __import__("re").compile(r"eyJ[A-Za-z0-9_\-]+\.[A-Za-z0-9_\-]+\.[A-Za-z0-9_\-]+")


# ---------------------------------------------------------------- authentification

def get_access_token(client_id: str, client_secret: str) -> str:
    rt = keyring.get_password(KEYRING_SERVICE, client_id)
    if rt:
        data = {"grant_type": "refresh_token", "refresh_token": rt,
                "client_id": client_id, "client_secret": client_secret}
        req = urllib.request.Request(TOKEN_URL, data=urllib.parse.urlencode(data).encode(), method="POST")
        try:
            with urllib.request.urlopen(req, timeout=30) as r:
                tok = json.loads(r.read())
            if "https://www.googleapis.com/auth/colaboratory" in tok.get("scope", "").split():
                log("token_refreshed", fields=sorted(tok))
                return tok["access_token"]
            log("stored_token_scope_insufficient", scope=tok.get("scope"))
        except urllib.error.HTTPError as e:
            log("refresh_failed", status=e.code, body=e.read().decode("utf-8", "replace")[:300])
        keyring.delete_password(KEYRING_SERVICE, client_id)
    code, redirect, verifier = wait_for_code(SCOPES["full"], client_id)
    tok = exchange(code, redirect, verifier, client_id, client_secret)
    keyring.set_password(KEYRING_SERVICE, client_id, tok["refresh_token"])
    log("token_stored_in_keyring", backend=keyring.get_keyring().__class__.__name__)
    return tok["access_token"]


# ---------------------------------------------------------------- HTTP

class Http:
    def __init__(self, token: str, journal: list):
        self.token = token
        self.journal = journal

    def call(self, method: str, url: str, *, body=None, headers=None, raw=False, expect_error=False):
        data = json.dumps(body).encode() if isinstance(body, (dict, list)) else body
        req = urllib.request.Request(url, data=data, method=method)
        for k, v in (headers or {}).items():
            req.add_header(k, v)
        if isinstance(body, (dict, list)):
            req.add_header("Content-Type", "application/json")
        t0 = time.monotonic()
        try:
            with urllib.request.urlopen(req, timeout=60) as r:
                payload = r.read()
                status, rh = r.status, dict(r.headers)
        except urllib.error.HTTPError as e:
            payload, status, rh = e.read(), e.code, dict(e.headers)
            if not expect_error:
                self._rec(method, url, status, payload, rh, t0)
                raise SondeError(f"HTTP {status} sur {method} {redact(url)} :\n{payload[:1500]!r}") from None
        self._rec(method, url, status, payload, rh, t0)
        if raw:
            return status, payload, rh
        try:
            return status, json.loads(payload or b"{}"), rh
        except json.JSONDecodeError:
            return status, {"_non_json": payload[:500].decode("utf-8", "replace")}, rh

    def _rec(self, method, url, status, payload, headers, t0):
        text = payload[:1500].decode("utf-8", "replace") if isinstance(payload, bytes) else str(payload)
        text = JWT_RE.sub("<jeton masqué>", text)
        entry = {"method": method, "url": redact(url), "status": status,
                 "ms": round((time.monotonic() - t0) * 1000), "content_type": headers.get("Content-Type"),
                 "body": text}
        self.journal.append(entry)
        log("http", method=method, url=redact(url), status=status, ms=entry["ms"])

    def api(self, method: str, path: str, **kw):
        h = {"Authorization": f"Bearer {self.token}"}
        return self.call(method, API + path, headers=h, **kw)


def redact(url: str) -> str:
    """Masque l'hôte du proxy (identifiant de machine) et toute chaîne de requête sensible."""
    p = urllib.parse.urlparse(url)
    if "colaboratory.googleapis.com" in p.netloc:
        return url
    return f"{p.scheme}://<proxy-runtime>{p.path}" + (f"?{p.query}" if p.query and "token" not in p.query else "")


# ---------------------------------------------------------------- runtime

class Runtime:
    def __init__(self, http: Http, runtime_id: str):
        self.http, self.id = http, runtime_id
        self.created = False
        self.deleted = False
        self.lock = threading.Lock()

    def create(self, spec: dict, results: dict) -> None:
        request_id = str(uuid.uuid4())
        t0 = time.monotonic()
        q = urllib.parse.urlencode({"runtimeId": self.id, "requestId": request_id})
        self.created = True  # dès l'envoi : réponse perdue possible, la suppression (allowMissing) reste obligatoire
        _, op, _ = self.http.api("POST", f"v1beta/runtimes?{q}", body={"runtimeSpec": spec})
        results["operation_initiale"] = op
        name = op.get("name", "")
        while not op.get("done"):
            if time.monotonic() - t0 > 15 * 60:
                raise SondeError("Création non terminée en 15 min.")
            time.sleep(5)
            _, op, _ = self.http.api("GET", f"v1/{name}")
        results["operation_finale"] = mask(op)
        results["duree_creation_s"] = round(time.monotonic() - t0, 1)
        if "error" in op:
            raise SondeError(f"Création refusée : {json.dumps(op['error'])}")

    def connection(self) -> dict:
        _, rt, _ = self.http.api("GET", f"v1beta/runtimes/{self.id}")
        ci = rt.get("connectionInfo") or {}
        if not ci.get("url") or not ci.get("token"):
            raise SondeError(f"connectionInfo incomplet : {list(ci)}")
        return ci

    def delete(self, reason: str) -> None:
        with self.lock:
            if not self.created or self.deleted:
                return
            log("runtime_delete", reason=reason)
            self.http.api("DELETE", f"v1beta/runtimes/{self.id}?allowMissing=true", expect_error=True)
            self.deleted = True


# ---------------------------------------------------------------- Jupyter

def jwt_claims(token: str) -> dict:
    """Champs NON secrets d'un JWT (port, exp) ; la signature n'est ni lue ni journalisée."""
    import base64
    try:
        part = token.split(".")[1]
        data = json.loads(base64.urlsafe_b64decode(part + "=" * (-len(part) % 4)))
    except (IndexError, ValueError) as e:
        raise SondeError(f"Jeton du proxy illisible : {type(e).__name__}") from None
    return {"port": data.get("port"), "exp": data.get("exp")}


class Jupyter:
    def __init__(self, http: Http, ci: dict, refresh=None):
        self.http, self.base, self.token = http, ci["url"].rstrip("/"), ci["token"]
        self.refresh = refresh  # callable -> connectionInfo neuf (GET runtime)
        self.renouvellements = []

    def renew_token(self, raison: str) -> None:
        """Constat 2026-12-11 : après une coupure, le même jeton du proxy ne marche plus ; un jeton neuf oui."""
        if self.refresh is None:
            raise SondeError("Coupure WebSocket et aucun moyen de renouveler le jeton.")
        ci = self.refresh()
        claims = jwt_claims(ci["token"])
        self.renouvellements.append({"raison": raison[:120], "port": claims.get("port"), "exp": claims.get("exp"),
                                     "meme_jeton": ci["token"] == self.token})
        log("proxy_token_renewed", raison=raison[:120], port=claims.get("port"))
        self.base, self.token = ci["url"].rstrip("/"), ci["token"]

    def h(self, extra=None):
        return {PROXY_HEADER: self.token, **(extra or {})}

    def get(self, path, **kw):
        return self.http.call("GET", self.base + path, headers=self.h(kw.pop("headers", None)), **kw)

    def put(self, path, body, **kw):
        return self.http.call("PUT", self.base + path, body=body, headers=self.h(), **kw)

    def post(self, path, body=None, **kw):
        return self.http.call("POST", self.base + path, body=body if body is not None else {}, headers=self.h(), **kw)

    def delete(self, path, **kw):
        return self.http.call("DELETE", self.base + path, headers=self.h(), **kw)

    def _connect(self, kernel_id: str, timeout_s: int):
        # Comme le CLI officiel (google-colab-cli, runtime.py et commands/ssh.py) : jeton aussi en
        # paramètre `colab-runtime-proxy-token`, et AUCUN en-tête Origin (le runtime répond 403).
        q = urllib.parse.urlencode({"session_id": uuid.uuid4().hex, "colab-runtime-proxy-token": self.token})
        ws_url = "wss://" + self.base.split("://", 1)[1] + f"/api/kernels/{kernel_id}/channels?{q}"
        ws = websocket.create_connection(ws_url, header=[f"{PROXY_HEADER}: {self.token}",
                                                         "X-Colab-Client-Agent: collabview-sonde"],
                                         suppress_origin=True, timeout=timeout_s)
        return ws

    @staticmethod
    def _request(ws, msg_type: str, content: dict) -> str:
        msg_id = uuid.uuid4().hex
        ws.send(json.dumps({
            "header": {"msg_id": msg_id, "username": "collabview", "session": uuid.uuid4().hex,
                       "msg_type": msg_type, "version": "5.3",
                       "date": dt.datetime.now(dt.timezone.utc).isoformat()},
            "parent_header": {}, "metadata": {}, "channel": "shell", "content": content,
            "buffers": [],  # présent dans le diagnostic qui fonctionne (2026-12-11)
        }))
        return msg_id

    def wait_ready(self, kernel_id: str, attempts: int = 6) -> dict:
        """Le noyau est prêt quand il répond à `kernel_info_request`. L'état REST reste `starting`
        tant qu'aucun client n'est connecté (constat 2026-12-11) : ce n'est pas un signal fiable.
        Une connexion trop précoce est coupée : on réessaie avec une attente croissante."""
        t0, delay, last = time.monotonic(), 1.0, None
        for i in range(1, attempts + 1):
            try:
                ws = self._connect(kernel_id, 20)
                try:
                    mid = self._request(ws, "kernel_info_request", {})
                    while True:
                        m = json.loads(ws.recv())
                        if m.get("parent_header", {}).get("msg_id") == mid and m["msg_type"] == "kernel_info_reply":
                            return {"tentatives": i, "secondes": round(time.monotonic() - t0, 1)}
                finally:
                    ws.close()
            except (websocket.WebSocketException, OSError) as e:
                last = JWT_RE.sub("<jeton>", f"{type(e).__name__}: {str(e)[:200]}")
                log("kernel_not_ready", tentative=i, erreur=last, attente_s=delay)
                time.sleep(delay)
                delay = min(delay * 2, 16)
                if i >= 2:
                    self.renew_token(last)
        raise SondeError(f"Noyau {kernel_id} injoignable après {attempts} tentatives : {last}")

    def execute(self, kernel_id: str, code: str, timeout_s: int = 120, attempts: int = 4) -> dict:
        """Exécute ; sur coupure ou 404 : jeton neuf, puis nouvelle tentative (bornée)."""
        last = None
        for i in range(1, attempts + 1):
            try:
                res = self._execute_once(kernel_id, code, timeout_s)
                res["tentatives"] = i
                return res
            except (websocket.WebSocketException, OSError) as e:
                last = JWT_RE.sub("<jeton>", f"{type(e).__name__}: {str(e)[:200]}")
                log("execute_retry", tentative=i, erreur=last)
                time.sleep(min(2 ** (i - 1), 8))
                self.renew_token(last)
        raise SondeError(f"Exécution impossible après {attempts} tentatives : {last}")

    def _execute_once(self, kernel_id: str, code: str, timeout_s: int) -> dict:
        ws = self._connect(kernel_id, timeout_s)
        msg_id = self._request(ws, "execute_request",
                               {"code": code, "silent": False, "store_history": False,
                                "user_expressions": {}, "allow_stdin": False, "stop_on_error": True})
        out, status, deadline = [], None, time.monotonic() + timeout_s
        try:
            while time.monotonic() < deadline:
                m = json.loads(ws.recv())
                if m.get("parent_header", {}).get("msg_id") != msg_id:
                    continue
                t = m["msg_type"]
                if t == "stream":
                    out.append(m["content"]["text"])
                elif t in ("execute_result", "display_data"):
                    out.append(m["content"]["data"].get("text/plain", ""))
                elif t == "error":
                    out.append("ERREUR: " + m["content"]["ename"] + ": " + m["content"]["evalue"])
                elif t == "execute_reply":
                    status = m["content"]["status"]
                elif t == "status" and m["content"]["execution_state"] == "idle" and status:
                    break
        finally:
            ws.close()
        return {"status": status, "sortie": "".join(out)}


# ---------------------------------------------------------------- essais

DETACH_CODE = r"""
import os, subprocess, sys, shutil
os.makedirs('cv-sonde', exist_ok=True)
script = "for i in $(seq 1 40); do echo tick $i $(date +%s) >> cv-sonde/detache.log; sleep 3; done"
p = subprocess.Popen(['bash', '-c', script], start_new_session=True,
                     stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
print('cwd=' + os.getcwd())
print('python=' + sys.executable + ' ' + sys.version.split()[0])
print('bash=' + str(shutil.which('bash')) + ' nohup=' + str(shutil.which('nohup')) + ' setsid=' + str(shutil.which('setsid')))
print('pid=' + str(p.pid))
"""


def essais_jupyter(jp: Jupyter, results: dict, mode: str) -> None:
    r = results["jupyter"] = {}
    r["api_status"] = jp.get("/api/status")[1]
    r["kernelspecs_defaut"] = jp.get("/api/kernelspecs")[1].get("default")
    r["contents_racine"] = [x.get("name") for x in jp.get("/api/contents")[1].get("content", [])][:30]

    if mode == "cpu":
        # Dossier, fichier, morceaux (chunk), Range, 404, suppression.
        r["mkdir"] = jp.put("/api/contents/cv-sonde", {"type": "directory"})[0]
        r["put_fichier"] = jp.put("/api/contents/cv-sonde/a.txt",
                                  {"type": "file", "format": "text", "content": "AAAA"})[0]
        st, body, _ = jp.put("/api/contents/cv-sonde/a.txt",
                             {"type": "file", "format": "text", "content": "BBBB", "chunk": 1}, expect_error=True)
        r["chunk1_sur_existant_status"] = st
        st2, data, _ = jp.get("/files/cv-sonde/a.txt", raw=True, expect_error=True)
        r["chunk1_sur_existant_contenu"] = data.decode("utf-8", "replace") if st2 == 200 else f"HTTP {st2}"
        jp.put("/api/contents/cv-sonde/a.txt", {"type": "file", "format": "text", "content": "CCCC", "chunk": 2},
               expect_error=True)
        jp.put("/api/contents/cv-sonde/a.txt", {"type": "file", "format": "text", "content": "DDDD", "chunk": -1},
               expect_error=True)
        st3, data3, _ = jp.get("/files/cv-sonde/a.txt", raw=True, expect_error=True)
        r["apres_chunks_1_2_-1"] = data3.decode("utf-8", "replace") if st3 == 200 else f"HTTP {st3}"
        st4, data4, h4 = jp.get("/files/cv-sonde/a.txt", raw=True, headers={"Range": "bytes=2-5"}, expect_error=True)
        r["range_2_5"] = {"status": st4, "contenu": data4.decode("utf-8", "replace"),
                          "content_range": h4.get("Content-Range")}
        st5, b5, h5 = jp.get("/files/cv-sonde/absent.txt", raw=True, expect_error=True)
        r["404_fichier_absent"] = {"status": st5, "content_type": h5.get("Content-Type"),
                                   "body": b5[:300].decode("utf-8", "replace")}
    # Noyau + WebSocket (EXF-VAL-007). Se connecter AVANT que le noyau soit prêt coupe la
    # connexion (constat du 2026-12-11) : attendre l'état `idle`.
    _, k, _ = jp.post("/api/kernels")
    kid = k["id"]
    r["noyau_pret"] = jp.wait_ready(kid)
    if mode == "t4":
        r["gpu"] = jp.execute(kid, "import subprocess;print(subprocess.run(['nvidia-smi','-L'],capture_output=True,text=True).stdout)")
        jp.delete(f"/api/kernels/{kid}", expect_error=True)
        return

    r["execute_simple"] = jp.execute(kid, "print(6*7)")
    r["execute_detache"] = jp.execute(kid, DETACH_CODE)

    # EXF-VAL-008 : fermer le noyau qui a lancé le processus, puis compter les lignes du
    # journal depuis un NOUVEAU noyau (chemin absolu), à 20 s d'intervalle.
    out = r["execute_detache"]["sortie"]
    cwd = next((l[4:] for l in out.splitlines() if l.startswith("cwd=")), None)
    if cwd is None:
        raise SondeError(f"Lancement détaché sans cwd en sortie : {out!r}")
    log_path = cwd.rstrip("/") + "/cv-sonde/detache.log"
    r["kernel_delete_status"] = jp.delete(f"/api/kernels/{kid}", expect_error=True)[0]
    time.sleep(3)
    _, k2, _ = jp.post("/api/kernels")
    jp.wait_ready(k2["id"])
    count = f"print(open({log_path!r}).read().count('tick'))"
    n1 = jp.execute(k2["id"], count)["sortie"].strip()
    time.sleep(20)
    n2 = jp.execute(k2["id"], count)["sortie"].strip()
    r["detache_survie"] = {"lignes_apres_fermeture_noyau": n1, "lignes_20s_plus_tard": n2,
                           "survit": n1.isdigit() and n2.isdigit() and int(n2) > int(n1)}
    st_f, _, _ = jp.get("/files/cv-sonde/detache.log", raw=True, expect_error=True)
    r["journal_lisible_par_files_api"] = st_f
    jp.delete(f"/api/kernels/{k2['id']}", expect_error=True)
    r["suppression_fichier"] = jp.delete("/api/contents/cv-sonde/a.txt", expect_error=True)[0]

    # En DERNIER (hypothèse du 2026-12-11) : des requêtes refusées (jeton invalide ou absent)
    # pourraient bloquer les connexions WebSocket suivantes. On le vérifie juste après.
    st6, b6, h6 = jp.http.call("GET", jp.base + "/api/status", headers={PROXY_HEADER: "jeton-invalide"},
                               raw=True, expect_error=True)
    r["jeton_invalide"] = {"status": st6, "content_type": h6.get("Content-Type"),
                           "body": b6[:300].decode("utf-8", "replace")}
    st7, b7, h7 = jp.http.call("GET", jp.base + "/api/status", raw=True, expect_error=True)
    r["sans_jeton"] = {"status": st7, "content_type": h7.get("Content-Type"),
                       "body": b7[:300].decode("utf-8", "replace")}

    _, k3, _ = jp.post("/api/kernels")
    try:
        r["noyau_apres_requetes_refusees"] = jp.wait_ready(k3["id"], attempts=3)
    except SondeError as e:
        r["noyau_apres_requetes_refusees"] = f"ÉCHEC : {e}"
    jp.delete(f"/api/kernels/{k3['id']}", expect_error=True)


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--client", required=True, type=pathlib.Path)
    ap.add_argument("--sortie", required=True, type=pathlib.Path)
    ap.add_argument("--mode", required=True, choices=["cpu", "t4", "liste"])
    ap.add_argument("--reutiliser", metavar="RUNTIME_ID",
                    help="Utiliser une machine existante de la sonde au lieu d'en créer une (quota bas, voir CONNAISSANCES)")
    args = ap.parse_args()

    repo = pathlib.Path(__file__).resolve().parents[3]
    out = args.sortie.resolve()
    if (repo / ".git").exists() and (out == repo or repo in out.parents):
        raise SondeError("Dossier de sortie dans le dépôt Git : refusé.")
    out.mkdir(parents=True, exist_ok=True)

    client_id, client_secret = load_client(args.client)
    if not client_secret:
        raise SondeError("Le secret client est requis par Google (constat EXF-VAL-003).")
    journal: list = []
    http = Http(get_access_token(client_id, client_secret), journal)
    stamp = dt.datetime.now().strftime("%Y%m%d-%H%M%S")
    results: dict = {"horodatage": stamp, "mode": args.mode}

    def save():
        f = out / f"sonde-runtime-{args.mode}-{stamp}.json"
        text = json.dumps({"resultats": results, "echanges_http": journal}, ensure_ascii=False, indent=2)
        f.write_text(JWT_RE.sub("<jeton masqué>", text), encoding="utf-8")  # masquage global, à la source
        return f

    results["runtimes_avant"] = http.api("GET", "v1beta/runtimes")[1]
    if args.mode == "liste":
        log("done", fichier=str(save()))
        print(json.dumps(results, ensure_ascii=False, indent=2))
        return 0

    if args.reutiliser and not args.reutiliser.startswith("cv-sonde-"):
        raise SondeError("--reutiliser n'accepte qu'une machine créée par la sonde (préfixe cv-sonde-).")
    rt = Runtime(http, args.reutiliser or f"cv-sonde-{secrets.token_hex(4)}")
    results["runtime_id"] = rt.id
    results["reutilisee"] = bool(args.reutiliser)

    def watchdog():
        log("watchdog_fired", max_s=MAX_DURATION_S[args.mode])
        try:
            rt.delete("durée maximale atteinte")
        finally:
            results["arret"] = "minuteur de durée maximale"
            save()
            os._exit(3)

    timer = threading.Timer(MAX_DURATION_S[args.mode], watchdog)
    timer.daemon = True
    timer.start()
    try:
        if args.reutiliser:
            rt.created = True  # existante : la suppression finale reste due, sauf --garder
        else:
            rt.create(SPECS[args.mode], results)
        results["runtimes_pendant"] = http.api("GET", "v1beta/runtimes")[1]
        ci = rt.connection()
        results["connection_expire_time"] = ci.get("expireTime")
        jp = Jupyter(http, ci, refresh=rt.connection)
        results["jeton_initial"] = jwt_claims(ci["token"])
        try:
            essais_jupyter(jp, results, args.mode)
        finally:
            results["renouvellements_jeton"] = jp.renouvellements
    except Exception as e:  # noqa: BLE001 — consigné puis relevé après suppression
        results["erreur"] = f"{type(e).__name__}: {e}"
        log("essai_failed", error=results["erreur"].splitlines()[0])
    finally:
        timer.cancel()
        rt.delete("fin des essais")
        after = http.api("GET", "v1beta/runtimes")[1]
        results["runtimes_apres"] = after
        leftover = [x.get("name") for x in after.get("runtimes", []) if rt.id in x.get("name", "")]
        results["reste_un_runtime_de_la_sonde"] = bool(leftover)
        f = save()
        log("done", fichier=str(f), reste=bool(leftover))
    print(json.dumps(results, ensure_ascii=False, indent=2))
    if results.get("reste_un_runtime_de_la_sonde"):
        print("ALERTE : un runtime de la sonde est encore listé.", file=sys.stderr)
        return 2
    return 1 if "erreur" in results else 0


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8")
    try:
        sys.exit(main())
    except SondeError as e:
        log("sonde_failed", error=str(e).splitlines()[0])
        print(f"\nÉCHEC : {e}", file=sys.stderr)
        sys.exit(1)
