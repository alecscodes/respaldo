import { Link, router, usePage } from '@inertiajs/react';
import { type SubmitEvent, useState } from 'react';

import { Picker } from '@/components/archives/picker';
import { Progress } from '@/components/archives/progress';
import { Icon } from '@/components/icon';
import { Row } from '@/components/row';
import { Section } from '@/components/section';
import { Button, LinkButton, SmallButton } from '@/components/ui/button';
import { Field, FieldError } from '@/components/ui/field';
import { SidePanel } from '@/components/ui/side-panel';
import { AppLayout } from '@/layouts/app-layout';
import { countOf, formatBytes, formatDuration, nameOf, useDates } from '@/lib/format';
import { MOST_FILES, type Picked } from '@/lib/picked';
import {
    continueUpload,
    forgetUpload,
    type OpenUpload,
    pauseUpload,
    resumeUpload,
    type Sending,
    startUpload,
    useUploads,
} from '@/lib/uploads';
import type { Backup } from '@/types';

const sizeOf = (picked: Picked[]) => picked.reduce((sum, { file }) => sum + file.size, 0);

/** The name of what was chosen, in the letters that a label can have. */
const labelOf = (picked: Picked[]) =>
    picked[0].path
        .split('/')[0]
        .replaceAll(/[,\p{Cc}]/gu, ' ')
        .slice(0, 100);

const textOf = ({ state, sent, size, secondsLeft }: Sending): string => {
    if (state === 'done') return 'Done, checked';
    if (state === 'checking') return 'Everything has arrived. The server saves it now, and you can close this page.';
    const progress = `${formatBytes(sent)} of ${formatBytes(size)}`;
    if (state === 'waiting') return `${progress}. The server saves this first, and then takes the rest.`;
    if (state !== 'sending') return `${progress}, ${state}`;
    return secondsLeft === undefined ? progress : `${progress}, ${formatDuration(secondsLeft)} left`;
};

/** An upload that this tab sends. */
const Running = ({ upload, onCancel }: { upload: Sending; onCancel: () => void }) => {
    const { id, label, state, size, sent, problem, backup } = upload;
    const actions = (
        <>
            {state === 'done' && (
                <>
                    <Link href={`/apps/archives/files?backup=${backup}`} className="font-bold underline">
                        Open its files
                    </Link>
                    <SmallButton onClick={() => forgetUpload(id)}>Hide</SmallButton>
                </>
            )}
            {(state === 'sending' || state === 'waiting') && (
                <SmallButton onClick={() => pauseUpload(id)}>Pause</SmallButton>
            )}
            {(state === 'paused' || state === 'stopped') && (
                <SmallButton onClick={() => resumeUpload(id)}>{state === 'paused' ? 'Go on' : 'Try again'}</SmallButton>
            )}
            {state !== 'done' && <SmallButton onClick={onCancel}>Cancel</SmallButton>}
        </>
    );
    return (
        <Progress name={label} share={size === 0 ? 1 : sent / size} isDone={state === 'done'} actions={actions}>
            <p>{textOf(upload)}</p>
            {problem !== undefined && (
                <p role="status" className="font-semibold text-alert">
                    {problem}
                </p>
            )}
        </Progress>
    );
};

/** An upload that the browser has forgotten. The files have to be chosen again, because it may not open them itself. */
const Interrupted = ({ upload, onCancel }: { upload: OpenUpload; onCancel: () => void }) => {
    const [isPicking, setIsPicking] = useState(false);
    const [failure, setFailure] = useState<string>();
    const { label, files, size, pieces, arrived, problem } = upload;
    const isComplete = arrived === pieces;
    const pick = (picked: Picked[]) => {
        setFailure(undefined);
        continueUpload(upload, picked).catch((error: Error) => setFailure(error.message));
    };
    const actions = (
        <>
            {!isComplete && <SmallButton onClick={() => setIsPicking(true)}>Go on</SmallButton>}
            <SmallButton onClick={onCancel}>Cancel</SmallButton>
        </>
    );
    return (
        <Progress name={label} share={isComplete ? 1 : arrived / pieces} actions={actions}>
            <p>
                {countOf(files, 'file')}, {formatBytes(size)}.{' '}
                {isComplete
                    ? 'Everything has arrived, and the server saves it now.'
                    : 'It is not sent from this page now. It waits for 7 days.'}
            </p>
            {problem !== null && <p className="font-semibold text-alert">{problem}</p>}
            {isPicking && (
                <SidePanel title={`Go on with ${label}`} onClose={() => setIsPicking(false)}>
                    <Picker title="Drop the same files here" onPick={pick}>
                        <p>Only what is missing is sent. The files must not have changed.</p>
                    </Picker>
                    <FieldError>{failure}</FieldError>
                </SidePanel>
            )}
        </Progress>
    );
};

