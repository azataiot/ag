# Secrets

Secrets live in the vault, a second git repository, as encrypted files. Your repos hold no `.env` file.

The benefit: each machine that you approve gets every secret with `ag sync`. An agent runs a command with secrets and never sees a value. Each write is a new version, so you can go back.

```bash
ag key init                                    # one time per machine
ag secrets set OPENAI_API_KEY --global         # value from stdin, never an argument
ag secrets allow OPENAI_API_KEY                # let this project use a global secret
ag secrets set DATABASE_URL --env staging      # this project's staging layer
ag secrets set GOOGLE_APPLICATION_CREDENTIALS --file vision.json
ag secrets list 'S3_*'                         # names and layers, never values
ag secrets run --env staging -- just test      # secrets reach the command, not the screen
ag secrets run --explain --env production      # which layer each name comes from
ag secrets run --keep-existing -- just dev     # a name the shell already set keeps its value
ag secrets history DATABASE_URL --env staging  # every version, with time and machine
ag secrets use DATABASE_URL <version> --env staging   # make an older version the one in use
ag secrets delete DATABASE_URL --env staging   # mark it deleted on every machine
ag secrets import .env --env staging --check   # compare a dotenv file, write nothing
ag secrets rotate                              # encrypt every secret again, to the current keys
```

In a terminal, `ag secrets set` asks for the value and does not show it. A file secret reaches the command as a path: `ag secrets run` writes the file to a private temporary folder and removes the folder when the command ends.

`ag secrets import` reads a dotenv file with the rules of python-dotenv. It stops at a `${VAR}` in a value and at a name that occurs two times, because python-dotenv would change those values in silence. After the writes, it reads each value back and compares its SHA-256 with the file. It prints counts and names, never a value.

## Layers

Secrets sit in layers: `global` for secrets shared across projects, then each project’s `base`, then its environments, such as `staging` or `production`. A lookup falls through from the environment to `base`, and then to the global secrets that the project may use.

A project gets no global secret until you allow it. Without the list, every command of every repo would get every global key. Run `ag secrets allow <NAME>` in the project folder, and `ag secrets disallow <NAME>` to take it back. `ag secrets list` ends the line of each allowed global with `allowed`.

The list lives in `user/settings.toml` of the store, keyed by project, and `ag sync` sends it to the other machines:

```toml
[secrets.allow]
myapp = ["OPENAI_API_KEY"]
```

The list is not in `ag.toml`, because a repo commits that file, and a name tells every reader which keys the project holds. An older project lists its globals in `[secrets] global` of `ag.toml`. That list still works, and `ag secrets run` and `ag doctor` then print a note. `ag migrate --yes` moves the names into the store and removes the list from the file. A name that a repo already committed stays in its git history.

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

