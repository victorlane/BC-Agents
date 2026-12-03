# Releasing BC Agents

How the native app (`crates/bca-ui`, binary `bc-agents`) is built, signed and published, which secrets it needs, how
to rotate them, and what to do when something fails. The scripts are the source of truth:
`.github/workflows/release-native.yml`, `scripts/release/package-native-mac.sh`,
`scripts/release/package-native-windows.sh`, `.github/workflows/update-feed.yml`,
`scripts/release/native-manifest.py`.

## The flow

1. Prepare the release commit on `main`: bump the version in `crates/bca-ui`, `crates/bca-app-core` and
   `crates/bca-term` (`Cargo.toml` and `Cargo.lock`; the updater compares against `bca-app-core`'s) and fold `changelog.d/*.md` into `docs/UPDATES.md` under a new version
   heading.
2. Push a tag `native-v<version>` (it must match `crates/bca-ui/Cargo.toml`). The `release-native` workflow then:
   - on Windows runs `package-native-windows.sh`: `bc-agents.exe` and `bca.exe` in an NSIS per-user installer
     (`packaging/windows/bc-agents.nsi`, icon `packaging/icons/icon.ico`);
   - on macOS runs `package-native-mac.sh`: `dist/BC Agents.app` (icon `packaging/icons/icon.icns`, `bca` and the
     self-built tmux in `Contents/Resources/bin`, the Computer Use helper in `Contents/Resources/helpers`), its zip
     and the update package `.app.tar.gz`;
   - with the updater key, signs each update package (`.sig`) and writes `latest-native.json`;
   - creates a **draft** pre-release with the installers, `SHA256SUMS`, the update packages, their `.sig` and
     `latest-native.json`.
3. Edit the draft's notes (in English; the app's update card shows them as written) and publish it. `update-feed.yml`
   then copies its `latest-native.json` onto the fixed `update-feed-preview` release, which is where installed apps
   look for updates (`bca_app_core::update::FEED_URL`).

Nothing is public until the draft is published. A broken draft can simply be deleted together with its tag.

