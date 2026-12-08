import type { Client, Terminal } from "../../../src/domain/model.ts";

export const clientOf = (name: string, overrides: Partial<Client> = {}): Client => ({
  name,
  online: true,
  state: "online",
  is_main: false,
  os: "linux",
  arch: "x86_64",
  version: "0.2.0-rc",
  capabilities: ["git", "pty"],
  harnesses: [],
  home: "/home/user",
  joined_at: 1,
  last_seen_at: 2,
  active_switch: null,
  ...overrides,
});

export const terminalOf = (id: string, overrides: Partial<Terminal> = {}): Terminal => ({
  id,
  client: "workstation",
  shell: "bash",
  cwd: "/home/user",
  cols: 80,
  rows: 24,
  attached: false,
  created_at: 1_000,
  last_activity_at: 2_000,
  ...overrides,
});
