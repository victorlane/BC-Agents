# macOS permissions across updates

[Back to BC Agents](../README.md)

macOS remembers folder and privacy permissions (Desktop, Documents, Full Disk Access, Accessibility, Screen Recording, controlling other apps) per **code signature**, not per app name. This page records what went wrong when 0.4.7 changed BC Agents' signature, why, and the rules that keep it from happening again. Read it before changing how BC Agents is signed, installed or updated, or how it starts background programs.

## What happened (2026-11-29, 0.4.7)

0.4.7 is the first build signed with Apple's Developer ID. Earlier builds used a different certificate under the same bundle id `eu.bmlabs.bcagents`. On one Mac that upgraded in place:

- Every chat stopped at "[server exited] / Disconnected", and macOS asked "BC Agents would like to access files in your Desktop folder" dozens of times. Clicking Allow did not stop it.
- After that loop was fixed, about 6–7 more one-off prompts appeared: one for each protected area the old build had been granted (Documents, Downloads, cloud drives, network and removable volumes, controlling other apps).

## Why

1. **The signature changed, so every old grant stopped counting.** This was expected and is already in the 0.4.7 notes. On its own it means one prompt per protected area.
2. **Background programs started by the old build kept running after the app was replaced.** macOS charges a program's file access to the app that started it (its "responsible process"). These all still counted as the *old* BC Agents:
   - the tmux server that hosts the chats
   - `bca-remote serve` (runs in its own process group, so it survives the app quitting)
   - Playwright browser daemons started for chats
   - helper servers that agents started from inside chats and never stopped

   Both the old and the new signature kept asking for Desktop access. Each Allow was saved only for whichever signature had asked, so the other one asked again: an endless loop. The in-app updater keeps the tmux server alive on purpose ("agent conversations are not affected"), so it keeps exactly the processes that carry the old identity.
3. **Several copies of the app with the same bundle id were known to macOS.** Install backups and local test builds also used `eu.bmlabs.bcagents`, some with the old certificate. `.noindex` folders hide them from Spotlight, but macOS's app registry (LaunchServices) still knows them. Whether this added to the loop wasn't isolated.
4. **Full Disk Access was what had kept BC Agents quiet before.** It had been granted to the old signature. Once it no longer matched, each folder asked separately.

**Who is affected:** anyone upgrading from 0.4.6 or earlier to 0.4.7 while chats or the remote server are running. A fresh install, or a later update signed with the same Developer ID, is not affected.

## How to recover (for users)

1. Quit BC Agents, then **restart the Mac** once. This stops every program the old version started.
2. Open BC Agents. Allow each prompt once; each protected area asks only once.
3. Optional, to stop folder prompts altogether: System Settings → Privacy & Security → **Full Disk Access**. Remove the old BC Agents entry with −, add BC Agents again with +, then choose Quit & Reopen.
4. Accessibility and Screen Recording for BC Agents Computer Use: same steps on those two pages.

Chats resume when you click them, because each one reopens its saved agent session.

## How other apps handle this

- **Orca** hit the same bug: [stablyai/orca#13921](https://github.com/stablyai/orca/issues/13921).
  - Every channel ships with one bundle id and the same notarized Developer ID signature ([#12007](https://github.com/stablyai/orca/pull/12007)).
  - Daemon sockets and pid records carry the protocol and app version. A daemon from another version is retired once it's idle; while it still holds sessions, the user gets a warning ([#13992](https://github.com/stablyai/orca/pull/13992), [#51160](https://github.com/stablyai/orca/pull/51160), [#52112](https://github.com/stablyai/orca/pull/52112)).
  - The terminal host runs from its own signed copy of the app, so an update can't pull its code away ([#41848](https://github.com/stablyai/orca/pull/41848)).
- **Tutti**: on every launch, the app finds the daemon recorded in its pid file, stops its whole process group with SIGTERM, then SIGKILL after 3 seconds ([tuttidManager.ts](https://github.com/tutti-os/tutti/blob/main/apps/desktop/src/main/daemon/tuttidManager.ts)).
- **T3 Code** has an open issue: its Full Disk Access grant is tied to a per-version path, so every update needs a new approval ([pingdotgg/t3code#17225](https://github.com/pingdotgg/t3code/issues/17225)).
- **Apple:** grants follow the signature's designated requirement. Changing the signing identity has no workaround beyond asking the user once more ([developer forum 785384](https://developer.apple.com/forums/thread/785384)).

## Rules from now on

1. **One signing identity for `eu.bmlabs.bcagents`.** Every build given to anyone, including ourselves, is signed with the Developer ID and notarized. Local development or test builds use a different bundle id (for example `eu.bmlabs.bcagents.dev`, like the existing `.accept` and `.signtest` builds), so their grants never mix with the real app's.
2. **Don't leave extra `.app` copies with the production bundle id on disk.** Keep install backups as archives (zip), or unregister them with `lsregister -u`.
3. **Background programs must not outlive a build change unnoticed.** On launch, BC Agents reads its own signing authority and compares it with the one saved in `~/.bca/app/signature.json`. When it differs, BC Agents stops the browser helpers and the BC Agents Computer Use helper left under launchd (agent browser sessions in them end; they start again when next used), restarts the remote server's launchd job, and, if the chats' tmux server predates the change, shows a sidebar notice with the number of chats. "Restart chats" ends the tmux server: work in progress stops and each chat comes back when it is opened. "Not now" hides the notice for that server. When nothing was saved yet (the first launch of a build with this check), the previous signer is unknown, so nothing is stopped: programs older than this install (the app folder's change time) only produce the notice, whose button does the same cleanup. Same-signature updates change nothing.
4. **A release that changes the signature says so in its notes**, including the recovery steps above.
5. **When debugging a permission prompt, check which signature the saved grant belongs to before asking the user to click again.** List every process started before the install time whose parent is launchd, stop them all in one go, and only then ask the user to Allow once.
