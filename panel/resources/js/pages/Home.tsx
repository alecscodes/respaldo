import { Link, router, usePage } from '@inertiajs/react';

import { CopyBox } from '@/components/copy-box';
import { LinkCommand } from '@/components/link-command';
import { Row } from '@/components/row';
import { Section } from '@/components/section';
import { Sign, WORDS } from '@/components/sign';
import { SmallButton } from '@/components/ui/button';
import { AppLayout } from '@/layouts/app-layout';
import { useColours } from '@/lib/colours';
import { isOnShelf } from '@/lib/files';
import { BYTES_PER_MB, countOf, endOfTrash, formatBytes, nameOf, useDates } from '@/lib/format';
import { isBusy, usePollWhile } from '@/lib/poll';
import type { App, AppState } from '@/types';

type Notice = { kind: string; about: string; text: string; snoozed_until: string | null };

const NUMBERS = ['No', 'One', 'Two', 'Three', 'Four', 'Five', 'Six', 'Seven', 'Eight', 'Nine', 'Ten'];
const HEIGHTS = [100, 94, 88, 97, 91, 84, 89];

const usedBy = (app: App) => app.space?.used ?? 0;

/** Such as "Six tapes up to date, one blank". */
const headlineOf = (apps: App[]) => {
    const count = (...states: AppState[]) => apps.filter((app) => states.includes(app.state)).length;
    const good = count('done', 'warnings');
    const more = (number: number, word: string) =>
        number > 0 && `${(NUMBERS[number] ?? `${number}`).toLowerCase()} ${word}`;
    const parts = [
        `${NUMBERS[good] ?? good} ${good === 1 ? 'tape' : 'tapes'} up to date`,
        more(count('recording'), 'recording'),
        more(count('missing'), 'blank'),
        more(count('failed'), 'failed'),
    ];
    return parts.filter(Boolean).join(', ');
};

const MOST_ON_A_SHELF = 12;

/** As few shelves as are needed, all with about as many tapes. */
const shelvesOf = (apps: App[]) => {
    const size = Math.ceil(apps.length / Math.ceil(apps.length / MOST_ON_A_SHELF));
    return Array.from({ length: Math.ceil(apps.length / size) }, (_, shelf) =>
        apps.slice(shelf * size, (shelf + 1) * size),
    );
};

/** The wider a spine, the more space the app uses. The root keeps a small app wide enough to read. */
const Spines = ({ apps, most }: { apps: App[]; most: number }) => {
    const colourOf = useColours();
    return (
        <ul className="flex gap-[5px] max-lg:flex-col lg:h-[430px] lg:items-end lg:border-b-[14px] lg:border-ink lg:px-2.5">
            {apps.map((app, index) => (
                <li
                    key={app.name}
                    className="min-w-0 lg:h-(--height) lg:min-w-16"
                    style={
                        {
                            flexGrow: 1 + 2.3 * Math.sqrt(usedBy(app) / most),
                            flexBasis: 0,
                            '--height': `${HEIGHTS[index % HEIGHTS.length]}%`,
                        } as React.CSSProperties
                    }
                >
                    <Link
                        href={`/apps/${app.name}`}
                        className={`${colourOf(app.name)} ${app.state === 'missing' ? 'border-4 border-dashed' : 'border-[2.5px]'} flex scheme-light items-center gap-3 rounded border-ink px-3.5 py-3.5 text-ink transition-transform lg:h-full lg:flex-col lg:justify-between lg:rounded-b-none lg:border-b-0 lg:px-1.5 lg:py-4 lg:hover:-translate-y-2`}
                    >
                        <Sign name={app.state} isLabelled />
                        <span className="heading min-w-0 flex-1 truncate text-xl leading-tight lg:rotate-180 lg:text-center lg:text-[27px] lg:[writing-mode:vertical-rl]">
                            {app.name}
                        </span>
                        <span className="text-right text-[15px] leading-tight font-bold lg:max-w-full lg:text-center">
                            {app.space === null ? 'New' : formatBytes(app.space.used)}
                            <span className="block text-sm font-semibold">{WORDS[app.state]}</span>
                        </span>
                    </Link>
                </li>
            ))}
        </ul>
    );
};

const Space = ({ apps, limitMb }: { apps: App[]; limitMb: number | null }) => {
    const colourOf = useColours();
    const used = apps.reduce((sum, app) => sum + usedBy(app), 0);
    const total = limitMb === null ? used : limitMb * BYTES_PER_MB;
    return (
        <Section
            title={limitMb === null ? `${formatBytes(used)} used` : `${formatBytes(used)} of ${formatBytes(total)}`}
        >
            <div className="outline-block flex h-12 overflow-hidden" aria-hidden="true">
                {apps.map((app) => (
                    <span
                        key={app.name}
                        className={`${colourOf(app.name)} border-r-2 border-night`}
                        style={{ width: `${(usedBy(app) / Math.max(total, used, 1)) * 100}%` }}
                    />
                ))}
            </div>
            <ul className="flex flex-wrap gap-x-5 gap-y-2">
                {apps.map((app) => (
                    <li key={app.name} className="flex items-center gap-2">
                        <span className={`${colourOf(app.name)} size-3.5 rounded-[3px] border-2 border-night`} />
                        {app.name}, {formatBytes(usedBy(app))}
                    </li>
                ))}
            </ul>
        </Section>
    );
};

