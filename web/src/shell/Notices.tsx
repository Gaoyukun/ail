import { useState } from "react";
import type { ReactNode } from "react";
import { useI18n } from "../i18n/index.ts";
import type { WordKey } from "../i18n/index.ts";
import { useLiveViolations, usePageBuild, usePlugins, useRuntime, useStore } from "../runtime/react.tsx";
import { ErrorAlert } from "../ui/ErrorAlert.tsx";
import { useNavigation } from "../ui/primitives.ts";
import styles from "./notices.module.css";

interface Notice {
  readonly key: string;
  readonly tone: "info" | "error";
  readonly body: ReactNode;
  readonly action: ReactNode;
}

const ReadFailure = ({ what, states, error }: { readonly what: WordKey; readonly states?: readonly string[]; readonly error: unknown }) => {
  const { t } = useI18n();
  return (
    <>
      <strong>
        {t("shell.read_failed")} {t(what)}
      </strong>
      {states === undefined ? null : <code data-states="">{states.join(", ")}</code>}
      <ErrorAlert error={error} />
    </>
  );
};

const useNotices = (): readonly Notice[] => {
  const { t } = useI18n();
  const runtime = useRuntime();
  const navigate = useNavigation();
  const shellBuild = usePlugins((state) => (state.listing.status === "ready" ? state.listing.shellBuild : null));
  const pageBuild = usePageBuild();
  const violations = useLiveViolations();
  const preferences = useStore(runtime.preferenceFailures);
  const clients = useStore(runtime.world.failures)["clients"] ?? null;
  const listing = usePlugins((state) => (state.listing.status === "error" ? state.listing.error : null));
  const failed = usePlugins((state) => Object.keys(state.failures).length);
  const notices: Notice[] = [];
  if (shellBuild !== null && pageBuild !== null && shellBuild !== pageBuild) {
    notices.push({
      key: `version:${shellBuild}`,
      tone: "info",
      body: t("shell.new_version"),
      action: (
        <button type="button" data-reload="" onClick={runtime.reload}>
          {t("shell.reload")}
        </button>
      ),
    });
  }
  if (violations.last !== null) {
    notices.push({
      key: `violation:${String(violations.count)}`,
      tone: "error",
      body: (
        <>
          <strong>{t("shell.live_violation")}</strong>
          <ErrorAlert error={violations.last} />
        </>
      ),
      action: null,
    });
  }
  for (const failure of preferences) {
    notices.push({
      key: `read:preferences:${failure.states.join(",")}`,
      tone: "error",
      body: <ReadFailure what="shell.read.preferences" states={failure.states} error={failure.error} />,
      action: null,
    });
  }
  if (clients !== null) {
    notices.push({ key: "read:clients", tone: "error", body: <ReadFailure what="shell.read.clients" error={clients} />, action: null });
  }
  if (listing !== null) {
    notices.push({ key: "read:plugins", tone: "error", body: <ReadFailure what="shell.read.plugins" error={listing} />, action: null });
  }
  if (failed > 0) {
    notices.push({
      key: `plugins:${String(failed)}`,
      tone: "error",
      body: `${String(failed)} ${t("shell.plugin_failures")}`,
      action: (
        <button type="button" data-open-plugins="" onClick={() => navigate({ view: "config" })}>
          {t("shell.config")}
        </button>
      ),
    });
  }
  return notices;
};

export const Notices = () => {
  const { t } = useI18n();
  const notices = useNotices();
  const [dismissed, setDismissed] = useState<readonly string[]>([]);
  const shown = notices.filter((notice) => !dismissed.includes(notice.key));
  if (shown.length === 0) {
    return null;
  }
  return (
    <section className={styles.notices} aria-label={t("shell.notices")} data-notices="">
      {shown.map((notice) => (
        <div key={notice.key} role={notice.tone === "error" ? "alert" : "status"} className={styles.notice} data-tone={notice.tone} data-notice={notice.key}>
          <div className={styles.body}>{notice.body}</div>
          {notice.action}
          <button type="button" data-dismiss={notice.key} onClick={() => setDismissed([...dismissed, notice.key])}>
            {t("shell.dismiss")}
          </button>
        </div>
      ))}
    </section>
  );
};
