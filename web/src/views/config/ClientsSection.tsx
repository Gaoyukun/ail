import { useWorld } from "@ail/ui-sdk";
import type { WorldSnapshot } from "@ail/ui-sdk";
import { useState } from "react";
import { useWords } from "../../i18n/index.ts";
import { useAccessMode, useDeskCommands, useLanguage, useTimeSetting } from "../../runtime/react.tsx";
import { ClientAliasPreference, harnessEnabledPreference, useNewestPages, useRead, useWorldFailure } from "../../runtime/reads.tsx";
import type { Artifact } from "../../runtime/reads.tsx";
import { useCopy } from "../../runtime/views.tsx";
import type { Client } from "../../runtime/views.tsx";
import type { ScopeProps } from "../../ui/contributions.ts";
import { ControlOnly } from "../../ui/ControlOnly.tsx";
import { ErrorAlert } from "../../ui/ErrorAlert.tsx";
import { ConfirmDialog } from "../../ui/overlays.tsx";
import { useMediaQuery } from "../../ui/primitives.ts";
import { formatAbsolute } from "../../ui/RelativeTime.tsx";
import { CLIENT_WORDS } from "./client-words.ts";
import { canRemove, canSwitch, clientFacts, formatBytes, matchingArtifacts, shortSha, uploadInput } from "./clients.ts";
import type { UploadForm } from "./clients.ts";
import styles from "./config.module.css";
import { CONFIG_NARROW_QUERY } from "./layout.ts";
import { Block } from "./parts.tsx";
import { PreferenceStatus, readyValue, usePreference } from "./preference.tsx";
import { ALIAS_MAX, harnessNames, harnessOn, withHarness } from "./prefs.ts";

const NO_INPUT = Object.freeze({ params: {}, query: {}, body: null });

const selectClients = (world: WorldSnapshot): readonly Client[] => world.clients;

const At = ({ at }: { readonly at: number }) => {
  const language = useLanguage();
  const time = useTimeSetting();
  return <time dateTime={new Date(at).toISOString()}>{formatAbsolute(at, language, time)}</time>;
};

interface JoinCode {
  readonly code: string;
  readonly expires_at: number;
}

const JoinCodeControl = () => {
  const { t } = useWords(CLIENT_WORDS);
  const commands = useDeskCommands();
  const copy = useCopy();
  const language = useLanguage();
  const time = useTimeSetting();
  const [issued, setIssued] = useState<JoinCode | null>(null);
  const [copied, setCopied] = useState(false);
  const [failure, setFailure] = useState<unknown>(null);
  const [busy, setBusy] = useState(false);
  const create = async (): Promise<void> => {
    setBusy(true);
    setFailure(null);
    try {
      setIssued(await commands.createJoinCode({ params: {}, query: {}, body: null }));
      setCopied(false);
    } catch (error) {
      setFailure(error);
    } finally {
      setBusy(false);
    }
  };
  const copyCode = async (code: string): Promise<void> => {
    setFailure(null);
    try {
      await copy(code);
      setCopied(true);
    } catch (error) {
      setFailure(error);
    }
  };
  return (
    <div className={styles.part} data-join="">
      <button type="button" disabled={busy} onClick={() => void create()} data-write="clients.join_code">
        {busy ? t("clients.issuing") : t("clients.join_code")}
      </button>
      {issued === null ? null : (
        <div className={styles.issued}>
          <span>
            {t("clients.issued").replace("{until}", formatAbsolute(issued.expires_at, language, time))}
            <code className={styles.code} data-join-code={issued.code}>
              {issued.code}
            </code>
          </span>
          <span className={styles.actions}>
            <button type="button" onClick={() => void copyCode(issued.code)} data-copy-code="">
              {copied ? t("clients.copied") : t("clients.copy")}
            </button>
            <button type="button" onClick={() => setIssued(null)} data-hide-code="">
              {t("clients.hide")}
            </button>
          </span>
        </div>
      )}
      {failure === null ? null : <ErrorAlert error={failure} />}
    </div>
  );
};

const RemoveClient = ({ client }: { readonly client: Client }) => {
  const { t } = useWords(CLIENT_WORDS);
  const commands = useDeskCommands();
  const [asking, setAsking] = useState(false);
  const [failure, setFailure] = useState<unknown>(null);
  const remove = async (): Promise<void> => {
    setAsking(false);
    setFailure(null);
    try {
      await commands.removeClient({ params: { name: client.name }, query: {}, body: null });
    } catch (error) {
      setFailure(error);
    }
  };
  return (
    <>
      <button type="button" disabled={!canRemove(client)} onClick={() => setAsking(true)} data-write="clients.remove">
        {t("clients.remove")}
      </button>
      <ConfirmDialog
        open={asking}
        title={t("clients.remove_title")}
        message={t("clients.remove_message").replace("{name}", client.name)}
        confirmLabel={t("clients.remove")}
        onConfirm={() => void remove()}
        onCancel={() => setAsking(false)}
      />
      {failure === null ? null : <ErrorAlert error={failure} />}
    </>
  );
};

