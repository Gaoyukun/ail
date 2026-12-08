import type { JSX } from "react";
import { useShellRegions } from "./host.ts";
import type { ThreeScreenProps } from "./types.ts";

export function LeftRegion(): JSX.Element {
  const { LeftRegion: Region } = useShellRegions("LeftRegion");
  return <Region />;
}

export function CenterRegion(): JSX.Element {
  const { CenterRegion: Region } = useShellRegions("CenterRegion");
  return <Region />;
}

export function RightRegion(): JSX.Element {
  const { RightRegion: Region } = useShellRegions("RightRegion");
  return <Region />;
}

export function ThreeScreen({ left, center, right }: ThreeScreenProps): JSX.Element {
  const { ThreeScreen: Screens } = useShellRegions("ThreeScreen");
  return <Screens left={left} center={center} right={right} />;
}
