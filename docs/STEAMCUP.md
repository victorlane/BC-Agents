# Steamcup in BC Agents

The cup in the bottom-right corner offers: normal sleep, stay awake but let the display sleep, keep the display on, and a duration of indefinitely, 30 minutes, or 1/2/4/8 hours. Picking a duration starts keeping the Mac awake immediately; switching the display mode keeps the original end time. Normal sleep, the timer running out, or quitting BC Agents releases the hold.

In the native app the same choices are in Settings (⌘,) under Keep Awake and Run with the Lid Closed; the cup menu keeps the modes and timers and links to them.

With "Keep running with the lid closed" checked, the Mac keeps working with the lid shut. The first time, when the permission is missing, confirm in the same menu, then enter your password in the macOS prompt yourself. The new rule allows exactly two fixed commands: `pmset -a disablesleep 1` and `0`. If this Mac already grants both, they are reused. The authorization script writes `/etc/sudoers.d/bca-steamcup` and leaves the old Steamcup rule alone.

On battery at 10% or less, or when macOS reports serious/critical thermal state, lid mode pauses within 15 seconds. A low-battery pause resumes when power is connected; a thermal pause resumes when the temperature returns to normal. The ordinary display/idle hold keeps following its option.

## Recovery and takeover

- Lid state is recorded in `power-lid.json` in the current BC Agents data directory. Only settings BC Agents turned on itself are restored; if Steamcup or another program has already set the system to not sleep with the lid closed, turn that mode off first, then turn it on in BC Agents.
- A separate recovery job lives at `~/Library/LaunchAgents/<current app bundle id>.power.recovery.plist`. It checks every 60 seconds and restores lid sleep when BC Agents exits abnormally, hangs while hot or low on battery, or the timer has expired. The normal build and the fixed test copy each use their own app identity and data directory.
- The recovery job calls the current BC Agents directly with `--power-watchdog <state file>`; it does not open Steamcup or create a BC Agents window. Timers and safety checks run natively in the background, so hiding the window does not affect them.
- Unchecking lid mode removes this app's recovery job. Choosing normal sleep ends the current hold but keeps the lid option for this run, so the next hold uses it again.
- If the system refuses to restore, the held state is kept, an error is shown, and recovery keeps retrying in the background. Manual recovery: `sudo pmset -a disablesleep 0`.
- While this lid hold is running, if another power-management program turns the global setting off, BC Agents gets a system change notification, checks battery, thermal state and end time, then restores the hold. After normal sleep, unchecking lid mode, expiry or a safety pause, it does not turn itself back on, and it never takes over a hold another program started first.
- A failed read of system state is retried once; repeated failures still pause safely. The latest external override, recovery or safety-pause reason is saved in `power-lid.diagnostic.json` in the current data directory. When the cup menu shows an error, choose "Resume lid-closed running" directly.

Ported from this Mac's Steamcup `Rules.swift`, `Power.swift`, `main.swift` and its first-run authorization script; its [MIT license](third-party/Steamcup-LICENSE) is kept. Ordinary idle sleep still uses the existing IOKit assertion; thermal state is read via Foundation `NSProcessInfo`. There is no runtime dependency on the Steamcup process or install path.

This implementation covers the cup's sleep, display, timer, lid and protection features. The standalone Steamcup app's login item, global hotkey and command-line `run` were not ported.
