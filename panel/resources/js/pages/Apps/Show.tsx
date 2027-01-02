import { Form, router, usePage } from '@inertiajs/react';
import { useState } from 'react';
import { flushSync } from 'react-dom';

import { Calendar } from '@/components/app/calendar';
import { Recordings } from '@/components/app/recordings';
import { type Preview, RetentionChoice, sentenceOf } from '@/components/app/retention';
import { Schedule } from '@/components/app/schedule';
import { Cassette, CassetteLine } from '@/components/cassette';
import { ConfirmedAction } from '@/components/confirmed-action';
import { CopyBox } from '@/components/copy-box';
import { Icon } from '@/components/icon';
import { Section } from '@/components/section';
import { Sign, WORDS } from '@/components/sign';
import { Button, LinkButton, SmallButton } from '@/components/ui/button';
import { Field } from '@/components/ui/field';
import { AppLayout } from '@/layouts/app-layout';
import { useColours } from '@/lib/colours';
import { ARCHIVES } from '@/lib/files';
import { MB_PER_GB, countOf, endOfTrash, formatBytes, nameOf, useDates } from '@/lib/format';
import { isBusy, usePollWhile } from '@/lib/poll';
import type { App, AppReport, Backup, Shelf } from '@/types';

type Props = {
    name: string;
    /** Oldest first. */
    backups: Backup[];
    previews: Preview[];
    /** Only when somebody asked for it, because the server has to count. */
    space?: { backup: number; frees: number }[];
};

const PAGE = 14;

const scheduleOf = (at: string[]) => (at.length > 0 ? `every day at ${at.join(', ')}` : 'only when you ask');

/** What every machine that has this app says about it. */
const reportsOf = (app: App, shelf: Shelf): { machine: string; report: AppReport }[] =>
    shelf.machines.flatMap(({ id, report }) => {
        const own = report?.apps[app.id];
        return own === undefined ? [] : [{ machine: nameOf(id), report: own }];
    });

const PathList = ({ name, paths }: { name: string; paths: string[] }) =>
    paths.length > 0 && (
        <div>
            <dt className="font-bold">{name}</dt>
            <dd>
                <ul className="font-mono text-sm">
                    {paths.map((path) => (
                        <li key={path} className="break-all">
                            {path}
                        </li>
                    ))}
                </ul>
            </dd>
        </div>
    );

const Contents = ({ reports }: { reports: ReturnType<typeof reportsOf> }) => {
    const { moment } = useDates();
    return (
        <Section title="What it records">
            {reports.length === 0 && <p>No machine has said yet what it backs up. It does so when cron starts it.</p>}
            {reports.map(({ machine, report }) => (
                <dl key={machine} className="outline-block grid gap-3 p-4">
                    <div>
                        <dt className="heading">{machine}</dt>
                        <dd>{report.next === null ? 'Only when you ask' : `Next at ${moment(report.next * 1000)}`}</dd>
                    </div>
                    <PathList name="Folders" paths={report.paths} />
                    <PathList name="Left out" paths={report.exclude} />
                    <PathList name="Databases" paths={report.databases} />
                </dl>
            ))}
            <p className="text-sm text-muted">
                This is what the machine says. It can only be changed on the machine itself, in
                ~/.config/respaldo/config.toml.
            </p>
        </Section>
    );
};

