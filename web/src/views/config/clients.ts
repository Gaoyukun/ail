import type { DeskCommands } from "../../runtime/react.tsx";
import type { Artifact } from "../../runtime/reads.tsx";
import type { Client } from "../../runtime/views.tsx";

export type ClientStatus = Client["state"];

export interface ClientFacts {
  readonly status: ClientStatus;
  readonly online: boolean;
  readonly switching: NonNullable<Client["active_switch"]>["phase"] | null;
  readonly capabilities: readonly string[];
}

export const clientFacts = (client: Client): ClientFacts => ({
  status: client.active_switch === null ? client.state : "switching",
  online: client.online,
  switching: client.active_switch?.phase ?? null,
  capabilities: [...client.capabilities].sort(),
});

export const canSwitch = (client: Client): boolean => client.state === "online" && client.active_switch === null;

export const canRemove = (client: Client): boolean => client.state !== "left";

export const matchingArtifacts = (artifacts: readonly Artifact[], client: Pick<Client, "os" | "arch">): readonly Artifact[] =>
  artifacts
    .filter((artifact) => artifact.os === client.os && artifact.arch === client.arch)
    .sort((a, b) => b.uploaded_at - a.uploaded_at);

export interface UploadForm {
  readonly file: Blob | null;
  readonly version: string;
  readonly os: string;
  readonly arch: string;
}

export type UploadInput = Parameters<DeskCommands["uploadArtifact"]>[0];

export const uploadInput = (form: UploadForm): UploadInput | null => {
  const query = { version: form.version.trim(), os: form.os.trim(), arch: form.arch.trim() };
  if (form.file === null || query.version === "" || query.os === "" || query.arch === "") {
    return null;
  }
  return { params: {}, query, body: form.file };
};

export const shortSha = (sha256: string): string => sha256.slice(0, 12);

export const formatBytes = (bytes: number): string => {
  if (bytes < 1024) {
    return `${bytes} B`;
  }
  return bytes < 1024 * 1024 ? `${(bytes / 1024).toFixed(1)} KB` : `${(bytes / 1024 / 1024).toFixed(1)} MB`;
};
