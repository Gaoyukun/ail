import { register } from "tsx/esm/api";

register();
const { runWalks } = await import("./lib/run.ts");
const { smoke } = await import("./smoke.mjs");
const { shell } = await import("./shell.mjs");
const { schemas } = await import("./schemas.ts");
const { plugins } = await import("./plugins.ts");
const { reportKit } = await import("./report-kit.mjs");
const { board } = await import("./board.mjs");
const { goal } = await import("./goal.mjs");
const { session } = await import("./session.mjs");
const { router } = await import("./router.mjs");
const { reports } = await import("./reports.mjs");
const { journal } = await import("./journal.mjs");
const { telemetry } = await import("./telemetry.mjs");
const { shortcuts } = await import("./shortcuts.mjs");
const { config } = await import("./config.mjs");
const { clients } = await import("./clients.mjs");
const { terminals } = await import("./terminals.mjs");
const { jobs } = await import("./jobs.mjs");

process.exitCode = await runWalks(process.argv.slice(2), [
  smoke,
  shell,
  schemas,
  plugins,
  reportKit,
  board,
  goal,
  session,
  router,
  reports,
  journal,
  telemetry,
  shortcuts,
  config,
  clients,
  terminals,
  jobs,
]);
