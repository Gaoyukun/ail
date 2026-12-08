import { useEffect } from "react";

export const useNothing = (): void => {
  useEffect(() => undefined, []);
};