The workflow does not import a signing certificate yet: CI builds are ad-hoc signed and not notarized.
`package-native-mac.sh` already signs with `BCA_RELEASE_IDENTITY` and notarizes with `BCA_NOTARY_KEY`,
`BCA_NOTARY_KEY_ID` and `BCA_NOTARY_ISSUER` when they are set (see [Signing](#signing)), so a signed release can be
built locally, or the workflow can be given the keychain setup the secrets below are for.

### What the feed refuses

`update-feed.yml` runs `scripts/release/native-manifest.py feed`, which puts a release on the feed only if it is not
older than the release the feed offers now (the same version again is accepted, to refresh its notes). A refused
release fails the run and leaves the feed as it is. To move the feed back on purpose (a withdrawn release), run the
workflow by hand with that tag and **force**. Tests: `python3 scripts/release/test_native_manifest.py` (also run by
`checks.yml`).

The feed's `latest.json`, which the retired Tauri app (0.4.15 and earlier) reads, is no longer written.

### The update signature

`bca_app_core::update` checks every package against a minisign public key compiled into the app (`PUBKEY` in
`crates/bca-app-core/src/update.rs`) before it runs or replaces anything. The `.sig` is the base64 of a minisign
signature file, as the Tauri CLI's signer writes it; the package scripts run that signer through
`npx --yes @tauri-apps/cli@2.12.4 signer sign`, which reads `TAURI_SIGNING_PRIVATE_KEY` (or
`TAURI_SIGNING_PRIVATE_KEY_PATH`) and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`. Without a key the scripts skip the `.sig`
and the release cannot be offered as an update.

## Pinned actions

Every `uses:` in `.github/workflows/*.yml` names a full commit SHA, with the release it was taken from in a comment
(`actions/checkout@<sha> # v4.4.0`), so a moved or hijacked tag cannot change what runs next to the signing secrets.
To update one, take the new release's commit (dereference an annotated tag) and replace SHA and comment everywhere:

```sh
gh api repos/actions/checkout/git/ref/tags/v4.4.0 --jq '.object.type + " " + .object.sha'
# type "tag": gh api repos/actions/checkout/git/tags/<sha> --jq .object.sha
```

## Signing

`package-native-mac.sh` reads these variables:

| Variable | Meaning |
| --- | --- |
| `BCA_RELEASE_IDENTITY` | codesign identity; unset or `-` = ad-hoc. A `Developer ID Application: … (TEAMID)` identity also gets `--timestamp`. |
| `BCA_NOTARY_KEY`, `BCA_NOTARY_KEY_ID`, `BCA_NOTARY_ISSUER` | path of the App Store Connect API key (`.p8`), its key id, its issuer id. All three or none; they require a Developer ID identity. |

It first builds the Computer Use helper (`native/computer-use-macos/build-app.sh`) with the same identity; with the
notary key the helper is notarized and stapled on its own before it is copied into `Contents/Resources/helpers`, so
the copy `bca computer install` puts in `~/Applications` is the same stapled bytes. A Developer ID identity's team id
is built into the app (`BCA_APPLE_TEAM_ID`): after an update the app replaces an installed older helper with the one
it carries, and only this team's signature may take over from the old BC Agents Release Signing certificate
(`bca_app_core::update::sync_computer_helper`).

Then it signs inside out, never with `--deep` (the helper keeps its own signature): the executables in
`Contents/Resources/bin` (`bca`, `tmux`) and `bca-remote` with the hardened runtime, then `BC Agents.app` with
`packaging/macos/BCAgents.entitlements`. With the notary key it submits the app, waits for Apple and staples the
ticket before zipping.

## Secrets

Repository → Settings → Secrets and variables → Actions → New repository secret. `release-native.yml` uses only the
updater key so far; the Apple secrets are the ones a signing step would need (the retired Tauri workflow used them).

| Secret | Content |
| --- | --- |
| `APPLE_DEVELOPER_ID_P12` | base64 of a `.p12` holding the **Developer ID Application** certificate, its private key and (recommended) Apple's Developer ID G2 intermediate. One line, `base64 -i developer-id.p12`. |
| `APPLE_DEVELOPER_ID_P12_PASSWORD` | the password the `.p12` was exported with. |
| `APPLE_API_KEY_P8` | the App Store Connect API key file `AuthKey_<KEYID>.p8`: either its text as is (`-----BEGIN PRIVATE KEY-----` …) or its base64. |
| `APPLE_API_KEY_ID` | the key's id, 10 characters, e.g. `2X9R4HXF34` (also in the file name). |
| `APPLE_API_ISSUER_ID` | the issuer id shown above the key list, a UUID such as `57246542-96fe-1a63-e053-0824d011072a`. |
| `TAURI_SIGNING_PRIVATE_KEY`, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | the in-app updater's minisign key (see [The update signature](#the-update-signature)). |

With `gh` (from a machine where you are logged in as an admin of the repository):

```sh
base64 -i developer-id.p12 | gh secret set APPLE_DEVELOPER_ID_P12 -R victorlane/BC-Agents
gh secret set APPLE_DEVELOPER_ID_P12_PASSWORD -R victorlane/BC-Agents     # paste, Enter
gh secret set APPLE_API_KEY_P8 -R victorlane/BC-Agents < AuthKey_XXXXXXXXXX.p8
gh secret set APPLE_API_KEY_ID -R victorlane/BC-Agents --body XXXXXXXXXX
gh secret set APPLE_API_ISSUER_ID -R victorlane/BC-Agents --body 00000000-0000-0000-0000-000000000000
```

### Getting the Developer ID certificate

The account holder of the Apple Developer Program team does this (only the Account Holder can create Developer ID
certificates).

1. Make a private key and a certificate signing request (CSR), once:

   ```sh
   mkdir -p ~/.bca/signing/apple && cd ~/.bca/signing/apple && umask 077
   openssl req -new -newkey rsa:2048 -nodes -keyout developer-id.key -out developer-id.csr \
     -subj "/CN=BC Agents Developer ID/C=US"
   ```

   `developer-id.key` never leaves this folder except inside the password-protected `.p12`.
2. developer.apple.com → Account → Certificates, IDs & Profiles → Certificates → **+** → under Software choose
   **Developer ID Application** → Continue → Profile Type **G2 Sub-CA (Xcode 11.4.1 or later)** → upload
   `developer-id.csr` → Continue → **Download** (`developerID_application.cer`).
3. Turn the `.cer` and the key into a `.p12`:

   ```sh
   cd ~/.bca/signing/apple
   openssl x509 -inform DER -in ~/Downloads/developerID_application.cer -out developer-id.pem
   curl -fsSLO https://www.apple.com/certificateauthority/DeveloperIDG2CA.cer
   openssl x509 -inform DER -in DeveloperIDG2CA.cer -out DeveloperIDG2CA.pem
   # The certificate must belong to this key: the two lines must be equal.
   openssl x509 -noout -pubkey -in developer-id.pem | openssl sha256
   openssl pkey -pubout -in developer-id.key | openssl sha256
   openssl x509 -noout -subject -enddate -in developer-id.pem   # CN=Developer ID Application: … (TEAMID), OU=TEAMID
   pass=$(openssl rand -base64 24); echo "$pass"                  # → APPLE_DEVELOPER_ID_P12_PASSWORD
   openssl pkcs12 -export -legacy -inkey developer-id.key -in developer-id.pem -certfile DeveloperIDG2CA.pem \
     -name "Developer ID Application" -out developer-id.p12 -passout "pass:$pass"
   ```

   `-legacy` matters: macOS `security import` (which the workflow uses) rejects OpenSSL 3/4's default AES-encrypted
   `.p12`. If your OpenSSL has no `-legacy`, use `-keypbe PBE-SHA1-3DES -certpbe PBE-SHA1-3DES -macalg sha1`.
4. Optional check on a Mac: `security import developer-id.p12 -k <a temporary keychain> -P "$pass"` then
   `security find-identity -v -p codesigning <that keychain>` lists `Developer ID Application: … (TEAMID)`.

### Getting the App Store Connect API key

appstoreconnect.apple.com → Users and Access → **Integrations** → App Store Connect API → **Team Keys** → **+** (the
first time: Request Access, which the Account Holder accepts) → name `BC Agents notarization`, access **Developer** →
Generate. Download `AuthKey_<KEYID>.p8` (it can be downloaded only once), note the **Key ID** and the **Issuer ID**
shown above the list.

## Entitlements

Hardened runtime forbids JIT, unsigned executable memory, `DYLD_*` variables and loading libraries not signed by
Apple or the same team, unless an entitlement allows it. BC Agents needs none of those exceptions; both entitlements
files are empty dictionaries with the reasons written inside:

- `packaging/macos/BCAgents.entitlements`. The native UI draws with Metal and runs no JIT, so no
  `com.apple.security.cs.allow-jit`. No third-party dylibs, so no `disable-library-validation`. The osascript calls
  (closed-lid setting, `crates/bca-app-core/src/lid.rs`) are `do shell script … with administrator privileges` inside
  osascript and send no Apple Event to another app, so no `com.apple.security.automation.apple-events`.
- `native/computer-use-macos/BCAgentsComputerUse.entitlements`. Accessibility and Screen Recording are TCC permissions,
  not entitlements. The helper sends no Apple Events. The private symbols it resolves with `dlopen`/`dlsym` come from
  Apple's own frameworks (SkyLight, HIServices), which pass library validation.
- `bin/bca` and `bin/tmux` are signed with the hardened runtime and no entitlements.

Note that hardened runtime makes dyld drop `DYLD_*` variables from BC Agents' own environment, so they do not reach the
agents it starts either. Add a key only with its reason next to it, and test it as below.

### Testing hardened runtime locally

No Apple account is needed: the local identity behaves the same as far as the runtime is concerned.

```sh
bash scripts/local-signing.sh create          # once: "BC Agents Local Signing" in the login keychain
BCA_RELEASE_IDENTITY="BC Agents Local Signing" bash scripts/release/package-native-mac.sh
```

Then run `dist/BC Agents.app/Contents/MacOS/bc-agents` with `HOME=<tmp>/home BCA_APP_HOME=<tmp>/apphome
BCA_APP_SOCKET=<unique>` and a fake `claude` first on `PATH`, so it stays apart from the BC Agents you use.

## Rotating

- **Developer ID certificate** (valid 5 years; Apple allows a few at once). Make a new CSR and certificate as above,
  export a new `.p12`, replace `APPLE_DEVELOPER_ID_P12` and its password. The team id stays the same, so users keep
  their permissions. Let the old certificate expire rather than revoking it: what
  was signed with a secure timestamp while it was valid keeps opening after it expires, whereas revoking it can make
  Gatekeeper refuse releases signed with it. Revoke only if its private key leaked.
- **API key.** Create a new key, replace `APPLE_API_KEY_P8` and `APPLE_API_KEY_ID` (the issuer id stays), then revoke
  the old key in App Store Connect. Revoking a key does not affect anything already notarized.
- **`.p12` password.** Re-export the `.p12` with a new password and replace both secrets together.
- **Changing teams** would change every user's designated requirement, so macOS asks for its permissions again:
  avoid it.

## When notarization fails

`package-native-mac.sh` stops at `xcrun notarytool submit … --wait`. Fetch Apple's log with
`xcrun notarytool log <submission id>` (same `--key/--key-id/--issuer`). Nothing is uploaded; delete the tag
(`git push --delete origin <tag>`), fix, tag again.

- **`Invalid`** with issues in the log: usually a Mach-O that is not signed with the Developer ID, lacks the hardened
  runtime (`The executable does not have the hardened runtime enabled`) or the secure timestamp (`The signature does
  not include a secure timestamp`), or carries `com.apple.security.get-task-allow`. The log names the path: make sure
  `package-native-mac.sh` signs it (a new binary in `Contents/Resources`).
- **`The signature of the binary is invalid`** after signing: something modified the bundle after `codesign` (e.g. a
  file written into `BC Agents.app`). Sign last; staple only after notarization.
- **HTTP 401 / `Unable to authenticate`**: wrong `APPLE_API_KEY_ID` / `APPLE_API_ISSUER_ID`, a revoked key, or a
  `.p8` that was pasted with lost line breaks (paste its base64 instead).
- **Agreement errors (HTTP 403)**: the Account Holder has to accept updated agreements on developer.apple.com.
- **Timeout / `In Progress`**: Apple's service is slow; re-run the job. `xcrun notarytool history` and
  `xcrun notarytool info <submission id>` (same `--key/--key-id/--issuer`) show what happened to a submission.
- **`stapler staple` fails with error 65** right after `Accepted`: the ticket is not yet published; re-run the job.
- **`spctl` rejects** with `source=Unnotarized Developer ID`: the stapling step was skipped or ran on another copy.
