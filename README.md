# SignalJibo

Standalone Signal client for Jibo, built from the release-pinned Signal Desktop protocol schemas and libsignal. It runs on BEam 3.2.0+ ARMv7 robots.

## Development preview

Install the preview ZIP through BEacon, approve Run programs, Background, Camera, and Jibo services, and open SignalJibo in Jibo's menu. Choose **Test chat** to send a synthetic encrypted message. **Test call** shows the touch-only incoming call screen. **Test closed call** closes the skill and verifies that the background connection can reopen it.

The **Link phone** button generates a real Signal linking QR. Linked accounts open Note to Self automatically when that is their only conversation. Real account linking and two-way Note to Self synchronization passed on physical Jibo with Signal Desktop v8.38.0’s dependencies. Username lookup and live messaging with other contacts still require verification. The video viewer has play, pause, replay, a seekable progress bar, timestamps, and a fullscreen toggle. Voice notes use Signal Desktop’s exact MP3 encoder, a touch recording control, listening preview and a separate Send touch. A physical recording reached its local preview and was discarded. Live sending and remote playback still require verification. Photo and video attachment upload, authenticated download, and playback passed on physical Jibo using generated test media. The ARMv7 RingRTC engine now runs on Jibo. In a physical synthetic video call, moving frames displayed on the face and camera frames reached a second peer on the robot. A physical synthetic voice-only call also connected and confirmed live microphone and speaker callback activity with the camera off. Calls can be answered or declined by touch, with microphone mute and video camera controls on the call screen. Real Signal contact calling still needs an end-to-end test. The conversation screen includes aligned blue and gray message bubbles on a light conversation panel, timestamps, delivery status, a touch composer, and local search by contact or message text. Tap a message for its details, reactions, reply, edit, forward, or delete controls. Typing indicators follow the phone’s synchronized privacy preference. Tap a conversation heading to pin or archive it locally on Jibo. Group creation, text sending, member roster and renaming passed on physical Jibo in a self-only group. Group voice and video reached Signal’s SFU and ICE-connected state. A generated group photo also passed upload and authenticated download on the robot. Multi-member messaging, invitations, administrator changes and remote media still require live participant testing.

The hourly GitHub Actions workflow tracks published Signal Desktop releases, tests the matching libsignal and RingRTC versions, builds both ARMv7 helpers, and prepares a Jibo development ZIP. See the [SignalJibo port and upstream build status](docs/SIGNALJIBO.md).

The TeleJibo base is documented below.

# TeleJibo

Make and answer one-to-one Telegram video calls on Jibo. Tap a contact on his screen or ask him to call someone by name. Jibo can follow your face as you move during the call.

TeleJibo needs BEam 3.2.0 or newer.

![TeleJibo banner showing a video call on Jibo’s face](banner.png)

## Getting started

Install **TeleJibo** from **Store → Skills** in BEacon, then open it from Jibo’s main menu.

On your phone, open Telegram and go to **Settings → Devices → Link Desktop Device**. Scan the code on Jibo’s screen. If your account uses two-step verification, Jibo will ask for your password.

## Making and receiving calls

Tap a contact to call them. Swipe sideways to see more contacts. You can also say “Hey Jibo, video call Anna”. Jibo asks you to confirm the contact before calling. If a call can’t connect, Jibo shows a message and gives you the option to try again.

When a call rings, tap **Answer** or **Decline**, or say just “answer”, “accept” or “pick up” to answer, or “decline” or “no” to decline. While a call rings, and while Jibo asks you to confirm a contact, he listens without “Hey Jibo”. A ringing call ignores everything else, so “okay”, “yes” or other talk in the room will not answer it.

Calls ring while TeleJibo is open. Turn on **Ring when closed** in Settings if you’d like Jibo to open TeleJibo and ring when someone calls.

## Privacy and permissions

TeleJibo does not record calls. Your Telegram sign-in is kept in TeleJibo’s data folder on Jibo, with its key stored right next to it, so anyone who can read Jibo’s files could use it. Use **Sign out** in Settings to unlink him. Uninstalling TeleJibo does not sign Jibo out of Telegram, and its sign-in files stay on Jibo, so sign out first. You can also remove Jibo under **Settings → Devices** in Telegram, which is also where a sign-in from an older TeleJibo may still be listed. Depending on your Telegram call privacy settings, the other person may see your network address.

BEacon asks for **Microphone** and **Camera** access so people can hear and see you on calls. Spoken answers use Jibo’s usual speech recognition. **Background** lets TeleJibo receive calls with **Ring when closed** enabled. The microphone and camera stay off while TeleJibo waits for a call in the background.

**Run programs** lets TeleJibo start the software it needs for Telegram calls and audio. BEacon labels this permission as full access. **Jibo’s own services** lets TeleJibo use camera preview pictures if the live camera feed is unavailable.
