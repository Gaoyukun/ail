import { defineArea } from "../../ui/contributions.ts";
import { TelemetryPanel } from "./TelemetryPanel.tsx";

export const area = defineArea({
  area: "telemetry",
  pages: [{ id: "telemetry", Content: TelemetryPanel }],
});
