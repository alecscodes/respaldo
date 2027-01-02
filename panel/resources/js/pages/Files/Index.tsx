import { router, usePage } from '@inertiajs/react';
import { type MouseEvent, type ReactNode, type SubmitEvent, useCallback, useEffect, useState } from 'react';

import { ChoiceBar } from '@/components/files/choice-bar';
import { Details } from '@/components/files/details';
import { type Row, Rows } from '@/components/files/rows';
import { Tree } from '@/components/files/tree';
import { Button } from '@/components/ui/button';
import { Field, SelectField } from '@/components/ui/field';
import { SidePanel } from '@/components/ui/side-panel';
import { AppLayout } from '@/layouts/app-layout';
import {
    ARCHIVES,
    canDownload,
    type Change,
    type Choice,
    choiceOf,
    type Entry,
    type Found,
    isDatabase,
    keyOf,
    lookOf,
    pathOf,
    type Place,
} from '@/lib/files';
import { countOf, formatBytes, nameOf, useDates } from '@/lib/format';
import { loadMore, useList } from '@/lib/lists';
import { useIsWide } from '@/lib/screen';
import type { Backup } from '@/types';

/** What the address says is shown: a folder, what is different from an earlier backup, or a search. */
type View = { backup?: number; path?: string; since?: number; text?: string };
type Opened = { place: Place; machine: string; number: number };

const CHANGES = {
    added: { word: 'New', colour: 'bg-mint' },
    removed: { word: 'Gone', colour: 'bg-pink' },
    changed: { word: 'Different', colour: 'bg-yellow' },
};

const viewIn = (url: string): View => {
    const query = new URLSearchParams(url.split('?')[1]);
    const numberOf = (name: string) => Number(query.get(name)) || undefined;
    return {
        backup: numberOf('backup'),
        path: query.get('path') ?? undefined,
        since: numberOf('since'),
        text: query.get('text') ?? undefined,
    };
};

const addressOf = (app: string, view: View) => {
    const facts = Object.entries(view).filter(([, value]) => value !== undefined);
    return `/apps/${app}/files?${new URLSearchParams(facts.map(([name, value]) => [name, String(value)]))}`;
};

const wordsOf = (status: number, message: string) =>
    status === 404
        ? 'The vault has not listed these files yet. That takes a few minutes after a backup, and this page asks again by itself.'
        : `${message} This page asks again by itself.`;

