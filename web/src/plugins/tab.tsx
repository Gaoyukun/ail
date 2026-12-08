import { useI18n } from "../i18n/index.ts";
import { usePlugins } from "../runtime/react.tsx";
import { PluginMount } from "../sdk/mount.tsx";
import { ErrorAlert } from "../ui/ErrorAlert.tsx";
import { defineArea } from "../ui/contributions.ts";
import type { TabProps } from "../ui/contributions.ts";
import alert from "../ui/alert.module.css";

const Unavailable = ({ pluginId, viewId }: { readonly pluginId: string; readonly viewId: string }) => {
  const { t } = useI18n();
  const failure = usePlugins((state) => state.failures[pluginId]);
  const listing = usePlugins((state) => state.listing);
  const mounted = usePlugins((state) => state.mounted[pluginId]);
  if (failure !== undefined) {
    return (
      <div
        role="alert"
        className={alert.alert}
        data-plugin-unavailable={pluginId}
        data-stage={failure.stage}
        data-code={failure.code}
      >
        <strong className={alert.code}>{failure.code}</strong>
        <span>{`${pluginId} · ${failure.stage} · ${failure.build}`}</span>
        <span>{failure.message}</span>
      </div>
    );
  }
  if (listing.status === "error") {
    return <ErrorAlert error={listing.error} />;
  }
  const listed = listing.status === "ready" && listing.plugins.some((item) => item.id === pluginId);
  if (listing.status === "loading" || (listed && mounted === undefined)) {
    return (
      <p role="status" data-plugin-unavailable={pluginId} data-stage="loading">
        {t("plugins.loading")}
      </p>
    );
  }
  return (
    <div role="alert" className={alert.alert} data-plugin-unavailable={pluginId} data-code="not_listed">
      <strong className={alert.code}>{`${pluginId}/${viewId}`}</strong>
      <span>{t("plugins.not_listed")}</span>
    </div>
  );
};

const PluginTab = ({ target }: TabProps<"plugin">) => {
  const build = usePlugins((state) => state.mounted[target.plugin_id]?.build);
  const view = usePlugins((state) => state.mounted[target.plugin_id]?.views.find((item) => item.id === target.view_id));
  if (view === undefined || build === undefined) {
    return <Unavailable pluginId={target.plugin_id} viewId={target.view_id} />;
  }
  return (
    <PluginMount key={build} pluginId={target.plugin_id} surface={`view:${view.id}`}>
      <view.Component />
    </PluginMount>
  );
};

export const PLUGIN_AREA = defineArea({
  area: "plugins",
  views: [{ view: "plugin", Content: PluginTab }],
});
