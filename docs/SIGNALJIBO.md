# SignalJibo standalone port

SignalJibo is being developed as a BEam 3.2.0+ standalone skill with TeleJibo's
native Jibo UI. It targets the physical robot (ARMv7 hard-float, glibc 2.17 and
Node 6). A computer or hosted service is not involved in the intended Signal
connection. The existing TeleJibo implementation remains the reference skill.

## Current development state

The first milestone is an independently runnable native ARM provisioning cipher
check. This is the exact `libsignal-provisioning` implementation used by Signal
Desktop's `ProvisioningCipher.node.ts`; the Rust helper exercises a valid encrypted
envelope, rejects an unrelated identity key, and rejects a modified envelope.

The BEam view is implemented with stock labels and gradient buttons. It starts the native self-test locally, displays the result, and offers a direct connection test, retry and exit. The transport uses the same libsignal networking library as Desktop. It opens Signal’s provisioning WebSocket, acknowledges the address, and disconnects without displaying a scannable QR.
It is a development screen. The QR route and authenticated envelope decoding are taken directly from Signal Desktop’s provisioning flow and its release-specific protobuf schema. The helper also ports signed and post-quantum prekey generation, registration IDs, the device-name encryption algorithm, and the linked-device request structure, verifying the generated signatures on-device before any real account is involved. No Signal account is created, no credentials are
requested and no messages or calls are sent. There is no installable production
Signal client yet.

## Upstream automation

`.github/workflows/signal-upstream.yml` runs hourly on the default branch,
accepts a published Signal Desktop tag via manual dispatch, and validates the
baseline tag on code changes. It finds stable and beta GitHub releases published
since 2026-12-10, selects their exact tags, then reads each pinned
`@signalapp/libsignal-client` version from its Desktop `package.json`.

The job builds the standalone native helper from the matching libsignal tag, runs the upstream provisioning tests, cross-builds for Jibo, runs the cryptographic and live connection checks with QEMU, and uploads an ARM artifact with both upstream commit IDs.
These artifacts include an installable development ZIP. Once merged to the default branch, each successful native run publishes a corresponding clearly labeled development prerelease using a `signaljibo-preview-` tag. A failed build publishes no release. Ordinary client releases remain unavailable until the linked-device functionality is complete. The ARM binary uses the same relocation-layout correction as TeleJibo for the robot’s archived glibc loader.

## Hardware validation

On 2026-12-16, the v0.1.2 development skill passed the native compatibility check on a physical Jibo running BEam 3.2.2 using Signal Desktop v8.38.0 and libsignal v0.108.8. Both the QR route and encrypted provisioning envelope passed on-device. The subsequent v0.1.3 build also passed the real Signal provisioning WebSocket connection on the same physical robot using the upstream BoringSSL transport. The v0.1.4 build also passed the registration-request preparation and signed post-quantum prekey checks on the same Jibo.

## Remaining work before public releases

- Port the upstream `Provisioner` and `AccountManager` flows: authenticated
  provisioning connection, QR rotation, device registration, prekeys, linked
  account credentials and safe persistent storage. Use Signal's libsignal
  networking and cryptography.
- Port session storage, message receiver and sender, contact and conversation
  synchronization, retry/receipt handling and identity-change verification.
- Implement touch-first linking, conversation paging, message history and
  composition in the native face UI. Add call support with Signal's RingRTC
  once its ARMv7 portability is established.
- Verify against a real linked test account and physical Jibo, including old
  glibc compatibility, disconnects, relinking, and package size.
- Package the finished standalone client with BEacon metadata, then publish a
  GitHub release only after the complete client passes native and integration
  checks for the detected upstream version. Retain prerelease status for beta
  releases and include the exact Desktop and libsignal sources.

Signal Desktop uses newer Electron and Node versions. Electron 44 and later
no longer publish Linux ARMv7 binaries; even the standard desktop app bundle
cannot fit BEacon's 32 MB compressed / 64 MB expanded skill limits. A native
port of the Signal core and a dedicated Jibo renderer are necessary.

## Licenses

The new native port uses AGPL-3.0-only (matching Signal Desktop and libsignal).
TeleJibo reference files retain their GPL-3.0-or-later license. The upstream
sources are checked out at their exact release tags by CI. See
https://github.com/signalapp/Signal-Desktop and https://github.com/signalapp/libsignal.