export default function Index({ name: app, backups }: { name: string; backups: Backup[] }) {
    const { url } = usePage();
    const { moment } = useDates();
    const isWide = useIsWide();
    const view = viewIn(url);
    const backup = backups.find(({ number }) => number === view.backup) ?? backups.at(-1);
    const number = backup?.number ?? 0;
    const isFolder = view.text === undefined && view.since === undefined;
    const path = view.path ?? '/';
    const [isStarting, setIsStarting] = useState(view.path === undefined);
    const [opened, setOpened] = useState<Opened>();
    const [choices, setChoices] = useState<Map<string, Choice>>(new Map());

    const go = (next: View) => {
        setIsStarting(false);
        setOpened(undefined);
        if (next.backup !== number) setChoices(new Map()); // a download is from one backup
        router.push({ url: addressOf(app, next), preserveState: true, preserveScroll: true });
    };
    const linkTo = (target: string, content: ReactNode, className: string, of = number) => {
        const next = { backup: of, path: target };
        const follow = (event: MouseEvent) => {
            if (event.ctrlKey || event.metaKey || event.shiftKey) return; // for a new tab
            event.preventDefault();
            go(next);
        };
        const isHere = isFolder && target === path && of === number;
        return (
            <a
                href={addressOf(app, next)}
                onClick={follow}
                aria-current={isHere ? 'true' : undefined}
                className={className}
            >
                {content}
            </a>
        );
    };

    if (backup === undefined) {
        return (
            <AppLayout>
                <h1 className="heading text-[32px]">Files of {app}</h1>
                <p className="mt-4">There is no backup yet.</p>
            </AppLayout>
        );
    }

    const search = (event: SubmitEvent<HTMLFormElement>) => {
        event.preventDefault();
        const text = String(new FormData(event.currentTarget).get('text'));
        go(text === '' ? { backup: number, path } : { backup: number, text });
    };
    const earlier = backups.filter((other) => other.machine === backup.machine && other.number < number).toReversed();
    const labelOf = (one: Backup) =>
        `${moment(one.time_ms)}, ${app === ARCHIVES ? one.label : nameOf(one.machine)}, No. ${one.number}`;
    const folders = `/apps/${app}/backups/${number}/files?path=`;
    const details = opened !== undefined && (
        <Details
            key={`${opened.number} ${opened.place.part} ${pathOf(opened.place)}`}
            app={app}
            backups={backups}
            linkTo={linkTo}
            {...opened}
        />
    );

    let list: ReactNode;
    if (view.text !== undefined) {
        list = <SearchList app={app} text={view.text} onOpen={setOpened} />;
    } else if (view.since !== undefined) {
        list = <ChangeList app={app} since={view.since} backup={backup} onOpen={setOpened} />;
    } else {
        list = (
            <FolderList
                key={`${number} ${path}`}
                address={folders + encodeURIComponent(path)}
                backup={backup}
                path={path}
                choices={choices}
                onChoose={setChoices}
                onGo={(target) => go({ backup: number, path: target })}
                onSkip={
                    isStarting
                        ? (target) =>
                              router.replace({
                                  url: addressOf(app, { backup: number, path: target }),
                                  preserveState: true,
                              })
                        : undefined
                }
                onOpen={setOpened}
            />
        );
    }

    return (
        <AppLayout>
            <div className="grid gap-5">
                <h1 className="heading text-[32px] break-words">Files of {app}</h1>
                <div className="grid items-end gap-4 md:grid-cols-3">
                    <SelectField
                        label="Backup"
                        value={number}
                        onChange={(event) => go({ backup: Number(event.target.value), path })}
                    >
                        {backups.toReversed().map((one) => (
                            <option key={one.number} value={one.number}>
                                {labelOf(one)}
                            </option>
                        ))}
                    </SelectField>
                    <SelectField
                        label="What is different from"
                        value={view.since ?? ''}
                        disabled={earlier.length === 0}
                        onChange={(event) =>
                            go({ backup: number, path, since: Number(event.target.value) || undefined })
                        }
                    >
                        <option value="">{earlier.length === 0 ? 'No earlier backup' : 'Choose a backup'}</option>
                        {earlier.map((one) => (
                            <option key={one.number} value={one.number}>
                                {labelOf(one)}
                            </option>
                        ))}
                    </SelectField>
                    <form onSubmit={search} role="search" className="flex items-end gap-2">
                        <div className="flex-1">
                            <Field
                                key={view.text}
                                label="Search in all backups"
                                name="text"
                                type="search"
                                minLength={2}
                                maxLength={1000}
                                defaultValue={view.text}
                            />
                        </div>
                        <Button type="submit" variant="quiet">
                            Search
                        </Button>
                    </form>
                </div>
                <div className="grid items-start gap-6 xl:grid-cols-[190px_minmax(0,1fr)_280px]">
                    <Tree address={folders} path={path} linkTo={linkTo} />
                    <div className="grid gap-3">
                        {isFolder && <Crumbs app={app} path={path} linkTo={linkTo} />}
                        {list}
                        {isFolder && choices.size > 0 && (
                            <ChoiceBar
                                app={app}
                                backup={number}
                                choices={[...choices.values()]}
                                onClear={() => setChoices(new Map())}
                            />
                        )}
                    </div>
                    {isWide && (
                        <div aria-live="polite">
                            {details || <p className="text-muted">Click a file to see it here.</p>}
                        </div>
                    )}
                </div>
            </div>
            {!isWide && opened !== undefined && (
                <SidePanel title={opened.place.name} onClose={() => setOpened(undefined)}>
                    {details}
                </SidePanel>
            )}
        </AppLayout>
    );
}