/** What the vault stops deleting for, until the owner has looked at it. */
const Alarms = ({ app }: { app: App }) => {
    const [trusted, setTrusted] = useState<string>();
    const [isAccepting, setIsAccepting] = useState(false);
    const copied = app.notices.find((notice) => notice.kind === 'copied-key');
    const changes = app.notices.filter(({ kind }) => kind === 'damaged' || kind === 'many-changes');
    const box = 'outline-block grid scheme-light justify-items-start gap-3 bg-orange p-4 text-ink';
    return (
        <>
            {copied !== undefined && (
                <div role="alert" className={box}>
                    <p className="font-semibold">{copied.text}</p>
                    {Object.entries(app.backups.suspects).map(([machine, last]) => (
                        <SmallButton key={machine} onClick={() => setTrusted(nameOf(machine))}>
                            I know why, {nameOf(machine)} is safe. Its last backup is No. {last}
                        </SmallButton>
                    ))}
                </div>
            )}
            {changes.length > 0 && (
                <div role="alert" className={box}>
                    {changes.map(({ text }) => (
                        <p key={text} className="font-semibold">
                            {text}
                        </p>
                    ))}
                    <p>Until you accept this, no old backup is deleted. You can still get everything back.</p>
                    <SmallButton onClick={() => setIsAccepting(true)}>I have looked, accept it</SmallButton>
                </div>
            )}
            {trusted !== undefined && (
                <ConfirmedAction
                    title={`Is ${trusted} safe?`}
                    button="Yes, end the alarm"
                    method="post"
                    action={`/apps/${app.name}/trusted-machines/${trusted}`}
                    onClose={() => setTrusted(undefined)}
                >
                    <p>
                        For example, you put back a copy of the whole machine. If you are not sure, revoke the machine
                        and link it again.
                    </p>
                </ConfirmedAction>
            )}
            {isAccepting && (
                <ConfirmedAction
                    title="Are the new backups good?"
                    button="Yes, accept it"
                    method="post"
                    action={`/apps/${app.name}/acceptance`}
                    onClose={() => setIsAccepting(false)}
                >
                    <p>
                        Then old backups are deleted again when their time comes, also the last ones from before this.
                        If you still need one of them, keep it first.
                    </p>
                </ConfirmedAction>
            )}
        </>
    );
};

const Kit = ({ app }: { app: string }) => {
    const [isOpen, setIsOpen] = useState(false);
    return (
        <Section title="Recovery kit">
            <p>
                A text file with the password of this app and the keys of its machines. With it you can read the backups
                even without this panel.
            </p>
            <div>
                <Button variant="quiet" onClick={() => setIsOpen(true)}>
                    <Icon name="download" />
                    Get the kit
                </Button>
            </div>
            {isOpen && (
                <ConfirmedAction
                    title={`Recovery kit of ${app}`}
                    button="Download it"
                    method="get"
                    action={`/apps/${app}/kit`}
                    saveAs={`respaldo-${app}.txt`}
                    onClose={() => setIsOpen(false)}
                >
                    <p>Keep it like a password. Whoever has it and the backups can read all files in them.</p>
                </ConfirmedAction>
            )}
        </Section>
    );
};

const Space = ({ app, space, count }: { app: App; space: Props['space']; count: number }) => {
    const { errors } = usePage().props;
    const [isMeasuring, setIsMeasuring] = useState(false);
    const limitMb = app.backups.choice.limit_mb;
    return (
        <Section title="Space">
            <p>
                {app.space === null
                    ? 'The server has not measured it yet.'
                    : `${formatBytes(app.space.used)} used${app.space.limit === null ? '' : ` of ${formatBytes(app.space.limit)}`}.`}{' '}
                Backups share what did not change, so most of them are much smaller than the app.
            </p>
            <Form
                action={`/apps/${app.name}/limit`}
                method="put"
                options={{ preserveScroll: true }}
                className="grid justify-items-start gap-4"
            >
                <Field
                    label="Limit in GB"
                    hint="Leave it empty for the limit of the server. Above it, the server deletes what it can and tells you. New backups are still made."
                    name="limit_gb"
                    type="number"
                    min={1}
                    max={1_000_000}
                    defaultValue={limitMb === null ? '' : limitMb / MB_PER_GB}
                    error={errors.limit_gb}
                />
                <Button type="submit" variant="primary">
                    Save
                </Button>
            </Form>
            {space === undefined && count > 0 && (
                <div>
                    <Button
                        variant="quiet"
                        disabled={isMeasuring}
                        onClick={() =>
                            router.reload({
                                only: ['space'],
                                onStart: () => setIsMeasuring(true),
                                onFinish: () => setIsMeasuring(false),
                            })
                        }
                    >
                        {isMeasuring ? 'Measuring, this can take a minute' : 'Show what each backup would free'}
                    </Button>
                </div>
            )}
        </Section>
    );
};

