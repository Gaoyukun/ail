import * as Sdk from "@ail/ui-sdk";
import { useAccessMode, useWorld } from "@ail/ui-sdk";
import { useState } from "react";
import * as ReactDom from "react-dom";

export const shared = async (): Promise<Readonly<Record<string, unknown>>> => ({
  react: await import("react"),
  "react-dom": ReactDom,
  "@ail/ui-sdk": Sdk,
});

const Main = () => {
  const [opened] = useState(() => "opened");
  const goals = useWorld((world) => world.goals.length);
  const mode = useAccessMode();
  return <p data-plugin-view="main" data-identity="">{`${opened} ${String(goals)} ${mode}`}</p>;
};

export const register = () => ({ views: { main: Main } });