const HarnessSwitches = ({ tabId, client }: ScopeProps & { readonly client: Client }) => {
  const { t } = useWords(CLIENT_WORDS);
  const writer = usePreference(harnessEnabledPreference(client.name), tabId);
  const value = readyValue(writer);
  const names = value === null ? [] : harnessNames(client.harnesses, value);
  const versions = new Map(client.harnesses.map((harness) => [harness.name, harness.version]));
  return (
    <>
      {value !== null && names.length === 0 ? <span className={styles.muted}>{t("clients.no_harness")}</span> : null}
      <ul className={styles.list}>
        {names.map((harness) => (
          <li key={harness} data-harness={harness}>
            <label>
              <input
                type="checkbox"
                aria-label={t("clients.enable").replace("{harness}", harness)}
                title={t("clients.enable").replace("{harness}", harness)}
                checked={value === null ? false : harnessOn(value, harness)}
                disabled={value === null || writer.busy}
                onChange={(event) => {
                  const on = event.target.checked;
                  writer.apply((base) => withHarness(base, harness, on));
                }}
                data-write="preference.harness_enabled"
              />
              <b>{harness}</b>
            </label>{" "}
            <span className={styles.muted}>{versions.get(harness) ?? ""}</span>
          </li>
        ))}
      </ul>
      <PreferenceStatus writer={writer} name={`harness_enabled:${client.name}`} />
    </>
  );
};

const ReportedHarnesses = ({ client }: { readonly client: Client }) => {
  const { t } = useWords(CLIENT_WORDS);
  return (
    <>
      {client.harnesses.length === 0 ? <span className={styles.muted}>{t("clients.no_harness")}</span> : null}
      <ul className={styles.list}>
        {client.harnesses.map((harness) => (
          <li key={harness.name} data-harness={harness.name}>
            <b>{harness.name}</b> <span className={styles.muted}>{harness.version}</span>
          </li>
        ))}
      </ul>
    </>
  );
};

const Capabilities = ({ capabilities }: { readonly capabilities: readonly string[] }) => {
  const { t } = useWords(CLIENT_WORDS);
  return (
    <>
      {capabilities.length === 0 ? <span className={styles.muted}>{t("clients.none")}</span> : null}
      {capabilities.map((capability) => (
        <span key={capability} className={styles.tag} data-capability={capability}>
          {capability}
        </span>
      ))}
    </>
  );
};

interface ClientRowsProps extends ScopeProps {
  readonly client: Client;
  readonly control: boolean;
  readonly narrow: boolean;
}

const ClientRows = ({ tabId, client, control, narrow }: ClientRowsProps) => {
  const { t } = useWords(CLIENT_WORDS);
  const facts = clientFacts(client);
  return (
    <>
      <tr data-client={client.name} data-status={facts.status} data-online={facts.online}>
        <td className={styles.clientName}>
          <b>{client.name}</b>
          {client.is_main ? <span className={styles.tag}>{t("clients.main")}</span> : null}
          {client.home === null ? null : (
            <div className={styles.muted}>
              <code className={styles.home} title={client.home}>
                {client.home}
              </code>
            </div>
          )}
        </td>
        <td className={styles.nowrap}>
          <span className={styles.state} data-on={facts.online}>
            {t(`status.${facts.status}`)}
            {facts.switching === null ? null : ` · ${t(`phase.${facts.switching}`)}`}
          </span>
        </td>
        <td>
          {client.os} {client.arch}
          <div className={styles.muted}>{client.version}</div>
        </td>
        {narrow ? null : (
          <td>
            <Capabilities capabilities={facts.capabilities} />
          </td>
        )}
        {control ? (
          <td className={styles.nowrap}>
            <RemoveClient client={client} />
          </td>
        ) : null}
      </tr>
      <tr className={styles.harnessRow} data-client-harnesses={client.name}>
        <td colSpan={(narrow ? 3 : 4) + (control ? 1 : 0)}>
          {narrow ? (
            <p className={styles.capabilityLine} data-capabilities="">
              <b>{t("clients.capabilities")}</b>
              <Capabilities capabilities={facts.capabilities} />
            </p>
          ) : null}
          <b>{t("clients.harnesses")}</b>
          {control ? <HarnessSwitches tabId={tabId} client={client} /> : <ReportedHarnesses client={client} />}
        </td>
      </tr>
    </>
  );
};

