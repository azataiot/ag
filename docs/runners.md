# Runners

A runner starts agents for you. It runs on one of your machines, waits for the runs that you or your agents ask for, and starts a harness such as Claude Code or Codex for each one, in a fresh git worktree on a branch of its own. The run has its own agent session on the [ag server](server.md), so everything it writes is recorded as, say, `claude, started by Ana, on dev`, and anyone who reads the project sees it on the board.

Runners need an ag server, and are new in this release: their commands and API may change before 1.0.

## Start a runner

On the machine that will do the work, with `ag remote set` and `ag remote login` done as in [Point a machine at the server](server.md#point-a-machine-at-the-server):

```bash
ag runner start --repo myapp=~/code/myapp
```

The runner takes this machine's `ag remote` name, or the one `--name` gives, and tells the server which projects it can work in and which harnesses it can start. It keeps running and looks for a run every 20 seconds (`--wait`), or at once when one is asked for. Stop it with Ctrl-C.

| Option | What it does |
|---|---|
| `--repo PROJECT=PATH` | A project's repo on this machine. Repeat it for more. A runner works only in the projects it has a repo for |
| `--harness NAME` | A harness it starts, such as `claude` or `codex`. Repeat it for more. By default, those of `claude` and `codex` that are on `PATH` |
| `--slots N` | How many runs at once (default 1, at most 16) |
| `--once` | Do one run, or none if none comes, and stop |
| `--name NAME` | The runner's name on the server |

A runner takes only its own person's runs: Sam's runs never go to Ana's runner. A runner started again with the same name fails the runs it was doing, since nothing is left to finish them. `ag runner list` shows the server's runners, who each belongs to, what it can start and when it was last seen.

### runner.toml

`~/.ag/runner.toml` adds repos and changes the command of a harness:

```toml
[repos]
myapp = "/home/ana/code/myapp"
site = "/home/ana/code/site"

[harness.claude]
command = ["claude", "-p", "{prompt}", "--permission-mode", "acceptEdits", "--mcp-config", "{mcp_config}"]

[harness.aider]
command = ["aider", "--yes", "--message", "{prompt}"]
```

A command's words may hold `{prompt}`, `{run}` (the run's number), `{task}` and `{mcp_config}`. Without a browser pool, `{mcp_config}` and the word before it are left out. The built-in commands are the ones above for `claude`, and `codex exec --full-auto {prompt}` for `codex`. Each lets the agent edit files in its worktree without asking, because no one is there to answer: set your own command for a stricter mode.

A harness may also give `resume`, the command that resumes an agent's closed session when mail wakes it, with `{resume}` and `{prompt}` in its words. See [Mail](mail.md#runner-resume-and-rex).

## Ask for a run

```bash
ag run "Fix the flaky login test"            # in this folder's project, on any of your runners
ag run --task 12 --follow                    # work on task 12, and print the output until the run ends
ag run --agent codex --on dev "Update the changelog"
```

With `--task`, the run's agent claims the task when it starts, and the task's title and text are the prompt unless you give one. A task that is done, or in another project, is refused. Anyone who may write in the project may ask for a run, and the run is always started by a person: a run that an agent asks for is done by its person's runner.

| Command | What it does |
|---|---|
| `ag runs [--state S] [--project P]` | The runs that wait or work, or with `--state` (`queued`, `running`, `done`, `failed`, `stopped` or `all`) those that ended too |
| `ag runs show <n>` | One run: who asked, where it runs, its branch and worktree, and how it ended |
| `ag runs log <n> [--follow]` | A run's output, and with `--follow` the rest as it comes |
| `ag runs stop <n>` | Stop a run: a queued one at once, a running one when its runner hears, within a second or so |

Every reader of a project sees its runs, but only the run's person and their agents read its output. The server keeps the last 256 KiB of each run's output.

In the web view, `/work/runs` lists the runs and the runners, and a run's page, `/p/<project>/runs/<n>`, shows it with its output, which grows while the run goes, and a button to stop it.

## What a run gets

The runner makes a worktree of the project's repo at `~/.ag/runner/worktrees/<project>/run-<n>`, on a new branch `ag/run-<n>` from the repo's current commit, and starts the harness there with:

- `AG_SERVER_URL` and `AG_TOKEN`, the run's own agent session token, so `ag` commands and hooks in the worktree write as the run's agent;
- `AG_RUN`, the run's number, and `AG_TASK`, its task, if it has one;
- `AG_BROWSER_ENDPOINT`, when the server names a browser pool.

The agent variables of the shell that started the runner are not passed on. The session token lasts 24 hours and stops when the run ends.

When the harness exits, the run is `done` with exit code 0, `failed` otherwise (a signal counts as 128 and its number), or `stopped` if someone asked. A task the run still holds goes back to anyone, with a note that says how the run ended. The worktree and the branch stay, so you can look at the work, push it or remove it with `ag worktree`.

## A shared browser pool

Agents that test web pages can share one pool of browsers instead of each starting its own. On the server's host, name the pool's address once:

```bash
ag server browser set wss://browsers.example/chromium
ag server browser show
ag server browser unset
```

The address is a `ws`, `wss`, `http` or `https` URL that speaks the Chrome DevTools Protocol, such as a Browserless or Playwright server. The server keeps no secret: an address with a user name, password, query or fragment is refused. If the pool wants a token, give it to each runner in `AG_BROWSER_TOKEN`, and the runner adds it as `?token=` to the address it hands its runs.

A run of `claude` gets an MCP config that starts [Playwright MCP](https://github.com/microsoft/playwright-mcp) attached to the pool (`npx @playwright/mcp@latest --cdp-endpoint …`), written next to the run with only you allowed to read it, and removed when the run ends. The token is in that process's arguments on the runner's machine. Other harnesses find the address in `AG_BROWSER_ENDPOINT`.

## From an agent

The server's [MCP](server.md#mcp) tools `start_run`, `list_runs`, `read_run` and `stop_run` do what `ag run` and `ag runs` do, so an agent can hand work to another agent on another machine and read how it went. `read_run` takes `from`, the byte to read on from, and gives `next` for the next call.

## The API

The routes are under `/api/v1`, as in [The JSON API](server.md#the-json-api).

| Route | What it does |
|---|---|
| `GET /runners`, `POST /runners` | The runners, and with a person's token, start one: `name`, `harnesses`, `projects`, `slots` |
| `POST /runners/{name}/claim?wait=N` | With the runner's person's token, wait up to N seconds (at most 50) for a run, and take it. 204 when none comes. The answer has the run, its agent session token, when the token ends and the browser pool's address |
| `GET /runs?state=S&project=P`, `POST /runs` | The runs, and ask for one: `project`, `prompt`, `task`, `harness`, `machine` |
| `GET /runs/{n}`, `GET /runs/{n}/log?from=B` | One run, and its output from byte B on |
| `POST /runs/{n}/output` | The runner sends output as the raw body, at most 64 KiB at a time. The answer's `stop` says whether someone asked to stop |
| `POST /runs/{n}/end` | The runner says how it ended: `exit_code`, `branch`, `worktree`, `note` |
| `POST /runs/{n}/stop` | Stop a run |
| `GET /browser` | The browser pool's address, or null |
