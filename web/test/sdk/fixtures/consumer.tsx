import {
  CenterRegion,
  HOST_API_VERSION,
  LeftRegion,
  PluginErrorBoundary,
  RightRegion,
  ThreeScreen,
  useAccessMode,
  useCommands,
  useInteractions,
  usePluginState,
  useViewport,
  useWorld,
} from "@ail/ui-sdk";
import type { PluginStateSaved, SchemaLike, ViewTarget } from "@ail/ui-sdk";

interface Prefs {
  readonly n: number;
}

const prefs: SchemaLike<Prefs> = Object.freeze({
  parse: (value: unknown) => {
    if (typeof value === "object" && value !== null && "n" in value && typeof value.n === "number") {
      return { n: value.n };
    }
    throw new TypeError("prefs is not {n: number}");
  },
});

export const version: "1.1.0" = HOST_API_VERSION;

export const View = () => {
  const goals = useWorld((world) => world.goals.length);
  const signals = useInteractions((window) => window.length);
  const { navigation } = useCommands();
  const mode = useAccessMode();
  const viewport = useViewport();
  const state = usePluginState("prefs", prefs, { n: 1 });
  const target: ViewTarget = { view: "plugin", plugin_id: "fixture", view_id: "main" };
  const save = (): Promise<PluginStateSaved<Prefs>> | null =>
    state.status === "ready" && state.save !== null ? state.save({ n: state.value.n + 1 }) : null;
  return (
    <PluginErrorBoundary pluginId="fixture" surface="view:main">
      <button type="button" onClick={() => navigation.openView(target)}>
        {`${goals} ${signals} ${mode} ${viewport}`}
      </button>
      <button type="button" onClick={() => void save()}>
        {state.status}
      </button>
    </PluginErrorBoundary>
  );
};

export const Root = () => <ThreeScreen left={<LeftRegion />} center={<CenterRegion />} right={<RightRegion />} />;
