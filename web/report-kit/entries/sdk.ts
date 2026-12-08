import { browserHttp, installDesk } from "../sdk.ts";

installDesk(window, browserHttp(window));