const EMPTY_UPLOAD: UploadForm = Object.freeze({ file: null, version: "", os: "", arch: "" });

const UPLOAD_FIELDS = Object.freeze(["version", "os", "arch"] as const);

const EXAMPLES: Readonly<Record<(typeof UPLOAD_FIELDS)[number], string>> = Object.freeze({ version: "0.1.0", os: "windows / linux", arch: "x86_64" });

const ArtifactRow = ({ artifact }: { readonly artifact: Artifact }) => (
  <tr data-artifact={artifact.sha256}>
    <td>{artifact.version}</td>
    <td>{artifact.os}</td>
    <td>{artifact.arch}</td>
    <td className={styles.nowrap}>{formatBytes(artifact.size)}</td>
    <td className={styles.nowrap}>
      <At at={artifact.uploaded_at} />
    </td>
    <td>
      <code title={artifact.sha256}>{shortSha(artifact.sha256)}</code>
    </td>
  </tr>
);

const Artifacts = () => {
  const { t } = useWords(CLIENT_WORDS);
  const commands = useDeskCommands();
  const artifacts = useRead("ArtifactList", NO_INPUT);
  const [form, setForm] = useState<UploadForm>(EMPTY_UPLOAD);
  const [generation, setGeneration] = useState(0);
  const [failure, setFailure] = useState<unknown>(null);
  const [busy, setBusy] = useState(false);
  const input = uploadInput(form);
  const upload = async (): Promise<void> => {
    if (input === null) {
      return;
    }
    setBusy(true);
    setFailure(null);
    try {
      await commands.uploadArtifact(input);
      setForm(EMPTY_UPLOAD);
      setGeneration(generation + 1);
    } catch (error) {
      setFailure(error);
    } finally {
      setBusy(false);
    }
  };
  const items = artifacts.status === "ready" ? [...artifacts.data.items].sort((a, b) => b.uploaded_at - a.uploaded_at) : [];
  return (
    <div className={styles.part} data-artifacts="">
      <h4>{t("clients.artifacts")}</h4>
      {artifacts.status === "loading" ? <p className={styles.muted}>{t("clients.loading")}</p> : null}
      {artifacts.status === "error" ? <ErrorAlert error={artifacts.error} /> : null}
      {artifacts.status === "ready" && items.length === 0 ? <p className={styles.muted}>{t("clients.no_artifacts")}</p> : null}
      {items.length === 0 ? null : (
        <div className={styles.scroll}>
          <table className={styles.table} aria-label={t("clients.artifacts")}>
            <thead>
              <tr>
                <th>{t("clients.version")}</th>
                <th>{t("clients.os")}</th>
                <th>{t("clients.arch")}</th>
                <th>{t("clients.size")}</th>
                <th>{t("clients.uploaded")}</th>
                <th>SHA-256</th>
              </tr>
            </thead>
            <tbody>
              {items.map((artifact) => (
                <ArtifactRow key={artifact.sha256} artifact={artifact} />
              ))}
            </tbody>
          </table>
        </div>
      )}
      <form
        key={generation}
        className={styles.actions}
        aria-label={t("clients.upload_label")}
        data-write="clients.upload_artifact"
        data-upload=""
        onSubmit={(event) => {
          event.preventDefault();
          if (!busy) {
            void upload();
          }
        }}
      >
        <input
          type="file"
          aria-label={t("clients.file")}
          disabled={busy}
          onChange={(event) => {
            const file = event.target.files?.[0] ?? null;
            setForm((current) => ({ ...current, file }));
          }}
          data-field="file"
        />
        {UPLOAD_FIELDS.map((field) => (
          <label key={field} className={styles.field}>
            {t(`clients.${field}`)}
            <input
              value={form[field]}
              placeholder={EXAMPLES[field]}
              disabled={busy}
              autoCapitalize="none"
              spellCheck={false}
              onChange={(event) => {
                const value = event.target.value;
                setForm((current) => ({ ...current, [field]: value }));
              }}
              data-field={field}
            />
          </label>
        ))}
        <button type="submit" data-variant="primary" disabled={input === null || busy} data-upload-submit="">
          {busy ? t("clients.uploading") : t("clients.upload")}
        </button>
      </form>
      <p className={styles.note}>{t("clients.artifacts_hint")}</p>
      {failure === null ? null : <ErrorAlert error={failure} />}
    </div>
  );
};

