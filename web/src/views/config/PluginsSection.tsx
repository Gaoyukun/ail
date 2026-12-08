import { useI18n } from "../../i18n/index.ts";
import type { WordKey } from "../../i18n/index.ts";
import { diagnosticsOf, useThemeChoice, useThemeResolution, usePlugins } from "../../runtime/react.tsx";
import type { MountedPlugin, PluginDiagnostic, ThemeResolution } from "../../runtime/react.tsx";
import { ErrorAlert } from "../../ui/ErrorAlert.tsx";
import styles from "./config.module.css";
import { Block } from "./parts.tsx";

const REASONS: Readonly<Record<Extract<ThemeResolution, { kind: "unavailable" }>["reason"], WordKey>> = Object.freeze({
  not_listed: "plugins.reason.not_listed",
  loading: "plugins.reason.loading",
  failed: "plugins.reason.failed",
  not_declared: "plugins.reason.not_declared",
});

const ThemeLine = () => {
  const { t, language } = useI18n();
  const preference = useThemeChoice();
  const resolution = useThemeResolution();
  return (
    <dl className={styles.facts} data-theme-preference={preference} data-theme-resolution={resolution.kind}>
      <dt>{t("plugins.theme_preference")}</dt>
      <dd>
        <code>{preference}</code>
      </dd>
      <dt>{t("plugins.theme")}</dt>
      {resolution.kind === "default" ? <dd>{t("plugins.theme_default")}</dd> : null}
      {resolution.kind === "active" ? (
        <dd data-theme-active={`${resolution.plugin.id}/${resolution.theme.id}`}>
          {t("plugins.theme_active")}: {resolution.theme.label[language]} ({resolution.theme.layout}, {resolution.plugin.build})
        </dd>
      ) : null}
      {resolution.kind === "unavailable" ? (
        <dd role="status" data-theme-reason={resolution.reason}>
          {t("plugins.theme_unavailable")}: {t(REASONS[resolution.reason])}
          {resolution.diagnostic === null ? null : ` (${resolution.diagnostic.stage} · ${resolution.diagnostic.code})`}
        </dd>
      ) : null}
    </dl>
  );
};

const contributions = (plugin: MountedPlugin): string =>
  [
    ...plugin.views.map((view) => `view:${view.id}`),
    ...plugin.themes.map((theme) => `theme:${theme.id} (${theme.layout})`),
    ...plugin.slots.map((slot) => `slot:${slot.id} (${slot.slot})`),
  ].join(", ");

const LoadedPlugins = () => {
  const { t } = useI18n();
  const mounted = usePlugins((state) => state.mounted);
  const plugins = Object.values(mounted).sort((a, b) => a.id.localeCompare(b.id));
  if (plugins.length === 0) {
    return <p className={styles.empty}>{t("plugins.none_loaded")}</p>;
  }
  return (
    <table className={styles.table}>
      <thead>
        <tr>
          <th>{t("plugins.id")}</th>
          <th>{t("plugins.name")}</th>
          <th>{t("plugins.version")}</th>
          <th>{t("plugins.build")}</th>
          <th>{t("plugins.source")}</th>
          <th>{t("plugins.contributes")}</th>
        </tr>
      </thead>
      <tbody>
        {plugins.map((plugin) => (
          <tr key={plugin.id} data-plugin-row={plugin.id} data-build={plugin.build}>
            <td>
              <code>{plugin.id}</code>
            </td>
            <td>{plugin.name}</td>
            <td>{plugin.version}</td>
            <td>
              <code>{plugin.build}</code>
            </td>
            <td>{plugin.source}</td>
            <td>{contributions(plugin)}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
};

const diagnosticKey = (item: PluginDiagnostic): string =>
  JSON.stringify([item.pluginId, item.build, item.stage, item.surface, item.message]);

const Diagnostics = () => {
  const { t } = useI18n();
  const state = usePlugins((current) => current);
  const diagnostics = diagnosticsOf(state);
  if (diagnostics.length === 0) {
    return <p className={styles.empty}>{t("plugins.no_diagnostics")}</p>;
  }
  return (
    <div role="alert" data-plugin-diagnostics="">
      <table className={styles.table}>
        <thead>
          <tr>
            <th>{t("plugins.id")}</th>
            <th>{t("plugins.build")}</th>
            <th>{t("plugins.stage")}</th>
            <th>{t("plugins.code")}</th>
            <th>{t("plugins.message")}</th>
          </tr>
        </thead>
        <tbody>
          {diagnostics.map((item) => (
            <tr
              key={diagnosticKey(item)}
              data-plugin-diagnostic={item.pluginId}
              data-build={item.build}
              data-stage={item.stage}
              data-code={item.code}
            >
              <td>
                <code>{item.pluginId}</code>
              </td>
              <td>
                <code>{item.build}</code>
              </td>
              <td>{item.surface === null ? item.stage : `${item.stage} · ${item.surface}`}</td>
              <td>
                <code>{item.code}</code>
              </td>
              <td className={styles.message}>{item.message}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
};

export const PluginsSection = () => {
  const { t } = useI18n();
  const listing = usePlugins((state) => state.listing);
  return (
    <Block id="plugins">
      {listing.status === "loading" ? <p role="status">{t("plugins.listing_loading")}</p> : null}
      {listing.status === "error" ? <ErrorAlert error={listing.error} /> : null}
      <ThemeLine />
      <h4 className={styles.groupTitle}>{t("plugins.loaded")}</h4>
      <LoadedPlugins />
      <h4 className={styles.groupTitle}>{t("plugins.diagnostics")}</h4>
      <Diagnostics />
    </Block>
  );
};
