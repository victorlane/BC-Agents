This directory is filled by `scripts/release/package.sh` before bundling a release.
It holds the signed `BC Agents Computer Use.app` built from the same source, shipped as `BC Agents.app/Contents/Resources/helpers/BC Agents Computer Use.app`,
so that an in-app update can refresh an installed helper too. Ordinary local builds leave it empty; generated files are ignored.
