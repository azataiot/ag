# Changelog

## Unreleased

* **Breaking:** the a3t names on disk and in the environment become ag names: the variables `A3T_*` become `AG_*` (such as `AG_HOME`, `AG_AGENT`, `AG_CONFIG_DIR`, `AG_WT_*`, `AG_RELEASE_REPO`), this machine's cache `~/.a3t` becomes `~/.ag/store`, a repo's link `./a3t` becomes `./.ag`, the hook markers become `# ag-hook-start`, `# ag-hook-stop` and `# ag-guard`, the macOS keychain items become `ag machine key` and `ag recovery key`, and messages start with `ag:`. For one release the former names still work: an `A3T_*` variable is read when its `AG_*` name is unset, with one note on stderr, `~/.a3t` is used while `~/.ag/store` is missing, `ag init` and the session-start hook replace an `./a3t` link, `ag hooks install` replaces the old hooks in place, and an old keychain item is read and copied to the new name. `ag migrate --yes` moves `~/.a3t` to `~/.ag/store` (and refuses when both exist), renames the repo's `./a3t` link to `./.ag` and points memory links that led into `~/.a3t` to the new place. `az.toml` is no longer read: a folder with only an `az.toml` gives an error that says to rename it to `ag.toml`, and `ag migrate --keep` is gone. `A3T_MACHINE` and `A3T_SERVE_TOKEN` are no longer read. Old stores stay readable with `--legacy` and `ag server import --from ~/.a3t`.
* **Breaking:** ag keeps shared data only on an ag server. `ag setup`, `ag sync` and the git store mode are gone: both commands exit with status 2 and say what to run instead (`ag remote set <url>` or `ag server init`, and `ag server import` for an old store). With no server, the commands for shared data say so and exit non-zero, and the session hooks do nothing. The legacy reader (`--legacy`), `ag server import` and `ag migrate --vault` stay.
* `az serve --token` (or `A3T_SERVE_TOKEN`) requires an access token on every request, as a bearer header or a cookie from a login link. Off by default.
* Sync keeps the lines of both machines when they add to the same agent memory file, instead of stopping on a conflict. The same holds for the lines that different versions of az add to the store's `.gitignore`.
* A conflict in the store no longer stops the vault from syncing.
* The session hooks sync only the session's own project. The edits of other projects stay on the machine until their own session or a plain `az sync`.
* `az sync --here` syncs only the project of the current folder, and `az sync --plan` lists the changed files of each project without syncing.
* A conflict in another project's files no longer stops the sync of this project. The two edits are merged in the file, and a file left with conflict markers is held back until the markers are gone. A full `az sync` syncs every other project around the conflict.
* `az secrets set`, `delete`, `use` and `import` send the changed secret to the vault remote at once, and leave other vault changes for the next sync. When the send fails, the secret stays on this machine and the next `az sync` sends it.
* Reviewers can write their own answer to a document question and edit it after saving.
* A mail room's lead manages its crew's tasks for their whole life: it claims or takes over, releases, hands off and finishes them, with `ag tasks`, `ag mail done`, MCP and the API, even after the crew's sessions have stopped. A task is the crew's when it was handed out in a room the agent leads, or its holder sits in that room. A task a person claimed stays theirs. Each step records the lead and "as lead of <room>", and a refusal names who may act. MCP gains `reopen_task`.
* Setting a doc's status to a state of its work, such as `implementing` from a project's own chain of states, is refused with the `work` value to set instead, from `ag docs status`, the `set_doc_status` tool and the API as well as from a write. The skill and the docs map a chain's states onto `status` and `work`: an approved doc being built stays `approved` with `work: in_progress`.
* An agent's session can no longer set an approved doc back to `draft`, `in_discussion` or `awaiting_approval`, or drop its status line, through `ag docs status`, the `set_doc_status` tool, the state call or a doc write. The refusal says to keep `approved` and set `work`. `declined` and `superseded` stay open, and the person reopens a doc with their own token.
* An approved doc's page has a Reopen button for its owner. It moves the doc back to `in_discussion` and sends the agents a round that takes the approval back, so no agent can set the doc `approved` again: only a new Approve does. `ag docs status <doc> in_discussion` run with the owner's own token does the same.

## [0.34.1](https://github.com/azataiot/ag/compare/v0.34.0...v0.34.1) (2026-12-27)


### Bug Fixes

