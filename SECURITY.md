# Security Policy

## Supported Versions

Impasto is pre-1.0 and under active development. Security fixes are applied to
the `main` branch.

| Version | Supported |
|---|---|
| `main` (pre-1.0) | Yes |

## Reporting a Vulnerability

Please **do not** report security vulnerabilities through public GitHub issues,
discussions, or pull requests.

Instead, report them privately using one of the following channels:

- **GitHub Security Advisories**:
  [Open a private advisory](https://github.com/peterich-rs/Impasto/security/advisories/new)
- **Email**: [fannnzhang@gmail.com](mailto:fannnzhang@gmail.com)

Please include:

- A clear description of the vulnerability and its potential impact
- Steps to reproduce or a minimal proof of concept
- Affected crate, package, or platform target (macOS, iOS, Android, experimental HarmonyOS / OpenHarmony, CLI, runtime)

## Security Architecture Notes

- Owned Rust networking (`@impasto/http`, `@impasto/websocket`, and engine remote image loading) uses a unified `rustls` (`aws_lc_rs`) + `webpki-roots` TLS stack across all targets; see [Unified Network & TLS Stack](docs/architecture/network-tls-stack.md) for trust boundaries and `VerifiedPath` pinning details.
- On experimental HarmonyOS / OpenHarmony (`ohos`), `@impasto/permissions` (`PermissionsPlugin`) enforces default-deny for unknown or ungranted permission identifiers.

We will acknowledge receipt promptly, investigate the report, and coordinate a
fix and disclosure timeline with you.
