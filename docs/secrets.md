# Secrets

Secrets live in the vault on your [ag server](server.md), encrypted on your machines. Your repos hold no `.env` file, and the server never holds a key.

The benefit: each machine that you trust reads every secret from the server. An agent runs a command with secrets and never sees a value. Each write is a new version, so you can go back.

A machine with no ag server has no secrets: each `ag secrets`, `ag key` and `ag devices` command says to set one with `ag remote set <url>`, or to run `ag server init` on that machine.

```bash
ag key init                                    # one time per machine: its keys, and its device on the server
ag secrets set OPENAI_API_KEY --global         # value from stdin, never an argument
ag secrets allow OPENAI_API_KEY                # let this project use a global secret
ag secrets set DATABASE_URL --env staging      # this project's staging layer
ag secrets set GOOGLE_APPLICATION_CREDENTIALS --file vision.json
ag secrets list 'S3_*'                         # names and layers, never values
ag secrets run --env staging -- just test      # secrets reach the command, not the screen
ag secrets run --explain --env production      # which layer each name comes from
ag secrets run --keep-existing -- just dev     # a name the shell already set keeps its value
ag secrets history DATABASE_URL --env staging  # every version, with time and machine
ag secrets expiry GITHUB_TOKEN --expires-in 90 # when a value stops working
ag secrets use DATABASE_URL <version> --env staging   # make an older version the one in use
ag secrets delete DATABASE_URL --env staging   # mark it deleted on every machine
ag secrets import .env --env staging --check   # compare a dotenv file, write nothing
ag secrets rotate                              # encrypt every secret again, to the current keys
ag secrets copy-check <old>                    # may the secrets of an old project name come here
```

In a terminal, `ag secrets set` asks for the value and does not show it. A file secret reaches the command as a path: `ag secrets run` writes the file to a private temporary folder and removes the folder when the command ends.

`ag secrets import` reads a dotenv file with the rules of python-dotenv. It stops at a `${VAR}` in a value and at a name that occurs two times, because python-dotenv would change those values in silence. It writes a new version only for a name whose value differs from the one in use. It prints counts and names, never a value.

## Layers

Secrets sit in layers: `global` for secrets shared across projects, then each project’s `base`, then its environments, such as `staging` or `production`. A lookup falls through from the environment to `base`, and then to the global secrets that the project may use.

A project gets no global secret until you allow it. Without the list, every command of every repo would get every global key. Run `ag secrets allow <NAME>` in the project folder, and `ag secrets disallow <NAME>` to take it back. `ag secrets list` ends the line of each allowed global with `allowed`.

The list lives on the ag server: one list per person and project, since global secrets are each person's own. A list shared by everyone who writes in a project would let one of them choose which of another person's keys go into its commands. `ag secrets allow` and `disallow` change your list, and each of your machines reads it. Changing it needs write access to the project, and an agent never adds to it. An older store kept the list in its `user/settings.toml`: `ag migrate --vault --yes` adds the store's lists to yours on the server, and so does `ag server import` (`--person` names whose store it is when the server has more than one person). The store's list no longer counts. When the server cannot be reached, `ag secrets run` uses the list it read last.

The list is not in `ag.toml`, because a repo commits that file, and a name tells every reader which keys the project holds. An older project lists its globals in `[secrets] global` of `ag.toml`. That list still works, and `ag secrets run` and `ag doctor` then print a note. `ag migrate --yes` moves the names into your list on the ag server and removes the list from the file. A name that a repo already committed stays in its git history.

## Secrets that need a yes

An agent uses the secrets of a guarded environment only with a yes from the person who started it, asked on the [ag server](server.md). Each run asks again. People run as before. Guard an environment on the server, where an agent cannot undo it:

```sh
ag approvals rules add --secret production
```

An `approve` list in `ag.toml` guards its environments too, and adds to the server's list. See [Approvals](approvals.md#the-rules).

```toml
[secrets]
approve = ["production"]
```

## Keys

