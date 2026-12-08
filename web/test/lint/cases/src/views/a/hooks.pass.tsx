import { useState } from "react";

export const Toggle = ({ enabled }: { readonly enabled: boolean }) => {
  const [on, setOn] = useState(false);
  return enabled ? (
    <button type="button" onClick={() => setOn(!on)}>
      {String(on)}
    </button>
  ) : null;
};
