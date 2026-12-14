// aq's extension for pi: hands pi's events to `aq hook ... --agent pi`, so
// aq lists the session, holds edits and flagged actions for your answer, and
// shows a card when a turn ends. `aq setup` puts it in
// ~/.pi/agent/extensions/aq.ts. With no aq running, every hook lets pi go on.
import { spawn } from "node:child_process";

// Seconds aq waits for your answer to an edit or a flagged action.
const DEADLINE_SECS = 3570;
// The tools aq can hold. Others never wait on it.
const HELD = new Set(["bash", "edit", "write"]);

type Ctx = {
  cwd: string;
  signal?: AbortSignal;
  sessionManager: { getSessionId(): string; getSessionFile(): string | undefined };
};

function run(args: string[], input: object, signal?: AbortSignal): Promise<string> {
  return new Promise((resolve) => {
    let out = "";
    let child;
    try {
      child = spawn("aq", ["hook", ...args, "--agent", "pi"], {
        stdio: ["pipe", "pipe", "ignore"],
        signal,
      });
    } catch {
      return resolve("");
    }
    child.stdout.on("data", (d) => (out += d));
    // aq not installed, or the call aborted: as if there were no hook.
    child.on("error", () => resolve(""));
    child.on("close", () => resolve(out));
    child.stdin.on("error", () => {});
    child.stdin.end(JSON.stringify(input));
  });
}

function fields(ctx: Ctx, more: object = {}) {
  return {
    sessionId: ctx.sessionManager.getSessionId(),
    sessionFile: ctx.sessionManager.getSessionFile() ?? "",
    cwd: ctx.cwd,
    ...more,
  };
}

export default function (pi: any) {
  pi.on("session_start", async (_event: any, ctx: Ctx) => {
    await run(["start"], fields(ctx));
  });
  pi.on("before_agent_start", async (_event: any, ctx: Ctx) => {
    await run(["prompt"], fields(ctx));
  });
  pi.on("agent_settled", async (_event: any, ctx: Ctx) => {
    await run(["stop"], fields(ctx));
  });
  pi.on("session_shutdown", async (event: any, ctx: Ctx) => {
    // A new, resumed or forked session starts in the same window.
    if (event.reason === "quit") await run(["end"], fields(ctx));
  });
  pi.on("tool_call", async (event: any, ctx: Ctx) => {
    if (!HELD.has(event.toolName)) return;
    const call = { toolName: event.toolName, toolCallId: event.toolCallId, input: event.input };
    const out = await run(
      ["pre-tool", "--deadline-secs", String(DEADLINE_SECS)],
      fields(ctx, call),
      ctx.signal,
    );
    try {
      const reply = JSON.parse(out);
      if (reply.block) return { block: true, reason: reply.reason };
    } catch {}
  });
  pi.on("tool_result", async (event: any, ctx: Ctx) => {
    if (!HELD.has(event.toolName) || event.isError) return;
    const call = { toolName: event.toolName, toolCallId: event.toolCallId, input: event.input };
    await run(["post-tool"], fields(ctx, call));
  });
}
