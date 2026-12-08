import { useState } from "react";
import type { ReactNode } from "react";
import { useI18n } from "../i18n/index.ts";
import { useRecentFolders } from "../runtime/react.tsx";
import { useClientAliases, useFolderListing } from "../runtime/views.tsx";
import type { Client } from "../runtime/views.tsx";
import { ErrorAlert } from "./ErrorAlert.tsx";
import { childPath, directoryNames, listingNote, parentPath } from "./folders.ts";
import styles from "./picker.module.css";

export type PickedPlace =
  | { readonly kind: "folder"; readonly client: string; readonly path: string }
  | { readonly kind: "project"; readonly client: string; readonly project: string };

export interface PickerProject {
  readonly name: string;
  readonly client: string;
}

export interface MachineFolderPickerProps {
  readonly clients: readonly Client[];
  readonly projects?: readonly PickerProject[];
  readonly children: (picked: PickedPlace | null, client: Client | null) => ReactNode;
}

const Step = ({ title, children }: { readonly title: string; readonly children: ReactNode }) => (
  <section className={styles.step} aria-label={title}>
    <h3 className={styles.stepTitle}>{title}</h3>
    {children}
  </section>
);

interface Browse {
  readonly typed: string;
  readonly opened: string | null;
  readonly project: string | null;
}

const FolderStep = ({
  client,
  projects,
  then,
}: {
  readonly client: Client;
  readonly projects: readonly PickerProject[] | undefined;
  readonly then: (picked: PickedPlace | null, client: Client | null) => ReactNode;
}) => {
  const { t } = useI18n();
  const recent = useRecentFolders(client.name);
  const [browse, setBrowse] = useState<Browse>({ typed: client.home ?? "", opened: client.home, project: null });
  const listing = useFolderListing(client.name, browse.opened);
  const open = (path: string): void => setBrowse({ typed: path, opened: path, project: null });
  const listed = listing.status === "ready" && browse.opened !== null ? browse.opened : null;
  const here = (projects ?? []).filter((project) => project.client === client.name);
  const picked: PickedPlace | null =
    browse.project !== null
      ? { kind: "project", client: client.name, project: browse.project }
      : listed !== null && browse.typed === listed
        ? { kind: "folder", client: client.name, path: listed }
        : null;
  return (
    <>
      <Step title={t("picker.folder")}>
        {recent.length === 0 ? null : (
          <div className={styles.pills} role="list" aria-label={t("picker.recent")}>
            {recent.map((path) => (
              <button
                key={path}
                type="button"
                role="listitem"
                title={path}
                className={styles.pill}
                data-chosen={picked?.kind === "folder" && picked.path === path}
                data-recent-folder={path}
                onClick={() => open(path)}
              >
                {path}
              </button>
            ))}
          </div>
        )}
        <form
          className={styles.path}
          onSubmit={(event) => {
            event.preventDefault();
            if (browse.typed.trim() !== "") {
              open(browse.typed);
            }
          }}
        >
          <button
            type="button"
            disabled={listed === null}
            onClick={() => {
              if (listed !== null) {
                open(parentPath(listed));
              }
            }}
            data-browse="up"
          >
            {t("picker.up")}
          </button>
          <input
            aria-label={t("picker.path")}
            value={browse.typed}
            placeholder={t("picker.path_hint")}
            onChange={(event) => setBrowse({ ...browse, typed: event.target.value, project: null })}
            data-field="folder"
          />
          <button type="submit" disabled={browse.typed.trim() === ""} data-browse="open">
            {t("picker.open")}
          </button>
        </form>
        {listing.status === "error" ? <ErrorAlert error={listing.error} /> : null}
        {listing.status === "loading" ? <p className={styles.muted}>{t("picker.reading")}</p> : null}
        {listing.status === "ready" && browse.opened !== null ? (
          <FolderList dir={browse.opened} text={listing.text} onOpen={open} />
        ) : null}
        {here.length === 0 ? null : (
          <div className={styles.projects}>
            <span className={styles.muted}>{t("picker.project")}</span>
            <div className={styles.pills} role="list">
              {here.map((project) => (
                <button
                  key={project.name}
                  type="button"
                  role="listitem"
                  className={styles.choice}
                  data-chosen={browse.project === project.name}
                  data-project={project.name}
                  onClick={() => setBrowse({ ...browse, project: project.name })}
                >
                  {project.name}
                </button>
              ))}
            </div>
          </div>
        )}
      </Step>
      {then(picked, client)}
    </>
  );
};

const FolderList = ({ dir, text, onOpen }: { readonly dir: string; readonly text: string; readonly onOpen: (path: string) => void }) => {
  const { t } = useI18n();
  const names = directoryNames(text);
  const note = listingNote(text);
  return (
    <>
      <ul className={styles.folders} data-listing={dir}>
        {names.length === 0 ? <li className={styles.muted}>{t("picker.no_folders")}</li> : null}
        {names.map((name) => (
          <li key={name}>
            <button type="button" onClick={() => onOpen(childPath(dir, name))} data-folder={name}>
              {name}
            </button>
          </li>
        ))}
      </ul>
      {note === null ? null : <p className={styles.muted}>{note}</p>}
    </>
  );
};

export const MachineFolderPicker = ({ clients, projects, children }: MachineFolderPickerProps) => {
  const { t } = useI18n();
  const aliases = useClientAliases();
  const [chosen, setChosen] = useState<string | null>(null);
  const client = clients.find((item) => item.name === chosen && item.online) ?? null;
  return (
    <div className={styles.picker} data-machine-folder-picker="">
      <Step title={t("picker.machine")}>
        {clients.length === 0 ? <p className={styles.muted}>{t("picker.no_machines")}</p> : null}
        <div className={styles.choices} role="list" aria-label={t("picker.machine")}>
          {clients.map((item) => {
            const alias = aliases[item.name]?.trim() ?? "";
            const label = alias === "" ? item.name : alias;
            const status = t(item.online ? "picker.connected" : "picker.disconnected");
            const detail = `${item.name} · ${item.os} ${item.arch} · ${status}`;
            return (
              <button
                key={item.name}
                type="button"
                role="listitem"
                className={styles.choice}
                disabled={!item.online}
                title={detail}
                aria-label={`${label} (${detail})`}
                data-chosen={item.name === client?.name}
                data-machine={item.name}
                onClick={() => setChosen(item.name)}
              >
                <span className={styles.machineName}>{label}</span>
                <span className={styles.dot} data-online={item.online} aria-hidden="true" />
              </button>
            );
          })}
        </div>
      </Step>
      {client === null ? children(null, null) : <FolderStep key={client.name} client={client} projects={projects} then={children} />}
    </div>
  );
};
