# Privacy Policy

**Effective date:** December 22, 2026
**Applies to:** nokcam Android app, nokcam desktop/server hub, and the nokcam website.

nokcam is an open-source, local-first security camera system. It is designed so that you do not need a central nokcam account or a mandatory cloud subscription.

## 1. What stays on your devices

- **Video, audio, and snapshots:** all motion clips, snapshots, and the event journal (`journal.jsonl`) are stored locally in the app's private storage on your Android device or your own computer/VPS.
- **Encryption keys and pairing secrets:** the system key, bot token, Wi-Fi hotspot credentials, and SSH keys are stored in Android's encrypted app storage (`SharedPreferences` private mode / Keystore-backed secrets) and are never written to public logs.
- **On-device diagnostic log (`diag.jsonl`):** a size-capped technical log (up to 8 MB total) kept on each device to help diagnose battery sleep, network drops, and camera errors. Tokens, passwords, chat IDs, raw Wi-Fi names (SSIDs), MAC addresses, and IP addresses are redacted or hashed before being written.

## 2. What leaves your device (and only when you enable it)

nokcam has **no central video relay or analytics backend operated by the project**. Data leaves your device only through integrations you explicitly configure:

1. **Telegram bot notifications:** if you connect a Telegram bot, alerts, snapshots, and command responses are sent directly to Telegram's servers (`api.telegram.org`) using your own bot token.
2. **Cloud backups:** if you add your own storage (WebDAV, SMB, S3, Telegram channel, Google Drive, Dropbox, or Yandex Disk), encrypted or unencrypted copies of clips are uploaded directly to that provider. Optional end-to-end encryption (XChaCha20-Poly1305) uses a 24-word recovery phrase that only you hold.
3. **Email alerts (optional):** if you configure your own SMTP account (for example, Gmail or Yandex), alert emails are sent directly through your mail provider.
4. **Webhooks (optional):** if you add a webhook URL (Home Assistant, ntfy, Discord, Slack, or a custom endpoint), event notifications are sent to that URL.
5. **P2P connections (iroh):** devices discover and connect to each other using QUIC with NAT traversal. When a direct connection is impossible, an encrypted relay forwards packets without being able to read the application payload. By default, public n0 relays are used; you can optionally switch to your own relay on your VPS.
6. **Temporary live-view tunnels (optional):** when you request a browser live link from Telegram without a VPS, a temporary HTTPS tunnel (such as Pinggy or localhost.run) is opened for up to 30 minutes.

## 3. Anonymous diagnostics and bug reports

- nokcam does **not** collect advertising IDs, contacts, call logs, SMS content (beyond optional user-configured SMS backup commands), or precise GPS coordinates for analytics.
- **Bug reports are manual:** tapping **"Report a bug"** in Settings creates a zip archive locally (`device.txt`, recent `logcat` lines, `diag.jsonl`, `journal.jsonl`, and `peer_health.json`) and opens your chosen sharing app. Nothing is uploaded automatically without your action.
- If automated anonymous crash reporting is enabled in a future release, it will be strictly **opt-in**, limited to device model, Android version, chip/RAM class, app version, error code, and redacted breadcrumbs — never IP addresses, Wi-Fi names, or media content.

## 4. Android permissions

- **Camera:** required to capture video and snapshots.
- **Microphone:** used only if you enable audio recording, sound-level night detection, or the push-to-talk megaphone.
- **Notifications:** required for foreground guard status and full-screen incident alerts.
- **Battery optimization exemption / exact alarms:** needed so the system does not kill 24/7 guard monitoring or delayed arming.
- **Nearby devices / Bluetooth:** used for offline alarm relay and emergency hotspot key exchange between your own nodes.
- **Location:** required by Android (up to Android 12) to read the current Wi-Fi network name or join the emergency hotspot. nokcam does not use GPS tracking or send your location to a server.

## 5. Website (nokcam.com)

The website does not use tracking or analytics cookies. Your theme and language choices are stored in your browser's local storage and never leave it. We do not run advertising, fingerprinting, or behavioural analytics on the site.

## 6. Future account services (NokCam Cloud)

If we launch hosted services that require registration (for example multi-site account sync, family/business profiles, or trial subscriptions), they will have their own terms shown before sign-up. In short, and without limiting what is disclosed at launch:

- registration data will be limited to what the service needs (for example, email and a password hash);
- payments will be processed by a payment provider, and **we will not see or store full card numbers**;
- you will be able to export your data and delete your account, and deletion will remove your server-side data within a stated period;
- media streams will continue to travel directly between your devices or through your own server, not through our infrastructure.

## 7. Your control

You can stop the guard service, revoke any permission, delete all recordings, or uninstall the app at any time. Uninstalling the app deletes its local private storage. Source code is available at https://github.com/nokcam/nokcam so anyone can audit these claims.

## 8. Contact

For privacy questions or security reports, open an issue at https://github.com/nokcam/nokcam/issues (please do not attach unredacted videos or tokens).