* **review:** close only the round that the agent read ([#250](https://github.com/azataiot/ag/issues/250)) ([974813d](https://github.com/azataiot/ag/commit/974813d86132f86f7b69e4320090f5dae5e75eb6))

## [0.34.0](https://github.com/azataiot/ag/compare/v0.33.4...v0.34.0) (2026-12-27)


### Features

* ask for approval of a doc or one of its files ([#247](https://github.com/azataiot/ag/issues/247)) ([0ef7cc6](https://github.com/azataiot/ag/commit/0ef7cc661b94663f91b8beeea98110b37ab0a806))

## [0.33.4](https://github.com/azataiot/ag/compare/v0.33.3...v0.33.4) (2026-12-27)


### Bug Fixes

* **guard:** ask for a missing folder one time per check ([#244](https://github.com/azataiot/ag/issues/244)) ([07fa79b](https://github.com/azataiot/ag/commit/07fa79ba35364c5457e4c1bb524892adcaf981e8))
* **guard:** refuse paths into /.vol, /.nofollow and /.resolve ([#248](https://github.com/azataiot/ag/issues/248)) ([38eec0e](https://github.com/azataiot/ag/commit/38eec0eedbb28cf76658927857c4690b654370c2))

## [0.33.3](https://github.com/azataiot/ag/compare/v0.33.2...v0.33.3) (2026-12-27)


### Bug Fixes

* **web:** send answers to agents and keep the approval ([#243](https://github.com/azataiot/ag/issues/243)) ([bc089b5](https://github.com/azataiot/ag/commit/bc089b533a725686bb7e26322e0927f67668dc67))

## [0.33.2](https://github.com/azataiot/ag/compare/v0.33.1...v0.33.2) (2026-12-27)


### Bug Fixes

* **web:** open a doc page without a walk of the history ([#241](https://github.com/azataiot/ag/issues/241)) ([ce4bf46](https://github.com/azataiot/ag/commit/ce4bf461ff739b39d206c27d519c1dc484f1ea8d))

## [0.33.1](https://github.com/azataiot/ag/compare/v0.33.0...v0.33.1) (2026-12-24)


### Bug Fixes

* **tags:** keep the unlisted tags an item already carries ([#239](https://github.com/azataiot/ag/issues/239)) ([9689586](https://github.com/azataiot/ag/commit/9689586f378831e1a95d511189366cf473f7f038))

## [0.33.0](https://github.com/azataiot/ag/compare/v0.32.0...v0.33.0) (2026-12-24)


### Features

* **docs:** give a doc's type a fixed set and retire disposition ([#236](https://github.com/azataiot/ag/issues/236)) ([5efc021](https://github.com/azataiot/ag/commit/5efc021d3a044f1837e8bfed5b730ea9e66ead52))

## [0.32.0](https://github.com/azataiot/ag/compare/v0.31.0...v0.32.0) (2026-12-23)


### Features

* **doctor:** fail when a Mac still has its key in a file ([#227](https://github.com/azataiot/ag/issues/227)) ([163d654](https://github.com/azataiot/ag/commit/163d65452bbaf350606943d1f2a119d2777dda19))
* **mail:** end a block when the person has answered ([#228](https://github.com/azataiot/ag/issues/228)) ([bfe23a4](https://github.com/azataiot/ag/commit/bfe23a43ee6d07501274bccc8301ebe7a0058239))
* **server:** import the git history into SQLite ([#230](https://github.com/azataiot/ag/issues/230)) ([4f87139](https://github.com/azataiot/ag/commit/4f8713919a85734faa10912af7648ecadcdd5710))
* **web:** show the Inbox and Approvals beside the open request ([#233](https://github.com/azataiot/ag/issues/233)) ([48f7a56](https://github.com/azataiot/ag/commit/48f7a567e2f8f24f54605bd5cf3e1db8ef96f2e4))


### Bug Fixes

* **guard:** read the text of a message as prose ([#234](https://github.com/azataiot/ag/issues/234)) ([423ccf1](https://github.com/azataiot/ag/commit/423ccf1f149b81834bff3d59a92929dd5f9d0d87))


### Performance Improvements

* **server:** keep less memory after many requests ([#232](https://github.com/azataiot/ag/issues/232)) ([bc60ff7](https://github.com/azataiot/ag/commit/bc60ff7e2d12a76baf2cfc4d5666a9cb49150464))

## [0.31.0](https://github.com/azataiot/ag/compare/v0.30.0...v0.31.0) (2026-12-23)


### Features

* **web:** add approvals to the main menu and use Flexoki colors ([#225](https://github.com/azataiot/ag/issues/225)) ([a96b6f0](https://github.com/azataiot/ag/commit/a96b6f0ed091c3378c62f3bd452d9c569b418826))

## [0.30.0](https://github.com/azataiot/ag/compare/v0.29.0...v0.30.0) (2026-12-23)


### Features

* **macos:** sign the build in just install ([#216](https://github.com/azataiot/ag/issues/216)) ([397e755](https://github.com/azataiot/ag/commit/397e75501af334dc25ec72e525a2c8a465909030))
* **release:** sign and notarize the macOS build ([#222](https://github.com/azataiot/ag/issues/222)) ([1bec200](https://github.com/azataiot/ag/commit/1bec200b8f5bc64f76de04f80f5ac18be36ff7d9))
* **web:** show blocked agents first on one Work page ([#218](https://github.com/azataiot/ag/issues/218)) ([4344dcf](https://github.com/azataiot/ag/commit/4344dcf341d62216884f48e0a4c09c18185121f9))


### Bug Fixes

* **guard:** say which rule refused a call, and where ([#223](https://github.com/azataiot/ag/issues/223)) ([20c9613](https://github.com/azataiot/ag/commit/20c9613382b8d92355ca9980e144338d1ed26d17))
* **memory:** keep agent memory in sync after a project rename ([#221](https://github.com/azataiot/ag/issues/221)) ([a0131f8](https://github.com/azataiot/ag/commit/a0131f8aeaad07a0c1aa4a2f92e405947230b496))
* **rules:** never lose a rules file to two installs ([#220](https://github.com/azataiot/ag/issues/220)) ([5275892](https://github.com/azataiot/ag/commit/52758921eb9ca2e8afc138b38175295f56348d4d))
* **skills:** keep local skills when a server read fails ([#217](https://github.com/azataiot/ag/issues/217)) ([56877b9](https://github.com/azataiot/ag/commit/56877b9f6d69602c6dfb8280b9c0df4454afa10c))

## [0.29.0](https://github.com/azataiot/ag/compare/v0.28.0...v0.29.0) (2026-12-22)


### Features

* **web:** give the web view one sidebar and one light look ([#214](https://github.com/azataiot/ag/issues/214)) ([9fd6912](https://github.com/azataiot/ag/commit/9fd6912d946437b5ad83990bbaad00b2cb9c69c1))

## [0.28.0](https://github.com/azataiot/ag/compare/v0.27.0...v0.28.0) (2026-12-22)


### Features

* **web:** list all that waits on you in one inbox ([#211](https://github.com/azataiot/ag/issues/211)) ([9e38b49](https://github.com/azataiot/ag/commit/9e38b49904165fc049c58c21b7a851a4a8b4d1dd))

## [0.27.0](https://github.com/azataiot/ag/compare/v0.26.1...v0.27.0) (2026-12-22)


### Features

* **server:** rename a project on the server ([#203](https://github.com/azataiot/ag/issues/203)) ([344d0eb](https://github.com/azataiot/ag/commit/344d0eb9e657d75ffb0506404f673e52a2d8fdc3))

## [0.26.1](https://github.com/azataiot/ag/compare/v0.26.0...v0.26.1) (2026-12-22)


### Bug Fixes

* **mail:** always print the mail that a wait found ([#206](https://github.com/azataiot/ag/issues/206)) ([5f7f098](https://github.com/azataiot/ag/commit/5f7f098c45ea41b590b0d0f6c1e23002b4dff48b))
* **mail:** answer a wake with the name whose route it set ([#207](https://github.com/azataiot/ag/issues/207)) ([593d146](https://github.com/azataiot/ag/commit/593d146d370fe26c00a86ccf742a5573e5117700))
* **memory:** sync the two large per-machine files ([#209](https://github.com/azataiot/ag/issues/209)) ([9b03774](https://github.com/azataiot/ag/commit/9b03774b3e53c5bd65b95f56fbf01c795757954c))

## [0.26.0](https://github.com/azataiot/ag/compare/v0.25.0...v0.26.0) (2026-12-22)


### Features

* **memory:** merge both changes and delete files on the server ([#202](https://github.com/azataiot/ag/issues/202)) ([7952cb1](https://github.com/azataiot/ag/commit/7952cb173f5142c0ea14a26d726e666e5212e687))

## [0.25.0](https://github.com/azataiot/ag/compare/v0.24.1...v0.25.0) (2026-12-20)


### Features

* **docs:** let an agent attach the files its doc links ([#199](https://github.com/azataiot/ag/issues/199)) ([612b723](https://github.com/azataiot/ag/commit/612b723fb76ac5d83a6b8c6ba725ed6c53c77895))


### Bug Fixes

* **cli:** let long waits sit out a 502 from a proxy ([#200](https://github.com/azataiot/ag/issues/200)) ([24c66a4](https://github.com/azataiot/ag/commit/24c66a4e99c75966c1a1cad41dadcaf99352f5d4))
* **hub:** let a skill over 2 MB go in one push ([#197](https://github.com/azataiot/ag/issues/197)) ([2ca1bb8](https://github.com/azataiot/ag/commit/2ca1bb8801630f5b0a04ae7ca23a380373a5e9dd))
* **mail:** let an agent's next session take back a stale session's name ([#201](https://github.com/azataiot/ag/issues/201)) ([17844bc](https://github.com/azataiot/ag/commit/17844bc085a6a394e53fa42a12cf1eb26bdbb7f3))
* **serve:** show the images of sandboxed pages and doc HTML files ([#194](https://github.com/azataiot/ag/issues/194)) ([d07c874](https://github.com/azataiot/ag/commit/d07c874b017088e64b392579f3ae1e3bf00e093d))
* **skills:** replace skill links left pointing into ~/.a3t ([#198](https://github.com/azataiot/ag/issues/198)) ([b924862](https://github.com/azataiot/ag/commit/b924862f6b501150a943c67b4d4cd371014bf4a2))
* **web:** keep the doc header's sent status and Reopen in one row ([#195](https://github.com/azataiot/ag/issues/195)) ([676a33f](https://github.com/azataiot/ag/commit/676a33fc4ab41141a9e6609996e0aab39be45d97))

## [0.24.1](https://github.com/azataiot/ag/compare/v0.24.0...v0.24.1) (2026-12-18)


### Bug Fixes

* **secrets:** let a rotation pass the 2 MB body limit and show a server's 413 ([#193](https://github.com/azataiot/ag/issues/193)) ([e8baf1d](https://github.com/azataiot/ag/commit/e8baf1d85114847f61a1819a739966ffe18166e0))
* **server:** retry the server lock briefly before calling it held ([#191](https://github.com/azataiot/ag/issues/191)) ([b38da7c](https://github.com/azataiot/ag/commit/b38da7cdab30fe6719f149c9b1f6a72d84a4f370))

## [0.24.0](https://github.com/azataiot/ag/compare/v0.23.0...v0.24.0) (2026-12-18)


### Features

* **docs:** let the owner reopen an approved doc ([#190](https://github.com/azataiot/ag/issues/190)) ([d2a77b5](https://github.com/azataiot/ag/commit/d2a77b57911b8096fdfe0ebf55b0806281af15c7)), closes [#148](https://github.com/azataiot/ag/issues/148)


### Bug Fixes

* **docs:** refuse moving an approved doc back to draft ([#188](https://github.com/azataiot/ag/issues/188)) ([86221f4](https://github.com/azataiot/ag/commit/86221f45ad8c51f8fec1b1cf61d4f785171b43ef)), closes [#148](https://github.com/azataiot/ag/issues/148)

## [0.23.0](https://github.com/azataiot/ag/compare/v0.22.0...v0.23.0) (2026-12-17)


### Features

* agents propose note changes for their person to accept ([#183](https://github.com/azataiot/ag/issues/183)) ([8abc8e4](https://github.com/azataiot/ag/commit/8abc8e4967bea8c52b10bf29f09c0e1621453ed3))
* doc comments and replies carry a copy of the notes they reference ([#187](https://github.com/azataiot/ag/issues/187)) ([54d74e3](https://github.com/azataiot/ag/commit/54d74e387bf007a449813aa98a446947ce5fc631))
* notes in mail: [[ suggestions and the sender's note copy ([#186](https://github.com/azataiot/ag/issues/186)) ([b585006](https://github.com/azataiot/ag/commit/b585006c8479f22958acdb47a1b7573dc5f55204))
* the Notes pages, quick capture and the palette's Notes chip ([#184](https://github.com/azataiot/ag/issues/184)) ([3edd87f](https://github.com/azataiot/ag/commit/3edd87f78695f6094f489f1ef8420b3e1c44869c))

## [0.22.0](https://github.com/azataiot/ag/compare/v0.21.0...v0.22.0) (2026-12-17)


### Features

* note references, the prompt hook and read_note ([#177](https://github.com/azataiot/ag/issues/177)) ([fe6cf86](https://github.com/azataiot/ag/commit/fe6cf86d664d229e5c003bd0556a82d66b8e8640))
* note tags follow the tag list ([#180](https://github.com/azataiot/ag/issues/180)) ([0e74db9](https://github.com/azataiot/ag/commit/0e74db9b10454c7846ff0351d00dfd765083aa58))
* notes, a person's own markdown on the ag server ([#175](https://github.com/azataiot/ag/issues/175)) ([de6d0ba](https://github.com/azataiot/ag/commit/de6d0ba5647b2f06ac14901cb8660c340e357bd7))
* search by tag, with counts and palette suggestions ([#179](https://github.com/azataiot/ag/issues/179)) ([e3e48c7](https://github.com/azataiot/ag/commit/e3e48c7194ce18ca782b987e94eadd4d6635b5d8))
* tag chips, the Tags page and tag cards in approvals ([#181](https://github.com/azataiot/ag/issues/181)) ([73ecd0c](https://github.com/azataiot/ag/commit/73ecd0cea295b3e0deb18a2f02e40eddad14ac7a))
* tag proposals in the approvals queue ([#178](https://github.com/azataiot/ag/issues/178)) ([99644c6](https://github.com/azataiot/ag/commit/99644c6f7e2fd620972d5a8bd1664135a14869f9))
* tags on docs and tasks, kept by people ([#174](https://github.com/azataiot/ag/issues/174)) ([4d71884](https://github.com/azataiot/ag/commit/4d718841e3c096d8ffa2c69a2ea25a2461adb4ad))
* tags on sheets and pages, and tag filters on list_docs and list_tasks ([#182](https://github.com/azataiot/ag/issues/182)) ([2e92928](https://github.com/azataiot/ag/commit/2e92928067fa4016edf7bc70d57b66df0445193f))

## [0.21.0](https://github.com/azataiot/ag/compare/v0.20.0...v0.21.0) (2026-12-17)


### ⚠ BREAKING CHANGES

* rename the a3t names to ag, with one release of fallback ([#172](https://github.com/azataiot/ag/issues/172))
* remove ag sync, ag setup and the store mode ([#171](https://github.com/azataiot/ag/issues/171))
* secrets and machine keys live on the ag server only ([#170](https://github.com/azataiot/ag/issues/170))
* the web view is the ag server's only; remove store-mode ag serve ([#169](https://github.com/azataiot/ag/issues/169))

### Features

* ag init and the hooks without a store; agent memory through the server ([#167](https://github.com/azataiot/ag/issues/167)) ([d365209](https://github.com/azataiot/ag/commit/d365209e89d57828464977577cfbc6bc05ff86e7))
* global-secret allow lists and hub settings on the ag server ([#166](https://github.com/azataiot/ag/issues/166)) ([121da32](https://github.com/azataiot/ag/commit/121da32dde8172ffba9531e5eab2383764653cf2))
* remove ag sync, ag setup and the store mode ([#171](https://github.com/azataiot/ag/issues/171)) ([d2f6e8f](https://github.com/azataiot/ag/commit/d2f6e8f0f11fa4fa73c0daeb4d6cb4ab48d8dff6))
* rename the a3t names to ag, with one release of fallback ([#172](https://github.com/azataiot/ag/issues/172)) ([87cfd10](https://github.com/azataiot/ag/commit/87cfd1055cde47150563798c7a48a89f3416e228))
* secrets and machine keys live on the ag server only ([#170](https://github.com/azataiot/ag/issues/170)) ([95ea9dc](https://github.com/azataiot/ag/commit/95ea9dcfda83be26a40b2a9297a29021509eb8ef))
* sheets, pages, dataset pointers and the brief on the ag server ([#165](https://github.com/azataiot/ag/issues/165)) ([554643f](https://github.com/azataiot/ag/commit/554643fc2ce27a6d3a970521ca737fdd9f3adef8))
* the web view is the ag server's only; remove store-mode ag serve ([#169](https://github.com/azataiot/ag/issues/169)) ([bfbd753](https://github.com/azataiot/ag/commit/bfbd75376207193bad568ee8ae67538bebf47e15))


### Bug Fixes

* **mail:** keep an open mail's header and Close in sight ([#156](https://github.com/azataiot/ag/issues/156)) ([3b68ab3](https://github.com/azataiot/ag/commit/3b68ab39d74838b306af3d9fc0c9957ee82ed6d7))

## [0.20.0](https://github.com/azataiot/ag/compare/v0.19.0...v0.20.0) (2026-12-15)


### Features

* **mail:** add a Log tab to each room's web page ([#153](https://github.com/azataiot/ag/issues/153)) ([dd7a7cb](https://github.com/azataiot/ag/commit/dd7a7cbf0b67a78b321f3ef1ff1a909025e50308))
* **mail:** an agent asks its person on the web to open a room ([#137](https://github.com/azataiot/ag/issues/137)) ([829a53f](https://github.com/azataiot/ag/commit/829a53f4f15a0fe68e452c72a95266660e5cebcb))
* **mail:** filter, order and group the mail list ([#150](https://github.com/azataiot/ag/issues/150)) ([6a66d33](https://github.com/azataiot/ag/commit/6a66d33f95171a9d38386a1373dce1de45c6d20d))
* **mail:** give each room a captain's log with entries, API and CLI ([#151](https://github.com/azataiot/ag/issues/151)) ([454f436](https://github.com/azataiot/ag/commit/454f4367805cff287384af8b4fc9b94ca1fe89ad))
* **mail:** load a room's captain's log into its lead on start and compaction ([#152](https://github.com/azataiot/ag/issues/152)) ([233adb3](https://github.com/azataiot/ag/commit/233adb311d515877e7bf8c1bd6d82f20432f5ba5))
* **mail:** log lead changes and a person's answers in the room's log ([#154](https://github.com/azataiot/ag/issues/154)) ([35f2077](https://github.com/azataiot/ag/commit/35f2077c8a37802fccfe351a86d711e9d8fce78c))
* **mail:** mark which mails ask you questions and number every mail ([#149](https://github.com/azataiot/ag/issues/149)) ([fdf63e2](https://github.com/azataiot/ag/commit/fdf63e2a06ef8cc171ccf686d1b4bd02d9165837))
* **mail:** notify a person of mail to them and approvals that wait on them ([#144](https://github.com/azataiot/ag/issues/144)) ([f0cd376](https://github.com/azataiot/ag/commit/f0cd376f00288afd21ac3560be17c6ba26d52f19))
* **mail:** one inbox for every project, with the conversation beside the list ([#146](https://github.com/azataiot/ag/issues/146)) ([b1e3664](https://github.com/azataiot/ag/commit/b1e3664256f4890b1d5fbd064a50f45017c7f416))
* **mail:** open a room as a room-scoped lead, and keep rooms across a rename ([#141](https://github.com/azataiot/ag/issues/141)) ([61156d7](https://github.com/azataiot/ag/commit/61156d75320f128dbc79099ba350cdb32365e56b))
* **remote:** let a sandboxed agent reach the server from its environment ([#142](https://github.com/azataiot/ag/issues/142)) ([62f4f82](https://github.com/azataiot/ag/commit/62f4f821a1f07a1887eab4f60f36730d268a415f))
* **skills:** one Skills page that lists every skill and opens it beside the list ([#143](https://github.com/azataiot/ag/issues/143)) ([dadc8f6](https://github.com/azataiot/ag/commit/dadc8f6e8f2b8c3c5377806e0ba050b47ec08b2d))
* **tasks:** let a room's lead manage its crew's tasks ([#155](https://github.com/azataiot/ag/issues/155)) ([1ce3766](https://github.com/azataiot/ag/commit/1ce37660fdb3cf35bae691b596b068560c6a1774))
* **web:** web push notifications for mail and approvals ([#145](https://github.com/azataiot/ag/issues/145)) ([6e1919b](https://github.com/azataiot/ag/commit/6e1919b4e1079c18148ee5cd7ffff66389351295))


### Bug Fixes

* **docs:** point a work state written as a status to the work field ([#147](https://github.com/azataiot/ag/issues/147)) ([3363951](https://github.com/azataiot/ag/commit/3363951ee7537a3ec8c4d27060818779daf16fd9))
* **mail:** keep the answers readable in a mail's answer sheet ([#139](https://github.com/azataiot/ag/issues/139)) ([a66a109](https://github.com/azataiot/ag/commit/a66a109212536ec447d259914326e6963f0f04d8))
* **review:** say that review --done with a server writes only the round ([#140](https://github.com/azataiot/ag/issues/140)) ([19fcd52](https://github.com/azataiot/ag/commit/19fcd52cab1699bc55122bac737a8fa81cbed4e7))

## [0.19.0](https://github.com/azataiot/ag/compare/v0.18.0...v0.19.0) (2026-12-14)


### Features

* **agents:** run ag guard on pi tool calls ([#136](https://github.com/azataiot/ag/issues/136)) ([66d5d61](https://github.com/azataiot/ag/commit/66d5d61b5c86aadb267b220da07b897d3d97c95b)), closes [#134](https://github.com/azataiot/ag/issues/134)
* **agents:** support pi as an agent: identity, skills and mail ([#135](https://github.com/azataiot/ag/issues/135)) ([c0c52f5](https://github.com/azataiot/ag/commit/c0c52f527431467d031b68c78992e36956105e3c)), closes [#133](https://github.com/azataiot/ag/issues/133)
* **docs:** fixed sets for a doc's status and its work ([#130](https://github.com/azataiot/ag/issues/130)) ([99cd0ea](https://github.com/azataiot/ag/commit/99cd0ea62dcea88fcda099d2f7459ba4c38e9742))
* **secrets:** expiry dates for secrets on the server ([#132](https://github.com/azataiot/ag/issues/132)) ([1d2dd13](https://github.com/azataiot/ag/commit/1d2dd13d50a9c8180f653e75243d4ac6e01b99b8))
* **server:** feedback from agents on ag itself ([#128](https://github.com/azataiot/ag/issues/128)) ([b56435d](https://github.com/azataiot/ag/commit/b56435d8d7b27ba58b90d21803a38ec5dfcd7e38))
* **web:** a feedback page for what agents report about ag ([#129](https://github.com/azataiot/ag/issues/129)) ([81797fa](https://github.com/azataiot/ag/commit/81797fa30db36d3d592ee5ac2c92ffd12fa18b01))

## [0.18.0](https://github.com/azataiot/ag/compare/v0.17.1...v0.18.0) (2026-12-14)


### Features

* **server:** keep secrets on the server as ciphertext, with secrets and admin pages ([#127](https://github.com/azataiot/ag/issues/127)) ([5e02270](https://github.com/azataiot/ag/commit/5e0227018b86aaa7272c3273aae5782a992c0b15))
* **web:** one layout for every page and a calmer comments panel ([#126](https://github.com/azataiot/ag/issues/126)) ([07420c2](https://github.com/azataiot/ag/commit/07420c20bab8b0bb2120d21c503902e09f8f4e4b))


### Bug Fixes

* **doctor:** wait as long for the keychain as other commands ([#124](https://github.com/azataiot/ag/issues/124)) ([18ea1bb](https://github.com/azataiot/ag/commit/18ea1bb27431eef26f03d3ea2336fa58ed311331))


### Performance Improvements

* **install:** reuse the build folder and a faster local profile in just install ([#123](https://github.com/azataiot/ag/issues/123)) ([fa0a4bb](https://github.com/azataiot/ag/commit/fa0a4bb5dc847f8da68914ca59eca8b9c00a9601))

## [0.17.1](https://github.com/azataiot/ag/compare/v0.17.0...v0.17.1) (2026-12-14)


### Bug Fixes

* **doctor:** stop ag doctor from waiting on the keychain without end ([#121](https://github.com/azataiot/ag/issues/121)) ([bfc9f1a](https://github.com/azataiot/ag/commit/bfc9f1a4986185d4b0a0a219eba642906d545595))

## [0.17.0](https://github.com/azataiot/ag/compare/v0.16.0...v0.17.0) (2026-12-13)


### Features

* **rules:** read and write AGENTS.md with ag rules get/put and MCP ([#119](https://github.com/azataiot/ag/issues/119)) ([d2645be](https://github.com/azataiot/ag/commit/d2645be8d110e9226bc1530dc4e395edd3e990c3))

## [0.16.0](https://github.com/azataiot/ag/compare/v0.15.1...v0.16.0) (2026-12-13)


### Features

* **approvals:** let a person allow green merges ([#97](https://github.com/azataiot/ag/issues/97)) ([d90049e](https://github.com/azataiot/ag/commit/d90049e7e32e08f205a67de76b81abe3db43b63d))
* **docs:** check mermaid diagrams with the web view's parser ([#101](https://github.com/azataiot/ag/issues/101)) ([be957e4](https://github.com/azataiot/ag/commit/be957e476583ff4e916ea913ff574b44ce670d1d))
* **docs:** keep a read-only copy of the server's docs and import docs by revision ([#104](https://github.com/azataiot/ag/issues/104)) ([731d435](https://github.com/azataiot/ag/commit/731d4350358e99fb73903e49e982c52130a5a15b))
* **docs:** read old stores' docs with --legacy, apart from the server's ([#106](https://github.com/azataiot/ag/issues/106)) ([dc063e5](https://github.com/azataiot/ag/commit/dc063e5976c087860241c12c7b95e2e2404c9512))
* **hooks:** call ag, and skip git sync when a server is set ([#115](https://github.com/azataiot/ag/issues/115)) ([2e46e33](https://github.com/azataiot/ag/commit/2e46e336fcfadcd3ee4d3da7ad9a83c531cd986d))
* **mail:** forward a message you can read to members who cannot ([#112](https://github.com/azataiot/ag/issues/112)) ([5e4381d](https://github.com/azataiot/ag/commit/5e4381dd8880b1fa73028dea86253a5be3ee8049))
* **mail:** let agents ask questions that a person answers in one submit ([#111](https://github.com/azataiot/ag/issues/111)) ([c0ce201](https://github.com/azataiot/ag/commit/c0ce2015947d59fa89a468ae369c82537bf88f5a))
* **mail:** stop agent reply chains at 30, with a room setting people change ([#99](https://github.com/azataiot/ag/issues/99)) ([267bdfe](https://github.com/azataiot/ag/commit/267bdfe6d3ae45f7210d7eb3b5baa3ce22438f4c))
* **server:** index docs on write and list them from SQLite ([#103](https://github.com/azataiot/ag/issues/103)) ([cd872c3](https://github.com/azataiot/ag/commit/cd872c30d03b8f3e2de1aaa5b64ccd755126244d))
* **sync:** keep doc edits on a machine that uses an ag server ([#105](https://github.com/azataiot/ag/issues/105)) ([9eb7e3b](https://github.com/azataiot/ag/commit/9eb7e3b1a35cf8e96cd7064f9a6104df4a5be93b))
* **web:** a palette that searches mail, tasks and skills, with filters ([#118](https://github.com/azataiot/ag/issues/118)) ([cab4358](https://github.com/azataiot/ag/commit/cab4358bb5a7339affacbba2633f478037528bae))
* **web:** fold the skill file list, preview Markdown and type the name to delete ([#93](https://github.com/azataiot/ag/issues/93)) ([be2cab9](https://github.com/azataiot/ag/commit/be2cab9b4fd3bdf831c202f298964577824b15b6))
* **web:** memory and agents pages ([#116](https://github.com/azataiot/ag/issues/116)) ([3af1c83](https://github.com/azataiot/ag/commit/3af1c83c19e924b2e373aff8d50393c3cd98cdf3))
* **web:** one live event stream per tab, rows patched in place ([#110](https://github.com/azataiot/ag/issues/110)) ([ad8f73e](https://github.com/azataiot/ag/commit/ad8f73edc8c4969d8eacb432ffd1cf423042af36))
* **web:** read mail like a mail client ([#109](https://github.com/azataiot/ag/issues/109)) ([dc66030](https://github.com/azataiot/ag/commit/dc660308236fe9bdcd9e36d4f3d52f9834903192))
* **web:** show old stores in a Legacy section, apart from the server's docs ([#108](https://github.com/azataiot/ag/issues/108)) ([f60222c](https://github.com/azataiot/ag/commit/f60222c9394100a7a0b980b7cb3fd5ef630aa1e7))
* **web:** task and run pages with a live run log ([#114](https://github.com/azataiot/ag/issues/114)) ([9d4de6e](https://github.com/azataiot/ag/commit/9d4de6e44fca1dc07fbbdb467110a83c3242df4c))


### Bug Fixes

* **docs:** hand over the server's doc address and fail loudly on a doc the server lacks ([#94](https://github.com/azataiot/ag/issues/94)) ([8160150](https://github.com/azataiot/ag/commit/816015058e4634f6081c0126329e88b490e5a47e))
* **mail:** let each room have its own agent names ([#107](https://github.com/azataiot/ag/issues/107)) ([f4e7056](https://github.com/azataiot/ag/commit/f4e705634c209f64584a41677e0061e04ffc7e71))
* **review:** bind an approval to the text it was sent on ([#96](https://github.com/azataiot/ag/issues/96)) ([fb58e9e](https://github.com/azataiot/ag/commit/fb58e9e8d1703bbfdc36a71ec3c135c1b02f9193))
* **secrets:** say how to unlock a locked keychain over SSH ([#98](https://github.com/azataiot/ag/issues/98)) ([c47aeb4](https://github.com/azataiot/ag/commit/c47aeb46936429a43a9095bf19ae97c13ea2f4ad))
* **web:** stop listing an approved request under Waiting for a yes ([#100](https://github.com/azataiot/ag/issues/100)) ([9273991](https://github.com/azataiot/ag/commit/92739913095fc5eb4366ab6ae252d015633a6e45))


### Performance Improvements

* **web:** list docs from the server's database, 100 at a time ([#117](https://github.com/azataiot/ag/issues/117)) ([2b41462](https://github.com/azataiot/ag/commit/2b414625cfb62cd9affab91177b5dabc9299bf12))
* **web:** load mermaid and the patch viewer only near the screen; smaller release build ([#113](https://github.com/azataiot/ag/issues/113)) ([5039918](https://github.com/azataiot/ag/commit/5039918c900ea0d6acdc06df6d0c231f69e42b7a))

## [0.15.1](https://github.com/azataiot/ag/compare/v0.15.0...v0.15.1) (2026-12-13)


### Bug Fixes

* link rules from the server's mirror in ag init and rules install ([#91](https://github.com/azataiot/ag/issues/91)) ([177700e](https://github.com/azataiot/ag/commit/177700e5e0951cb735fecd353b24e47714194e13)), closes [#90](https://github.com/azataiot/ag/issues/90)

## [0.15.0](https://github.com/azataiot/ag/compare/v0.14.0...v0.15.0) (2026-12-13)


### Features

* **mail:** ag mail bridge, a Claude Code channel for new mail ([#84](https://github.com/azataiot/ag/issues/84)) ([b42f4e5](https://github.com/azataiot/ag/commit/b42f4e57ee10bd8bef75b3f48b66feaca9ab9fe3))
* **mail:** import a file mailroom, a built-in crew-lead skill, and mail docs ([#89](https://github.com/azataiot/ag/issues/89)) ([56272ae](https://github.com/azataiot/ag/commit/56272ae711f04c38d74fa92b279796fe674d1f5e))
* **mail:** wake agents by runner resume and Rex nudge ([#85](https://github.com/azataiot/ag/issues/85)) ([06b5827](https://github.com/azataiot/ag/commit/06b5827c40b0d2b0c478e14f85aea3094b96207f))
* **web:** a mail page for rooms, channels, direct mail and the roster ([#88](https://github.com/azataiot/ag/issues/88)) ([c711961](https://github.com/azataiot/ag/commit/c7119618aa3d8fa5a6444f4616fb3b012d380c19))
* **web:** change a project's approval rules on the approvals page ([#83](https://github.com/azataiot/ag/issues/83)) ([a2ba755](https://github.com/azataiot/ag/commit/a2ba755a6982349edc2a16352404db22119a8f03))

## [0.14.0](https://github.com/azataiot/ag/compare/v0.13.0...v0.14.0) (2026-12-13)


### Features

* **init:** start a project's skill list and link its skills at init ([#80](https://github.com/azataiot/ag/issues/80)) ([98a8de1](https://github.com/azataiot/ag/commit/98a8de1e6d57091dc1520016100f5abdf90e1b91))
* **mcp:** skill tools over MCP, and a built-in ag skill in every server's hub ([#74](https://github.com/azataiot/ag/issues/74)) ([7887811](https://github.com/azataiot/ag/commit/78878117afda051e39faffa1e9205bbfa3e1bd28))
* **web:** a Skills page and a browser editor for hub and project skills ([#77](https://github.com/azataiot/ag/issues/77)) ([4e4e66d](https://github.com/azataiot/ag/commit/4e4e66d4d5282ccad8cd2bae4b50c08bfcb152d7))


### Bug Fixes

* **approvals:** keep approval rules on the server, out of an agent's reach ([#79](https://github.com/azataiot/ag/issues/79)) ([aaabfef](https://github.com/azataiot/ag/commit/aaabfef9e1678fc1c7781f7e8898710cd64d01f4))

### Preview: the mailroom

The mailroom (milestone 6) is not finished yet, and the next release completes it. These parts ship here as a preview:

* **cli:** add ag mail for rooms, channels and direct mail ([#81](https://github.com/azataiot/ag/issues/81)) ([9792a23](https://github.com/azataiot/ag/commit/9792a23e6990bd9dffb6512079ff4516be312f03))
* **mail:** MCP mail tools, and hooks that hand an agent new mail ([#82](https://github.com/azataiot/ag/issues/82)) ([65d916a](https://github.com/azataiot/ag/commit/65d916af24c377594bbe3f2efb53db865d1f42da))
* **server:** keep rooms, channels and mail on the server ([#75](https://github.com/azataiot/ag/issues/75)) ([ddba3cc](https://github.com/azataiot/ag/commit/ddba3ccbe8e10bd0da8debcc6b1bd90f3c697baf))
* **server:** serve ag mail over the API, with waits and a stream ([#78](https://github.com/azataiot/ag/issues/78)) ([611d997](https://github.com/azataiot/ag/commit/611d99719deb29e331a22d95cef6164b89c6028e))


## [0.13.0](https://github.com/azataiot/ag/compare/v0.12.0...v0.13.0) (2026-12-13)


### Features

* **guard:** hold agents' pushes to protected branches until a person says yes ([#64](https://github.com/azataiot/ag/issues/64)) ([3fe087e](https://github.com/azataiot/ag/commit/3fe087e1233a5dbfe1fb217d302c6fff62773617))
* **secrets:** ask the person's yes before an agent uses guarded secrets ([#66](https://github.com/azataiot/ag/issues/66)) ([ef9ea2e](https://github.com/azataiot/ag/commit/ef9ea2eb03470d07c80055d7a7d66a251a511ce6))
* **secrets:** keep the global-secret allow list in the store ([#68](https://github.com/azataiot/ag/issues/68)) ([e7cb655](https://github.com/azataiot/ag/commit/e7cb6553bf50a5645f1fc95afbe2da93ac20d1cf))
* **serve:** a console shell with a sidebar, dark theme, command palette and shortcuts ([#69](https://github.com/azataiot/ag/issues/69)) ([fcd7875](https://github.com/azataiot/ag/commit/fcd7875326b45df631f8b167292dfaec1ce12995))
* **serve:** answer agents' questions in the web view and ask over MCP ([#63](https://github.com/azataiot/ag/issues/63)) ([d25ba0e](https://github.com/azataiot/ag/commit/d25ba0e9b6742f291e4ffd280094e16de517f26c))
* **serve:** board and approvals as a control center, with keys to answer ([#70](https://github.com/azataiot/ag/issues/70)) ([4e0aba0](https://github.com/azataiot/ag/commit/4e0aba007fb8898f0fb3c2fb033b07b1da0bde12))
* **server:** add approvals that agents ask and people decide ([#62](https://github.com/azataiot/ag/issues/62)) ([01f975e](https://github.com/azataiot/ag/commit/01f975ebbfc95ea5eea7c3bc3b5bdc7d701c4af4))
* **server:** write skills one at a time on the server, with installs and a yes for global changes ([#72](https://github.com/azataiot/ag/issues/72)) ([148ea46](https://github.com/azataiot/ag/commit/148ea46f2b8d0974ebae336246fb997a93437cb2))
* **serve:** sign in to the web view with a token form ([#59](https://github.com/azataiot/ag/issues/59)) ([0fe8182](https://github.com/azataiot/ag/commit/0fe818212fe9ff8a6b43f89eb46e0f1f2f8044f7))
* **skills:** check each skill's frontmatter with ag skills check ([#71](https://github.com/azataiot/ag/issues/71)) ([7d63c0d](https://github.com/azataiot/ag/commit/7d63c0da89ce169ddc0d9dbf3c9649ba4aa20e36))
* **skills:** write hub and project skills from the CLI, and sync only what changed ([#73](https://github.com/azataiot/ag/issues/73)) ([8c7662d](https://github.com/azataiot/ag/commit/8c7662d52a6a59ea0d9965fc19ee43545a152b18))


### Bug Fixes

* **search:** make snippets only for the hits shown ([#61](https://github.com/azataiot/ag/issues/61)) ([890c3f0](https://github.com/azataiot/ag/commit/890c3f00c8011bfa8cf4dd6116cd353c745f205f))

## [0.12.0](https://github.com/azataiot/ag/compare/v0.11.0...v0.12.0) (2026-12-12)


### Features

* **mcp:** start, read and stop runs from agents, and show them on the board ([#56](https://github.com/azataiot/ag/issues/56)) ([07402ed](https://github.com/azataiot/ag/commit/07402eda1ff3c02d25018a156ecf118947d4da3e))
* **runner:** start agents for runs on each machine ([#55](https://github.com/azataiot/ag/issues/55)) ([4e853db](https://github.com/azataiot/ag/commit/4e853dbeecc1a714c209a660da5c48748a4b4d74))
* **server:** add runners and runs ([#54](https://github.com/azataiot/ag/issues/54)) ([7cfdfe0](https://github.com/azataiot/ag/commit/7cfdfe0a6f0b7c481af41714fa96e94fd714f1e2))

## [0.11.0](https://github.com/azataiot/ag/compare/v0.10.0...v0.11.0) (2026-12-12)


### Features

* **server:** add tasks with claim and hand-off ([#52](https://github.com/azataiot/ag/issues/52)) ([0629398](https://github.com/azataiot/ag/commit/0629398f8250335dfed30906bdaf860b10d51f76))
* **server:** check docs, fold and read memory with a server ([#49](https://github.com/azataiot/ag/issues/49)) ([14cfe78](https://github.com/azataiot/ag/commit/14cfe785018ec98ac9c59f1186a8fb7b1c0b8dd2))
* **server:** let each project name who may read or write it ([#46](https://github.com/azataiot/ag/issues/46)) ([6320bb4](https://github.com/azataiot/ag/commit/6320bb47f5d59bb41b1da29bb51cfbe5a3b0b941))
* **server:** report where each agent session works ([#51](https://github.com/azataiot/ag/issues/51)) ([96aa70d](https://github.com/azataiot/ag/commit/96aa70dc14b329a0f1f0ef949906ab77799e8e1c))
* **server:** serve rules and skills to machines that use the server ([#47](https://github.com/azataiot/ag/issues/47)) ([cf27b45](https://github.com/azataiot/ag/commit/cf27b45799a2925def023be0de760d1f6cfe1654))
* **server:** show a board of who works on what ([#53](https://github.com/azataiot/ag/issues/53)) ([6d2d6e3](https://github.com/azataiot/ag/commit/6d2d6e3e1e5e4eb0e2248fb2fb62804db258559c))
* **server:** stream a long MCP tool call's progress ([#50](https://github.com/azataiot/ag/issues/50)) ([23dc738](https://github.com/azataiot/ag/commit/23dc738090d9b9c3391c983eb796059eb551e4ed))

## [0.10.0](https://github.com/azataiot/ag/compare/v0.9.0...v0.10.0) (2026-12-11)


### Features

* **cli:** point ag at an ag server with ag remote ([#43](https://github.com/azataiot/ag/issues/43)) ([b996d78](https://github.com/azataiot/ag/commit/b996d78944bef151f54e7c91ee558f30b0cce586))
* **server:** add the ag server's data folder, people and tokens ([#37](https://github.com/azataiot/ag/issues/37)) ([311ad9f](https://github.com/azataiot/ag/commit/311ad9f60df1ac1d136c3284fa10cc4145104af1))
* **server:** add the JSON API for agent sessions, docs and search ([#41](https://github.com/azataiot/ag/issues/41)) ([2f78f50](https://github.com/azataiot/ag/commit/2f78f505d4756d7ef73f2af043b27be056dd5cbb))
* **server:** import a machine's store into the ag server ([#39](https://github.com/azataiot/ag/issues/39)) ([1b07376](https://github.com/azataiot/ag/commit/1b07376ed5427456a8513fcf4acc81e1e7a8b497))
* **server:** let agents read comments and answer review rounds over the API ([#42](https://github.com/azataiot/ag/issues/42)) ([007c6de](https://github.com/azataiot/ag/commit/007c6debaac14a6e58a54baf0616eb1d0e946815))
* **server:** serve docs, comments, review and memory over MCP ([#44](https://github.com/azataiot/ag/issues/44)) ([3ef974d](https://github.com/azataiot/ag/commit/3ef974d7a6c3c489fb459f46a10e08c7d94a06b6))
* **server:** serve the web view from the ag server with per-person sign-in ([#38](https://github.com/azataiot/ag/issues/38)) ([f89081c](https://github.com/azataiot/ag/commit/f89081c18b47eabd57985fdc98eebf92d4a0b889))

## [0.9.0](https://github.com/azataiot/ag/compare/v0.8.0...v0.9.0) (2026-12-11)


### Features

* **worktree:** add ag worktree and ag shell ([#34](https://github.com/azataiot/ag/issues/34)) ([8af52e8](https://github.com/azataiot/ag/commit/8af52e84d58407e72502b1d240eec5783bd23d01))
* **worktree:** add slim, pin, unpin and warm ([#35](https://github.com/azataiot/ag/issues/35)) ([c9d457a](https://github.com/azataiot/ag/commit/c9d457ab909fee08766ba6fd58f98e45cd2f73f5))

## [0.8.0](https://github.com/azataiot/ag/compare/v0.7.1...v0.8.0) (2026-12-11)


### Features

* **keys:** keep the machine age key in the macOS keychain ([#25](https://github.com/azataiot/ag/issues/25)) ([2fb2419](https://github.com/azataiot/ag/commit/2fb24190934d1c6b53265e5df82e29db25fad5dc))
* rebrand a3t as ag and keep az as the former name ([#32](https://github.com/azataiot/ag/issues/32)) ([b0d55e3](https://github.com/azataiot/ag/commit/b0d55e35058719b53be49a59358861b17c3a8180))
* **release:** add a Linux arm64 build ([#26](https://github.com/azataiot/ag/issues/26)) ([03bca64](https://github.com/azataiot/ag/commit/03bca64127171a850e6d690f71e8cdb50b19eaa8)), closes [#21](https://github.com/azataiot/ag/issues/21)
* **serve:** optional access token for az serve ([#23](https://github.com/azataiot/ag/issues/23)) ([f45491c](https://github.com/azataiot/ag/commit/f45491c2ff7dba158ec63faa7c6f38bbbe248542))
* **update:** download releases over HTTPS without gh ([#24](https://github.com/azataiot/ag/issues/24)) ([e4ca119](https://github.com/azataiot/ag/commit/e4ca1195434775dd6059b4579c0eeb6bc922632a))


### Bug Fixes

* **secrets:** close gaps in the guard's path matching ([#27](https://github.com/azataiot/ag/issues/27)) ([82c05c6](https://github.com/azataiot/ag/commit/82c05c601cde1c987c9e82796fc85f090ec90b77)), closes [#21](https://github.com/azataiot/ag/issues/21)
* **sync:** stop sync conflicts and send changed secrets at once ([#20](https://github.com/azataiot/ag/issues/20)) ([e66ee73](https://github.com/azataiot/ag/commit/e66ee73a5e87d6b0ecf5e15f85d906e03676cdc8))
* **update:** follow up on the review of the HTTPS update ([#31](https://github.com/azataiot/ag/issues/31)) ([c27e6e2](https://github.com/azataiot/ag/commit/c27e6e20e8617f7b61f3804b79de377fa4ad145b))

## [0.7.1](https://github.com/azataiot/a3t/compare/v0.7.0...v0.7.1) (2026-12-08)


### Bug Fixes

* **web:** bundle Noto Arabic fonts and add Uyghur RTL support ([#18](https://github.com/azataiot/a3t/issues/18)) ([051ed08](https://github.com/azataiot/a3t/commit/051ed0895f418ced2dca9e9cb3513255ba3f092b))

## [0.7.0](https://github.com/azataiot/a3t/compare/v0.6.1...v0.7.0) (2026-12-07)


### ⚠ BREAKING CHANGES

* **config:** remove workflow.review from az.toml and use of the review key from az config get.

### Features

* **config:** validate az.toml offline and retire workflow.review ([#16](https://github.com/azataiot/a3t/issues/16)) ([c8426b2](https://github.com/azataiot/a3t/commit/c8426b208948c53271481c99f396f4bbacf5059b))

## [0.6.1](https://github.com/azataiot/a3t/compare/v0.6.0...v0.6.1) (2026-12-07)


### Bug Fixes

* atomic dir swap, vault sync signing, and secrets correctness ([#7](https://github.com/azataiot/a3t/issues/7)) ([9dc2ca5](https://github.com/azataiot/a3t/commit/9dc2ca5c22c7bebe6996a77d9fb0619ce218c446))
* lock comment writes, harden link and cycle guards, and fix docs ([#8](https://github.com/azataiot/a3t/issues/8)) ([e31e87c](https://github.com/azataiot/a3t/commit/e31e87cade15f6ad92612836503d8636663090de))
* **review:** accept custom answers to document questions ([#6](https://github.com/azataiot/a3t/issues/6)) ([79f4514](https://github.com/azataiot/a3t/commit/79f4514bd3662ff31e7f1c92b3daf17c99ffb643))
* **security:** harden secrets runtime, guard, screen, and update source ([#5](https://github.com/azataiot/a3t/issues/5)) ([76d9131](https://github.com/azataiot/a3t/commit/76d9131d5944020025495cf5972433f72f383fde))
* **security:** harden serve headers, rotate rules, and store inputs ([#3](https://github.com/azataiot/a3t/issues/3)) ([683c490](https://github.com/azataiot/a3t/commit/683c4904a129e5e787033c08775885ecacfa8eee))


### Performance Improvements

* **serve:** stream files, narrow link cache lock, and speed up search and history ([#9](https://github.com/azataiot/a3t/issues/9)) ([16c240f](https://github.com/azataiot/a3t/commit/16c240ffa7d7376212663e520640ddcc3d4f7a71))
* **web:** serve hashed static assets and fix viewer fetch and observer bugs ([#10](https://github.com/azataiot/a3t/issues/10)) ([d2f5e86](https://github.com/azataiot/a3t/commit/d2f5e86f350fdb49ba52cb6a5a7329a95e2ac810))

## [0.6.0](https://github.com/azataiot/a3t/compare/v0.5.0...v0.6.0) (2026-12-06)


### Features

* **hooks:** install permission rules with --permissions ([#2](https://github.com/azataiot/a3t/issues/2)) ([be54ca8](https://github.com/azataiot/a3t/commit/be54ca82322122a548f0081f75d984b74f1e9e26))


### Miscellaneous Chores

* publish a3t ([020a3f4](https://github.com/azataiot/a3t/commit/020a3f4e1ad89dc321a40b638a8e71dcd3a90eda))

## Changelog
