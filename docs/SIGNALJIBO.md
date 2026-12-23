# SignalJibo standalone port

SignalJibo is being developed as a BEam 3.2.0+ standalone skill with TeleJibo's
native Jibo UI. It targets the physical robot (ARMv7 hard-float, glibc 2.17 and
Node 6). A computer or hosted service is not involved in the intended Signal
connection. The existing TeleJibo implementation remains the reference skill.

## Current development state

The experimental BEam skill is installable and runs locally. It uses Signal Desktop’s exact release-specific protobuf schemas and the matching native libsignal source. It implements provisioning-envelope authentication, QR route generation, direct TLS provisioning connections, signed and post-quantum prekey generation, encrypted device names, request preparation, and private linked-account state.

The face interface follows TeleJibo’s native labels and gradient action buttons. The linking preview displays a real Signal provisioning QR, refreshes it, and cancels when the user leaves. The native registration request path successfully linked a real Signal account on physical Jibo. The preview includes direct-message conversation history, a touchscreen keyboard, Signal username lookup, profile names from authenticated direct messages, linked-device sent-message synchronization, authenticated Signal chat transport, persistent ratchet state and a synthetic test conversation. Real Note to Self messaging worked in both directions between Jibo and the linked phone. Live messaging with a second account and username lookup still require verification. The background service retains the authenticated connection after the face closes and opens SignalJibo when an authenticated call offer arrives. Incoming-call controls use touchscreen callbacks only. The synthetic call screen can be answered and declined. A separately built RingRTC native media helper handles direct video call state, encrypted offer/answer/ICE signaling, relay credentials and video frames. The live answer control is available only when a compatible media executable is packaged. The ARMv7 media helper passed synthetic video and voice tests on physical Jibo. No production client release is available.

The self-test also exercises the desktop text protobuf format, padding, PQXDH session setup, and encrypted text in both directions with synthetic identities. The synthetic chat additionally exercises provisioning and registration response handling for both identities, encrypted service envelopes, persistent session restoration and replay rejection. The native integration suite uses libsignal’s fake server transport to verify the registration WebSocket request and authenticated gRPC message delivery through the production send and receive functions. The same authenticated transport also verifies encrypted Note to Self synchronization between two synthetic linked devices. These automated tests use synthetic identities and messages. The authenticated transport also queries server prekey counts and generates replacement one-time keys when low, retaining earlier private keys for delayed envelopes. A process lock protects the on-disk ratchet.

## Upstream automation

`.github/workflows/signal-upstream.yml` runs hourly on the default branch,
accepts a published Signal Desktop tag via manual dispatch, and validates the
baseline tag on code changes. It finds stable and beta GitHub releases published
since 2026-12-10, selects their exact tags, then reads each pinned
`@signalapp/libsignal-client` version from its Desktop `package.json`.

The job builds the standalone native helper from the matching libsignal tag, runs the upstream provisioning tests, cross-builds for Jibo, runs the cryptographic and live connection checks with QEMU, and uploads an ARM artifact with both upstream commit IDs. The matching RingRTC incoming/outgoing state machine tests run with its simulated WebRTC backend on a separate job. A host-native test also transfers generated video frames between two RingRTC peers with physical audio devices disabled. ARM smoke tests also validate encrypted synthetic call offers and touch-only state handling.
The workflow also packages and tests the exact release’s Signal Desktop MP3 encoder, builds and audits the matching ARMv7 RingRTC media executable, caches the release-specific WebRTC archive, and packages both native helpers with the exact upstream commit IDs and WebRTC license. These artifacts include an installable development ZIP. The workflow is merged to the default branch and each successful native run publishes a corresponding clearly labeled development prerelease using a `signaljibo-preview-` tag. A failed build publishes no release. Ordinary client releases remain unavailable until the linked-device functionality is complete. The ARM binary uses the same relocation-layout correction as TeleJibo for the robot’s archived glibc loader.

## Hardware validation

On 2026-12-16, the v0.1.2 development skill passed the native compatibility check on a physical Jibo running BEam 3.2.2 using Signal Desktop v8.38.0 and libsignal v0.108.8. Both the QR route and encrypted provisioning envelope passed on-device. The subsequent v0.1.3 build also passed the real Signal provisioning WebSocket connection on the same physical robot using the upstream BoringSSL transport. The v0.1.4 build also passed registration-request and signed post-quantum prekey checks. Version 0.1.5 displayed a real QR and canceled the session on the same physical Jibo. Version 0.1.6 also passed the two-way encrypted text and replay rejection self-test on-device. On 2026-12-17, v0.1.7 ran the synthetic conversation on the physical robot: tapping the touchscreen keyboard sent “test” and displayed the encrypted reply “Received: test”. Version 0.1.8 received a synthetic encrypted incoming video offer, showed physical touch-only Answer and Decline buttons, and accepted a test call. The closed-skill test returned Jibo to idle for five seconds, automatically reopened the skill from its background service, and showed the same incoming-call screen. Declining the call and closing the skill returned Jibo to idle. On December 17, v0.1.12 linked a real Signal phone account on the same robot and opened Note to Self. The phone sent a message that appeared on Jibo. The account owner then sent a message using Jibo’s touchscreen and confirmed that it appeared on the phone.

## Remaining work before public releases