const SwitchVersion = ({ client }: { readonly client: Client }) => {
  const { t } = useWords(CLIENT_WORDS);
  const commands = useDeskCommands();
  const artifacts = useRead("ArtifactList", NO_INPUT);
  const [chosen, setChosen] = useState("");
  const [asking, setAsking] = useState(false);
  const [failure, setFailure] = useState<unknown>(null);
  const [busy, setBusy] = useState(false);
  const choices = artifacts.status === "ready" ? matchingArtifacts(artifacts.data.items, client) : [];
  const artifact = choices.find((item) => item.sha256 === chosen) ?? choices[0] ?? null;
  const submit = async (sha256: string): Promise<void> => {
    setAsking(false);
    setBusy(true);
    setFailure(null);
    try {
      await commands.switchVersion({ params: { name: client.name }, query: {}, body: { sha256 } });
    } catch (error) {
      setFailure(error);
    } finally {
      setBusy(false);
    }
  };
  return (
    <form
      className={styles.actions}
      data-write="clients.switch_version"
      data-switch-form={client.name}
      onSubmit={(event) => {
        event.preventDefault();
        if (artifact !== null && canSwitch(client) && !busy) {
          setAsking(true);
        }
      }}
    >
      {artifacts.status === "error" ? <ErrorAlert error={artifacts.error} /> : null}
      {artifacts.status === "ready" && choices.length === 0 ? (
        <span className={styles.muted} data-no-artifact="">
          {t("clients.no_matching").replace("{platform}", `${client.os} ${client.arch}`)}
        </span>
      ) : (
        <select
          value={artifact?.sha256 ?? ""}
          aria-label={t("clients.artifact").replace("{name}", client.name)}
          disabled={busy}
          onChange={(event) => setChosen(event.target.value)}
          data-field="artifact"
        >
          {choices.map((item) => (
            <option key={item.sha256} value={item.sha256} title={item.sha256}>
              {item.version} · {item.os} {item.arch} · {shortSha(item.sha256)}
            </option>
          ))}
        </select>
      )}
      <button type="submit" disabled={artifact === null || !canSwitch(client) || busy} data-switch-version="">
        {busy ? t("clients.switch_starting") : t("clients.switch")}
      </button>
      <ConfirmDialog
        open={asking}
        title={t("clients.switch_title")}
        message={t("clients.switch_ask")
          .replace("{name}", client.name)
          .replace("{version}", artifact?.version ?? "")}
        confirmLabel={t("clients.switch")}
        onConfirm={() => {
          if (artifact !== null) {
            void submit(artifact.sha256);
          }
        }}
        onCancel={() => setAsking(false)}
      />
      {failure === null ? null : <ErrorAlert error={failure} />}
    </form>
  );
};

