// ag mail for pi. # ag-mail-pi
//
// `ag mail hooks pi` writes this file and `ag mail hooks pi --remove` takes
// it out; ag rewrites it whole, so keep your own changes in another file.
// It runs the same `ag mail hook` and `ag note hook` commands as the Claude
// Code hooks: new mail and the logs of the rooms it leads reach the session
// when it starts and after compaction, mail when the agent ends a turn, the
// notes a prompt references as [[name]] with that prompt, and the server
// hears when the agent works, when it waits on its person and when the
// session ends.
import { spawn } from "node:child_process";

// A hook waits on the server at most this long, so a dead network never
// holds a session.
const TIMEOUT_MS = 15_000;

// Runs `ag <kind> hook <event>` and gives its output, or "" on any problem:
// a hook never fails the session. pi sets PI_SESSION_ID only in the shell
// of its bash tool, so the extension sets it for ag to know the session.
function run(kind: string, event: string, ctx: any, input: object): Promise<string> {
  return new Promise((resolve) => {
    const env: Record<string, string | undefined> = { ...process.env };
    const session = ctx?.sessionManager?.getSessionId?.();
    if (session) env.PI_SESSION_ID = session;
    let out = "";
    let child: any;
    try {
      child = spawn("ag", [kind, "hook", event], {
        cwd: ctx.cwd,
        env,
        stdio: ["pipe", "pipe", "ignore"],
      });
    } catch {
      resolve("");
      return;
    }
    const timer = setTimeout(() => child.kill(), TIMEOUT_MS);
    child.stdout.on("data", (chunk: any) => (out += chunk));
    child.on("error", () => {
      clearTimeout(timer);
      resolve("");
    });
    child.on("close", () => {
      clearTimeout(timer);
      resolve(out);
    });
    child.stdin.on("error", () => {});
    child.stdin.end(JSON.stringify({ cwd: ctx.cwd, ...input }));
  });
}

function hook(event: string, ctx: any, input: object = {}): Promise<string> {
  return run("mail", event, ctx, input);
}

// The mail text in a hook's output: the reason of a stop, or the context
// of a session start.
function mail(out: string): string | undefined {
  for (const line of out.split("\n")) {
    try {
      const value = JSON.parse(line);
      const text = value?.reason ?? value?.hookSpecificOutput?.additionalContext;
      if (typeof text === "string" && text) return text;
    } catch {}
  }
  return undefined;
}

export default function (pi: any) {
  // What the server is told of the prompts to the person, one after another,
  // so that a late "asks" never lands after the answer.
  let told: Promise<unknown> = Promise.resolve();
  let asking = false;
  let ended = false;

  pi.on("session_start", async (event: any, ctx: any) => {
    const text = mail(await hook("session-start", ctx, { source: event?.reason ?? "startup" }));
    if (text) {
      pi.sendMessage({ customType: "ag-mail", content: text, display: true }, { deliverAs: "nextTurn" });
    }
  });

  // After compaction the session reads the logs of the rooms it leads
  // again, as Claude Code and Codex do through their session start hook.
  pi.on("session_compact", async (_event: any, ctx: any) => {
    const text = mail(await hook("session-start", ctx, { source: "compact" }));
    if (text) {
      pi.sendMessage({ customType: "ag-mail", content: text, display: true }, { deliverAs: "nextTurn" });
    }
  });

  pi.on("before_agent_start", async (event: any, ctx: any) => {
    // Only tells the server that the agent works, so the prompt does not wait.
    void hook("prompt", ctx);
    // The notes the prompt references come with it, and the prompt stays
    // as typed.
    const prompt = event?.prompt;
    if (typeof prompt !== "string" || !prompt.includes("[[")) return;
    const text = mail(await run("note", "prompt", ctx, { prompt }));
    if (text) {
      return { message: { customType: "ag-note", content: text, display: true } };
    }
  });

  // New mail for the agent keeps it going, as a Claude Code stop hook does.
  pi.on("agent_end", async (_event: any, ctx: any) => {
    await told;
    const text = mail(await hook("stop", ctx));
    if (text) {
      pi.sendMessage(
        { customType: "ag-mail", content: text, display: true },
        { deliverAs: "followUp", triggerTurn: true },
      );
    }
  });

  // An extension asks the person something while the agent runs. A dialog
  // that the person opened with no agent at work blocks nothing. The title
  // can hold a secret, so it stays here.
  pi.on("ui_prompt_start", (_event: any, ctx: any) => {
    if (ctx.isIdle()) return;
    asking = true;
    told = told.then(() => hook("notify", ctx, { notification_type: "ui_prompt" })).catch(() => {});
  });

  pi.on("ui_prompt_end", (_event: any, ctx: any) => {
    if (!asking) return;
    asking = false;
    told = told.then(() => (ended ? "" : hook("prompt", ctx))).catch(() => {});
  });

  // A reload keeps the session; a quit, a new session or a switch ends it.
  pi.on("session_shutdown", async (event: any, ctx: any) => {
    if (event?.reason === "reload") return;
    ended = true;
    await told;
    await hook("end", ctx);
  });
}
