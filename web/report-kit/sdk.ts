import { createDesk } from "./desk.ts";
import type { Desk, DeskHttp } from "./desk.ts";
import { alertPage, messageOf } from "./page.ts";
import type { PageWindow } from "./page.ts";

export const browserHttp =
  (win: PageWindow): DeskHttp =>
  async (method, path, body) => {
    const response = await win.fetch(
      path,
      body === null ? { method } : { method, headers: { "Content-Type": "application/json" }, body },
    );
    return { status: response.status, text: await response.text() };
  };

export const installDesk = (win: PageWindow, http: DeskHttp): Desk => {
  const desk = createDesk(win.location.href, http);
  win.desk = desk;
  desk.ready.catch((error: unknown) => alertPage(win.document, messageOf(error)));
  return desk;
};
