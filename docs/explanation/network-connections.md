---
title: Network connections and certificates
kind: explanation
summary: How Pult makes HTTPS requests, why macOS checks the certificates, and what happens when a certificate is not trusted.
covers:
  - src/http.rs
---

# Network connections and certificates

This page explains how Pult connects to the servers it talks to: the update description, the Fuck Claude builds,
the sync server, the model providers' key checks and the requests Pult's local address sends to Bedrock for
another maker's model ([Model providers](models.md)). It answers why Pult trusts the same certificates as macOS and
what you see when a certificate is refused.

## How it works

Every HTTPS request Pult makes goes through one agent setup. It does two things:

- **macOS checks the certificate.** Pult hands the server's certificate to the system's verifier. A certificate is
  accepted exactly when macOS would accept it in Safari: the roots in your keychains, including roots that you or
  your organization marked as trusted, count; a self-signed, expired or wrongly named certificate is refused.
- **The user agent names Pult** and its version (`pult/<version>`).

When a request fails, Pult writes one line to `network.log` in its data folder: the time, what was being fetched,
the host, and the error as it came from the connection. The window shows a short text; the log has the detail. See
[Data files](../reference/data-files.md).

A refused certificate is told apart from a broken connection:

| What failed | What the window says |
|---|---|
| The certificate (not trusted, expired, wrong name) | macOS didn't trust the server's certificate, and security software that inspects HTTPS may need its root certificate trusted in Keychain Access |
| The connection | The download broke off, or the server could not be reached |

This applies to installing and checking Fuck Claude builds and to checking for and downloading Pult updates.
Other requests (sync, key checks) use the same certificate check and report failures as before.

## Why it is this way

Some security software inspects HTTPS: it decrypts the traffic, checks it, and encrypts it again with its own root
certificate, which it installs as trusted in the system keychain. Browsers and `curl` follow the system, so they
work. Pult used to check certificates against a list of roots built into the program. That list did not contain
the security software's root, so every download from an inspected site failed at once and looked like a broken
connection — while the same file downloaded fine with `curl`.

Trusting the system instead of a built-in list fixes this without turning any check off: a certificate that macOS
does not trust is still refused. It also means a root you remove from your keychain stops being trusted by Pult.

## Limits

- If the security software's root is not trusted in the system, Pult refuses the connection, as Safari would.
  Trust the root in Keychain Access, or ask whoever runs the software.
- Pult does not read proxy settings of its own. Security software that intercepts traffic transparently works;
  a proxy that must be configured per program is not used.
- `network.log` keeps the last failures only: past 1 MB it is renamed to `network.log.old` and starts over.
