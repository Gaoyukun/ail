import { browserStorage, scriptIcon } from "../page.ts";
import { startReview } from "../review.ts";

startReview({ window, storage: browserStorage(() => localStorage), icon: scriptIcon(document, "review.svg") });
