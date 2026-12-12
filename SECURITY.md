# Security policy

## Reporting a vulnerability

Please report vulnerabilities **privately**, through GitHub Security Advisories:

1. Open the [Security tab](https://github.com/ctardy/collabview/security) of the repository.
2. Click **Report a vulnerability** ([direct link](https://github.com/ctardy/collabview/security/advisories/new)).
3. Describe the issue, the affected version or commit, the steps to reproduce, and the impact you expect.

Do **not** open a public issue, discussion or pull request for a vulnerability. Do not include real OAuth tokens, client secrets or personal data in your report: fake values are enough to show the problem. If a `doctor --json` report helps, attach it: it contains no secret by design (EXF-DIAG-002).

Target response times (best effort, the project is maintained by volunteers):

- first response: within 7 days;
- assessment and, for a confirmed vulnerability, a fix plan: within 30 days.

Once a fix is available, the advisory is published with credit to the reporter, unless they prefer to stay anonymous.

## Supported versions

collabview has no release yet. Until version 1.0:

| Version | Supported |
|---|---|
| Latest commit of `main` | Yes |
| Any older commit | No |

After the first release, only the latest published release will receive security fixes. This table will be updated then.

## Scope

In scope, in particular:

- **OAuth tokens**: leak of an access or refresh token (logs, files, `doctor` reports, error messages, IPC, memory not wiped), flaws in the OAuth flow (PKCE, `state`, loopback callback on `127.0.0.1`), revocation not performed at sign-out.
- **Vault**: tokens written outside the Windows Credential Manager, readable by another application or user, or left behind after `logout` or `delete-all`.
- **Code injection in prompts**: a prompt parameter (`{{name}}`) or an input file that escapes its Python literal and injects code into what runs on the Colab runtime, including through encoding declarations, string or f-string contexts, or comments.
- **Webview and IPC**: bypass of the content security policy or of the Tauri capabilities, access from the webview to the file system, the shell or a URL opener outside the dedicated Rust commands.
- **Local data**: data folder or database readable by other users, path traversal when writing produced files, local files modified or deleted by project deletion.
- **Supply chain and updates**: dependency or workflow issues; once the updater exists (milestone 7), any way to install an update that is not signed by the project.

Out of scope:

- vulnerabilities of Google Colab, Google OAuth or other Google services (report them to Google);
- attacks that require an administrator account or full control of the user's session on the machine;
- the cost of runtimes started deliberately by the user within the configured caps.
