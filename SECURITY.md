# Security Policy

## Supported versions

Nasca is pre-1.0 and ships fixes only against the latest release. Security
fixes land on `main` and go out in the next version.

| Version | Supported |
| ------- | --------- |
| latest release (`0.1.x`) | ✅ |
| older releases | ❌ |

## Reporting a vulnerability

Please report security issues **privately** — do not open a public issue for a
suspected vulnerability.

Use GitHub's [private vulnerability reporting](https://docs.github.com/en/code-security/security-advisories/guidance-on-reporting-and-writing-information-about-vulnerabilities/privately-reporting-a-security-vulnerability):
go to the repository's **Security** tab → **Report a vulnerability**. This opens
a private advisory visible only to the maintainers. You can also reach the
maintainer at [@nrynss](https://github.com/nrynss).

When reporting, please include:

- the version (`nasca --version`) and platform,
- a description of the issue and its impact,
- a minimal input that reproduces it (a source tree, `DraftFragment`, probe
  plan, or MCP request), if applicable,
- any suggested remediation.

You can expect an initial acknowledgement within a few days. Because Nasca is a
small, single-maintainer project, please allow reasonable time for a fix before
any public disclosure.

## Scope notes

Nasca reads untrusted source trees, SQLite workspace state, citation-bearing
`DraftFragment` JSON, probe plans, and MCP requests, and it can send HTTP
requests when a probe plan is run. The most relevant classes of issue are:

- path handling that escapes the configured repository root (citation spans,
  probe step paths, include globs, or workspace files);
- the localhost safety lock or origin checks being bypassed for probe requests;
- secret leakage (auth values, bearer tokens, or expanded environment
  variables) into plans, logs, stored probe summaries, requeue payloads, or
  generated specs;
- panics, excessive resource use, or malformed output triggered by a crafted
  input;
- MCP server request handling that writes outside the workspace or runs an
  unexpected executable.

Reports that demonstrate such behavior from a crafted input are in scope.
