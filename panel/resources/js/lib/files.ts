import type { IconName } from '@/components/icon';
import { ask, download } from '@/lib/request';
import type { App } from '@/types';

/** The app of what somebody uploads by hand. No machine uses it. */
export const ARCHIVES = 'archives';

/** Without what was removed, and without the app for uploads before there is anything in it. */
export const isOnShelf = ({ name, backups }: App) =>
    backups.removed_ms === null && (name !== ARCHIVES || backups.count > 0);

/** A file or folder. `part` is where the backup has it: `files`, or the name of a database. */
export type Place = { part: string; folder: string; name: string };

export type Entry = Place & {
    /** `dir`, `file`, `symlink` or something special. */
    kind: string;
    size: number;
    time_ms: number;
    /** The first and the last backup with this version. */
    first: number;
    last: number;
};

/** One of the last search, with the newest version. */
export type Found = Entry & { machine: string; versions: number };

export type Change = Place & {
    change: 'added' | 'removed' | 'changed';
    before: number | null;
    after: number | null;
};

const PICTURES = /\.(png|jpe?g|gif|webp|avif|ico)$/i;

export const isPicture = (name: string) => PICTURES.test(name);

export const pathOf = ({ folder, name }: Place) => (folder === '/' ? `/${name}` : `${folder}/${name}`);

/** The files of an upload can be in several parts, such as `files-2`. */
export const isDatabase = ({ part }: Place) => !/^files(-\d+)?$/.test(part);

/** The vault puts nothing else into a download, such as a link to another file. */
export const canDownload = ({ kind }: { kind: string }) => kind === 'dir' || kind === 'file';

/** What a folder stands for is everything in it, from every part. */
export type Choice = { part?: string; path: string; size?: number };

export const choiceOf = (place: Place & { kind?: string; size?: number }): Choice =>
    place.kind === 'dir' ? { path: pathOf(place) } : { part: place.part, path: pathOf(place), size: place.size };

export const keyOf = ({ part = '', path }: Choice) => `${part}\0${path}`;

export type Look = { icon: IconName; colour: string };

export function lookOf(place: Place & { kind?: string }): Look {
    if (place.kind === 'dir') return { icon: 'folder', colour: 'bg-blue' };
    if (isDatabase(place)) return { icon: 'machine', colour: 'bg-lilac' };
    return isPicture(place.name) ? { icon: 'picture', colour: 'bg-mint' } : { icon: 'file', colour: 'bg-orange' };
}

/** Where the browser gets files from the vault itself. */
export async function orderFiles(
    app: string,
    backup: number,
    format: 'zip' | 'tar' | 'file' | 'view',
    choices: Choice[],
): Promise<string> {
    const places = choices.map(({ part, path }) => ({ part, path }));
    const { ticket } = await ask<{ ticket: string }>(`/apps/${app}/backups/${backup}/tickets`, {
        method: 'post',
        data: { format, places },
    });
    return `/-/files/${ticket}/${format}`; // the vault says what it is called
}

export async function downloadFiles(app: string, backup: number, format: 'zip' | 'tar', choices: Choice[]) {
    download(await orderFiles(app, backup, format, choices));
}

export async function downloadFile(app: string, backup: number, place: Place) {
    download(await orderFiles(app, backup, 'file', [choiceOf(place)]));
}

/** What the command line needs to get the same files back on a machine. */
export function commandOf(app: string, backup: number, choices: Choice[]): string {
    const only = choices.map(({ path }) => ` --only '${path.replaceAll("'", `'\\''`)}'`);
    return `respaldo restore ${app} ${backup} --target back${only.join('')}`;
}
