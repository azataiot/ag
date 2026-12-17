# Datasets

Datasets live on a Xet hub. The store keeps one small file per dataset, pinned to a hub revision. Thus the store stays small, and each machine pulls the same revision.

```bash
ag data push ocr-lines ~/Datasets/ocr-lines --keep ~/Datasets/ocr-lines
ag data pull ocr-lines             # the pinned revision, into ./data/ocr-lines
ag data add base-model <namespace>/base-model --kind model --keep-note "rebuilt by train.py"
ag data list                       # repo, revision and the state of the kept copy
```

Every dataset names a copy kept off the hub. `--keep` must hold the same number of files and bytes as the pushed folder. A copy in another form, such as an archive, needs `--keep-any` and a `--keep-note` that names the form. `ag data list` and `ag doctor` show such a copy, and a copy that is only a note, as unverified.

The hub token is a global secret. `--hub-token` names it, and the project lists that name in `ag.toml`. When the line is missing, `ag data` prints it. `ag data` gives the token to the hub client in its environment only, and masks it in the output.

## The hub on an ag server

On a machine that uses an [ag server](server.md), the hub settings are the server's, one set for the whole team, since they name the team's namespace on the hub. `ag setup --hub-…` and `config.toml` no longer count there.

```bash
ag data hub                                         # print them
ag data hub --endpoint https://xet.example --namespace acme --token-name HUB_TOKEN
ag data hub --second-copy true                      # the hub keeps a second copy, so a push needs no --keep
```

Anyone signed in reads them; only an admin of the server sets them, and each change is in `ag server log`. An empty value clears one. The server keeps the name of the token's secret, never the token: each person keeps the token as their own global secret and allows it in the project.
