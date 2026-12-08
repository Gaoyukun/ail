import { useState } from "react";

export const effectFlags = Object.freeze({ useEffect: false, useLayoutEffect: false });

export const Counter = () => {
  const [count, setCount] = useState(0);
  return (
    <button type="button" data-hook="useEffect" onClick={() => setCount(count + 1)}>
      {count}
    </button>
  );
};
