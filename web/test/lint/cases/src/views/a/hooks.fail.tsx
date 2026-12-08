import { useState } from "react";

export const Toggle = ({ enabled }: { readonly enabled: boolean }) => {
  if (enabled) {
    const [on] = useState(false);
    return <p>{String(on)}</p>;
  }
  return null;
};