const SwitchHistory = ({ name }: { readonly name: string }) => {
  const { t } = useWords(CLIENT_WORDS);
  const pages = useNewestPages("ClientSwitches", { params: { name }, query: {}, body: null });
  return (
    <div data-switches={name}>
      {pages.status === "loading" ? <p className={styles.muted}>{t("clients.loading")}</p> : null}
      {pages.status === "error" ? <ErrorAlert error={pages.error} /> : null}
      {pages.status === "ready" && pages.items.length === 0 ? <p className={styles.muted}>{t("clients.no_switches")}</p> : null}
      {pages.items.length === 0 ? null : (
        <div className={styles.scroll}>
          <table className={styles.table} aria-label={t("clients.switches").replace("{name}", name)}>
            <thead>
              <tr>
                <th>{t("clients.switch_id")}</th>
                <th>{t("clients.switch_versions")}</th>
                <th>{t("clients.switch_phase")}</th>
                <th>{t("clients.switch_error")}</th>
                <th>{t("clients.switch_started")}</th>
                <th>{t("clients.switch_ended")}</th>
              </tr>
            </thead>
            <tbody>
              {pages.items.map((item) => (
                <tr key={item.id} data-switch={item.id} data-phase={item.phase}>
                  <td>{item.id}</td>
                  <td className={styles.nowrap}>
                    {item.from_version} → {item.to_version}
                    <div className={styles.muted}>
                      <code title={item.artifact_sha256}>{shortSha(item.artifact_sha256)}</code>
                    </div>
                  </td>
                  <td className={item.phase === "failed" || item.phase === "rolled_back" ? styles.error : styles.nowrap}>{t(`phase.${item.phase}`)}</td>
                  <td className={styles.raw} data-switch-error="">
                    {item.error ?? ""}
                  </td>
                  <td className={styles.nowrap}>
                    <At at={item.started_at} />
                  </td>
                  <td className={styles.nowrap}>{item.ended_at === null ? <span className={styles.muted}>{t("clients.switch_open")}</span> : <At at={item.ended_at} />}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      {pages.hasMore ? (
        <button type="button" disabled={pages.loadingMore} onClick={pages.loadMore} data-more-switches="">
          {pages.loadingMore ? t("clients.loading") : t("clients.more")}
        </button>
      ) : null}
    </div>
  );
};

const ClientAliases = ({ tabId, clients }: { readonly tabId: string; readonly clients: readonly Client[] }) => {
  const { t } = useWords(CLIENT_WORDS);
  const writer = usePreference(ClientAliasPreference, tabId);
  const [draft, setDraft] = useState<Readonly<Record<string, string>> | null>(null);
  const saved = readyValue(writer) ?? {};
  const values = draft ?? saved;
  const dirty = draft !== null;
  const save = (): void => {
    if (draft === null) {
      return;
    }
    const cleaned = Object.fromEntries(
      Object.entries(draft)
        .map(([key, value]) => [key, value.trim()] as const)
        .filter(([, value]) => value !== ""),
    );
    writer.apply(
      () => cleaned,
      () => setDraft(null),
    );
  };
  return (
    <form
      className={styles.part}
      data-client-aliases=""
      data-write="preference.client_alias"
      onSubmit={(event) => {
        event.preventDefault();
        save();
      }}
    >
      <h4>{t("clients.aliases")}</h4>
      <div className={styles.aliases}>
        {clients.map((client) => (
          <label key={client.name} className={styles.field} data-client-alias={client.name}>
            <code>{client.name}</code>
            <input
              value={values[client.name] ?? ""}
              maxLength={ALIAS_MAX}
              placeholder={client.name}
              aria-label={t("clients.alias_of").replace("{name}", client.name)}
              disabled={writer.state.status !== "ready" || writer.busy}
              onChange={(event) => setDraft({ ...values, [client.name]: event.target.value })}
              data-field="alias"
            />
          </label>
        ))}
      </div>
      <div className={styles.actions}>
        <button type="submit" data-variant="primary" disabled={!dirty || writer.busy || writer.state.status !== "ready"} data-save="">
          {writer.busy ? t("clients.alias_saving") : t("clients.alias_save")}
        </button>
        <button type="button" disabled={!dirty || writer.busy} onClick={() => setDraft(null)} data-undo="">
          {t("clients.alias_undo")}
        </button>
      </div>
      <PreferenceStatus writer={writer} name="client_alias" />
    </form>
  );
};

const Versions = ({ clients }: { readonly clients: readonly Client[] }) => {
  const { t } = useWords(CLIENT_WORDS);
  return (
    <div className={styles.part} data-versions="">
      <h4>{t("clients.switching")}</h4>
      {clients.map((client) => (
        <div key={client.name} className={styles.version} role="group" aria-label={t("clients.switch_of").replace("{name}", client.name)} data-version-client={client.name}>
          <b>{client.name}</b> <span className={styles.muted}>{client.version}</span>
          <ControlOnly>
            <SwitchVersion client={client} />
          </ControlOnly>
          <SwitchHistory name={client.name} />
        </div>
      ))}
    </div>
  );
};

export const ClientsSection = ({ tabId }: ScopeProps) => {
  const { t } = useWords(CLIENT_WORDS);
  const control = useAccessMode() === "control";
  const clients = useWorld(selectClients);
  const failure = useWorldFailure("clients");
  const narrow = useMediaQuery(CONFIG_NARROW_QUERY);
  return (
    <Block id="clients">
      {failure === null ? null : <ErrorAlert error={failure} />}
      {clients.length === 0 ? <p className={styles.muted}>{t("clients.empty")}</p> : null}
      {clients.length === 0 ? null : (
        <div className={styles.scroll}>
          <table className={styles.table} aria-label={t("clients.machine")}>
            <thead>
              <tr>
                <th>{t("clients.machine")}</th>
                <th>{t("clients.state")}</th>
                <th>{t("clients.system")}</th>
                {narrow ? null : <th>{t("clients.capabilities")}</th>}
                {control ? <th /> : null}
              </tr>
            </thead>
            <tbody>
              {clients.map((client) => (
                <ClientRows key={client.name} tabId={tabId} client={client} control={control} narrow={narrow} />
              ))}
            </tbody>
          </table>
        </div>
      )}
      <ControlOnly>
        {clients.length === 0 ? null : <ClientAliases tabId={tabId} clients={clients} />}
        <JoinCodeControl />
        <Artifacts />
      </ControlOnly>
      {clients.length === 0 ? null : <Versions clients={clients} />}
    </Block>
  );
};