const signOf = (kind: string) =>
    kind === 'failed' ? 'failed' : kind === 'missed' || kind === 'silent' ? 'missing' : 'warnings';

const Notices = ({ notices, apps }: { notices: Notice[]; apps: App[] }) => {
    const { moment } = useDates();
    const isApp = (about: string) => apps.some((app) => app.id === about);
    const snooze = ({ kind, about }: Notice, days: number) =>
        router.post('/snoozes', { kind, about, days }, { preserveScroll: true });

    return (
        <Section title={`${countOf(notices.length, 'thing')} to look at`}>
            <ul className="border-t-2 border-soft">
                {notices.map((notice) => (
                    <Row key={`${notice.kind} ${notice.about}`}>
                        <Sign name={signOf(notice.kind)} isLabelled />
                        <div className="min-w-56 flex-1">
                            <b>{nameOf(notice.about)}</b>
                            <p>{notice.text}</p>
                        </div>
                        {notice.snoozed_until === null ? (
                            <>
                                <SmallButton onClick={() => snooze(notice, 1)}>Snooze 1 day</SmallButton>
                                <SmallButton onClick={() => snooze(notice, 7)}>1 week</SmallButton>
                            </>
                        ) : (
                            <span className="font-semibold text-muted">Snoozed until {moment(notice.snoozed_until)}</span>
                        )}
                        {isApp(notice.about) && (
                            <Link href={`/apps/${nameOf(notice.about)}`} className="font-bold underline">
                                Open
                            </Link>
                        )}
                    </Row>
                ))}
            </ul>
        </Section>
    );
};

const EmptyShelf = ({ hasMachine }: { hasMachine: boolean }) => (
    <div className="grid max-w-[640px] gap-5">
        <div className="flex h-44 items-end gap-[5px] border-b-[12px] border-ink max-sm:hidden" aria-hidden="true">
            {[100, 84, 94, 76].map((height) => (
                <span
                    key={height}
                    className="flex-1 rounded-t border-[2.5px] border-b-0 border-dashed border-muted"
                    style={{ height: `${height}%` }}
                />
            ))}
        </div>
        <h1 className="heading text-3xl">Your shelf is empty</h1>
        {hasMachine ? (
            <>
                <p>
                    Your machine is linked. Say there what to back up, in ~/.config/respaldo/config.toml. Then run this:
                </p>
                <CopyBox text="respaldo init site && respaldo now site" />
            </>
        ) : (
            <>
                <p>Run this on the machine you want to back up. It takes about 2 minutes.</p>
                <LinkCommand />
                <p>
                    It shows a code. Type it in{' '}
                    <Link href="/machines/link" className="font-bold underline">
                        Link a machine
                    </Link>
                    .
                </p>
            </>
        )}
    </div>
);

export default function Home({ notices }: { notices: Notice[] }) {
    const { shelf } = usePage().props;
    const { day } = useDates();
    const all = shelf?.apps ?? [];
    const apps = all.filter(isOnShelf);
    const removed = all.filter((app) => app.backups.removed_ms !== null);
    usePollWhile(apps.some(isBusy), 'notices');

    return (
        <AppLayout>
            <div className="grid gap-9">
                {shelf === null && <h1 className="heading text-3xl">Your shelf</h1>}
                {shelf !== null && apps.length === 0 && <EmptyShelf hasMachine={shelf.machines.length > 0} />}
                {shelf !== null && apps.length > 0 && (
                    <>
                        <div className="grid gap-4">
                            <h1 className="heading text-[clamp(32px,4.4vw,60px)]">{headlineOf(apps)}</h1>
                            <p className="text-[17px]">The wider the tape, the more it holds.</p>
                        </div>
                        {shelvesOf(apps).map((some) => (
                            <Spines key={some[0].name} apps={some} most={Math.max(...apps.map(usedBy), 1)} />
                        ))}
                    </>
                )}
                {notices.length > 0 && <Notices notices={notices} apps={apps} />}
                {shelf !== null && apps.length > 0 && <Space apps={apps} limitMb={shelf.limit_mb} />}
                {removed.length > 0 && (
                    <Section title="Removed">
                        <ul className="border-t-2 border-soft">
                            {removed.map((app) => (
                                <Row key={app.name}>
                                    <Sign name="trash" isLabelled />
                                    <span className="flex-1">
                                        <b>{app.name}</b> is deleted for good on{' '}
                                        {day(endOfTrash(app.backups.removed_ms ?? 0))}.
                                    </span>
                                    <SmallButton onClick={() => router.delete(`/apps/${app.name}/removal`)}>
                                        Bring it back
                                    </SmallButton>
                                </Row>
                            ))}
                        </ul>
                    </Section>
                )}
            </div>
        </AppLayout>
    );
}
