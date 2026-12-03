# Managed build caches

Developer builds reuse one cache per worktree/component. Defaults are an 8 GiB reclaimable-cache budget and 3 idle days. Active, current, unverified and source-containing directories remain protected; this is not a hard disk quota. Failed builds retain their own diagnostics while applying the same budget to older inactive caches. Source, installed applications, frozen candidates and installation backups are excluded.

```sh
npm --prefix app run build:desktop -- --debug
python3 scripts/build-cache.py run --kind cli -- cargo test --locked
python3 scripts/build-cache.py run --kind desktop -- cargo check --locked --manifest-path app/src-tauri/Cargo.toml
python3 scripts/build-cache.py plan
```

Only `prune --apply` explicitly applies the displayed cleanup plan; builds also reclaim eligible caches on exit. Legacy target directories are not automatically managed. Use the managed desktop entry rather than invoking `tauri build` directly. Test, candidate and backup app bundles belong beneath `.noindex` directories, so they do not add development copies to application search.