const Cancel = ({ id, label, onClose }: { id: string; label: string; onClose: () => void }) => {
    const cancel = () => {
        pauseUpload(id);
        router.delete(`/archives/uploads/${id}`, {
            preserveScroll: true,
            onSuccess: () => forgetUpload(id),
            onFinish: onClose,
        });
    };
    return (
        <SidePanel title={`Cancel ${label}?`} onClose={onClose}>
            <p>What has arrived is deleted. The files on your computer stay as they are.</p>
            <Button variant="danger" onClick={cancel}>
                Cancel the upload
            </Button>
        </SidePanel>
    );
};

const NewUpload = ({ picked, onClose }: { picked: Picked[]; onClose: () => void }) => {
    const [failure, setFailure] = useState<string>();
    const [isStarting, setIsStarting] = useState(false);
    const submit = (event: SubmitEvent<HTMLFormElement>) => {
        event.preventDefault();
        setIsStarting(true);
        setFailure(undefined);
        startUpload(String(new FormData(event.currentTarget).get('label')), picked)
            .then(onClose, (error: Error) => setFailure(error.message))
            .finally(() => setIsStarting(false));
    };
    return (
        <SidePanel title={`${countOf(picked.length, 'file')}, ${formatBytes(sizeOf(picked))}`} onClose={onClose}>
            {picked.length > MOST_FILES ? (
                <p>One upload can have at most {MOST_FILES} files. Put them into one ZIP or TAR file first.</p>
            ) : (
                <form onSubmit={submit} className="grid gap-4">
                    <Field
                        label="Name"
                        hint="To find it again. Without commas."
                        name="label"
                        required
                        maxLength={100}
                        pattern="[^,]+"
                        defaultValue={labelOf(picked)}
                    />
                    <FieldError>{failure}</FieldError>
                    <Button type="submit" variant="primary" disabled={isStarting}>
                        Upload
                    </Button>
                </form>
            )}
        </SidePanel>
    );
};

export default function Index({ uploads, backups }: { uploads: OpenUpload[]; backups: Backup[] }) {
    const { moment } = useDates();
    const own = useUploads();
    const machines = usePage().props.shelf?.machines ?? [];
    const readers = machines.filter(({ apps }) => apps.map(nameOf).includes('archives'));
    const [picked, setPicked] = useState<Picked[]>([]);
    const [cancelled, setCancelled] = useState<{ id: string; label: string }>();
    const others = uploads.filter(({ id }) => own.every((upload) => upload.id !== id));
    const saved = backups.toReversed();
    return (
        <AppLayout>
            <div className="grid gap-9">
                <div className="grid gap-2">
                    <h1 className="heading text-[clamp(32px,4.4vw,60px)]">Archives</h1>
                    <p>
                        What you upload by hand, such as an old disk or a console. It is encrypted like every backup,
                        and never deleted by itself.
                    </p>
                    {readers.length > 0 && (
                        <p>
                            {readers.map(({ id }) => nameOf(id)).join(', ')} can also read all of it. You choose the
                            apps of each machine on the page{' '}
                            <Link href="/machines" className="font-bold underline">
                                Machines
                            </Link>
                            .
                        </p>
                    )}
                </div>
                {window.isSecureContext ? (
                    <Picker title="Drop files or folders here" onPick={setPicked}>
                        <p className="text-muted">You can close this page and continue later.</p>
                    </Picker>
                ) : (
                    <p role="alert" className="outline-block bg-orange scheme-light p-4 font-semibold text-ink">
                        A browser can only upload over HTTPS. Open the panel with its https address.
                    </p>
                )}
                {own.length + others.length > 0 && (
                    <Section title="On the way">
                        <ul className="grid gap-6">
                            {own.map((upload) => (
                                <Running key={upload.id} upload={upload} onCancel={() => setCancelled(upload)} />
                            ))}
                            {others.map((upload) => (
                                <Interrupted key={upload.id} upload={upload} onCancel={() => setCancelled(upload)} />
                            ))}
                        </ul>
                    </Section>
                )}
                <Section title="Uploaded by hand">
                    {saved.length === 0 && <p>Nothing yet.</p>}
                    <ul>
                        {saved.map(({ number, label, time_ms: time, size, trashed }) => (
                            <Row key={number}>
                                <b className="min-w-40 flex-1 break-words">{label}</b>
                                <span className="text-sm">
                                    {moment(time)}
                                    {size !== null && `, ${formatBytes(size)}`}
                                    {trashed !== null && ', in the trash'}
                                </span>
                                <LinkButton variant="quiet" href={`/apps/archives/files?backup=${number}`}>
                                    <Icon name="folder" />
                                    Files
                                </LinkButton>
                            </Row>
                        ))}
                    </ul>
                    {saved.length > 0 && (
                        <p>
                            <Link href="/apps/archives" className="font-bold underline">
                                Limit, trash and removal
                            </Link>
                        </p>
                    )}
                </Section>
            </div>
            {picked.length > 0 && <NewUpload picked={picked} onClose={() => setPicked([])} />}
            {cancelled !== undefined && <Cancel {...cancelled} onClose={() => setCancelled(undefined)} />}
        </AppLayout>
    );
}
