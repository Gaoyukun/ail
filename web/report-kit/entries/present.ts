import { browserStorage, scriptIcon } from "../page.ts";
import { startPresent } from "../present.ts";

startPresent({ window, storage: browserStorage(() => localStorage), icon: scriptIcon(document, "present.svg") });
