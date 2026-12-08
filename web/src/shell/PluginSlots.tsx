import { useI18n } from "../i18n/index.ts";
import { usePlugins } from "../runtime/react.tsx";
import type { MountedPlugin, PluginSlot, SlotPlace } from "../runtime/react.tsx";
import { PluginMount } from "../sdk/mount.tsx";
import styles from "./left.module.css";

export interface PlacedSlot {
  readonly plugin: MountedPlugin;
  readonly slot: PluginSlot;
}

export const usePluginSlots = (place: SlotPlace): readonly PlacedSlot[] => {
  const mounted = usePlugins((state) => state.mounted);
  return Object.values(mounted)
    .sort((a, b) => a.id.localeCompare(b.id))
    .flatMap((plugin) => plugin.slots.filter((slot) => slot.slot === place).map((slot) => ({ plugin, slot })));
};

export const slotKey = ({ plugin, slot }: PlacedSlot): string => `${plugin.id}/${slot.id}`;

export const SlotBody = ({ placed }: { readonly placed: PlacedSlot }) => (
  <PluginMount key={placed.plugin.build} pluginId={placed.plugin.id} surface={`slot:${placed.slot.id}`}>
    <placed.slot.Component />
  </PluginMount>
);

export const PluginSlots = ({ slots }: { readonly slots: readonly PlacedSlot[] }) => {
  const { language } = useI18n();
  return slots.map((placed) => (
    <details key={slotKey(placed)} open className={styles.group} data-plugin-slot={slotKey(placed)}>
      <summary className={styles.summary}>{placed.slot.title[language]}</summary>
      <SlotBody placed={placed} />
    </details>
  ));
};
