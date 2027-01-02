import { router } from '@inertiajs/react';
import { useState } from 'react';

import { ConfirmedAction } from '@/components/confirmed-action';
import { CopyBox } from '@/components/copy-box';
import { Icon } from '@/components/icon';
import { Sign, type SignName, WORDS } from '@/components/sign';
import { Button, LinkButton } from '@/components/ui/button';
import { SidePanel } from '@/components/ui/side-panel';
import { endOfTrash, formatBytes, nameOf, useDates } from '@/lib/format';
import type { Backup } from '@/types';

const signOf = (backup: Backup): SignName => {
    if (backup.trashed !== null) return 'trash';
    if (backup.keep) return 'kept';
    return backup.warnings ? 'warnings' : 'done';
};

const textOf = (backup: Backup) => backup.label ?? (backup.warnings ? 'Some files could not be read' : 'Backup');

/** The most useful number that is known about it. */
const endOf = ({ number, size, added }: Backup, frees: Map<number, number>) => {
    if (frees.has(number)) return `frees ${formatBytes(frees.get(number) ?? 0)}`;
    if (size === null) return `No. ${number}`;
    return added ? `${formatBytes(size)}, ${formatBytes(added)} new` : formatBytes(size);
};

type Props = {
    app: string;
    /** Newest first. */
    backups: Backup[];
    /** By number, once it was measured. */
    frees: Map<number, number>;
    isRemoved: boolean;
};

const Details = ({
    app,
    backup,
    frees,
    isRemoved,
    onClose,
}: Omit<Props, 'backups'> & { backup: Backup; onClose: () => void }) => {
    const { day, moment } = useDates();
    const [asksFor, setAsksFor] = useState<'trash' | 'unkeep'>();
    const isUpload = nameOf(backup.machine) === 'upload';
    const address = `/apps/${app}/backups/${backup.number}`;
    const options = { preserveScroll: true, onSuccess: onClose };

    if (asksFor === 'trash') {
        return (
            <ConfirmedAction
                title={`Move backup ${backup.number} to the trash?`}
                button="Move to the trash"
                method="post"
                action={`${address}/trash`}
                onClose={onClose}
            >
                <p>It is deleted for good 7 days later. Until then you can take it back.</p>
            </ConfirmedAction>
        );
    }
    if (asksFor === 'unkeep') {
        return (
            <ConfirmedAction
                title={`Stop keeping backup ${backup.number}?`}
                button="Stop keeping it"
                method="delete"
                action={`${address}/keep`}
                onClose={onClose}
            >
                <p>Then it goes to the trash like any other backup when its time comes.</p>
            </ConfirmedAction>
        );
    }

    return (
        <SidePanel title={`${moment(backup.time_ms)}`} onClose={onClose}>
            <p className="flex items-center gap-2 font-bold">
                <Sign name={signOf(backup)} isLabelled />
                {WORDS[signOf(backup)]}
            </p>
            <p>
                Backup {backup.number}, {isUpload ? 'uploaded by hand' : `made by ${nameOf(backup.machine)}`}
                {backup.size !== null && `. All files together have ${formatBytes(backup.size)}`}
                {!!backup.added && `, and ${formatBytes(backup.added)} of that was new`}.
            </p>
            {backup.label !== null && <p className="font-bold">{backup.label}</p>}
            {backup.warnings && <p>Some files could not be read. All others are in this backup.</p>}
            {backup.trashed !== null && <p>It is deleted for good on {day(endOfTrash(backup.trashed.age_ms))}.</p>}
            {frees.has(backup.number) && <p>Without it, {formatBytes(frees.get(backup.number) ?? 0)} would be free.</p>}
            <h3 className="heading mt-2">Get it back</h3>
            <LinkButton href={`/apps/${app}/files?backup=${backup.number}`}>
                <Icon name="folder" />
                Open its files
            </LinkButton>
            {!isUpload && (
                <>
                    <p>
                        Or run this on a machine of this app. It copies the backup into a new folder called back, and
                        changes nothing else.
                    </p>
                    <CopyBox text={`respaldo restore ${app} ${backup.number} --target back`} />
                </>
            )}
            {!isRemoved && (
                <div className="mt-2 flex flex-wrap gap-3 border-t-2 border-soft pt-5">
                    {backup.trashed !== null && (
                        <Button variant="primary" onClick={() => router.delete(`${address}/trash`, options)}>
                            Take it back and keep it
                        </Button>
                    )}
                    {backup.trashed === null && backup.keep && (
                        <Button variant="quiet" onClick={() => setAsksFor('unkeep')}>
                            Stop keeping it
                        </Button>
                    )}
                    {backup.trashed === null && !backup.keep && (
                        <>
                            <Button variant="primary" onClick={() => router.post(`${address}/keep`, {}, options)}>
                                Keep it
                            </Button>
                            <Button variant="quiet" onClick={() => setAsksFor('trash')}>
                                Move to the trash
                            </Button>
                        </>
                    )}
                </div>
            )}
        </SidePanel>
    );
};

export function Recordings({ app, backups, frees, isRemoved }: Props) {
    const { date, day, time } = useDates();
    const [openNumber, setOpenNumber] = useState<number>();
    const days = [...Map.groupBy(backups, (backup) => date(backup.time_ms))];
    const open = backups.find((backup) => backup.number === openNumber);

    return (
        <>
            {days.map(([key, made]) => (
                <div key={key} id={`day-${key}`} className="scroll-mt-6">
                    <h3 className="heading text-lg">{day(made[0].time_ms)}</h3>
                    <ul>
                        {made.map((backup) => (
                            <li key={backup.number} className="border-b-2 border-soft">
                                <button
                                    type="button"
                                    onClick={() => setOpenNumber(backup.number)}
                                    className="flex w-full items-center gap-3.5 rounded px-3 py-[13px] text-left hover:bg-soft"
                                >
                                    <Sign name={signOf(backup)} />
                                    <b className="heading">{time(backup.time_ms)}</b>
                                    <span className="min-w-0 flex-1 truncate">{textOf(backup)}</span>
                                    <span className="font-bold whitespace-nowrap">{endOf(backup, frees)}</span>
                                </button>
                            </li>
                        ))}
                    </ul>
                </div>
            ))}
            {open !== undefined && (
                <Details
                    app={app}
                    backup={open}
                    frees={frees}
                    isRemoved={isRemoved}
                    onClose={() => setOpenNumber(undefined)}
                />
            )}
        </>
    );
}
