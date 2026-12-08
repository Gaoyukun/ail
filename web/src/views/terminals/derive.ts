import type { TerminalStatus } from "../../runtime/react.tsx";
import type { Client, Terminal } from "../../runtime/views.tsx";

export const TERMINAL_SIZE = Object.freeze({ cols: 80, rows: 24 });

const SHELL_NAMES: Readonly<Record<string, string>> = Object.freeze({ powershell: "PowerShell", bash: "Bash" });

export const shellName = (shell: string): string => SHELL_NAMES[shell] ?? shell;

export const shellsFor = (client: Pick<Client, "os">): readonly string[] =>
  client.os === "windows" ? ["powershell", "bash"] : ["bash", "powershell"];

export const ptyClients = (clients: readonly Client[]): readonly Client[] => clients.filter((client) => client.capabilities.includes("pty"));

export interface MachineTerminals {
  readonly client: string;
  readonly terminals: readonly Terminal[];
}

export const terminalsByMachine = (clients: readonly Client[], terminals: readonly Terminal[]): readonly MachineTerminals[] => {
  const names = [...new Set([...ptyClients(clients).filter((client) => client.online).map((client) => client.name), ...terminals.map((item) => item.client)])];
  return names.map((client) => ({ client, terminals: terminals.filter((item) => item.client === client) }));
};

export interface TerminalCreateBody {
  readonly client: string;
  readonly shell: string;
  readonly cwd: string;
  readonly cols: number;
  readonly rows: number;
}

export const terminalCreateBody = (client: string, shell: string, cwd: string): TerminalCreateBody => ({
  client,
  shell,
  cwd,
  cols: TERMINAL_SIZE.cols,
  rows: TERMINAL_SIZE.rows,
});

export type StatusTone = "busy" | "ok" | "stopped" | "ended";

export const toneOf = (status: TerminalStatus): StatusTone => {
  switch (status.kind) {
    case "connecting":
    case "replaying":
      return "busy";
    case "live":
      return "ok";
    case "replaced":
      return "stopped";
    case "exited":
    case "error":
    case "closed":
      return "ended";
  }
};
