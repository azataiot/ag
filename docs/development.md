# Develop and release

## Develop

```bash
just check    # format, clippy, the tests and the private-words scan
```

The tests run every command against real git repositories in temporary folders. Stand-ins replace `gh`, the GitHub release API, the hub client and the macOS keychain.

## Publish a release

Review the version and changelog in the release pull request. Merge it to build the archives of each platform. The Release workflow signs and notarizes the macOS binary. It publishes the draft after it downloads and verifies the archives and their checksums. If a build, a signature or an upload fails, the release stays a draft. Then run the Release workflow on `main` with the existing tag. A run for a published tag verifies its assets.

The workflow uses a GitHub App installed on this repository. The App needs write access to contents, issues, and pull requests. Create an Actions environment named `release` that only `main` can deploy to. Configure the client ID of the App as the Actions variable `RELEASE_APP_CLIENT_ID`, and a private key of the App as the secret `RELEASE_APP_PRIVATE_KEY` of that environment. Only the job that runs release-please reads the key, and its token covers this repository only.

The macOS signature needs a second Actions environment named `signing`, which only `main` can deploy to. The `sign` job reads it, and no other job does:

| Name | Kind | Value |
|---|---|---|
| `MACOS_SIGNING_P12` | secret | one Developer ID Application certificate with its key, as a `.p12` file in Base64 |
| `MACOS_SIGNING_P12_PASSWORD` | secret | the password of that file |
| `NOTARY_KEY_P8` | secret | the text of a team key of the App Store Connect API |
| `NOTARY_KEY_ID` | secret | the ID of that key |
| `NOTARY_ISSUER_ID` | secret | the issuer ID of the team |
| `APPLE_TEAM_ID` | variable | the ID of the team that the certificate must belong to |

The certificate expires. Replace the first two secrets before that date with a certificate of the same team, and keep the name `ag-cli` of the signature. Another team or name makes macOS ask for the machine key again on every Mac.

A check on each pull request requires a title in the Conventional Commits form.
