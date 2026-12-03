# Linux relay deployment: reusing an existing HTTPS server

This package is for Linux x86_64 and depends on glibc; the minimum version, compiler and source revision are in the package's `BUILD-INFO`, and file checksums are in `SHA256SUMS`. Agents keep running on the Mac; the server only serves the web pages and forwards ciphertext. Adding the service, the domain and reloading Caddy should wait until the deployment plan is settled.

## First install

First make sure you have a matching `bin/bca-remote`, `web/` and `deploy/`, pick your own subdomain and point its DNS at the server. A shared host keeps its existing Caddy and ports 80/443: do not install a second HTTPS server, do not compile Rust on this small machine, and do not open port 3843 to the internet.

The steps below use `20261112-v1` as the release directory; replace it with the actual version. First confirm the system has no service user of the same name and no BC Agents relay yet; for an existing install, follow the upgrade steps below instead of creating the user again.

```sh
sudo useradd --system --user-group --home-dir /var/lib/bca-remote --create-home --shell /usr/sbin/nologin bca-remote
sudo install -d -o bca-remote -g bca-remote -m 700 /var/lib/bca-remote
sudo install -d -m 755 /opt/bca-remote/releases/20261112-v1
sudo tar -xzf /path/to/bca-relay-linux-x86_64-VERSION.tar.gz -C /opt/bca-remote/releases/20261112-v1
(cd /opt/bca-remote/releases/20261112-v1 && sha256sum --check SHA256SUMS)
cat /opt/bca-remote/releases/20261112-v1/BUILD-INFO
getconf GNU_LIBC_VERSION
/opt/bca-remote/releases/20261112-v1/bin/bca-remote relay help
sudo chown -R root:root /opt/bca-remote/releases/20261112-v1
sudo ln -s /opt/bca-remote/releases/20261112-v1 /opt/bca-remote/current
sudo install -m 644 /opt/bca-remote/current/deploy/bca-relay.service /etc/systemd/system/bca-relay.service
sudo systemd-analyze verify /etc/systemd/system/bca-relay.service
sudo systemctl daemon-reload
sudo systemctl enable --now bca-relay
sudo systemctl status bca-relay --no-pager
curl --fail http://127.0.0.1:3843/
```

The service pins its runtime data to `/var/lib/bca-remote` and does not rely on the service user's default HOME. The first start creates `join-key` in that directory, readable only by the service user. If local HTTP does not respond, check `sudo journalctl -u bca-relay -n 50 --no-pager` before changing any existing site or Caddy.

Continue to create `current` and enable the service only when every checksum passes, the target's glibc meets the `BUILD-INFO` requirement, and the program's help runs. The current candidate is tested in a Debian 12 amd64 container; check other distributions first, and Alpine's musl environment does not work as is. `source_dirty=0` means the source tree was clean at build time; a release candidate also keeps its commit and package fingerprint.

## Connecting to an existing Caddy

Back up the current `/etc/caddy/Caddyfile` and keep all existing site configuration. Add only the standalone site block from `Caddyfile.shared.example` to the existing file, replace `bca.example.com` with your actual domain, then run:

```sh
sudo caddy validate --config /etc/caddy/Caddyfile --adapter caddyfile
sudo systemctl reload caddy
```

Do not reload if validation fails. After reloading, open both the new domain and the existing sites; long-lived connections may drop briefly, so check that the existing services recover. A 200 from the new domain only shows the entry point is reachable; the Mac still has to register, a browser has to pair, and a terminal has to actually connect.

## Handing the join credential to the Mac

Over the existing IAP/SSH management path, save `/var/lib/bca-remote/join-key` to a file with mode 600 on your own Mac. The service user owns the file, so an administrator reads it with existing sudo rights; do not make it world-readable, and never put its contents in chat, ordinary logs or a release package.

In BC Agents on the Mac, enable the service under "Remote connection", enter your HTTPS address and this credential, save, then pair your mobile browser. You can also run `bca remote link HTTPS-ADDRESS --key-file LOCAL-CREDENTIAL-FILE`. The Mac needs no inbound ports. A new Mac generates its own host identity; do not copy a test Mac's device keys.

## Upgrade, stop and rollback

Before upgrading, note the output of `readlink -f /opt/bca-remote/current` and keep that release. Unpack the new package into a new `releases/<version>` directory, run `sha256sum --check SHA256SUMS` there, check `BUILD-INFO`, glibc and `bin/bca-remote relay help`, and only then stop the old service and switch over. Do not overwrite `/var/lib/bca-remote` or existing Caddy data.

```sh
sudo systemctl stop bca-relay
sudo ln -sfn /opt/bca-remote/releases/NEW_VERSION /opt/bca-remote/current
sudo systemctl start bca-relay
sudo systemctl status bca-relay --no-pager
```

Reopen the web page and confirm the Mac registers again and the browser reconnects to the same test session; upgrading drops network connections, while Agents keep running on the Mac. If the service file changed, reinstall and verify it first, then run `systemctl daemon-reload`. Reload Caddy only when the domain or proxy configuration changed.

To roll back, stop the relay, point `current` back at the previously noted release directory and start it again; keep the same `join-key` and Mac pairing data, and do not clear the runtime directory. To disable the relay and stop it starting at boot:

```sh
sudo systemctl disable --now bca-relay
```

Stopping the relay does not end Agents on the Mac. To remove the domain entry, remove only the site block this module added, validate and reload; do not overwrite the whole file from an old backup, which would discard configuration others added since. Back up the server credential and existing TLS material; they do not replace the Mac's own host and device key backups.