type LinkTo = (path: string, content: ReactNode, className: string) => ReactNode;

const Crumbs = ({ app, path, linkTo }: { app: string; path: string; linkTo: LinkTo }) => {
    const names = path.split('/').filter(Boolean);
    const link = 'break-all underline-offset-4 hover:underline aria-[current]:text-ink';
    return (
        <nav aria-label="Path">
            <ol className="heading flex flex-wrap gap-x-2 text-muted">
                <li>{linkTo('/', app, link)}</li>
                {names.map((name, depth) => {
                    const own = `/${names.slice(0, depth + 1).join('/')}`;
                    return (
                        <li key={own} className="flex gap-2">
                            <span aria-hidden="true">›</span>
                            {linkTo(own, name, link)}
                        </li>
                    );
                })}
            </ol>
        </nav>
    );
};

type ListProps<T> = {
    address: string;
    label: string;
    empty: string;
    rowOf: (item: T) => Row;
    onOpen: (item: T) => void;
    onChoose?: (item: T) => void;
    onUp?: () => void;
};

/** A list of the server with the words for when it is empty, late or not there. */
function ServerRows<T>({ address, label, empty, rowOf, onOpen, onChoose, onUp }: ListProps<T>) {
    const { items, isComplete, problem } = useList<T>(address);
    const onEnd = useCallback(() => void loadMore(address), [address]);
    return (
        <>
            <p role="status" className="font-semibold empty:hidden">
                {problem !== undefined && wordsOf(problem.status, problem.message)}
                {problem === undefined && items.length === 0 && (isComplete ? empty : 'Loading')}
            </p>
            {items.length > 0 && (
                <Rows
                    key={address}
                    label={label}
                    count={items.length}
                    rowAt={(index) => rowOf(items[index])}
                    hasMore={!isComplete}
                    onEnd={onEnd}
                    onOpen={(index) => onOpen(items[index])}
                    onChoose={onChoose && ((index) => onChoose(items[index]))}
                    onUp={onUp}
                />
            )}
        </>
    );
}

type FolderProps = {
    address: string;
    backup: Backup;
    path: string;
    choices: Map<string, Choice>;
    onChoose: (choices: Map<string, Choice>) => void;
    onGo: (path: string) => void;
    /** At the start, to go past folders that only have one folder, such as `/home`. */
    onSkip?: (path: string) => void;
    onOpen: (opened: Opened) => void;
};

const parentOf = (path: string) => path.slice(0, path.lastIndexOf('/')) || '/';