const Actions = ({ app }: { app: App }) => {
    const options = { preserveScroll: true };
    const isAsked = app.backups.asked.length > 0;
    const critical = `/apps/${app.name}/critical`;
    return (
        <div className="grid gap-3">
            <div className="flex flex-wrap gap-3">
                <Button
                    variant="primary"
                    disabled={isBusy(app)}
                    onClick={() => router.post(`/apps/${app.name}/backup-requests`, {}, options)}
                >
                    <Icon name="record" />
                    Back up now
                </Button>
                <Button
                    variant="quiet"
                    aria-pressed={app.is_critical}
                    onClick={() =>
                        app.is_critical ? router.delete(critical, options) : router.post(critical, {}, options)
                    }
                >
                    {app.is_critical ? 'Critical: on' : 'Critical: off'}
                </Button>
            </div>
            <p className="text-sm text-muted">
                {app.running !== null
                    ? `${nameOf(app.running)} is recording now.`
                    : isAsked
                      ? `${app.backups.asked.map(nameOf).join(', ')} was asked, and starts within 5 minutes.`
                      : 'If a critical app fails, you hear it at once, also at night.'}
            </p>
        </div>
    );
};

export default function Show({ name, backups, previews, space }: Props) {
    const { shelf } = usePage().props;
    const colourOf = useColours();
    const [shown, setShown] = useState(PAGE);
    const [isRemoving, setIsRemoving] = useState(false);
    const { date, day } = useDates();
    const app = shelf?.apps.find((candidate) => candidate.name === name);
    usePollWhile(app !== undefined && isBusy(app), 'backups');
    if (!shelf || !app) return <AppLayout>{null}</AppLayout>;

    const isRemoved = app.backups.removed_ms !== null;
    const isArchive = name === ARCHIVES;
    const reports = reportsOf(app, shelf);
    const local = reports.filter(({ report }) => report.local);
    const retention = app.backups.choice.retention ?? shelf.default_retention;
    const newestFirst = backups.toReversed();
    const frees = new Map(space?.map((gain) => [gain.backup, gain.frees]));
    const { used, limit } = app.space ?? { used: 0, limit: null };

    const pick = (picked: string) => {
        const index = newestFirst.findLastIndex((backup) => date(backup.time_ms) === picked);
        flushSync(() => setShown(Math.max(shown, index + 1)));
        document.getElementById(`day-${picked}`)?.scrollIntoView({ behavior: 'smooth' });
    };

    return (
        <AppLayout>
            <div className="grid gap-10">
                {isRemoved && (
                    <div
                        role="alert"
                        className="outline-block flex scheme-light flex-wrap items-center gap-4 bg-orange p-4 text-ink"
                    >
                        <p className="flex-1 font-semibold">
                            {name} was removed. On {day(endOfTrash(app.backups.removed_ms ?? 0))} it is deleted for good,
                            with all its backups.
                        </p>
                        <Button onClick={() => router.delete(`/apps/${name}/removal`)}>Bring it back</Button>
                    </div>
                )}
                <Alarms app={app} />
                <div className="grid items-start gap-9 xl:grid-cols-[minmax(0,460px)_minmax(0,1fr)]">
                    <div className="grid gap-7">
                        <Cassette colour={colourOf(name)} used={limit ? Math.min(used / limit, 1) : undefined}>
                            <h1 className="heading text-[32px] break-words">{name}</h1>
                            <p className="mt-2 flex items-center gap-2 font-bold">
                                <Sign name={app.state} isLabelled />
                                {WORDS[app.state]}
                            </p>
                            <dl>
                                {isArchive ? (
                                    <CassetteLine name="Keeps">what you uploaded by hand</CassetteLine>
                                ) : (
                                    <>
                                        <CassetteLine name="Machine">
                                            {reports.map(({ machine }) => machine).join(', ') || 'none yet'}
                                        </CassetteLine>
                                        <CassetteLine name="Records">
                                            {scheduleOf(local[0]?.report.at ?? app.backups.choice.at)}
                                        </CassetteLine>
                                        <CassetteLine name="Keeps">{sentenceOf(retention)}</CassetteLine>
                                    </>
                                )}
                                <CassetteLine name="Tape used">
                                    {app.space === null ? 'not measured yet' : formatBytes(used)}
                                    {limit !== null && ` of ${formatBytes(limit)}`}
                                </CassetteLine>
                            </dl>
                        </Cassette>
                        {!isRemoved && !isArchive && <Actions app={app} />}
                        {backups.length > 0 && (
                            <div>
                                <LinkButton variant="quiet" href={`/apps/${name}/files`}>
                                    <Icon name="folder" />
                                    Open the files
                                </LinkButton>
                            </div>
                        )}
                        <Calendar
                            backups={backups}
                            todayIs={app.state === 'missing' || app.state === 'failed' ? app.state : undefined}
                            onPick={pick}
                        />
                    </div>
                    <Section title="Recordings">
                        {backups.length === 0 && !isArchive && (
                            <>
                                <p>There is none yet. Make the first one on the machine:</p>
                                <CopyBox text={`respaldo now ${name}`} />
                            </>
                        )}
                        <Recordings
                            app={name}
                            backups={newestFirst.slice(0, shown)}
                            frees={frees}
                            isRemoved={isRemoved}
                        />
                        {backups.length > shown && (
                            <div>
                                <Button variant="quiet" onClick={() => setShown(shown + PAGE)}>
                                    Show older, {countOf(backups.length - shown, 'more', 'more')}
                                </Button>
                            </div>
                        )}
                    </Section>
                </div>
                {!isRemoved && (
                    <div className="grid items-start gap-x-9 gap-y-10 border-t-[2.5px] border-ink pt-8 xl:grid-cols-2">
                        {!isArchive && local.length > 0 && (
                            <Section title="Schedule">
                                <p>
                                    {local.map(({ machine }) => machine).join(', ')} records {name}{' '}
                                    {scheduleOf(local[0].report.at)}. These times are in the config file on the machine,
                                    so they can only be changed there.
                                </p>
                            </Section>
                        )}
                        {!isArchive && local.length === 0 && <Schedule app={name} at={app.backups.choice.at} />}
                        {!isArchive && <RetentionChoice app={name} current={retention} previews={previews} />}
                        <Space app={app} space={space} count={backups.length} />
                        {!isArchive && <Contents reports={reports} />}
                        <Kit app={name} />
                        <Section title="Remove">
                            <p>
                                Its machines cannot use it any more, and after 7 days all its backups are deleted for
                                good.
                            </p>
                            <div>
                                <Button variant="danger" onClick={() => setIsRemoving(true)}>
                                    <Icon name="trash" />
                                    Remove {name}
                                </Button>
                            </div>
                        </Section>
                    </div>
                )}
            </div>
            {isRemoving && (
                <ConfirmedAction
                    title={`Remove ${name}?`}
                    button={`Remove ${name}`}
                    method="delete"
                    action={`/apps/${name}`}
                    onClose={() => setIsRemoving(false)}
                >
                    <p>
                        {countOf(backups.length, 'backup is', 'backups are')} deleted for good in 7 days, also those you
                        keep. Until then you can bring everything back.
                    </p>
                </ConfirmedAction>
            )}
        </AppLayout>
    );
}