Every secret is encrypted with [age](https://age-encryption.org) on a machine, to the key of each trusted device and to an offline recovery key. Each write adds a version, so nothing is overwritten. A delete leaves a marker that keeps the secret deleted on every machine.

`ag key init` makes the machine's key and its SSH signing key, and registers the machine as a device of yours on the ag server. It prints the device's id and the fingerprint of its signing key. Run again, it keeps both keys and the device. If it cannot look up or read a key file, such as a link to a volume that is not mounted, it stops with an error and makes no second key.

On macOS `ag key init` keeps the key of the machine in the login keychain, as the item `ag machine key`. An item from an older ag, `a3t machine key`, is still read and copied to the new name. A key from an older ag that is still the file `~/.config/a3t/identity` moves into the keychain at the first command that needs it, or at `ag key init`. The file is deleted only after the keychain gives back the same key. If the keychain and the file hold different keys, nothing changes. Keep both, because each can be the only key that opens a secret, such as one of another environment or an older version. A command that works with one key does not prove that the other has no use. `ag doctor` says where the key is, and compares the public part of two different keys with the device that this machine registered. While a Mac still has a key file, or ag cannot tell whether it has one, `ag doctor` prints an error with the next step and ends with exit code 1. On Linux the key stays a file.

Over SSH the login keychain of a Mac can be locked, and macOS cannot ask for its password there. While the key is still a file, ag uses the file. After the move, a command that needs the key stops with an error that says so: run `security unlock-keychain ~/Library/Keychains/login.keychain-db` in that shell, type the login password, and run the command again. An agent started from that shell after the unlock reads the key too. ag never copies the key out of the keychain to get around a locked keychain. macOS asks on the Mac's own screen whether this `ag` may read the key, and the read waits for the answer. For a signed `ag` it asks one time, and the next build with the same signature reads the key with no dialog. For a build without a [stable signature](install.md#build-from-source), it asks again after each change of the binary. On a Mac with no monitor, or over SSH, nobody sees that dialog. So a read that waits prints a line in the terminal that says so, and gives up after 60 seconds, in `ag doctor` too. Answer the dialog at the Mac with Always Allow, for example through Screen Sharing, then run the command again.

`ag key recovery` makes the recovery key one time, stores it in the macOS keychain, and registers it on the ag server as a device of yours. It runs on macOS only, and never replaces a recovery key that exists: `ag devices recovery` registers that one, or the recovery key of an older git vault. Run `ag secrets rotate` after it, so every secret also opens with the recovery key.

## Add a machine

1. On the new machine, run `ag remote set <url>`, `ag remote login` and `ag key init`. `ag key init` prints the device's id and the fingerprint of its signing key.
2. On a machine that already has the secrets, run `ag devices`, compare the fingerprint of the new device with the one from step 1, and run `ag devices trust <id> --fingerprint SHA256:…`, then `ag secrets rotate`.
3. On the new machine, trust your other devices the same way. The secrets now open there.

To remove a machine, run `ag devices revoke <id>`, then `ag secrets rotate`. The removed machine still holds the values that it read. Change those values at their source too.

## The vault on the server

The server holds ciphertext only and never a key: each version is encrypted on a machine to the devices that may read it, and signed by the device that wrote it.

```bash
ag devices                  # every device on the server, and which ones this machine trusts
ag devices trust <id> --fingerprint SHA256:…   # vouch for a device after you compared its fingerprint
ag devices revoke <id>      # stop a device; run `ag secrets rotate` after
ag secrets rotate           # encrypt every version again to the devices trusted now
ag migrate --vault          # an older git vault: says what it would copy to the server
ag migrate --vault --yes    # register this machine and copy the git vault's secrets up
```

- **Devices.** `ag key init` registers the machine's key as a device of its person, signed by the machine's SSH signing key, and `ag key recovery` the recovery key. `ag migrate --vault` registers both from an older git vault. A new device reads nothing until a device that is already trusted vouches for it with `ag devices trust`, after comparing the fingerprint that `ag devices` shows on both machines, and someone runs `ag secrets rotate`. The server never decides whom to trust: each machine checks the signatures itself, starting from its own key and the signers it approved before.
- **Who reads.** A project's secrets are encrypted to the trusted devices of the people who may write in that project, and to the recovery key. A person's global secrets are encrypted to that person's devices and the recovery key; `ag secrets allow` still says which projects use them, from the person's own list on the server.
- **Guarded layers.** For a layer that the project's rules guard, an agent's read waits for a person's yes, as before. The server checks the yes and spends it when it hands out the ciphertext.
- **The read log.** The server logs every read of ciphertext: who, on which machine, which names and versions, and when. `GET /api/v1/{scope}/secrets-reads` returns it. It never holds a value.
- **Offline.** Each read keeps the ciphertext on the machine in `~/.ag/vault-cache`. When the server cannot be reached, `ag secrets run` uses that copy for a layer that is not guarded, and says how old it is. A guarded layer is refused while the server is down, for agents and people alike.
- **Rollback.** A machine remembers the newest revision of each scope that it read, and refuses a server answer older than that.

The console has two pages for this. **Secrets** lists, for your own global secrets and each project you write in, every name by layer with its state, the number of versions, the device that wrote the newest and its expiry, the versions a rotation still has to seal again, and the latest reads with their machine and the yes they used. **Admin** lists the people of the server, your own tokens, who reaches the projects you read, every device with its fingerprint and who vouched for it, and the latest writes. Neither shows a value, and neither changes anything.

### Expiry

Many tokens stop working on a date: an API key with a 90-day life, a certificate, a personal access token. On the server, a secret can carry that date, so people and agents see it before the value stops working.

```bash
ag secrets set GITHUB_TOKEN --expires-in 90          # 90 days from now: 30, 90d, 12w, 1y or 48h
ag secrets set STRIPE_KEY --expires 2027-03-01       # a date, the start of that day in UTC
ag secrets set CERT --file cert.pem --expires 2027-03-01T09:00:00+03:00   # an RFC 3339 time
ag secrets expiry GITHUB_TOKEN                       # show it
ag secrets expiry GITHUB_TOKEN --expires-in 30       # move it, without a new value
ag secrets expiry GITHUB_TOKEN --never               # clear it
```

- **Stored in UTC.** A relative time becomes a date when it is written. `ag` prints dates in UTC, with the time of day when it is not midnight.
- **Per version.** The expiry belongs to the version in use. A new value starts with none, so set it again with the new value. `--global` and `--env` choose the layer, as for `set`.
- **Where it shows.** `ag secrets list`, `history`, `expiry` and `run --explain` print it, as `expires 2027-03-01 (in 77 days)`, `(in 6 days, soon)` within 14 days, or `EXPIRED 2026-12-01 (13 days ago)`. `ag secrets run` prints a note on stderr for each value that expired or expires within 14 days, and still hands the value to the command: the date informs and never blocks. The console's **Secrets** page marks each name and counts what expired or expires soon. Over MCP, `list_secrets` gives `expires_at` and `expiry` (`expired`, `soon` or `later`) for each name, and `set_secret_expiry` sets or clears it.
- **Plain text on the server.** The date sits next to the ciphertext and is not part of what the device signs, so lists show it without opening a value and it can change without a new version. The trade-off: someone who controls the server could change a date. A date only informs, so a changed one can at worst hide a reminder, never change or reveal a value. Writing it needs write access to the project, as a new version does.
`ag migrate --vault` keeps the git vault as it was, as a backup, and can be run again: versions that another machine already copied are skipped. Nothing writes to a git vault any more.