const FolderList = ({ address, backup, path, choices, onChoose, onGo, onSkip, onOpen }: FolderProps) => {
    const { items, isComplete } = useList<Entry>(address);
    const { number, machine } = backup;
    const files = items.filter((entry) => !isDatabase(entry));
    const only = files.length === 1 && files[0].kind === 'dir' ? pathOf(files[0]) : undefined;

    useEffect(() => {
        if (only !== undefined) onSkip?.(only);
    }, [only, onSkip]);

    const isChosen = (choice: Choice) => choices.has(keyOf(choice));
    const isCovered = (target: string): boolean =>
        isChosen({ path: target }) || (target !== '/' && isCovered(parentOf(target)));
    const isAround = isCovered(path);

    const toggle = (...toggled: Choice[]) => {
        const isRemoving = toggled.every(isChosen);
        // A folder stands for everything in it.
        const kept = [...choices.values()].filter(
            (choice) => !toggled.some(({ part, path: own }) => part === undefined && choice.path.startsWith(`${own}/`)),
        );
        const next = new Map(kept.map((choice) => [keyOf(choice), choice]));
        for (const choice of toggled) {
            if (isRemoving) next.delete(keyOf(choice));
            else next.set(keyOf(choice), choice);
        }
        onChoose(next);
    };

    const rowOf = (entry: Entry): Row => {
        const isOnlyHere = entry.kind === 'file' && entry.first === number && entry.last === number;
        return {
            ...lookOf(entry),
            name: entry.name,
            more: isDatabase(entry) ? 'Database' : isOnlyHere ? 'Only in this backup' : undefined,
            end: entry.kind === 'dir' ? undefined : formatBytes(entry.size),
            choice: !canDownload(entry) ? undefined : isAround ? 'covered' : isChosen(choiceOf(entry)) ? 'yes' : 'no',
        };
    };
    // The top folder itself cannot be chosen, so everything in it has to be known. An upload can have 10000 files there.
    const isTop = path === '/';
    const everything = isTop ? items.filter(canDownload).map(choiceOf) : [{ path }];
    useEffect(() => {
        if (isTop && items.length > 0) void loadMore(address);
    }, [isTop, items, address]);
    return (
        <>
            {items.length > 0 && (
                <label className="flex items-center gap-3 px-2 font-bold">
                    <input
                        type="checkbox"
                        checked={isAround || everything.every(isChosen)}
                        disabled={(isAround && !isChosen({ path })) || (isTop && !isComplete)}
                        onChange={() => toggle(...everything)}
                    />
                    Everything in this folder
                </label>
            )}
            <ServerRows<Entry>
                address={address}
                label={`Files in ${path}`}
                empty="This folder is empty, or not in this backup."
                rowOf={rowOf}
                onOpen={(entry) =>
                    entry.kind === 'dir' ? onGo(pathOf(entry)) : onOpen({ place: entry, machine, number })
                }
                onChoose={(entry) => !isAround && canDownload(entry) && toggle(choiceOf(entry))}
                onUp={isTop ? undefined : () => onGo(parentOf(path))}
            />
        </>
    );
};

const SearchList = ({ app, text, onOpen }: { app: string; text: string; onOpen: (opened: Opened) => void }) => {
    const { moment } = useDates();
    return (
        <>
            <h2 className="heading text-xl break-words">Names with “{text}” in all backups</h2>
            <ServerRows<Found>
                address={`/apps/${app}/found-files?text=${encodeURIComponent(text)}`}
                label="Found files"
                empty="Nothing has this in its name."
                rowOf={(found) => ({
                    ...lookOf(found),
                    name: found.name,
                    more: `${found.folder}, ${nameOf(found.machine)}`,
                    end:
                        found.kind === 'dir' ? undefined : (
                            <>
                                {formatBytes(found.size)}, {moment(found.time_ms)}
                                {found.versions > 1 && (
                                    <span className="block">{countOf(found.versions, 'version')}</span>
                                )}
                            </>
                        ),
                })}
                onOpen={(found) => onOpen({ place: found, machine: found.machine, number: found.last })}
            />
        </>
    );
};

type ChangeProps = { app: string; since: number; backup: Backup; onOpen: (opened: Opened) => void };

const ChangeList = ({ app, since, backup, onOpen }: ChangeProps) => {
    const { number, machine } = backup;
    const sizes = ({ before, after }: Change) =>
        [before, after]
            .filter((size) => size !== null)
            .map(formatBytes)
            .join(' → ');
    return (
        <>
            <h2 className="heading text-xl">
                From backup {since} to backup {number}
            </h2>
            <ServerRows<Change>
                address={`/apps/${app}/backups/${since}/comparisons/${number}?`}
                label="What is different"
                empty="Nothing is different."
                rowOf={(change) => ({
                    icon: lookOf(change).icon,
                    colour: CHANGES[change.change].colour,
                    name: change.name,
                    more: `${CHANGES[change.change].word}, in ${change.folder}`,
                    end: sizes(change),
                })}
                onOpen={(change) =>
                    onOpen({ place: change, machine, number: change.change === 'removed' ? since : number })
                }
            />
        </>
    );
};
