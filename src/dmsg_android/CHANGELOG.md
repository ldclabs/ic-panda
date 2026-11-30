# dMsg for Android changelog

The app version and build number are set in [app/build.gradle.kts](app/build.gradle.kts).

## 1.1.0

### Build 13 — 2026-11-30

- Send a file shared from another app to a nearby dMsg device without
  importing it into your workspace first.
- Sharing the same photo with dMsg more than once leaves one copy waiting
  for review, even if the source app changes its filename. If an import is
  already in progress, you can share the photo again for another account.
- Unlocking dMsg repairs affected Autofill catalogs and keeps your
  remembered login choices. The vault now shows recently updated items first.
- The welcome screen explains when vault items sync and when files leave
  the device. The backup screen lists what a vault backup can restore.

### Build 12 — 2026-11-29

- Creating a cloud workspace takes fewer network requests and keeps the
  screen awake during setup. If a connection drops, setup retries the
  interrupted step. You can also resume on the same device.
- If another device finishes registering the same login first, continue
  by pairing with the existing account.
- Nearby Share remembers the discovery setting for each workspace. Each
  receiver appears once in the list and stops advertising when it accepts
  a sender or leaves Nearby Receive.

### Build 11 — 2026-11-28

- Send files or a vault item to a nearby dMsg device, including from a
  standalone workspace. Scan the receiver's QR code and compare the
  six-digit code on both devices.
- Choose which vault fields, notes and attachments to share. Once the
  receiver accepts, the snapshot is sent. The receiver can review it
  before importing.
- Check unread counts on the Conversations and Letters tabs. Blocked
  senders and archived channels no longer contribute to the badges.
- Opening a menu keeps the vault editor visible. Returning to the vault
  refreshes the list.

## 1.0.0

### Build 10 — 2026-11-25

- Enter an access code on the welcome screen to open a separate encrypted
  cloud workspace with sample vault entries and files. If setup is
  interrupted, it resumes the same redemption and adds the sample data
  once membership is confirmed.
- Redeem a promotional code in Plan and usage. Check the recipient account,
  plan and duration before confirming, and retry a pending redemption.
- Open the account deletion guide from About or the account deletion
  screen to review the steps and proof of account ownership.
- Remove multisig wallet actions from the app and wallet slots and
  activation fees from the plan comparison. Account cleanup and handover
  still show existing wallet references as text.
- Keep the image layout steady while the next preview loads and restore
  system bar icon colors when the preview closes.

### Build 9 — 2026-11-25

- Search the current workspace or all workspaces with pinyin and initials.
  Open a highlighted message result in its conversation and read earlier or
  later messages from there. The Autofill picker also matches pinyin.
- Browse files and conversation attachments in a full-screen preview.
  Filter by file type, zoom images and read formatted Markdown. Sharing
  uses the selected file version, including the original bytes for text.
- Read long filenames and conversation titles in the redesigned detail
  screens. File import progress and form actions stay within reach, and
  letter actions stack at larger font sizes.
- See copy confirmation beside the value and track when a vault one-time
  code expires with its countdown ring. Copies from decrypted file previews
  use the private clipboard.
