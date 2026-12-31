import { router } from '@inertiajs/react';
import { type ReactNode, useState } from 'react';

import { Cassette, CassetteLine } from '@/components/cassette';
import { CopyBox } from '@/components/copy-box';
import { Preview } from '@/components/files/preview';
import { Icon } from '@/components/icon';
import { Button } from '@/components/ui/button';
import { FieldError } from '@/components/ui/field';
import {
    ARCHIVES,
    canDownload,
    choiceOf,
    commandOf,
    downloadFile,
    downloadFiles,
    type Entry,
    pathOf,
    type Place,
} from '@/lib/files';
import { formatBytes, nameOf, useDates } from '@/lib/format';
import { useList } from '@/lib/lists';
import type { Problem } from '@/lib/request';
import type { Backup } from '@/types';

const MOST_SHOWN = 10 * 1024 ** 2;

type Props = {
    app: string;
    backups: Backup[];
    place: Place;
    machine: string;
    /** The backup in which somebody found it. */
    number: number;
    /** A link to a folder of a backup. */
    linkTo: (path: string, content: ReactNode, className: string, backup: number) => ReactNode;
};

/** One file or folder, with all its versions. */
export function Details({ app, backups, place, machine, number, linkTo }: Props) {
    const { moment } = useDates();
    const query = new URLSearchParams({ machine: nameOf(machine), part: place.part, path: pathOf(place) });
    const { items: versions, problem } = useList<Entry>(`/apps/${app}/versions?${query}`);
    const found = versions.findLastIndex((version) => version.first <= number);
    const [chosen, setChosen] = useState<number>();
    const [isShown, setIsShown] = useState(false);
    const [failure, setFailure] = useState<string>();
    const index = chosen ?? Math.max(found, 0);
    const version = versions.at(index);
    if (version === undefined) return <p role="status">{problem?.message ?? 'Loading'}</p>;

    const isFolder = version.kind === 'dir';
    const isFile = version.kind === 'file';
    const isOnlyOne = version.first === version.last;
    // The one in which it was found, if it has this version, because the others can be deleted earlier.
    const source = version.first <= number && number <= version.last ? number : version.last;
    const only = isOnlyOne && !isFolder ? backups.find((backup) => backup.number === source) : undefined;
    const attempt = (action: Promise<void>) => {
        setFailure(undefined);
        action.catch((error: Problem) => setFailure(error.message));
    };
    const save = () =>
        attempt(isFile ? downloadFile(app, source, version) : downloadFiles(app, source, 'zip', [choiceOf(version)]));

    return (
        <div className="grid content-start gap-4">
            <Cassette colour="bg-mint">
                <h2 className="heading text-xl break-words">{place.name}</h2>
                <dl>
                    {!isFolder && <CassetteLine name="Size">{formatBytes(version.size)}</CassetteLine>}
                    <CassetteLine name="Changed">{moment(version.time_ms)}</CassetteLine>
                    {!isFolder && (
                        <CassetteLine name="Versions">
                            {versions.length === 1 ? 'only this one' : versions.length}
                        </CassetteLine>
                    )}
                    <CassetteLine name={isOnlyOne ? 'Only in backup' : 'In backups'}>
                        {isOnlyOne ? version.first : `${version.first} to ${version.last}`}
                    </CassetteLine>
                </dl>
            </Cassette>
            {versions.length > 1 && !isFolder && (
                <label className="grid gap-2 font-bold">
                    Version {index + 1} of {versions.length}
                    <input
                        type="range"
                        min={0}
                        max={versions.length - 1}
                        value={index}
                        aria-valuetext={`Version ${index + 1}, changed ${moment(version.time_ms)}`}
                        onChange={(event) => setChosen(event.target.valueAsNumber)}
                        className="w-full accent-orange"
                    />
                </label>
            )}
            <div className="flex flex-wrap gap-3">
                {canDownload(version) ? (
                    <Button variant="primary" onClick={save}>
                        <Icon name="download" />
                        {isFolder ? 'Download as ZIP' : 'Download'}
                    </Button>
                ) : (
                    <p>This is not a file with content, so it cannot be downloaded. A restore on a machine has it.</p>
                )}
                {isFile && version.size <= MOST_SHOWN && (
                    <Button variant="quiet" onClick={() => setIsShown(true)}>
                        Look at it
                    </Button>
                )}
            </div>
            <FieldError>{failure}</FieldError>
            {only !== undefined && (
                <div className="outline-block grid justify-items-start gap-3 p-3">
                    <p>
                        {only.trashed !== null && 'The only backup with this version is in the trash.'}
                        {only.trashed === null && only.keep && 'You keep the only backup with this version.'}
                        {only.trashed === null &&
                            !only.keep &&
                            'This version is only in one backup. It is gone when that is deleted.'}
                    </p>
                    {only.trashed === null && !only.keep && (
                        <Button
                            variant="quiet"
                            onClick={() =>
                                router.post(`/apps/${app}/backups/${source}/keep`, {}, { preserveScroll: true })
                            }
                        >
                            <Icon name="pin" />
                            Keep backup {source}
                        </Button>
                    )}
                </div>
            )}
            <p className="text-sm break-all text-muted">
                {linkTo(place.folder, `In ${place.folder}`, 'underline', source)}
            </p>
            {app !== ARCHIVES && (
                <details>
                    <summary className="font-bold">Get it back on a machine</summary>
                    <div className="mt-3">
                        <CopyBox text={commandOf(app, source, [choiceOf(version)])} />
                    </div>
                </details>
            )}
            {isShown && <Preview app={app} backup={source} place={version} onClose={() => setIsShown(false)} />}
        </div>
    );
}
