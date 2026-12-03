# Managed build caches

Developer builds reuse one cache per worktree/component. Defaults are an 8 GiB reclaimable-cache budget and 3 idle days. Active, current, unverified and source-containing directories remain protected; this is not a hard disk quota. Failed builds retain their own diagnostics while applying the same budget to older inactive caches. Source, installed applications, frozen candidates and installation backups are excluded.

```sh
python3 scripts/build-cache.py run --kind cli -- cargo test --locked
python3 scripts/build-cache.py run --kind remote -- cargo build --locked --manifest-path remote/Cargo.toml
python3 scripts/build-cache.py plan
```

Only `prune --apply` explicitly applies the displayed cleanup plan; builds also reclaim eligible caches on exit. Legacy target directories are not automatically managed. Caches of the retired `desktop` kind (the old Tauri app) are still reclaimed by `prune`, but no longer built. Test, candidate and backup app bundles belong beneath `.noindex` directories, so they do not add development copies to application search.