- Complete post-registration synchronization of existing contacts, recovery and unlink flows.
- Validate direct messaging with a second Signal account. Finish initial contact import, signed-key rotation, retry/receipt handling and identity-change verification.
- Complete call media with Signal’s RingRTC. Background offer handling and touch-only ring UI are implemented. Desktop v8.38.0 pins RingRTC v2.76.0 (WebRTC 8037f). Its desktop build script accepts x86, x86-64 and ARM64; Jibo requires ARMv7 hard-float Linux and glibc 2.17. RingRTC’s Android ARMv7 build targets Android libc. A compatible native WebRTC build is required to run the media adapter and test Jibo camera/audio integration. The manually dispatched RingRTC ARMv7 media build experiment is prepared to produce the exact upstream WebRTC archive on Linux. It is an experimental build path and requires verification of its resulting glibc dependencies.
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

On the development Mac, RingRTC v2.76.0 passed all 125 upstream simulated incoming and outgoing tests. The native generated-video check then delivered 74 frames to the synthetic callee, with physical microphone and playback initialization disabled. This validates host WebRTC only.

The standalone media adapter has been built against RingRTC v2.76.0 on the development host. Two helper processes exchanged synthetic signaling and generated video in both directions. The robot integration uses the native touch call screen, temporary preview camera frames, authenticated call relays and RingRTC’s audio device layer. The optional media ZIP packaging includes camera, microphone and Jibo API permissions. The ARMv7 build passed the physical synthetic call tests described below.

## Mobile feature coverage

The standalone skill targets the Signal iOS feature set using the release-matched Desktop and native libraries. Current verified hardware functions include linked-device registration and two-way Note to Self messages. Contact messaging, username resolution, message history, and touch-only background incoming-call signaling have protocol or synthetic coverage. The ARMv7 WebRTC archive has been compiled from Signal's source. Voice-only signaling and two-way generated video pass in host RingRTC tests. The exact ARMv7 media adapter compiled and passed the glibc 2.17 audit. An on-device synthetic incoming video call reached the connected state, displayed moving generated frames, and delivered 23 robot camera frames to a second local RingRTC process. A second physical synthetic test connected a voice-only call, verified real microphone and speaker device callbacks, and received zero video frames. The call screen includes touch controls to mute the microphone and turn the camera off or on. Both controls passed the native generated-media tests. The physical Jibo connected another synthetic video call, displayed the mute/unmute and camera on/off labels after each of four touch actions, and remained connected through the test. Remote audio samples have not been measured with a real Signal contact. Real calls through the Signal service and remote audio interoperability require a second real Signal account.

Photo and short video attachments use authenticated encrypted Signal attachment pointers, private temporary files, and an explicitly initiated capture or playback screen. Attachment ciphertext and linked-device pointer synchronization have native tests. Hardware tests using the linked account uploaded a generated PNG and a generated two-second WebM clip to Note to Self, then downloaded and authenticated both through the real Signal CDN. Jibo displayed the photo and played the video. The video viewer includes touch play/pause and replay, seekable progress with timestamps, and fullscreen. Jibo v0.1.25 passed pause, seeking halfway through the generated two-second attachment, entering fullscreen, and returning to the normal view. Physical camera recording and rendering on an iOS recipient still require verification. The voice note preview uses the release-matched Signal Desktop LAME MP3 encoder, adapted for Jibo’s older renderer, and a capped local microphone capture that stops on cancellation or privacy mode. The generated-tone encoder test produces a valid MP3. A physical Jibo successfully recorded and encoded a short voice note and reached the local preview. The test recording was discarded without playing or sending it. Live voice-message interoperability remains unverified. Incoming authenticated delivery/read receipts update message state, with durable delivery-receipt retries for sealed-sender messages.

Contact sync now requests the phone’s contact attachment, validates and parses the length-delimited records, and imports contact names and disappearing-message preferences. Synced ACI blocks suppress messages and calls, and the account’s read-receipt preference controls incoming receipt visibility. Contact sync has parser tests and real Signal request acceptance on Jibo. The phone response has yet to be observed. Tapping a conversation marks received messages as read, syncs that read state with the account’s linked devices, and sends a read receipt to the peer only if the phone’s synchronized setting enables it. Direct message replies, emoji reactions, text edits and deletion-for-everyone use the native Signal protobufs. The message-modifier tests verify author and timestamp matching, and deletion requires a second touch. Local search filters conversations by contact or message text and opens the matching history page. Text forwarding requires choosing an unblocked conversation and a separate Send touch. Direct typing indicators use authenticated, online-only Signal payloads, expire in memory, and follow the phone’s synchronized privacy setting. Real contact typing and forwarding require service-level testing. Conversations can be pinned to the top of Jibo’s list or archived in a separate view. The private local state is persisted, new messages restore archived chats to the main list, and these preferences are currently local to Jibo.

Group text messaging now has an experimental authenticated receive and send path using the exact upstream group protobufs, verified group membership, and persisted sender-key state. Synthetic tests cover group decryption, replay rejection, membership checks and authenticated group metadata. The group-management preview includes creation with a verified profile-key presentation, member and invite rosters, administrator-controlled rename, pending invitations, removal and role changes. The service operations and group calling still require integration tests.

Further mobile functionality requires implementation and integration tests:

- Conversation list and initial contact/history synchronization, message requests, contact/profile management, live typing and forwarding verification, pinned messages, synchronized archive and pin settings, mute.
- Live group messaging verification, group member management and invitations, group calls and call links, call records, camera selection and screen sharing appropriate to robot hardware.
- Standard file attachments, live voice-message verification, stickers, view-once media, disappearing messages with linked-device timer synchronization, stories and their privacy controls.
- Account management, linked-device removal, notification and data preferences, safety-number and identity verification, blocking, reporting, backups and history transfer.

Reference: [Signal Support](https://support.signal.org/hc/en-us) and the matching [Signal Desktop source](https://github.com/signalapp/Signal-Desktop).
