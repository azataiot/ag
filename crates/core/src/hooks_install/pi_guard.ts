// ag guard for pi. # ag-guard-pi
// `ag hooks install pi` writes this file whole and replaces it on the next
// install, so edits here do not last.
//
// Each tool call goes to `ag guard` before it runs, and a call the guard
// refuses does not run: the model gets the guard's reason. When `ag guard`
// cannot run or answers in a way this file does not know, the call is
// refused too.
import { spawn } from "node:child_process";

const BROKEN = "ag guard could not run, so this tool call was refused. Check that `ag` is on PATH";
const REFUSED = "ag guard refused this tool call";

function guard(event, ctx) {
  return new Promise((resolve) => {
    let session = "pi";
    try {
      session = ctx.sessionManager.getSessionId() || session;
    } catch {}
    let child;
    try {
      child = spawn("ag", ["guard"], {
        cwd: ctx.cwd,
        env: { ...process.env, PI_SESSION_ID: session },
        stdio: ["pipe", "pipe", "pipe"],
      });
    } catch {
      resolve(BROKEN);
      return;
    }
    let out = "";
    let err = "";
    let done = false;
    const finish = (why) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      resolve(why);
    };
    const timer = setTimeout(() => {
      child.kill();
      finish(BROKEN);
    }, 10000);
    child.stdout.on("data", (d) => (out += d));
    child.stderr.on("data", (d) => (err += d));
    child.on("error", () => finish(BROKEN));
    child.on("close", (code) => {
      if (code === 0) {
        for (const line of out.split("\n")) {
          try {
            const answer = JSON.parse(line);
            if (answer && answer.decision === "deny") return finish(answer.reason || REFUSED);
          } catch {}
        }
        return finish(null);
      }
      if (code === 2) return finish(err.trim() || REFUSED);
      finish(BROKEN);
    });
    child.stdin.on("error", () => {});
    // The event as pi gives it: `ag guard` reads `toolName` and `input`.
    child.stdin.end(
      JSON.stringify({
        type: "tool_call",
        toolCallId: event.toolCallId,
        toolName: event.toolName,
        input: event.input,
        cwd: ctx.cwd,
      }),
    );
  });
}

export default function (pi) {
  pi.on("tool_call", async (event, ctx) => {
    const why = await guard(event, ctx);
    if (why) return { block: true, reason: why };
  });
}
