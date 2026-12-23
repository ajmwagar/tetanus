# tetanus

A visible, scoped, expiring temporary-access agent for Mycelium
onboarding. Small Rust binary, dials out, consent first.

## History, honestly

This repo started in 2018 as `tetnus`, a high-school proof-of-concept
reverse shell: hardcoded endpoint, unauthenticated connect-back,
recursive reconnect, and a roadmap (obfuscation, persistence, C2)
that this revival explicitly does not revive. The Windows shell
never actually worked as committed. That code is in git history;
it is not in this tree, and it was never run during the revival.

The 2026 revival keeps the shape — small Rust binary that dials
out — and inverts everything else. The capability grew up; so did
the consent story.

## Design

- **Visible consent.** Plain-language banner, pairing code, typed
  `YES` locally. Necessary, never sufficient.
- **Cert, not master key.** The box generates an ephemeral Ed25519
  device keypair. On pairing approval, the fleet custodian signer
  signs a scoped, expiring cert for the device public key, fleet-side.
  Tetanus only verifies against a configured custodian public key.
  No secret ships in the binary or on a stick; a lost stick is inert.
- **Scopes escalate explicitly.** `inventory`/`catalog` by default;
  `files.pull`, `desktop.control`, `enroll`, and `shell` each need
  their own approval. Shell is never default, never bundled, and
  every command is audit-logged.
- **Expiring, killable.** Default 60-minute TTL, 15-minute idle,
  hard cap 24 hours. Disconnect on the box, revoke fleet-side, or
  expiry — any one ends the session, fail closed.
- **Enroll or vanish.** Enroll installs Mycelium proper with a
  fresh node key minted at enroll. Either way the temp device key
  is zeroized and wiped, with the wipe in the audit receipt.
- **No stealth.** No persistence in temp mode, no UAC bypass, no
  AV evasion, no obfuscation. If Defender flags it, the answer is
  signing and reputation.

Transport is iroh dial-out to a Mycelium rendezvous (no inbound
ports, works behind NAT). In this slice the transport is a trait
plus an in-memory loopback; the iroh module is a feature-flagged
skeleton documenting the ALPN (`mycelium/temp-access/1`) and the
`pair --iroh` seam. No live iroh session is claimed until it is
wired and receipted on a real Windows box.

Full spec: `TEMP-ACCESS-AGENT-SPEC.md` in the onboarding-key
project (VFS `mycelium:projects/onboarding-key/`).

## Proof slice (this branch)

```sh
cargo test
cargo run -- --inventory   # banner, pairing code, type YES
echo YES | cargo run
```

Prints read-only inventory JSON and a vanish receipt with the
temp-key wipe. No network connection is made in this slice.
Refusing consent exits nonzero and runs nothing.

## Status

First proof slice, 2026-12-22. Not signed, not for non-Avery
humans yet. Next: iroh rendezvous wiring, pairing-contract
integration (`devicePubkey`/`sessionCert`), Windows proof on a
real box, Authenticode signing before anyone else touches it.
