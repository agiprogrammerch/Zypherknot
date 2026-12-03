# CI

Everything here runs on GitHub Actions; nothing is built locally for release.

| Workflow | Trigger | Produces |
|---|---|---|
| `android.yml` | push to `main`, `v*` tags, PRs | debug + release APKs, lint (`lintDebug`), unit tests |
| `release.yml` | push of a `v*` tag | the GitHub release: `zypherknot_v<version>_amd64.deb` + `zypherknot_v<version>_android.apk` |

The `.deb` is built in CI by `release.yml` (which calls `scripts/build-deb.sh`
after installing the GTK4 dev packages and `protoc`); the same script also
builds it locally on a workstation.

Signing: with no `ZYPKHERKNOT_KEYSTORE*` secrets the release APK is signed
with the debug key so it is installable; set the four secrets to sign with a
real key (see `android/README.md`).

The APK is never signed locally — the keystore is not in the repo
(`.gitignore`) and stays a CI secret.