Every secret is encrypted with [age](https://age-encryption.org) to each machine’s key and to an offline recovery key. Each write adds a version, so nothing is overwritten. A delete leaves a marker that keeps the secret deleted on every machine.

On macOS `ag key init` keeps the key of the machine in the login keychain, as the item `a3t machine key`. A key from an older ag that is still the file `~/.config/a3t/identity` moves into the keychain at the first command that needs it, or at `ag key init`. The file is deleted only after the keychain gives back the same key. If the keychain and the file hold different keys, nothing changes: keep the key whose public key is in `recipients/` of the vault and delete the other. `ag doctor` says where the key is. On Linux the key stays a file.

Over SSH the login keychain of a Mac can be locked, and macOS cannot ask for its password there. While the key is still a file, ag uses the file. After the move, a command that needs the key stops with an error that says so: run `security unlock-keychain ~/Library/Keychains/login.keychain-db` in that shell, type the login password, and run the command again. An agent started from that shell after the unlock reads the key too. ag never copies the key out of the keychain to get around a locked keychain. After `ag update` or a new build replaces the binary, macOS asks on the Mac's own screen whether this `ag` may read the key, and the read waits for the answer. On a Mac with no monitor, or over SSH, nobody sees that dialog. So a read that waits prints a line in the terminal that says so, and gives up after 60 seconds, in `ag doctor` too. Answer the dialog at the Mac with Always Allow, for example through Screen Sharing, then run the command again.

`ag key recovery` makes the recovery key one time and stores it in the macOS keychain. It runs on macOS only. Run `ag secrets rotate` after it, so every secret also opens with the recovery key.

## Add a machine

Each machine signs its vault commits with its own SSH signing key. A sync pulls a vault commit only when a signer that this machine trusts signed it.

1. On the new machine, run `ag setup`, `ag key init` and `ag sync`. `ag key init` prints the fingerprint of the signing key.
2. On a machine that already has the secrets, run `ag key approve <machine>`. Compare the fingerprint that it shows with the one from step 1.
3. On that same machine, run `ag sync`, `ag secrets rotate` and `ag sync`.
4. On the new machine, run `ag sync`. The secrets now open there.

To remove a machine, delete its files in `recipients/` and `signers/` of the vault, then run `ag secrets rotate`. The removed machine still holds the values that it read. Change those values at their source too.

## Secrets on the server

On a machine that uses an [ag server](server.md), the vault can live there instead of in git. The server holds ciphertext only and never a key: each version is encrypted on a machine to the devices that may read it, and signed by the device that wrote it.

```bash
ag migrate --vault          # says what it would do, and changes nothing
ag migrate --vault --yes    # register this machine, copy the vault up, switch this machine to the server
ag devices                  # every device on the server, and which ones this machine trusts
ag devices trust <id> --fingerprint SHA256:…   # vouch for a device after you compared its fingerprint
ag devices revoke <id>      # stop a device; run `ag secrets rotate` after
ag secrets rotate           # encrypt every version again to the devices trusted now
```

From then on every `ag secrets` command on that machine reads and writes the server. The commands and their flags stay the same.

- **Devices.** `ag migrate --vault` registers the machine's key as a device of its person, signed by the machine's SSH signing key, and the vault's recovery key as a device too. A new device reads nothing until a device that is already trusted vouches for it with `ag devices trust`, after comparing the fingerprint that `ag devices` shows on both machines, and someone runs `ag secrets rotate`. The server never decides whom to trust: each machine checks the signatures itself, starting from its own key and the signers it approved before.
- **Who reads.** A project's secrets are encrypted to the trusted devices of the people who may write in that project, and to the recovery key. A person's global secrets are encrypted to that person's devices and the recovery key; `ag secrets allow` still says which projects use them.
- **Guarded layers.** For a layer that the project's rules guard, an agent's read waits for a person's yes, as before. The server checks the yes and spends it when it hands out the ciphertext.
- **The read log.** The server logs every read of ciphertext: who, on which machine, which names and versions, and when. `GET /api/v1/{scope}/secrets-reads` returns it. It never holds a value.
- **Offline.** Each read keeps the ciphertext on the machine in `~/.ag/vault-cache`. When the server cannot be reached, `ag secrets run` uses that copy for a layer that is not guarded, and says how old it is. A guarded layer is refused while the server is down, for agents and people alike.
- **Rollback.** A machine remembers the newest revision of each scope that it read, and refuses a server answer older than that.

The console has two pages for this. **Secrets** lists, for your own global secrets and each project you write in, every name by layer with its state, the number of versions and the device that wrote the newest, the versions a rotation still has to seal again, and the latest reads with their machine and the yes they used. **Admin** lists the people of the server, your own tokens, who reaches the projects you read, every device with its fingerprint and who vouched for it, and the latest writes. Neither shows a value, and neither changes anything.

`ag migrate --vault` keeps the git vault as it was, as a backup, and can be run again: versions that another machine already copied are skipped. In a later release the store's `~/.a3t` and `./a3t` names become `~/.ag/store` and `.ag`, with `ag migrate` and one release in which the old names still work.
