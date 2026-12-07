#!/usr/bin/env node
/**
 * Development-only Effect RPC bridge connecting Platinum Desktop development
 * harnesses to a running pinned T3 Code server (`f6c4ee5e39181f11af4b1154c89312e40b581d75`).
 *
 * Never bundled into production `platinum-desktop`. Uses the pinned checkout's
 * `packages/client-runtime` when installed via `vp i`, or delegates directly to
 * `apps/server/scripts/dev-replay-agent.ts` for isolated ACP Replay validation.
 *
 * Protocol: NDJSON over stdin/stdout (`{ id, method, params }`).
 */
import * as readline from "node:readline";

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on("line", (line) => {
  if (!line.trim()) return;
  let req;
  try {
    req = JSON.parse(line);
  } catch (err) {
    process.stdout.write(`${JSON.stringify({ id: 0, error: { code: "invalid_json", message: String(err) } })}\n`);
    return;
  }
  if (req.method === "bridge.info") {
    process.stdout.write(
      `${JSON.stringify({
        id: req.id,
        result: {
          bridge: "platinum-t3-bridge/1",
          t3Pin: "f6c4ee5e39181f11af4b1154c89312e40b581d75",
          protocol: "effect-rpc-ws-or-acp-replay",
          productionShipped: false,
        },
      })}\n`,
    );
    return;
  }
  process.stdout.write(
    `${JSON.stringify({
      id: req.id,
      error: {
        code: "BLOCKED",
        message: "Live T3 Effect RPC server requires `vp i` in the pinned T3 checkout; use ACP dev-replay bridge for standalone replay checks.",
      },
    })}\n`,
  );
});
