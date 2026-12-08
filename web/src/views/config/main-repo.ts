import type { DeskCommands } from "../../runtime/react.tsx";

export interface RegisterForm {
  readonly client: string;
  readonly name: string;
  readonly remote: string;
}

export type RegisterBody = Parameters<DeskCommands["registerMainRepo"]>[0]["body"];

export const registerReady = (form: RegisterForm): boolean => form.client !== "" && form.name.trim() !== "";

export const registerBody = (form: RegisterForm): RegisterBody => {
  const remote = form.remote.trim();
  return remote === "" ? { client: form.client, name: form.name.trim() } : { client: form.client, name: form.name.trim(), remote };
};
