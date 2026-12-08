import type { AreaContribution } from "../ui/contributions.ts";
import { area as board } from "./board/index.ts";
import { area as config } from "./config/index.ts";
import { area as goal } from "./goal/index.ts";
import { area as jobs } from "./jobs/index.ts";
import { area as journal } from "./journal/index.ts";
import { area as reports } from "./reports/index.ts";
import { area as router } from "./router/index.ts";
import { area as session } from "./session/index.ts";
import { area as shortcuts } from "./shortcuts/index.ts";
import { area as telemetry } from "./telemetry/index.ts";
import { area as terminals } from "./terminals/index.ts";

export const AREAS: readonly AreaContribution[] = Object.freeze([
  board,
  goal,
  session,
  router,
  reports,
  config,
  shortcuts,
  terminals,
  jobs,
  journal,
  telemetry,
]);
